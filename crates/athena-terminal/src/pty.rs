use anyhow::Result;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Real interactive shell PTY backed by `portable-pty` + `vt100` terminal emulation.
pub struct InteractivePtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    parser: Arc<Mutex<vt100::Parser>>,
    _child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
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
        let parser = Arc::new(Mutex::new(vt100::Parser::new(nz_rows, nz_cols, 200)));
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
            _child: Mutex::new(child),
        })
    }

    pub fn write_str(&self, input: &str) -> Result<()> {
        let mut w = self.writer.lock().expect("pty writer poisoned");
        w.write_all(input.as_bytes())?;
        w.flush()?;
        Ok(())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawns_interactive_pty_and_captures_vt100_output() {
        let session = InteractivePtySession::spawn(std::env::temp_dir(), 24, 90).unwrap();
        session.write_str("echo athena-pty-live\n").unwrap();

        let mut found = false;
        for _ in 0..25 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            let lines = session.screen_lines();
            if lines.iter().any(|l| l.contains("athena-pty-live")) {
                found = true;
                break;
            }
        }
        assert!(found, "PTY screen never showed echoed marker");
        let _ = session.write_str("exit\n");
    }
}
