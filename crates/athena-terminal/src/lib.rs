pub mod pty;
pub use pty::*;

use anyhow::Result;
use athena_core::{BuildState, TerminalBuildProgress};
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// Stateful parser that extracts AGY-style structured build progress from Cargo, npm/vite, xcodebuild, and pytest output.
#[derive(Debug, Clone)]
pub struct BuildProgressParser {
    pub progress: TerminalBuildProgress,
    started_at: Instant,
}

impl BuildProgressParser {
    pub fn new(command: impl Into<String>) -> Self {
        let cmd = command.into();
        let estimated = if cmd.contains("cargo") {
            16
        } else if cmd.contains("npm") || cmd.contains("vite") || cmd.contains("tsc") {
            8
        } else {
            6
        };
        Self {
            progress: TerminalBuildProgress {
                command: cmd,
                state: BuildState::Running,
                current_step: "Starting process...".into(),
                completed_steps: 0,
                total_steps_est: estimated,
                warnings: 0,
                errors: 0,
                elapsed_ms: 0,
                recent_lines: Vec::new(),
            },
            started_at: Instant::now(),
        }
    }

    pub fn feed_line(&mut self, raw_line: &str) {
        let line = raw_line.trim_end();
        if line.is_empty() {
            return;
        }
        self.progress.elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        self.progress.recent_lines.push(line.to_string());
        if self.progress.recent_lines.len() > 24 {
            self.progress.recent_lines.remove(0);
        }

        let trimmed = line.trim();

        // Cargo patterns
        if trimmed.starts_with("Compiling ") || trimmed.starts_with("Checking ") {
            self.progress.completed_steps += 1;
            if self.progress.completed_steps >= self.progress.total_steps_est {
                self.progress.total_steps_est = self.progress.completed_steps + 2;
            }
            self.progress.current_step = trimmed.to_string();
        } else if trimmed.starts_with("Finished ") {
            self.progress.completed_steps = self.progress.total_steps_est;
            self.progress.current_step = trimmed.to_string();
            if self.progress.errors == 0 {
                self.progress.state = BuildState::Succeeded;
            }
        } else if trimmed.starts_with("Running ") && trimmed.contains("target/") {
            self.progress.current_step = trimmed.to_string();
        } else if trimmed.starts_with("test result: ok") {
            self.progress.completed_steps = self.progress.total_steps_est;
            self.progress.current_step = trimmed.to_string();
            self.progress.state = BuildState::Succeeded;
        } else if trimmed.starts_with("test result: FAILED") {
            self.progress.errors += 1;
            self.progress.current_step = trimmed.to_string();
            self.progress.state = BuildState::Failed;
        } else if trimmed.starts_with("warning:") {
            self.progress.warnings += 1;
        } else if trimmed.starts_with("error[") || trimmed.starts_with("error:") {
            self.progress.errors += 1;
            self.progress.current_step = trimmed.to_string();
        } else if trimmed.starts_with("✓ ") || trimmed.contains("built in ") {
            // npm / vite completion
            self.progress.completed_steps = self.progress.total_steps_est;
            self.progress.current_step = trimmed.to_string();
        } else if trimmed.starts_with("CompileSwift")
            || trimmed.starts_with("Linking ")
            || trimmed.starts_with("TRANSFORM ")
        {
            self.progress.completed_steps += 1;
            self.progress.current_step = trimmed.to_string();
        }
    }

    pub fn finish(&mut self, exit_success: bool) {
        self.progress.elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        if exit_success && self.progress.errors == 0 {
            self.progress.completed_steps = self.progress.total_steps_est;
            self.progress.state = BuildState::Succeeded;
        } else {
            self.progress.state = BuildState::Failed;
            if self.progress.errors == 0 {
                self.progress.errors = 1;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum TerminalEvent {
    Line(String),
    Progress(TerminalBuildProgress),
    Completed {
        exit_code: i32,
        progress: TerminalBuildProgress,
    },
}

/// Runs shell or build commands asynchronously and streams parsed progress updates.
pub struct CommandRunner;

impl CommandRunner {
    pub fn spawn_command(
        command: impl Into<String>,
        cwd: impl AsRef<Path>,
    ) -> mpsc::UnboundedReceiver<TerminalEvent> {
        let cmd_str = command.into();
        let cwd_buf = cwd.as_ref().to_path_buf();
        let (tx, rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            let mut parser = BuildProgressParser::new(&cmd_str);
            let _ = tx.send(TerminalEvent::Progress(parser.progress.clone()));

            let child = Command::new("sh")
                .arg("-lc")
                .arg(&cmd_str)
                .current_dir(&cwd_buf)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();

            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    parser.feed_line(&format!("error: failed to spawn command: {e}"));
                    parser.finish(false);
                    let _ = tx.send(TerminalEvent::Completed {
                        exit_code: 1,
                        progress: parser.progress,
                    });
                    return;
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();

            if let Some(out) = stdout {
                let ltx = line_tx.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(out).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        let _ = ltx.send(line);
                    }
                });
            }
            if let Some(err) = stderr {
                let ltx = line_tx.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(err).lines();
                    while let Ok(Some(line)) = reader.next_line().await {
                        let _ = ltx.send(line);
                    }
                });
            }
            drop(line_tx);

            while let Some(line) = line_rx.recv().await {
                parser.feed_line(&line);
                let _ = tx.send(TerminalEvent::Line(line));
                let _ = tx.send(TerminalEvent::Progress(parser.progress.clone()));
            }

            let exit_code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(1),
                Err(_) => 1,
            };
            parser.finish(exit_code == 0);
            let _ = tx.send(TerminalEvent::Completed {
                exit_code,
                progress: parser.progress,
            });
        });

        rx
    }

    pub fn pty_available() -> Result<bool> {
        let pty = portable_pty::native_pty_system();
        let pair = pty.openpty(portable_pty::PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        drop(pair);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cargo_build_progress_and_errors() {
        let mut p = BuildProgressParser::new("cargo build --workspace");
        p.feed_line("   Compiling athena-core v0.1.0");
        p.feed_line("   Compiling athena-store v0.1.0");
        p.feed_line("warning: unused variable `x`");
        assert_eq!(p.progress.completed_steps, 2);
        assert_eq!(p.progress.warnings, 1);

        p.feed_line("    Finished `dev` profile [unoptimized + debuginfo] target(s) in 2.4s");
        p.finish(true);
        assert_eq!(p.progress.state, BuildState::Succeeded);
        assert!((p.progress.fraction() - 1.0).abs() < f32::EPSILON);

        let mut fail = BuildProgressParser::new("cargo test");
        fail.feed_line("error[E0425]: cannot find value `foo`");
        fail.finish(false);
        assert_eq!(fail.progress.state, BuildState::Failed);
        assert_eq!(fail.progress.errors, 1);
    }

    #[tokio::test]
    async fn runs_real_shell_command() {
        let mut rx = CommandRunner::spawn_command("echo athena-ok", std::env::temp_dir());
        let mut saw_line = false;
        let mut succeeded = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                TerminalEvent::Line(l) if l.contains("athena-ok") => saw_line = true,
                TerminalEvent::Completed {
                    exit_code,
                    progress,
                } => {
                    assert_eq!(exit_code, 0);
                    assert_eq!(progress.state, BuildState::Succeeded);
                    succeeded = true;
                }
                _ => {}
            }
        }
        assert!(saw_line);
        assert!(succeeded);
    }
}
