pub mod acp;
pub mod api;
pub mod handoff;
pub mod keychain;
pub mod manifest;
pub mod ndjson;

pub use acp::*;
pub use api::*;
pub use handoff::*;
pub use keychain::*;
pub use manifest::*;
pub use ndjson::*;

use athena_core::{
    ApprovalDecision, FollowUpMode, ModelRef, PermissionMode, ProviderCapabilities, ProviderKind,
    QueuedMessage,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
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
    PermissionModeApplied(PermissionMode),
    ThinkingDelta(String),
    TextDelta(String),
    ToolCall {
        name: String,
        summary: String,
    },
    ToolNotice(String),
    ApprovalRequested {
        request_id: String,
        tool_name: String,
        summary: String,
        options: Vec<String>,
    },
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

/// Live handle to a running agent turn with mid-turn `steer`, `cancel`, and `respond_approval`.
pub struct AgentTurnHandle {
    pub rx: mpsc::UnboundedReceiver<AgentEvent>,
    steer_tx: mpsc::UnboundedSender<String>,
    cancel_tx: watch::Sender<bool>,
    approval_tx: mpsc::UnboundedSender<(String, ApprovalDecision)>,
}

impl AgentTurnHandle {
    /// Redirects the running agent turn immediately (via ACP, Codex app-server, or stdin NDJSON).
    pub fn steer(&self, message: impl Into<String>) {
        let _ = self.steer_tx.send(message.into());
    }

    /// Aborts the running agent subprocess or SSE stream cleanly.
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    /// Forwards a user approval decision back to a pending provider tool/command permission prompt.
    pub fn respond_approval(&self, request_id: impl Into<String>, decision: ApprovalDecision) {
        let _ = self.approval_tx.send((request_id.into(), decision));
    }
}

/// Full configuration for starting an agent turn across CLI harnesses or direct HTTP SSE APIs.
#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub model: ModelRef,
    pub prompt: String,
    pub cwd: PathBuf,
    pub conversation_id: Option<String>,
    pub permission_mode: PermissionMode,
    pub history_prefix: Option<String>,
    pub conversation_messages: Vec<(String, String)>,
    pub use_live_cli: bool,
    pub mcp_server_url: Option<String>,
}

/// Dispatches prompts to local CLI harnesses (`agy`, `claude`, `codex`), direct HTTP SSE APIs,
/// or a fast deterministic fallback stream.
pub struct AgentRunner;

impl AgentRunner {
    /// Returns the honest capability matrix advertised for `provider`.
    pub fn capabilities(provider: ProviderKind) -> ProviderCapabilities {
        ProviderCapabilities::for_provider(provider)
    }

    /// Backwards-compatible entry point delegating to `start_turn_with_request`.
    pub fn start_turn(
        model: ModelRef,
        prompt: String,
        cwd: &Path,
        conversation_id: Option<String>,
        use_live_cli: bool,
    ) -> AgentTurnHandle {
        Self::start_turn_with_request(TurnRequest {
            model,
            prompt,
            cwd: cwd.to_path_buf(),
            conversation_id,
            permission_mode: PermissionMode::FullAccess,
            history_prefix: None,
            conversation_messages: Vec::new(),
            use_live_cli,
            mcp_server_url: None,
        })
    }

    /// Starts an agent turn with full permission mode, cross-provider handoff prefix,
    /// multi-turn direct API history, and interactive approval forwarding.
    pub fn start_turn_with_request(req: TurnRequest) -> AgentTurnHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let (steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let (approval_tx, mut approval_rx) =
            mpsc::unbounded_channel::<(String, ApprovalDecision)>();
        let cancel_rx_clone = cancel_rx.clone();

        tokio::spawn(async move {
            let caps = Self::capabilities(req.model.provider);
            let effective_mode = caps.effective_permission_mode(req.permission_mode);
            let dispatched_prompt =
                compose_dispatched_prompt(req.history_prefix.as_deref(), &req.prompt);

            let _ = tx.send(AgentEvent::Started {
                provider: req.model.provider,
                model: req.model.display_name.clone(),
            });
            let _ = tx.send(AgentEvent::PermissionModeApplied(effective_mode));

            if req.use_live_cli {
                match req.model.provider {
                    ProviderKind::AnthropicApi
                    | ProviderKind::OpenAiApi
                    | ProviderKind::GeminiApi
                    | ProviderKind::Ollama => {
                        let key = SecretStore::get_api_key(req.model.provider);
                        let messages = build_direct_api_messages(&req, &dispatched_prompt);
                        match DirectApiRunner::stream_conversation(
                            &req.model,
                            &messages,
                            key,
                            &tx,
                            cancel_rx_clone,
                        )
                        .await
                        {
                            Ok(full_text) => {
                                let tokens_est = (full_text.len() / 4).max(32) as u32;
                                let _ = tx.send(AgentEvent::Usage {
                                    input_tokens: (dispatched_prompt.len() / 4).max(16) as u32,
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
                    _ if Self::cli_available(req.model.provider) => {
                        match Self::run_cli_ndjson(
                            &req.model,
                            &dispatched_prompt,
                            &req.cwd,
                            req.conversation_id.as_deref(),
                            effective_mode,
                            req.mcp_server_url.as_deref(),
                            &tx,
                            &mut steer_rx,
                            &mut cancel_rx,
                            &mut approval_rx,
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
                req.model.provider.short_tag(),
                req.model.display_name,
                req.cwd.display(),
                dispatched_prompt.trim()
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
                input_tokens: (dispatched_prompt.len() / 4).max(16) as u32,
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
            approval_tx,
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

    fn agy_supports_acp() -> bool {
        Command::new("agy")
            .arg("--help")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                text.contains("--acp")
            })
            .unwrap_or(false)
    }

    fn codex_supports_app_server() -> bool {
        Command::new("codex")
            .args(["app-server", "--help"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_cli_ndjson(
        model: &ModelRef,
        prompt: &str,
        cwd: &Path,
        conversation_id: Option<&str>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<&str>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
        approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    ) -> Result<String, String> {
        // 1. Prefer native ACP JSON-RPC 2.0 when `agy --acp` is supported.
        if model.provider == ProviderKind::Agy && Self::agy_supports_acp() {
            let opts = AcpTurnOptions::for_agy(
                cwd.to_path_buf(),
                Some(model.model_id.clone()),
                conversation_id.map(str::to_string),
                permission_mode,
                mcp_server_url.map(str::to_string),
            );
            match run_acp_turn(opts, prompt, tx, steer_rx, cancel_rx, approval_rx).await {
                Ok(text) if !text.trim().is_empty() => return Ok(text),
                Err(e) if *cancel_rx.borrow() => return Err(e),
                Err(e) => {
                    let _ = tx.send(AgentEvent::ToolNotice(format!(
                        "ACP fallback to stream-json: {e}"
                    )));
                }
                Ok(_) => {}
            }
        }

        // 2. Prefer `codex app-server` JSON-RPC when available, falling back to `codex exec --json`.
        if model.provider == ProviderKind::Codex && Self::codex_supports_app_server() {
            match Self::run_codex_app_server(
                model,
                prompt,
                cwd,
                conversation_id,
                permission_mode,
                tx,
                steer_rx,
                cancel_rx,
                approval_rx,
            )
            .await
            {
                Ok(text) if !text.trim().is_empty() => return Ok(text),
                Err(e) if *cancel_rx.borrow() => return Err(e),
                Err(e) => {
                    let _ = tx.send(AgentEvent::ToolNotice(format!(
                        "Codex app-server fallback to `codex exec --json`: {e}"
                    )));
                }
                Ok(_) => {}
            }
        }

        // 3. Bidirectional stream-json (Agy / Claude Code) or `codex exec --json`.
        let mut uses_stream_stdin = false;
        let mut cmd = match model.provider {
            ProviderKind::Agy => {
                uses_stream_stdin = true;
                let mut c = tokio::process::Command::new("agy");
                c.args(build_agy_stream_args(&model.model_id, conversation_id));
                c
            }
            ProviderKind::ClaudeCode => {
                uses_stream_stdin = true;
                let mut c = tokio::process::Command::new("claude");
                c.args(build_claude_args(
                    &model.model_id,
                    conversation_id,
                    permission_mode,
                ));
                c
            }
            ProviderKind::Codex => {
                let mut c = tokio::process::Command::new("codex");
                c.args(build_codex_exec_args(prompt, permission_mode));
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
                Some((req_id, decision)) = approval_rx.recv() => {
                    if let Some(stdin) = stdin_opt.as_mut() {
                        let behavior = match &decision {
                            ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession => "allow",
                            ApprovalDecision::Deny | ApprovalDecision::DenyWithFeedback(_) => "deny",
                            ApprovalDecision::Pending => "deny",
                        };
                        let mut resp = json!({
                            "type": "control_response",
                            "response": {
                                "subtype": "success",
                                "request_id": req_id,
                                "response": {
                                    "behavior": behavior
                                }
                            }
                        });
                        if let ApprovalDecision::DenyWithFeedback(msg) = &decision
                            && let Some(inner) = resp["response"]["response"].as_object_mut()
                        {
                            inner.insert("message".to_string(), Value::String(msg.clone()));
                        }
                        let _ = stdin.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = stdin.flush().await;
                    }
                }
                line_res = reader.next_line() => {
                    match line_res {
                        Ok(Some(line)) => {
                            let is_result_line = serde_json::from_str::<Value>(&line)
                                .ok()
                                .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "result"))
                                .unwrap_or(false);
                            for ev in parse_stream_json_line(model.provider, &line) {
                                if let AgentEvent::TextDelta(ref t) = ev {
                                    collected.push_str(t);
                                }
                                let _ = tx.send(ev);
                            }
                            if is_result_line {
                                // Close piped stdin once the turn emits its final result so the CLI exits cleanly.
                                stdin_opt = None;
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

    #[allow(clippy::too_many_arguments)]
    async fn run_codex_app_server(
        model: &ModelRef,
        prompt: &str,
        cwd: &Path,
        conversation_id: Option<&str>,
        permission_mode: PermissionMode,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
        approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    ) -> Result<String, String> {
        let mut cmd = tokio::process::Command::new("codex");
        cmd.arg("app-server")
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn `codex app-server`: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("codex app-server missing stdin")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("codex app-server missing stdout")?;
        let mut reader = BufReader::new(stdout).lines();

        let approval_policy = match permission_mode {
            PermissionMode::Supervised => "on-request",
            PermissionMode::AutoAcceptEdits | PermissionMode::Auto => "on-failure",
            PermissionMode::FullAccess => "never",
        };

        // 1. initialize
        write_jsonrpc_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": { "name": "athena-ade", "version": env!("CARGO_PKG_VERSION") }
                }
            }),
        )
        .await?;

        // 2. thread/start or thread/resume
        let thread_req = if let Some(tid) = conversation_id {
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "thread/resume",
                "params": { "threadId": tid }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "thread/start",
                "params": {
                    "cwd": cwd.display().to_string(),
                    "model": model.model_id,
                    "approvalPolicy": approval_policy
                }
            })
        };
        write_jsonrpc_line(&mut stdin, &thread_req).await?;

        let mut thread_id = conversation_id.map(str::to_string);
        let mut turn_started = false;
        let mut collected = String::new();
        let mut pending_rpc_ids: std::collections::HashMap<String, Value> =
            std::collections::HashMap::new();

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        if let Some(ref tid) = thread_id {
                            let _ = write_jsonrpc_line(
                                &mut stdin,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "method": "turn/interrupt",
                                    "params": { "threadId": tid }
                                }),
                            ).await;
                        }
                        let _ = child.start_kill();
                        return Err("Turn cancelled by user".into());
                    }
                }
                Some(steer_msg) = steer_rx.recv() => {
                    if let Some(ref tid) = thread_id {
                        let _ = write_jsonrpc_line(
                            &mut stdin,
                            &json!({
                                "jsonrpc": "2.0",
                                "method": "turn/steer",
                                "params": {
                                    "threadId": tid,
                                    "input": [{ "type": "text", "text": steer_msg }]
                                }
                            }),
                        ).await;
                    }
                }
                Some((req_id, decision)) = approval_rx.recv() => {
                    if let Some(rpc_id) = pending_rpc_ids.remove(&req_id) {
                        let decision_str = match decision {
                            ApprovalDecision::AllowOnce => "accept",
                            ApprovalDecision::AllowSession => "acceptForSession",
                            ApprovalDecision::Deny | ApprovalDecision::DenyWithFeedback(_) => "decline",
                            ApprovalDecision::Pending => "cancel",
                        };
                        let _ = write_jsonrpc_line(
                            &mut stdin,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": rpc_id,
                                "result": { "decision": decision_str }
                            }),
                        ).await;
                    }
                }
                line_res = reader.next_line() => {
                    let Some(line) = line_res.map_err(|e| e.to_string())? else {
                        break;
                    };
                    let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                        continue;
                    };

                    if msg.get("id").and_then(|v| v.as_u64()) == Some(2) && !turn_started {
                        if let Some(err) = msg.get("error") {
                            let _ = child.start_kill();
                            return Err(err.to_string());
                        }
                        let tid = msg
                            .get("result")
                            .and_then(|r| r.get("thread").and_then(|t| t.get("id")).or_else(|| r.get("threadId")))
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| thread_id.clone());
                        if let Some(tid_val) = tid {
                            thread_id = Some(tid_val.clone());
                            let _ = tx.send(AgentEvent::ConversationId(tid_val.clone()));
                            write_jsonrpc_line(
                                &mut stdin,
                                &json!({
                                    "jsonrpc": "2.0",
                                    "id": 3,
                                    "method": "turn/start",
                                    "params": {
                                        "threadId": tid_val,
                                        "input": [{ "type": "text", "text": prompt }],
                                        "approvalPolicy": approval_policy
                                    }
                                }),
                            ).await?;
                            turn_started = true;
                        }
                        continue;
                    }

                    if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        match method {
                            "item/agentMessage/delta" => {
                                if let Some(delta) = params.get("delta").and_then(|v| v.as_str()) {
                                    collected.push_str(delta);
                                    let _ = tx.send(AgentEvent::TextDelta(delta.to_string()));
                                }
                            }
                            "item/commandExecution/requestApproval"
                            | "item/fileChange/requestApproval" => {
                                if let Some(rpc_id) = msg.get("id").cloned() {
                                    let req_id = format!("codex-approval-{rpc_id}");
                                    let summary = params
                                        .get("command")
                                        .or_else(|| params.get("reason"))
                                        .and_then(|v| v.as_str())
                                        .unwrap_or(method)
                                        .to_string();
                                    pending_rpc_ids.insert(req_id.clone(), rpc_id);
                                    let _ = tx.send(AgentEvent::ApprovalRequested {
                                        request_id: req_id,
                                        tool_name: method.to_string(),
                                        summary,
                                        options: vec![
                                            "Allow once".into(),
                                            "Allow for session".into(),
                                            "Deny".into(),
                                        ],
                                    });
                                }
                            }
                            "turn/completed" => {
                                if let Some(usage) = params.get("usage") {
                                    let input = usage.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                                    let output = usage.get("outputTokens").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                                    let _ = tx.send(AgentEvent::Usage {
                                        input_tokens: input,
                                        output_tokens: output,
                                        cost_usd: (input as f64 * 0.000002) + (output as f64 * 0.000010),
                                    });
                                }
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        drop(stdin);
        let _ = child.wait().await;
        Ok(collected)
    }
}

async fn write_jsonrpc_line(stdin: &mut tokio::process::ChildStdin, val: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(val).map_err(|e| e.to_string())?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())
}

fn compose_dispatched_prompt(history_prefix: Option<&str>, prompt: &str) -> String {
    match history_prefix {
        Some(prefix) if !prefix.trim().is_empty() => format!("{prefix}\n\n{prompt}"),
        _ => prompt.to_string(),
    }
}

fn build_direct_api_messages(req: &TurnRequest, dispatched_prompt: &str) -> Vec<(String, String)> {
    if req.conversation_messages.is_empty() {
        return vec![("user".to_string(), dispatched_prompt.to_string())];
    }

    let mut msgs = Vec::with_capacity(req.conversation_messages.len() + 2);
    if let Some(ref prefix) = req.history_prefix
        && !prefix.trim().is_empty()
    {
        msgs.push(("system".to_string(), prefix.clone()));
    }
    msgs.extend(req.conversation_messages.iter().cloned());

    let already_has_latest = msgs
        .last()
        .is_some_and(|(role, text)| role.eq_ignore_ascii_case("user") && text == &req.prompt);
    if !already_has_latest {
        msgs.push(("user".to_string(), req.prompt.clone()));
    }
    msgs
}

/// Builds `agy` stream-json CLI arguments.
pub fn build_agy_stream_args(model_id: &str, conversation_id: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--print".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--model".to_string(),
        model_id.to_string(),
    ];
    if let Some(cid) = conversation_id
        && !cid.trim().is_empty()
    {
        args.push("--conversation".to_string());
        args.push(cid.to_string());
    }
    args
}

/// Builds bidirectional `claude` stream-json CLI arguments with honest `PermissionMode` mapping.
pub fn build_claude_args(
    model_id: &str,
    conversation_id: Option<&str>,
    permission_mode: PermissionMode,
) -> Vec<String> {
    let mut args = vec![
        "--print".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
    ];
    if !model_id.trim().is_empty() {
        args.push("--model".to_string());
        args.push(model_id.to_string());
    }
    match permission_mode {
        PermissionMode::Supervised => {}
        PermissionMode::AutoAcceptEdits => {
            args.push("--permission-mode".to_string());
            args.push("acceptEdits".to_string());
        }
        PermissionMode::Auto => {
            args.push("--permission-mode".to_string());
            args.push("auto".to_string());
        }
        PermissionMode::FullAccess => {
            args.push("--permission-mode".to_string());
            args.push("bypassPermissions".to_string());
        }
    }
    if let Some(cid) = conversation_id
        && !cid.trim().is_empty()
    {
        args.push("--resume".to_string());
        args.push(cid.to_string());
    }
    args
}

/// Builds fallback `codex exec --json` CLI arguments matching `PermissionMode`.
pub fn build_codex_exec_args(prompt: &str, permission_mode: PermissionMode) -> Vec<String> {
    let mut args = vec!["exec".to_string(), "--json".to_string()];
    match permission_mode {
        PermissionMode::Supervised => {
            args.push("--ask-for-approval".to_string());
            args.push("on-request".to_string());
        }
        PermissionMode::AutoAcceptEdits | PermissionMode::Auto => {
            args.push("--full-auto".to_string());
        }
        PermissionMode::FullAccess => {
            args.push("--dangerously-bypass-approvals-and-sandbox".to_string());
        }
    }
    args.push(prompt.to_string());
    args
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
    use athena_core::{ChatItemKind, ProviderProtocol, Thread};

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

    #[test]
    fn capabilities_delegate_honestly() {
        let agy_caps = AgentRunner::capabilities(ProviderKind::Agy);
        assert_eq!(agy_caps.protocol, ProviderProtocol::AcpJsonRpc);
        assert!(agy_caps.supports_steer);
        assert!(agy_caps.supports_native_approvals);

        let claude_caps = AgentRunner::capabilities(ProviderKind::ClaudeCode);
        assert_eq!(claude_caps.protocol, ProviderProtocol::ClaudeStreamJson);
        assert!(claude_caps.supports_permission_mode(PermissionMode::AutoAcceptEdits));

        let api_caps = AgentRunner::capabilities(ProviderKind::GeminiApi);
        assert_eq!(api_caps.protocol, ProviderProtocol::DirectHttpSse);
        assert!(!api_caps.supports_steer);
    }

    #[test]
    fn claude_and_codex_cli_flags_map_permission_modes() {
        let supervised = build_claude_args(
            "claude-sonnet-4-5",
            Some("sess-1"),
            PermissionMode::Supervised,
        );
        assert!(supervised.contains(&"--input-format".to_string()));
        assert!(supervised.contains(&"--output-format".to_string()));
        assert!(!supervised.contains(&"--permission-mode".to_string()));
        assert!(supervised.contains(&"--resume".to_string()));
        assert!(supervised.contains(&"sess-1".to_string()));

        let accept_edits =
            build_claude_args("claude-sonnet-4-5", None, PermissionMode::AutoAcceptEdits);
        assert!(accept_edits.windows(2).any(|w| w == ["--permission-mode", "acceptEdits"]));

        let auto = build_claude_args("claude-sonnet-4-5", None, PermissionMode::Auto);
        assert!(auto.windows(2).any(|w| w == ["--permission-mode", "auto"]));

        let full = build_claude_args("claude-sonnet-4-5", None, PermissionMode::FullAccess);
        assert!(full
            .windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"]));

        let codex_auto = build_codex_exec_args("run tests", PermissionMode::Auto);
        assert!(codex_auto.contains(&"--full-auto".to_string()));
        let codex_sup = build_codex_exec_args("run tests", PermissionMode::Supervised);
        assert!(codex_sup
            .windows(2)
            .any(|w| w == ["--ask-for-approval", "on-request"]));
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

    #[tokio::test]
    async fn turn_request_prepends_history_prefix_and_emits_permission_mode() {
        let model = ModelRef::default_catalog()
            .into_iter()
            .find(|m| m.provider == ProviderKind::ClaudeCode)
            .unwrap();
        let mut handle = AgentRunner::start_turn_with_request(TurnRequest {
            model,
            prompt: "Finish the refactor".into(),
            cwd: PathBuf::from("."),
            conversation_id: None,
            permission_mode: PermissionMode::AutoAcceptEdits,
            history_prefix: Some("--- HANDOFF CONTEXT ---".into()),
            conversation_messages: Vec::new(),
            use_live_cli: false,
            mcp_server_url: None,
        });
        handle.respond_approval("req-noop", ApprovalDecision::AllowOnce);

        let mut applied_mode = None;
        let mut full = String::new();
        while let Some(ev) = handle.rx.recv().await {
            match ev {
                AgentEvent::PermissionModeApplied(mode) => applied_mode = Some(mode),
                AgentEvent::Completed { full_text, .. } => {
                    full = full_text;
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(applied_mode, Some(PermissionMode::AutoAcceptEdits));
        assert!(full.contains("--- HANDOFF CONTEXT ---"));
        assert!(full.contains("Finish the refactor"));
    }
}
