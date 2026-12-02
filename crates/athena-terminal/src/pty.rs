use anyhow::Result;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::HashMap;
use std::fmt;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Scrollback history retained by each interactive PTY `vt100::Parser`.
pub const PTY_SCROLLBACK_LINES: usize = 5_000;

/// Terminal cell foreground/background color decoded from VT100/ANSI SGR attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl From<vt100::Color> for TerminalColor {
    fn from(color: vt100::Color) -> Self {
        match color {
            vt100::Color::Default => Self::Default,
            vt100::Color::Idx(idx) => Self::Indexed(idx),
            vt100::Color::Rgb(r, g, b) => Self::Rgb(r, g, b),
        }
    }
}

/// Coalesced run of terminal characters sharing identical ANSI styling attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub dim: bool,
}

/// Extracts styled rows from a `vt100::Screen`, coalescing adjacent cells with identical styles.
pub fn styled_rows_from_screen(screen: &vt100::Screen) -> Vec<Vec<StyledSpan>> {
    let (rows_nz, cols_nz) = screen.size();
    let rows = rows_nz.get();
    let cols = cols_nz.get();

    let mut result = Vec::with_capacity(usize::from(rows));

    for row in 0..rows {
        let mut last_meaningful_col: Option<u16> = None;
        for col in (0..cols).rev() {
            if let Some(cell) = screen.cell(row, col)
                && (cell.has_contents()
                    || cell.bgcolor() != vt100::Color::Default
                    || cell.inverse())
            {
                last_meaningful_col = Some(col);
                break;
            }
        }

        let Some(end_col) = last_meaningful_col else {
            result.push(Vec::new());
            continue;
        };

        let mut spans: Vec<StyledSpan> = Vec::new();
        for col in 0..=end_col {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }

            let (fg, bg) = if cell.inverse() {
                (
                    TerminalColor::from(cell.bgcolor()),
                    TerminalColor::from(cell.fgcolor()),
                )
            } else {
                (
                    TerminalColor::from(cell.fgcolor()),
                    TerminalColor::from(cell.bgcolor()),
                )
            };
            let bold = cell.bold();
            let dim = cell.dim();
            let text = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };

            if let Some(last) = spans.last_mut()
                && last.fg == fg
                && last.bg == bg
                && last.bold == bold
                && last.dim == dim
            {
                last.text.push_str(text);
            } else {
                spans.push(StyledSpan {
                    text: text.to_string(),
                    fg,
                    bg,
                    bold,
                    dim,
                });
            }
        }

        result.push(spans);
    }

    while result.last().is_some_and(Vec::is_empty) {
        result.pop();
    }

    result
}

/// Real interactive shell PTY backed by `portable-pty` + `vt100` terminal emulation.
pub struct InteractivePtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    parser: Arc<Mutex<vt100::Parser>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
}

impl fmt::Debug for InteractivePtySession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InteractivePtySession")
            .finish_non_exhaustive()
    }
}

impl InteractivePtySession {
    pub fn spawn(cwd: impl AsRef<Path>, rows: u16, cols: u16) -> Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut cmd = CommandBuilder::new(shell);
        cmd.cwd(cwd.as_ref());
        cmd.env("TERM", "xterm-256color");

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let nz_rows = NonZeroU16::new(rows.max(1)).unwrap();
        let nz_cols = NonZeroU16::new(cols.max(1)).unwrap();
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            nz_rows,
            nz_cols,
            PTY_SCROLLBACK_LINES,
        )));
        let parser_bg = parser.clone();

        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut p) = parser_bg.lock() {
                            p.process(&buf[..n]);
                        }
                    }
                }
            }
        });

        Ok(Self {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            parser,
            child: Mutex::new(child),
        })
    }

    pub fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
        let mut w = self.writer.lock().expect("pty writer poisoned");
        w.write_all(bytes)?;
        w.flush()?;
        Ok(())
    }

    pub fn write_str(&self, input: &str) -> Result<()> {
        self.write_bytes(input.as_bytes())
    }

    pub fn send_ctrl_c(&self) -> Result<()> {
        self.write_str("\x03")
    }

    pub fn clear_screen(&self) -> Result<()> {
        self.write_str("clear\n")
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let master = self.master.lock().expect("pty master poisoned");
        master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        if let Ok(mut p) = self.parser.lock() {
            let nz_rows = NonZeroU16::new(rows.max(1)).unwrap();
            let nz_cols = NonZeroU16::new(cols.max(1)).unwrap();
            p.screen_mut().set_size(nz_rows, nz_cols);
        }
        Ok(())
    }

    pub fn screen_lines(&self) -> Vec<String> {
        let Ok(p) = self.parser.lock() else {
            return Vec::new();
        };
        let contents = p.screen().contents();
        contents.lines().map(str::to_string).collect()
    }

    /// Returns all visible terminal rows as coalesced ANSI-styled spans.
    pub fn screen_styled_rows(&self) -> Vec<Vec<StyledSpan>> {
        let Ok(p) = self.parser.lock() else {
            return Vec::new();
        };
        styled_rows_from_screen(p.screen())
    }

    /// Adjusts the VT100 scrollback viewport offset (positive scrolls up into history, negative scrolls toward live).
    pub fn scroll_scrollback(&self, delta: isize) -> usize {
        let Ok(mut p) = self.parser.lock() else {
            return 0;
        };
        let current = p.screen().scrollback();
        let next = if delta >= 0 {
            current.saturating_add(delta as usize)
        } else {
            current.saturating_sub(delta.unsigned_abs())
        };
        p.screen_mut().set_scrollback(next);
        p.screen().scrollback()
    }

    pub fn scrollback_offset(&self) -> usize {
        self.parser
            .lock()
            .map(|p| p.screen().scrollback())
            .unwrap_or(0)
    }

    pub fn reset_scrollback(&self) {
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_scrollback(0);
        }
    }

    /// Terminates the underlying PTY child process cleanly if it is still running.
    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            let _ = child.kill();
            let _ = child.try_wait();
        }
    }
}

impl Drop for InteractivePtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A single terminal tab belonging to a conversation thread.
#[derive(Debug, Clone)]
pub struct TerminalTabSession {
    pub id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub session: Arc<InteractivePtySession>,
}

/// Manages per-thread interactive PTY terminal tabs with clean teardown.
pub struct PerThreadTerminalManager {
    tabs: Mutex<HashMap<String, Vec<TerminalTabSession>>>,
    next_tab_seq: AtomicU64,
    default_rows: u16,
    default_cols: u16,
}

impl Default for PerThreadTerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PerThreadTerminalManager {
    pub fn new() -> Self {
        Self::with_size(24, 110)
    }

    pub fn with_size(rows: u16, cols: u16) -> Self {
        Self {
            tabs: Mutex::new(HashMap::new()),
            next_tab_seq: AtomicU64::new(0),
            default_rows: rows.max(1),
            default_cols: cols.max(1),
        }
    }

    /// Returns the first existing tab for `thread_id`, or spawns a default `"Terminal 1"` tab.
    pub fn get_or_spawn_default(
        &self,
        thread_id: impl AsRef<str>,
        cwd: impl AsRef<Path>,
    ) -> Result<TerminalTabSession> {
        let tid = thread_id.as_ref();
        {
            let map = self.tabs.lock().expect("terminal manager poisoned");
            if let Some(existing) = map.get(tid).and_then(|v| v.first()) {
                return Ok(existing.clone());
            }
        }

        let session = Arc::new(InteractivePtySession::spawn(
            cwd.as_ref(),
            self.default_rows,
            self.default_cols,
        )?);
        let seq = self.next_tab_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let new_tab = TerminalTabSession {
            id: format!("term-{seq}"),
            title: "Terminal 1".to_string(),
            cwd: cwd.as_ref().to_path_buf(),
            session,
        };

        let mut map = self.tabs.lock().expect("terminal manager poisoned");
        let entry = map.entry(tid.to_string()).or_default();
        if let Some(existing) = entry.first() {
            new_tab.session.kill();
            return Ok(existing.clone());
        }
        entry.push(new_tab.clone());
        Ok(new_tab)
    }

    /// Spawns a new interactive terminal tab for `thread_id`.
    pub fn spawn_tab(
        &self,
        thread_id: impl AsRef<str>,
        title: impl Into<String>,
        cwd: impl AsRef<Path>,
    ) -> Result<TerminalTabSession> {
        let tid = thread_id.as_ref();
        let session = Arc::new(InteractivePtySession::spawn(
            cwd.as_ref(),
            self.default_rows,
            self.default_cols,
        )?);
        let seq = self.next_tab_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let raw_title = title.into();

        let mut map = self.tabs.lock().expect("terminal manager poisoned");
        let entry = map.entry(tid.to_string()).or_default();
        let resolved_title = if raw_title.trim().is_empty() {
            format!("Terminal {}", entry.len() + 1)
        } else {
            raw_title
        };

        let tab = TerminalTabSession {
            id: format!("term-{seq}"),
            title: resolved_title,
            cwd: cwd.as_ref().to_path_buf(),
            session,
        };
        entry.push(tab.clone());
        Ok(tab)
    }

    /// Closes a specific tab in `thread_id` and terminates its PTY child process.
    pub fn close_tab(&self, thread_id: impl AsRef<str>, tab_id: &str) -> bool {
        let tid = thread_id.as_ref();
        let removed = {
            let mut map = self.tabs.lock().expect("terminal manager poisoned");
            let Some(tabs) = map.get_mut(tid) else {
                return false;
            };
            let Some(idx) = tabs.iter().position(|t| t.id == tab_id) else {
                return false;
            };
            let tab = tabs.remove(idx);
            if tabs.is_empty() {
                map.remove(tid);
            }
            tab
        };
        removed.session.kill();
        true
    }

    /// Closes and terminates all terminal tabs belonging to `thread_id`.
    pub fn close_all_for_thread(&self, thread_id: impl AsRef<str>) -> usize {
        let removed = {
            let mut map = self.tabs.lock().expect("terminal manager poisoned");
            map.remove(thread_id.as_ref()).unwrap_or_default()
        };
        let count = removed.len();
        for tab in removed {
            tab.session.kill();
        }
        count
    }

    /// Lists all active terminal tabs for `thread_id`.
    pub fn list_tabs(&self, thread_id: impl AsRef<str>) -> Vec<TerminalTabSession> {
        let map = self.tabs.lock().expect("terminal manager poisoned");
        map.get(thread_id.as_ref()).cloned().unwrap_or_default()
    }
}

impl Drop for PerThreadTerminalManager {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tabs.lock() {
            for (_, tabs) in map.drain() {
                for tab in tabs {
                    tab.session.kill();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_rows_parses_ansi_indexed_rgb_bold_dim_and_coalesces_spans() {
        let mut parser = vt100::Parser::new(
            NonZeroU16::new(10).unwrap(),
            NonZeroU16::new(80).unwrap(),
            PTY_SCROLLBACK_LINES,
        );
        assert_eq!(parser.screen().scrollback_capacity(), 5_000);

        parser.process(
            b"\x1b[1;31mERROR\x1b[0m: \x1b[38;5;208mwarn\x1b[0m \x1b[38;2;12;34;56;48;2;200;210;220mrgb\x1b[0m\r\n\x1b[2mdimmed\x1b[0m",
        );

        let rows = styled_rows_from_screen(parser.screen());
        assert_eq!(rows.len(), 2);

        let row0 = &rows[0];
        assert_eq!(
            row0[0],
            StyledSpan {
                text: "ERROR".to_string(),
                fg: TerminalColor::Indexed(1),
                bg: TerminalColor::Default,
                bold: true,
                dim: false,
            }
        );
        assert_eq!(
            row0[1],
            StyledSpan {
                text: ": ".to_string(),
                fg: TerminalColor::Default,
                bg: TerminalColor::Default,
                bold: false,
                dim: false,
            }
        );
        assert_eq!(
            row0[2],
            StyledSpan {
                text: "warn".to_string(),
                fg: TerminalColor::Indexed(208),
                bg: TerminalColor::Default,
                bold: false,
                dim: false,
            }
        );
        assert_eq!(
            row0[3],
            StyledSpan {
                text: " ".to_string(),
                fg: TerminalColor::Default,
                bg: TerminalColor::Default,
                bold: false,
                dim: false,
            }
        );
        assert_eq!(
            row0[4],
            StyledSpan {
                text: "rgb".to_string(),
                fg: TerminalColor::Rgb(12, 34, 56),
                bg: TerminalColor::Rgb(200, 210, 220),
                bold: false,
                dim: false,
            }
        );

        assert_eq!(
            rows[1],
            vec![StyledSpan {
                text: "dimmed".to_string(),
                fg: TerminalColor::Default,
                bg: TerminalColor::Default,
                bold: false,
                dim: true,
            }]
        );
    }

    #[test]
    fn spawns_interactive_pty_and_captures_vt100_output() {
        let session = InteractivePtySession::spawn(std::env::temp_dir(), 24, 90).unwrap();
        session
            .write_bytes(b"printf '\\033[1;32mathena-pty-live\\033[0m\\n'\n")
            .unwrap();

        let mut found_plain = false;
        let mut found_colored = false;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            let lines = session.screen_lines();
            if lines.iter().any(|l| l.contains("athena-pty-live")) {
                found_plain = true;
            }
            let styled = session.screen_styled_rows();
            if styled.iter().any(|row| {
                row.iter().any(|span| {
                    span.text.contains("athena-pty-live")
                        && span.fg == TerminalColor::Indexed(2)
                        && span.bold
                })
            }) {
                found_colored = true;
                break;
            }
        }
        assert!(found_plain, "PTY screen never showed echoed marker");
        assert!(
            found_colored,
            "PTY styled rows never showed bold green ANSI span"
        );
        session.kill();
    }

    #[test]
    fn per_thread_terminal_manager_manages_tabs_and_teardown() {
        let mgr = PerThreadTerminalManager::new();
        let cwd = std::env::temp_dir();

        assert!(mgr.list_tabs("thread-a").is_empty());

        let def1 = mgr.get_or_spawn_default("thread-a", &cwd).unwrap();
        let def2 = mgr.get_or_spawn_default("thread-a", &cwd).unwrap();
        assert_eq!(def1.id, def2.id);
        assert_eq!(def1.title, "Terminal 1");
        assert_eq!(mgr.list_tabs("thread-a").len(), 1);

        let build_tab = mgr.spawn_tab("thread-a", "Cargo Watch", &cwd).unwrap();
        assert_ne!(build_tab.id, def1.id);
        assert_eq!(build_tab.title, "Cargo Watch");
        assert_eq!(mgr.list_tabs("thread-a").len(), 2);

        // Separate thread is isolated.
        let other = mgr.get_or_spawn_default("thread-b", &cwd).unwrap();
        assert_eq!(mgr.list_tabs("thread-b").len(), 1);
        assert_ne!(other.id, def1.id);

        // Close a single tab.
        assert!(mgr.close_tab("thread-a", &build_tab.id));
        assert!(!mgr.close_tab("thread-a", &build_tab.id));
        let remaining = mgr.list_tabs("thread-a");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, def1.id);

        // Close all for thread-a; thread-b remains unaffected.
        assert_eq!(mgr.close_all_for_thread("thread-a"), 1);
        assert!(mgr.list_tabs("thread-a").is_empty());
        assert_eq!(mgr.list_tabs("thread-b").len(), 1);

        assert_eq!(mgr.close_all_for_thread("thread-b"), 1);
        assert!(mgr.list_tabs("thread-b").is_empty());
    }
}
