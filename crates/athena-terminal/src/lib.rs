pub mod hub;
pub mod pty;
pub use hub::*;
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
    /// Executes a structured program + argument vector directly via `tokio::process::Command`
    /// without going through `sh -lc`. Prevents shell injection and argument-quoting bugs
    /// (e.g. for remote SSH / Tailscale invocations).
    pub fn spawn_program(
        program: impl Into<String>,
        args: Vec<String>,
        cwd: impl AsRef<Path>,
    ) -> mpsc::UnboundedReceiver<TerminalEvent> {
        let program_str = program.into();
        let display_cmd = if args.is_empty() {
            program_str.clone()
        } else {
            format!("{program_str} {}", args.join(" "))
        };
        let cwd_buf = cwd.as_ref().to_path_buf();

        let mut cmd = Command::new(&program_str);
        cmd.args(&args)
            .current_dir(&cwd_buf)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        Self::spawn_child_streaming(cmd, display_cmd)
    }

    pub fn spawn_command(
        command: impl Into<String>,
        cwd: impl AsRef<Path>,
    ) -> mpsc::UnboundedReceiver<TerminalEvent> {
        let cmd_str = command.into();
        let cwd_buf = cwd.as_ref().to_path_buf();

        let mut cmd = Command::new("sh");
        cmd.arg("-lc")
            .arg(&cmd_str)
            .current_dir(&cwd_buf)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        Self::spawn_child_streaming(cmd, cmd_str)
    }

    fn spawn_child_streaming(
        mut cmd: Command,
        display_cmd: String,
    ) -> mpsc::UnboundedReceiver<TerminalEvent> {
        let (tx, rx) = mpsc::unbounded_channel();

        tokio::spawn(async move {
            let mut parser = BuildProgressParser::new(&display_cmd);
            let _ = tx.send(TerminalEvent::Progress(parser.progress.clone()));

            let mut child = match cmd.spawn() {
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

    #[tokio::test]
    async fn spawn_program_preserves_arguments_without_shell_splitting_or_injection() {
        let arg_with_spaces = "hello world  two spaces".to_string();
        let arg_with_quotes_and_injection =
            "\"quoted\" 'single' $(echo INJECTED); echo PWNED $HOME".to_string();

        let mut rx = CommandRunner::spawn_program(
            "printf",
            vec![
                "[%s]\n".to_string(),
                arg_with_spaces.clone(),
                arg_with_quotes_and_injection.clone(),
            ],
            std::env::temp_dir(),
        );

        let mut lines = Vec::new();
        let mut exit_code = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                TerminalEvent::Line(l) => lines.push(l),
                TerminalEvent::Completed {
                    exit_code: code,
                    progress,
                } => {
                    exit_code = Some(code);
                    assert_eq!(progress.state, BuildState::Succeeded);
                }
                _ => {}
            }
        }

        assert_eq!(exit_code, Some(0));
        assert_eq!(
            lines,
            vec![
                format!("[{arg_with_spaces}]"),
                format!("[{arg_with_quotes_and_injection}]"),
            ]
        );
    }

    #[tokio::test]
    async fn spawn_program_reports_spawn_failure_cleanly() {
        let mut rx = CommandRunner::spawn_program(
            "definitely-not-a-real-athena-binary-xyz",
            vec![],
            std::env::temp_dir(),
        );
        let mut completed = None;
        while let Some(ev) = rx.recv().await {
            if let TerminalEvent::Completed {
                exit_code,
                progress,
            } = ev
            {
                completed = Some((exit_code, progress));
            }
        }
        let (code, progress) = completed.expect("must emit Completed event on spawn error");
        assert_ne!(code, 0);
        assert_eq!(progress.state, BuildState::Failed);
    }
}
