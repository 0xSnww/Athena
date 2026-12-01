use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// Maximum number of concurrent in-flight commands buffered in memory.
pub const MAX_LIVE_COMMANDS: usize = 64;
/// Maximum number of lines retained per command before oldest lines are evicted.
pub const MAX_LINES_PER_COMMAND: usize = 5_000;
/// Maximum number of retained output bytes per command (8 MiB).
pub const MAX_BYTES_PER_COMMAND: usize = 8 * 1024 * 1024;
/// Maximum number of recently finished commands kept in memory for inspection.
pub const MAX_FINISHED_COMMANDS: usize = 16;

/// Point-in-time snapshot of a command's bounded output buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutputSnapshot {
    pub lines: Vec<String>,
    pub truncated: bool,
    pub total_bytes: usize,
    pub finished: bool,
}

#[derive(Debug)]
struct CommandBuffer {
    lines: VecDeque<String>,
    buffered_bytes: usize,
    total_bytes: usize,
    truncated: bool,
    finished: bool,
    seq: u64,
}

impl CommandBuffer {
    fn new(seq: u64) -> Self {
        Self {
            lines: VecDeque::new(),
            buffered_bytes: 0,
            total_bytes: 0,
            truncated: false,
            finished: false,
            seq,
        }
    }

    fn push_line(&mut self, line: &str, max_lines: usize, max_bytes: usize) {
        if max_lines == 0 || max_bytes == 0 {
            self.truncated = true;
            return;
        }

        let stored = if line.len() > max_bytes {
            self.lines.clear();
            self.buffered_bytes = 0;
            self.truncated = true;
            truncate_utf8_tail(line, max_bytes).to_string()
        } else {
            line.to_string()
        };

        self.buffered_bytes += stored.len();
        self.lines.push_back(stored);

        while self.lines.len() > max_lines || self.buffered_bytes > max_bytes {
            if let Some(removed) = self.lines.pop_front() {
                self.buffered_bytes = self.buffered_bytes.saturating_sub(removed.len());
                self.truncated = true;
            } else {
                break;
            }
        }
    }

    fn snapshot(&self) -> CommandOutputSnapshot {
        CommandOutputSnapshot {
            lines: self.lines.iter().cloned().collect(),
            truncated: self.truncated,
            total_bytes: self.total_bytes,
            finished: self.finished,
        }
    }
}

fn truncate_utf8_tail(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[derive(Debug)]
struct HubState {
    entries: HashMap<(String, String), CommandBuffer>,
    next_seq: u64,
    max_live_commands: usize,
    max_finished_commands: usize,
    max_lines_per_command: usize,
    max_bytes_per_command: usize,
}

impl HubState {
    fn next_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    fn evict_live_if_needed(&mut self) {
        let mut live_count = self.entries.values().filter(|b| !b.finished).count();
        while live_count > self.max_live_commands {
            let oldest_key = self
                .entries
                .iter()
                .filter(|(_, b)| !b.finished)
                .min_by_key(|(_, b)| b.seq)
                .map(|(k, _)| k.clone());
            match oldest_key {
                Some(k) => {
                    self.entries.remove(&k);
                    live_count -= 1;
                }
                None => break,
            }
        }
    }

    fn evict_finished_if_needed(&mut self) {
        let mut finished_count = self.entries.values().filter(|b| b.finished).count();
        while finished_count > self.max_finished_commands {
            let oldest_key = self
                .entries
                .iter()
                .filter(|(_, b)| b.finished)
                .min_by_key(|(_, b)| b.seq)
                .map(|(k, _)| k.clone());
            match oldest_key {
                Some(k) => {
                    self.entries.remove(&k);
                    finished_count -= 1;
                }
                None => break,
            }
        }
    }
}

/// Bounded in-memory ring buffer for high-frequency command output keyed by `(thread_id, command_id)`.
///
/// Bypasses SQLite writes during noisy builds/test runs while guaranteeing strict line,
/// byte, live-command, and finished-command memory bounds.
#[derive(Debug, Clone)]
pub struct CommandOutputHub {
    inner: Arc<Mutex<HubState>>,
}

impl Default for CommandOutputHub {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandOutputHub {
    pub fn new() -> Self {
        Self::with_limits(
            MAX_LIVE_COMMANDS,
            MAX_FINISHED_COMMANDS,
            MAX_LINES_PER_COMMAND,
            MAX_BYTES_PER_COMMAND,
        )
    }

    pub fn with_limits(
        max_live_commands: usize,
        max_finished_commands: usize,
        max_lines_per_command: usize,
        max_bytes_per_command: usize,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(HubState {
                entries: HashMap::new(),
                next_seq: 0,
                max_live_commands,
                max_finished_commands,
                max_lines_per_command,
                max_bytes_per_command,
            })),
        }
    }

    /// Appends a chunk of output (single line or multi-line text) to `(thread_id, cmd_id)`.
    pub fn append(
        &self,
        thread_id: impl AsRef<str>,
        cmd_id: impl AsRef<str>,
        chunk: impl AsRef<str>,
    ) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        let key = (thread_id.as_ref().to_string(), cmd_id.as_ref().to_string());
        let seq = state.next_seq();
        let max_lines = state.max_lines_per_command;
        let max_bytes = state.max_bytes_per_command;
        let chunk_str = chunk.as_ref();

        let is_new = !state.entries.contains_key(&key);
        let entry = state
            .entries
            .entry(key)
            .or_insert_with(|| CommandBuffer::new(seq));
        entry.seq = seq;
        entry.total_bytes = entry.total_bytes.saturating_add(chunk_str.len());

        for line in chunk_str.lines() {
            entry.push_line(line, max_lines, max_bytes);
        }

        if is_new {
            state.evict_live_if_needed();
        }
    }

    /// Marks `(thread_id, cmd_id)` as finished and enforces `MAX_FINISHED_COMMANDS`.
    pub fn finish(&self, thread_id: impl AsRef<str>, cmd_id: impl AsRef<str>) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        let key = (thread_id.as_ref().to_string(), cmd_id.as_ref().to_string());
        let seq = state.next_seq();
        let entry = state
            .entries
            .entry(key)
            .or_insert_with(|| CommandBuffer::new(seq));
        entry.finished = true;
        entry.seq = seq;
        state.evict_finished_if_needed();
    }

    /// Returns up to the most recent `max_lines` lines for `(thread_id, cmd_id)`.
    pub fn tail_lines(
        &self,
        thread_id: impl AsRef<str>,
        cmd_id: impl AsRef<str>,
        max_lines: usize,
    ) -> Vec<String> {
        if max_lines == 0 {
            return Vec::new();
        }
        let Ok(state) = self.inner.lock() else {
            return Vec::new();
        };
        let key = (thread_id.as_ref().to_string(), cmd_id.as_ref().to_string());
        let Some(entry) = state.entries.get(&key) else {
            return Vec::new();
        };
        let skip = entry.lines.len().saturating_sub(max_lines);
        entry.lines.iter().skip(skip).cloned().collect()
    }

    /// Returns a full bounded snapshot for `(thread_id, cmd_id)` if buffered.
    pub fn snapshot(
        &self,
        thread_id: impl AsRef<str>,
        cmd_id: impl AsRef<str>,
    ) -> Option<CommandOutputSnapshot> {
        let Ok(state) = self.inner.lock() else {
            return None;
        };
        let key = (thread_id.as_ref().to_string(), cmd_id.as_ref().to_string());
        state.entries.get(&key).map(CommandBuffer::snapshot)
    }

    /// Removes a specific command buffer if present.
    pub fn remove(&self, thread_id: impl AsRef<str>, cmd_id: impl AsRef<str>) -> bool {
        let Ok(mut state) = self.inner.lock() else {
            return false;
        };
        let key = (thread_id.as_ref().to_string(), cmd_id.as_ref().to_string());
        state.entries.remove(&key).is_some()
    }

    /// Clears all command buffers belonging to `thread_id`.
    pub fn clear_thread(&self, thread_id: impl AsRef<str>) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        let tid = thread_id.as_ref();
        state.entries.retain(|(t, _), _| t != tid);
    }

    /// Number of currently live (unfinished) command buffers.
    pub fn live_count(&self) -> usize {
        self.inner
            .lock()
            .map(|s| s.entries.values().filter(|b| !b.finished).count())
            .unwrap_or(0)
    }

    /// Number of currently retained finished command buffers.
    pub fn finished_count(&self) -> usize {
        self.inner
            .lock()
            .map(|s| s.entries.values().filter(|b| b.finished).count())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_coalesces_tails_and_finishes() {
        let hub = CommandOutputHub::new();
        hub.append("thread-1", "cmd-1", "line 1\nline 2\r\n");
        hub.append("thread-1", "cmd-1", "line 3");

        assert_eq!(
            hub.tail_lines("thread-1", "cmd-1", 2),
            vec!["line 2".to_string(), "line 3".to_string()]
        );

        let snap = hub.snapshot("thread-1", "cmd-1").unwrap();
        assert_eq!(snap.lines, vec!["line 1", "line 2", "line 3"]);
        assert!(!snap.truncated);
        assert!(!snap.finished);
        assert_eq!(snap.total_bytes, "line 1\nline 2\r\n".len() + "line 3".len());

        hub.finish("thread-1", "cmd-1");
        let done = hub.snapshot("thread-1", "cmd-1").unwrap();
        assert!(done.finished);
        assert_eq!(hub.live_count(), 0);
        assert_eq!(hub.finished_count(), 1);
    }

    #[test]
    fn enforces_max_lines_per_command_and_sets_truncated() {
        let hub = CommandOutputHub::new();
        for i in 0..(MAX_LINES_PER_COMMAND + 25) {
            hub.append("t1", "c1", format!("row-{i}"));
        }

        let snap = hub.snapshot("t1", "c1").unwrap();
        assert_eq!(snap.lines.len(), MAX_LINES_PER_COMMAND);
        assert!(snap.truncated);
        assert_eq!(snap.lines.first().unwrap(), "row-25");
        assert_eq!(
            snap.lines.last().unwrap(),
            &format!("row-{}", MAX_LINES_PER_COMMAND + 24)
        );
    }

    #[test]
    fn enforces_max_bytes_per_command_and_utf8_safety() {
        let hub = CommandOutputHub::with_limits(8, 4, 100, 32);
        hub.append("t1", "c1", "aaaaaaaaaa"); // 10 bytes
        hub.append("t1", "c1", "bbbbbbbbbb"); // 10 bytes
        hub.append("t1", "c1", "cccccccccc"); // 10 bytes -> total 30
        hub.append("t1", "c1", "dddddddddd"); // 10 bytes -> evicts aaaaaaaaaa

        let snap = hub.snapshot("t1", "c1").unwrap();
        assert!(snap.truncated);
        assert_eq!(snap.lines, vec!["bbbbbbbbbb", "cccccccccc", "dddddddddd"]);
        assert_eq!(snap.total_bytes, 40);

        // Oversized single line with multi-byte UTF-8 characters must not panic.
        let emoji_line = "🔥".repeat(20); // 80 bytes > 32
        hub.append("t1", "c2", &emoji_line);
        let snap2 = hub.snapshot("t1", "c2").unwrap();
        assert!(snap2.truncated);
        assert_eq!(snap2.lines.len(), 1);
        assert!(snap2.lines[0].len() <= 32);
        assert!(snap2.lines[0].chars().all(|c| c == '🔥'));
    }

    #[test]
    fn evicts_oldest_live_and_finished_commands() {
        let hub = CommandOutputHub::new();

        // Insert MAX_LIVE_COMMANDS + 5 live commands.
        for i in 0..(MAX_LIVE_COMMANDS + 5) {
            hub.append("t1", format!("live-{i}"), format!("out-{i}"));
        }
        assert_eq!(hub.live_count(), MAX_LIVE_COMMANDS);
        // Oldest 5 should be evicted.
        for i in 0..5 {
            assert!(hub.snapshot("t1", format!("live-{i}")).is_none());
        }
        assert!(
            hub.snapshot("t1", format!("live-{}", MAX_LIVE_COMMANDS + 4))
                .is_some()
        );

        // Finish MAX_FINISHED_COMMANDS + 4 commands.
        for i in 0..(MAX_FINISHED_COMMANDS + 4) {
            let cid = format!("fin-{i}");
            hub.append("t2", &cid, format!("done-{i}"));
            hub.finish("t2", &cid);
        }
        assert_eq!(hub.finished_count(), MAX_FINISHED_COMMANDS);
        for i in 0..4 {
            assert!(hub.snapshot("t2", format!("fin-{i}")).is_none());
        }
        assert!(
            hub.snapshot("t2", format!("fin-{}", MAX_FINISHED_COMMANDS + 3))
                .is_some()
        );
    }
}
