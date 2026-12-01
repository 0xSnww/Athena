pub mod api;
pub mod keychain;
pub mod ndjson;

pub use api::*;
pub use keychain::*;
pub use ndjson::*;

use athena_core::{
    ChatItem, ChatItemKind, FollowUpMode, HandoffPacket, ModelRef, ProviderKind, QueuedMessage,
    Thread,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::process::{Command, Stdio};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedCli {
    pub provider: ProviderKind,
    pub binary: String,
    pub installed: bool,
    pub version: Option<String>,
}

/// Discovers installed local agent CLIs (`agy`, `claude`, `codex`).
pub struct CliDetector;

impl CliDetector {
    pub fn detect_all() -> Vec<DetectedCli> {
        vec![
            Self::probe(ProviderKind::Agy, "agy", &["--version"]),
            Self::probe(ProviderKind::ClaudeCode, "claude", &["--version"]),
            Self::probe(ProviderKind::Codex, "codex", &["--version"]),
        ]
    }

    fn probe(provider: ProviderKind, binary: &str, args: &[&str]) -> DetectedCli {
        match Command::new(binary).args(args).output() {
            Ok(out) if out.status.success() => {
                let ver = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                DetectedCli {
                    provider,
                    binary: binary.to_string(),
                    installed: true,
                    version: if ver.is_empty() { None } else { Some(ver) },
                }
            }
            _ => DetectedCli {
                provider,
                binary: binary.to_string(),
                installed: false,
                version: None,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    Started {
        provider: ProviderKind,
        model: String,
    },
    ThinkingDelta(String),
    TextDelta(String),
    ToolCall {
        name: String,
        summary: String,
    },
    ToolNotice(String),
    ConversationId(String),
    Usage {
        input_tokens: u32,
        output_tokens: u32,
        cost_usd: f64,
    },
    Completed {
        full_text: String,
        tokens_est: u32,
    },
    Error(String),
}

/// Live handle to a running agent turn with true mid-turn `steer` and `cancel`.
pub struct AgentTurnHandle {
    pub rx: mpsc::UnboundedReceiver<AgentEvent>,
    steer_tx: mpsc::UnboundedSender<String>,
    cancel_tx: watch::Sender<bool>,
}

impl AgentTurnHandle {
    /// Redirects the running agent turn immediately (via stdin NDJSON when supported).
    pub fn steer(&self, message: impl Into<String>) {
        let _ = self.steer_tx.send(message.into());
    }

    /// Aborts the running agent subprocess or SSE stream cleanly.
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }
}

/// Dispatches prompts to local CLI harnesses (`agy`, `claude`, `codex`), direct HTTP SSE APIs,
/// or a fast deterministic fallback stream.
pub struct AgentRunner;

impl AgentRunner {
    pub fn start_turn(
        model: ModelRef,
        prompt: String,
        cwd: &Path,
        conversation_id: Option<String>,
        use_live_cli: bool,
    ) -> AgentTurnHandle {
        let cwd_buf = cwd.to_path_buf();
        let (tx, rx) = mpsc::unbounded_channel();
        let (steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let cancel_rx_clone = cancel_rx.clone();

        tokio::spawn(async move {
            let _ = tx.send(AgentEvent::Started {
                provider: model.provider,
                model: model.display_name.clone(),
            });

            if use_live_cli {
                match model.provider {
                    ProviderKind::AnthropicApi
                    | ProviderKind::OpenAiApi
                    | ProviderKind::GeminiApi
                    | ProviderKind::Ollama => {
                        let key = SecretStore::get_api_key(model.provider);
                        match DirectApiRunner::stream_prompt(
                            &model,
                            &prompt,
                            key,
                            &tx,
                            cancel_rx_clone,
                        )
                        .await
                        {
                            Ok(full_text) => {
                                let tokens_est = (full_text.len() / 4).max(32) as u32;
                                let _ = tx.send(AgentEvent::Usage {
                                    input_tokens: (prompt.len() / 4).max(16) as u32,
                                    output_tokens: tokens_est,
                                    cost_usd: tokens_est as f64 * 0.00001,
                                });
                                let _ = tx.send(AgentEvent::Completed {
                                    full_text,
                                    tokens_est,
                                });
                                return;
                            }
                            Err(e) => {
                                let _ = tx.send(AgentEvent::Error(e));
                                return;
                            }
                        }
                    }
                    _ if Self::cli_available(model.provider) => {
                        match Self::run_cli_ndjson(
                            &model,
                            &prompt,
                            &cwd_buf,
                            conversation_id.as_deref(),
                            &tx,
                            &mut steer_rx,
                            &mut cancel_rx,
                        )
                        .await
                        {
                            Ok(full_text) if !full_text.trim().is_empty() => {
                                let tokens_est = (full_text.len() / 4).max(32) as u32;
                                let _ = tx.send(AgentEvent::Completed {
                                    full_text,
                                    tokens_est,
                                });
                                return;
                            }
                            Ok(_) => {}
                            Err(err) => {
                                if *cancel_rx.borrow() {
                                    let _ = tx.send(AgentEvent::Error(err));
                                    return;
                                }
                                let _ = tx.send(AgentEvent::ToolNotice(format!(
                                    "CLI fallback note: {err}"
                                )));
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Deterministic, cancellable & steerable fallback stream.
            let mut full = format!(
                "[{} · {}] Processed request in `{}`:\n\n> {}\n\nReady for follow-up (`Steer` / `Queue`), model switch, or worktree build verification.",
                model.provider.short_tag(),
                model.display_name,
                cwd_buf.display(),
                prompt.trim()
            );
            for chunk in full.clone().split_inclusive(' ') {
                if *cancel_rx.borrow() {
                    let _ = tx.send(AgentEvent::Error("Turn cancelled by user".into()));
                    return;
                }
                while let Ok(steer_msg) = steer_rx.try_recv() {
                    let note = format!("\n\n**[Steered mid-turn]** -> {steer_msg}");
                    full.push_str(&note);
                    let _ = tx.send(AgentEvent::TextDelta(note));
                }
                let _ = tx.send(AgentEvent::TextDelta(chunk.to_string()));
                tokio::time::sleep(std::time::Duration::from_millis(12)).await;
            }
            let tokens_est = (full.len() / 4).max(48) as u32;
            let _ = tx.send(AgentEvent::Usage {
                input_tokens: (prompt.len() / 4).max(16) as u32,
                output_tokens: tokens_est,
                cost_usd: 0.002,
            });
            let _ = tx.send(AgentEvent::Completed {
                full_text: full,
                tokens_est,
            });
        });

        AgentTurnHandle {
            rx,
            steer_tx,
            cancel_tx,
        }
    }

    pub fn run_prompt(
        model: ModelRef,
        prompt: String,
        cwd: &Path,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<AgentEvent> {
        Self::start_turn(model, prompt, cwd, None, use_live_cli).rx
    }

    fn cli_available(provider: ProviderKind) -> bool {
        let bin = match provider {
            ProviderKind::Agy => "agy",
            ProviderKind::ClaudeCode => "claude",
            ProviderKind::Codex => "codex",
            _ => return false,
        };
        Command::new("which")
            .arg(bin)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    async fn run_cli_ndjson(
        model: &ModelRef,
        prompt: &str,
        cwd: &Path,
        conversation_id: Option<&str>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<String, String> {
        let mut uses_stream_stdin = false;
        let mut cmd = match model.provider {
            ProviderKind::Agy => {
                uses_stream_stdin = true;
                let mut c = tokio::process::Command::new("agy");
                c.args([
                    "--print",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--model",
                    &model.model_id,
                ]);
                if let Some(cid) = conversation_id {
                    c.args(["--conversation", cid]);
                }
                c
            }
            ProviderKind::ClaudeCode => {
                let mut c = tokio::process::Command::new("claude");
                c.args(["-p", prompt, "--output-format", "stream-json", "--verbose"]);
                if let Some(cid) = conversation_id {
                    c.args(["--resume", cid]);
                }
                c
            }
            ProviderKind::Codex => {
                let mut c = tokio::process::Command::new("codex");
                c.args(["exec", "--json", prompt]);
                c
            }
            _ => return Err("not a CLI provider".into()),
        };

        cmd.current_dir(cwd)
            .stdin(if uses_stream_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let mut stdin_opt = child.stdin.take();
        if let Some(stdin) = stdin_opt.as_mut() {
            let line = json!({
                "type": "user",
                "message": { "role": "user", "content": prompt }
            })
            .to_string();
            let _ = stdin.write_all(format!("{line}\n").as_bytes()).await;
            let _ = stdin.flush().await;
        }

        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let mut reader = BufReader::new(stdout).lines();
        let mut collected = String::new();

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        let _ = child.start_kill();
                        return Err("Turn cancelled by user".into());
                    }
                }
                Some(steer_msg) = steer_rx.recv() => {
                    if let Some(stdin) = stdin_opt.as_mut() {
                        let line = json!({
                            "type": "user",
                            "message": { "role": "user", "content": steer_msg }
                        }).to_string();
                        let _ = stdin.write_all(format!("{line}\n").as_bytes()).await;
                        let _ = stdin.flush().await;
                    }
                }
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            for ev in parse_stream_json_line(model.provider, &line) {
                                if let AgentEvent::TextDelta(ref t) = ev {
                                    collected.push_str(t);
                                }
                                let _ = tx.send(ev);
                            }
                        }
                        Ok(None) => break,
                        Err(e) => return Err(e.to_string()),
                    }
                }
            }
        }

        let status = child.wait().await.map_err(|e| e.to_string())?;
        if status.success() || !collected.trim().is_empty() {
            Ok(collected)
        } else {
            Err(format!("CLI exited with {status}"))
        }
    }
}

/// Builds T3-Code-style inline ModelSwitch items and Context Handoff packets.
pub struct ModelSwitcher;

impl ModelSwitcher {
    pub fn switch_thread_model(
        thread: &mut Thread,
        next_model: ModelRef,
        note: Option<String>,
    ) -> ChatItemKind {
        let from_model = thread.active_model.display_name.clone();
        let from_provider = thread.active_model.provider;
        let carried = thread.context.percentage();
        thread.context.context_limit = next_model.context_limit;
        thread.active_model = next_model.clone();
        thread.updated_at = Utc::now();

        ChatItemKind::ModelSwitch {
            from_model,
            from_provider,
            to_model: next_model.display_name,
            to_provider: next_model.provider,
            context_carried_pct: carried,
            note,
        }
    }
}

pub struct ContextHandoffBuilder;

impl ContextHandoffBuilder {
    pub fn build(thread: &Thread, items: &[ChatItem], target_model: ModelRef) -> HandoffPacket {
        let mut touched = Vec::new();
        let mut decisions = Vec::new();

        for item in items.iter().rev().take(8).rev() {
            match &item.kind {
                ChatItemKind::UserMessage { text } => {
                    decisions.push(format!("User goal: {}", truncate_chars(text, 84)));
                }
                ChatItemKind::AssistantMessage { text, .. } => {
                    decisions.push(format!("Outcome: {}", truncate_chars(text, 84)));
                }
                ChatItemKind::DesignAnnotation {
                    selector,
                    attribute_name,
                    note,
                    ..
                } => {
                    touched.push(format!("{selector} [{attribute_name}]"));
                    decisions.push(format!("Design note: {}", truncate_chars(note, 72)));
                }
                ChatItemKind::TerminalProgress { progress } => {
                    decisions.push(format!(
                        "Build `{}` -> {:?}",
                        progress.command, progress.state
                    ));
                }
                ChatItemKind::ToolCall {
                    tool_name, summary, ..
                } => {
                    decisions.push(format!("Tool `{tool_name}`: {}", truncate_chars(summary, 60)));
                }
                _ => {}
            }
        }

        if decisions.is_empty() {
            decisions.push("Fresh handoff initialized from active thread state.".into());
        }

        HandoffPacket {
            source_thread_id: thread.id.clone(),
            source_thread_title: thread.title.clone(),
            target_model,
            goal: thread.title.clone(),
            key_decisions: decisions,
            touched_files: touched,
            open_next_steps: vec![
                "Review carried decisions and continue execution in target model".into(),
            ],
            worktree_branch: thread.worktree_branch.clone(),
            created_at: Utc::now(),
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowUpDispatch {
    ImmediateSteer(QueuedMessage),
    Enqueued(QueuedMessage),
}

/// Manages `Steer` (immediate redirect) vs `Queue` (FIFO after turn finishes) follow-up behavior.
#[derive(Debug, Default)]
pub struct FollowUpQueueController {
    queue: VecDeque<QueuedMessage>,
}

impl FollowUpQueueController {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn submit(
        &mut self,
        thread_id: impl Into<String>,
        prompt: impl Into<String>,
        mode: FollowUpMode,
        turn_is_running: bool,
    ) -> FollowUpDispatch {
        let msg = QueuedMessage {
            id: Uuid::new_v4().to_string(),
            thread_id: thread_id.into(),
            prompt: prompt.into(),
            mode,
            created_at: Utc::now(),
            dispatched: false,
        };

        if !turn_is_running || matches!(mode, FollowUpMode::Steer) {
            let mut dispatched = msg.clone();
            dispatched.dispatched = true;
            FollowUpDispatch::ImmediateSteer(dispatched)
        } else {
            self.queue.push_back(msg.clone());
            FollowUpDispatch::Enqueued(msg)
        }
    }

    pub fn pop_next_for_thread(&mut self, thread_id: &str) -> Option<QueuedMessage> {
        let pos = self.queue.iter().position(|m| m.thread_id == thread_id)?;
        let mut msg = self.queue.remove(pos)?;
        msg.dispatched = true;
        Some(msg)
    }

    pub fn pending_for_thread(&self, thread_id: &str) -> Vec<&QueuedMessage> {
        self.queue
            .iter()
            .filter(|m| m.thread_id == thread_id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_switch_creates_inline_divider_and_updates_thread() {
        let catalog = ModelRef::default_catalog();
        let mut thread = Thread::new("p1", "Build glass UI", catalog[1].clone(), "local");
        let item = ModelSwitcher::switch_thread_model(
            &mut thread,
            catalog[0].clone(),
            Some("Need 1M context".into()),
        );
        assert_eq!(thread.active_model.display_name, "Gemini 4 Neon");
        match item {
            ChatItemKind::ModelSwitch {
                from_model,
                to_model,
                ..
            } => {
                assert_eq!(from_model, "Claude Sonnet 4.5");
                assert_eq!(to_model, "Gemini 4 Neon");
            }
            _ => panic!("expected ModelSwitch"),
        }
    }

    #[test]
    fn follow_up_steer_vs_queue_behavior() {
        let mut ctrl = FollowUpQueueController::new();
        let d1 = ctrl.submit("t1", "Use rounded-square buttons", FollowUpMode::Queue, true);
        assert!(matches!(d1, FollowUpDispatch::Enqueued(_)));
        assert_eq!(ctrl.pending_for_thread("t1").len(), 1);

        let d2 = ctrl.submit("t1", "Stop and run cargo check first", FollowUpMode::Steer, true);
        assert!(matches!(d2, FollowUpDispatch::ImmediateSteer(_)));
        assert_eq!(ctrl.pending_for_thread("t1").len(), 1);

        let next = ctrl.pop_next_for_thread("t1").unwrap();
        assert_eq!(next.prompt, "Use rounded-square buttons");
        assert!(next.dispatched);
    }

    #[tokio::test]
    async fn turn_handle_supports_mid_turn_steer() {
        let model = ModelRef::default_catalog().remove(0);
        let mut handle = AgentRunner::start_turn(
            model,
            "Build frosted glass sidebar".into(),
            Path::new("."),
            None,
            false,
        );
        handle.steer("Make buttons 8px radius");
        let mut full = String::new();
        while let Some(ev) = handle.rx.recv().await {
            if let AgentEvent::Completed { full_text, .. } = ev {
                full = full_text;
                break;
            }
        }
        assert!(full.contains("Steered mid-turn"));
        assert!(full.contains("Make buttons 8px radius"));
    }
}
