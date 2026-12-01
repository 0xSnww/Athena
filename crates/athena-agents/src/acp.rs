use crate::instructions::{OrchestrationInstructionContext, wrap_acp_prompt_with_instructions};
use crate::ndjson::classify_usage_limit;
use crate::{AgentEvent, ProviderInstanceConfig};
use athena_core::{ApprovalDecision, PermissionMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::sync::{mpsc, watch};

/// Configuration for running an agent turn over the Agent Client Protocol (ACP) JSON-RPC 2.0 stdio transport.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpTurnOptions {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub model_id: Option<String>,
    pub session_id: Option<String>,
    pub permission_mode: PermissionMode,
    pub mcp_server_url: Option<String>,
    #[serde(default)]
    pub mcp_bearer_token: Option<String>,
    #[serde(default)]
    pub instruction_context: Option<OrchestrationInstructionContext>,
    #[serde(default)]
    pub provider_instance: Option<ProviderInstanceConfig>,
}

impl AcpTurnOptions {
    pub fn for_agy(
        cwd: PathBuf,
        model_id: Option<String>,
        session_id: Option<String>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<String>,
    ) -> Self {
        Self {
            program: "agy".to_string(),
            args: vec!["--acp".to_string()],
            cwd,
            model_id,
            session_id,
            permission_mode,
            mcp_server_url,
            mcp_bearer_token: None,
            instruction_context: None,
            provider_instance: None,
        }
    }
}

#[derive(Debug, Clone)]
struct AcpPermissionOption {
    option_id: String,
    name: String,
    kind: String,
}

#[derive(Debug, Clone)]
struct PendingPermission {
    rpc_id: Value,
    options: Vec<AcpPermissionOption>,
}

/// Async bidirectional stdio JSON-RPC 2.0 client speaking standard ACP framing.
pub struct AcpClient<R, W> {
    reader: Lines<BufReader<R>>,
    writer: W,
    next_id: u64,
}

impl<R, W> AcpClient<R, W>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    pub fn new(reader: R, writer: W) -> Self {
        Self {
            reader: BufReader::new(reader).lines(),
            writer,
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn write_json_line(&mut self, value: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(value).map_err(|e| format!("ACP serialize error: {e}"))?;
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("ACP write error: {e}"))?;
        self.writer
            .flush()
            .await
            .map_err(|e| format!("ACP flush error: {e}"))?;
        Ok(())
    }

    /// Sends a JSON-RPC 2.0 request and returns its allocated numeric request ID.
    pub async fn send_request(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.alloc_id();
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_json_line(&payload).await?;
        Ok(id)
    }

    /// Sends a JSON-RPC 2.0 notification (no `id` field).
    pub async fn send_notification(&mut self, method: &str, params: Value) -> Result<(), String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_json_line(&payload).await
    }

    /// Sends a JSON-RPC 2.0 success response to an agent-initiated request (such as `session/request_permission`).
    pub async fn send_response(&mut self, id: Value, result: Value) -> Result<(), String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        });
        self.write_json_line(&payload).await
    }

    /// Sends a JSON-RPC 2.0 error response to an unsupported agent-initiated request.
    pub async fn send_error_response(
        &mut self,
        id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), String> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message,
            }
        });
        self.write_json_line(&payload).await
    }

    /// Reads the next non-empty JSON-RPC 2.0 line from the peer.
    pub async fn read_message(&mut self) -> Result<Option<Value>, String> {
        loop {
            match self
                .reader
                .next_line()
                .await
                .map_err(|e| format!("ACP read error: {e}"))?
            {
                Some(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let val = serde_json::from_str::<Value>(trimmed)
                        .map_err(|e| format!("Invalid ACP JSON-RPC frame: {e}"))?;
                    return Ok(Some(val));
                }
                None => return Ok(None),
            }
        }
    }

    async fn wait_for_response(&mut self, expected_id: u64) -> Result<Value, String> {
        while let Some(msg) = self.read_message().await? {
            if msg.get("id").and_then(|v| v.as_u64()) == Some(expected_id) {
                if let Some(err) = msg.get("error") {
                    let message = err
                        .get("message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("ACP JSON-RPC error");
                    return Err(message.to_string());
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
        }
        Err(format!("ACP stream closed while awaiting response {expected_id}"))
    }

    async fn wait_for_response_cancellable(
        &mut self,
        expected_id: u64,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Value, String> {
        if *cancel_rx.borrow() {
            return Err("Turn cancelled by user".into());
        }
        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        return Err("Turn cancelled by user".into());
                    }
                }
                msg_res = self.read_message() => {
                    let Some(msg) = msg_res? else {
                        return Err(format!("ACP stream closed while awaiting response {expected_id}"));
                    };
                    if msg.get("id").and_then(|v| v.as_u64()) == Some(expected_id) {
                        if let Some(err) = msg.get("error") {
                            let message = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("ACP JSON-RPC error");
                            return Err(message.to_string());
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
        }
    }

    /// Performs the ACP `initialize` handshake.
    pub async fn initialize(&mut self) -> Result<Value, String> {
        let id = self.send_initialize_request().await?;
        self.wait_for_response(id).await
    }

    /// Performs a cancellable ACP `initialize` handshake (for early-stop gating before turn start).
    pub async fn initialize_cancellable(
        &mut self,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Value, String> {
        if *cancel_rx.borrow() {
            return Err("Turn cancelled by user".into());
        }
        let id = self.send_initialize_request().await?;
        self.wait_for_response_cancellable(id, cancel_rx).await
    }

    async fn send_initialize_request(&mut self) -> Result<u64, String> {
        self.send_request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {
                        "readTextFile": true,
                        "writeTextFile": true
                    },
                    "terminal": true
                },
                "clientInfo": {
                    "name": "athena-ade",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        )
        .await
    }

    /// Creates a new ACP session (`session/new`) in `cwd`.
    pub async fn session_new(
        &mut self,
        cwd: &Path,
        model_id: Option<&str>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<&str>,
    ) -> Result<String, String> {
        let id = self
            .send_session_new_request(cwd, model_id, permission_mode, mcp_server_url, None)
            .await?;
        let result = self.wait_for_response(id).await?;
        extract_session_id(&result)
    }

    /// Creates a new ACP session (`session/new`) with optional MCP bearer token and early-cancel support.
    pub async fn session_new_configured(
        &mut self,
        cwd: &Path,
        model_id: Option<&str>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<&str>,
        mcp_bearer_token: Option<&str>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<String, String> {
        if *cancel_rx.borrow() {
            return Err("Turn cancelled by user".into());
        }
        let id = self
            .send_session_new_request(
                cwd,
                model_id,
                permission_mode,
                mcp_server_url,
                mcp_bearer_token,
            )
            .await?;
        let result = self.wait_for_response_cancellable(id, cancel_rx).await?;
        extract_session_id(&result)
    }

    async fn send_session_new_request(
        &mut self,
        cwd: &Path,
        model_id: Option<&str>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<&str>,
        mcp_bearer_token: Option<&str>,
    ) -> Result<u64, String> {
        let mcp_servers = match mcp_server_url {
            Some(url) if !url.trim().is_empty() => {
                let mut entry = json!({
                    "name": "athena",
                    "type": "http",
                    "url": url,
                });
                if let Some(token) = mcp_bearer_token
                    && !token.trim().is_empty()
                    && let Some(obj) = entry.as_object_mut()
                {
                    obj.insert(
                        "headers".to_string(),
                        json!([{
                            "name": "Authorization",
                            "value": format!("Bearer {}", token.trim())
                        }]),
                    );
                }
                json!([entry])
            }
            _ => json!([]),
        };

        let mut params = json!({
            "cwd": cwd.display().to_string(),
            "mcpServers": mcp_servers,
            "permissionMode": acp_permission_mode_str(permission_mode),
        });
        if let Some(model) = model_id
            && !model.trim().is_empty()
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("model".to_string(), Value::String(model.to_string()));
        }

        self.send_request("session/new", params).await
    }

    /// Sends a `session/cancel` notification for an active session.
    pub async fn session_cancel(&mut self, session_id: &str) -> Result<(), String> {
        self.send_notification(
            "session/cancel",
            json!({
                "sessionId": session_id
            }),
        )
        .await
    }

    /// Executes a `session/prompt` turn, streaming updates into `tx` and handling bidirectional
    /// `session/request_permission` approvals, mid-turn `steer`, and `cancel`.
    #[allow(clippy::too_many_arguments)]
    pub async fn prompt_turn(
        &mut self,
        session_id: &str,
        prompt: &str,
        permission_mode: PermissionMode,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
        approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    ) -> Result<String, String> {
        if *cancel_rx.borrow() {
            return Err("Turn cancelled by user".into());
        }

        let prompt_req_id = self
            .send_request(
                "session/prompt",
                json!({
                    "sessionId": session_id,
                    "prompt": [{ "type": "text", "text": prompt }]
                }),
            )
            .await?;
        let turn_started = true;

        let mut collected = String::new();
        let mut pending_permissions: HashMap<String, PendingPermission> = HashMap::new();
        let mut session_allow_all = false;

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        if turn_started {
                            let _ = self.session_cancel(session_id).await;
                        }
                        return Err("Turn cancelled by user".into());
                    }
                }
                Some(steer_msg) = steer_rx.recv() => {
                    let _ = self
                        .send_notification(
                            "session/prompt",
                            json!({
                                "sessionId": session_id,
                                "prompt": [{ "type": "text", "text": steer_msg }],
                                "steer": true
                            }),
                        )
                        .await;
                }
                Some((req_id, decision)) = approval_rx.recv() => {
                    if matches!(decision, ApprovalDecision::AllowSession) {
                        session_allow_all = true;
                    }
                    if let Some(pending) = pending_permissions.remove(&req_id) {
                        let result = build_permission_outcome(&pending.options, &decision);
                        self.send_response(pending.rpc_id, result).await?;
                    }
                }
                msg_res = self.read_message() => {
                    let Some(msg) = msg_res? else {
                        break;
                    };

                    // Response to our session/prompt request
                    if msg.get("id").and_then(|v| v.as_u64()) == Some(prompt_req_id)
                        && (msg.get("result").is_some() || msg.get("error").is_some())
                    {
                        if let Some(err) = msg.get("error") {
                            if let Some((reset_at, message)) = classify_usage_limit(&msg) {
                                let _ = tx.send(AgentEvent::UsageLimit {
                                    reset_at,
                                    message: message.clone(),
                                });
                                return Err(message);
                            }
                            let message = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("ACP prompt failed");
                            return Err(message.to_string());
                        }
                        if let Some(result) = msg.get("result") {
                            emit_usage_if_present(result, tx);
                        }
                        return Ok(collected);
                    }

                    // Agent-initiated notification or request
                    if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        match method {
                            "session/update" => {
                                for ev in parse_acp_update(&params) {
                                    if let AgentEvent::TextDelta(ref text) = ev {
                                        collected.push_str(text);
                                    }
                                    let _ = tx.send(ev);
                                }
                            }
                            "session/request_permission" => {
                                let Some(rpc_id) = msg.get("id").cloned() else {
                                    continue;
                                };
                                let (request_id, tool_name, tool_kind, summary, options) =
                                    parse_permission_request(&rpc_id, &params);

                                let should_auto_approve = session_allow_all
                                    || match permission_mode {
                                        PermissionMode::FullAccess => true,
                                        PermissionMode::AutoAcceptEdits => {
                                            is_edit_tool_kind(&tool_kind, &tool_name)
                                        }
                                        PermissionMode::Auto => {
                                            !is_destructive_tool_kind(&tool_kind, &tool_name)
                                        }
                                        PermissionMode::Supervised => false,
                                    };

                                if should_auto_approve {
                                    let outcome = build_permission_outcome(
                                        &options,
                                        &ApprovalDecision::AllowOnce,
                                    );
                                    self.send_response(rpc_id, outcome).await?;
                                    let _ = tx.send(AgentEvent::ToolNotice(format!(
                                        "Auto-approved `{tool_name}` ({})",
                                        permission_mode.label()
                                    )));
                                } else {
                                    let option_labels = options
                                        .iter()
                                        .map(|o| o.name.clone())
                                        .collect::<Vec<_>>();
                                    pending_permissions.insert(
                                        request_id.clone(),
                                        PendingPermission { rpc_id, options },
                                    );
                                    let _ = tx.send(AgentEvent::ApprovalRequested {
                                        request_id,
                                        tool_name,
                                        summary,
                                        options: option_labels,
                                    });
                                }
                            }
                            _ => {
                                if let Some(rpc_id) = msg.get("id").cloned() {
                                    let _ = self
                                        .send_error_response(
                                            rpc_id,
                                            -32601,
                                            &format!("Method not supported by client: {method}"),
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(collected)
    }
}

/// Runs a complete ACP exchange (`initialize` -> optional `session/new` -> `session/prompt`)
/// over any async bidirectional reader/writer pair.
#[allow(clippy::too_many_arguments)]
pub async fn run_acp_exchange<R, W>(
    reader: R,
    writer: W,
    cwd: &Path,
    model_id: Option<&str>,
    existing_session_id: Option<&str>,
    permission_mode: PermissionMode,
    mcp_server_url: Option<&str>,
    prompt: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut mpsc::UnboundedReceiver<String>,
    cancel_rx: &mut watch::Receiver<bool>,
    approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    run_acp_exchange_configured(
        reader,
        writer,
        cwd,
        model_id,
        existing_session_id,
        permission_mode,
        mcp_server_url,
        None,
        None,
        prompt,
        tx,
        steer_rx,
        cancel_rx,
        approval_rx,
    )
    .await
}

/// Runs a complete ACP exchange with optional MCP bearer auth, first-prompt orchestration
/// instruction wrapping, and early-stop cancellation gating before `session/prompt`.
#[allow(clippy::too_many_arguments)]
pub async fn run_acp_exchange_configured<R, W>(
    reader: R,
    writer: W,
    cwd: &Path,
    model_id: Option<&str>,
    existing_session_id: Option<&str>,
    permission_mode: PermissionMode,
    mcp_server_url: Option<&str>,
    mcp_bearer_token: Option<&str>,
    instruction_context: Option<&OrchestrationInstructionContext>,
    prompt: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut mpsc::UnboundedReceiver<String>,
    cancel_rx: &mut watch::Receiver<bool>,
    approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if *cancel_rx.borrow() {
        return Err("Turn cancelled by user".into());
    }

    let mut client = AcpClient::new(reader, writer);
    let _init = client.initialize_cancellable(cancel_rx).await?;
    let _ = tx.send(AgentEvent::PermissionModeApplied(permission_mode));

    let is_first_prompt = existing_session_id.is_none_or(|sid| sid.trim().is_empty());
    let session_id = match existing_session_id {
        Some(sid) if !sid.trim().is_empty() => sid.to_string(),
        _ => {
            let sid = client
                .session_new_configured(
                    cwd,
                    model_id,
                    permission_mode,
                    mcp_server_url,
                    mcp_bearer_token,
                    cancel_rx,
                )
                .await?;
            let _ = tx.send(AgentEvent::ConversationId(sid.clone()));
            sid
        }
    };

    let effective_prompt = match (is_first_prompt, instruction_context) {
        (true, Some(ctx)) => wrap_acp_prompt_with_instructions(prompt, ctx),
        _ => prompt.to_string(),
    };

    client
        .prompt_turn(
            &session_id,
            &effective_prompt,
            permission_mode,
            tx,
            steer_rx,
            cancel_rx,
            approval_rx,
        )
        .await
}

/// Spawns an ACP-compatible agent binary (`opts.program`) over stdio and runs one turn.
pub async fn run_acp_turn(
    opts: AcpTurnOptions,
    prompt: &str,
    tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut mpsc::UnboundedReceiver<String>,
    cancel_rx: &mut watch::Receiver<bool>,
    approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
) -> Result<String, String> {
    if *cancel_rx.borrow() {
        return Err("Turn cancelled by user".into());
    }

    let program = opts
        .provider_instance
        .as_ref()
        .map(|inst| inst.resolve_binary(&opts.program))
        .unwrap_or(opts.program.as_str());

    let mut cmd = tokio::process::Command::new(program);
    cmd.args(&opts.args)
        .current_dir(&opts.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(ref inst) = opts.provider_instance {
        inst.apply_to_tokio_command(&mut cmd);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn ACP agent `{program}`: {e}"))?;
    let stdin = child.stdin.take().ok_or("ACP child missing stdin")?;
    let stdout = child.stdout.take().ok_or("ACP child missing stdout")?;

    let result = run_acp_exchange_configured(
        stdout,
        stdin,
        &opts.cwd,
        opts.model_id.as_deref(),
        opts.session_id.as_deref(),
        opts.permission_mode,
        opts.mcp_server_url.as_deref(),
        opts.mcp_bearer_token.as_deref(),
        opts.instruction_context.as_ref(),
        prompt,
        tx,
        steer_rx,
        cancel_rx,
        approval_rx,
    )
    .await;

    if result.is_err() {
        let _ = child.start_kill();
    }
    let _ = child.wait().await;
    result
}

fn extract_session_id(result: &Value) -> Result<String, String> {
    result
        .get("sessionId")
        .or_else(|| result.get("session_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| "ACP session/new response missing sessionId".to_string())
}

/// Parses an ACP `session/update` params object into `AgentEvent`s.
pub fn parse_acp_update(params: &Value) -> Vec<AgentEvent> {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let mut events = Vec::new();
    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_chunk_text(update) {
                events.push(AgentEvent::TextDelta(text));
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_chunk_text(update) {
                events.push(AgentEvent::ThinkingDelta(text));
            }
        }
        "tool_call" => {
            let name = update
                .get("title")
                .or_else(|| update.get("toolName"))
                .or_else(|| update.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let summary = update
                .get("rawInput")
                .or_else(|| update.get("input"))
                .map(summarize_value)
                .or_else(|| {
                    update
                        .get("status")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_default();
            events.push(AgentEvent::ToolCall { name, summary });
        }
        "tool_call_update" => {
            let status = update
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("updated");
            let title = update
                .get("title")
                .or_else(|| update.get("toolCallId"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool");
            let detail = extract_chunk_text(update)
                .or_else(|| {
                    update
                        .get("rawOutput")
                        .map(summarize_value)
                })
                .unwrap_or_else(|| status.to_string());
            events.push(AgentEvent::ToolNotice(format!("{title} [{status}]: {detail}")));
        }
        _ => {
            if let Some((reset_at, message)) = classify_usage_limit(update) {
                events.push(AgentEvent::UsageLimit { reset_at, message });
            }
        }
    }

    events
}

fn extract_chunk_text(val: &Value) -> Option<String> {
    val.get("content")
        .and_then(|c| {
            c.get("text")
                .and_then(|t| t.as_str())
                .or_else(|| c.as_str())
                .or_else(|| {
                    c.as_array().and_then(|arr| {
                        arr.iter()
                            .find_map(|item| item.get("text").and_then(|t| t.as_str()))
                    })
                })
        })
        .or_else(|| val.get("text").and_then(|t| t.as_str()))
        .or_else(|| val.get("delta").and_then(|t| t.as_str()))
        .map(str::to_string)
}

fn parse_permission_request(
    rpc_id: &Value,
    params: &Value,
) -> (String, String, String, String, Vec<AcpPermissionOption>) {
    let tool_call = params.get("toolCall").unwrap_or(params);
    let request_id = tool_call
        .get("toolCallId")
        .or_else(|| params.get("requestId"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("acp-perm-{rpc_id}"));
    let tool_name = tool_call
        .get("title")
        .or_else(|| tool_call.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("tool")
        .to_string();
    let tool_kind = tool_call
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("other")
        .to_string();
    let summary = tool_call
        .get("rawInput")
        .map(summarize_value)
        .or_else(|| {
            tool_call
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| tool_name.clone());

    let mut options = params
        .get("options")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let option_id = item.get("optionId").and_then(|v| v.as_str())?.to_string();
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&option_id)
                        .to_string();
                    let kind = item
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&option_id)
                        .to_string();
                    Some(AcpPermissionOption {
                        option_id,
                        name,
                        kind,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    if options.is_empty() {
        options = vec![
            AcpPermissionOption {
                option_id: "allow_once".into(),
                name: "Allow once".into(),
                kind: "allow_once".into(),
            },
            AcpPermissionOption {
                option_id: "allow_always".into(),
                name: "Allow for session".into(),
                kind: "allow_always".into(),
            },
            AcpPermissionOption {
                option_id: "reject_once".into(),
                name: "Deny".into(),
                kind: "reject_once".into(),
            },
        ];
    }

    (request_id, tool_name, tool_kind, summary, options)
}

fn build_permission_outcome(options: &[AcpPermissionOption], decision: &ApprovalDecision) -> Value {
    match decision {
        ApprovalDecision::AllowOnce => {
            let opt_id = find_option(options, &["allow_once", "allow", "allow_always"])
                .unwrap_or("allow_once");
            json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": opt_id
                }
            })
        }
        ApprovalDecision::AllowSession => {
            let opt_id = find_option(options, &["allow_always", "allow_session", "allow_once"])
                .unwrap_or("allow_always");
            json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": opt_id
                }
            })
        }
        ApprovalDecision::Deny => {
            if let Some(opt_id) = find_option(options, &["reject_once", "deny", "reject_always"]) {
                json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": opt_id
                    }
                })
            } else {
                json!({
                    "outcome": {
                        "outcome": "cancelled"
                    }
                })
            }
        }
        ApprovalDecision::DenyWithFeedback(feedback) => {
            if let Some(opt_id) = find_option(options, &["reject_once", "deny", "reject_always"]) {
                json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": opt_id,
                        "feedback": feedback
                    }
                })
            } else {
                json!({
                    "outcome": {
                        "outcome": "cancelled",
                        "feedback": feedback
                    }
                })
            }
        }
        ApprovalDecision::Pending => json!({
            "outcome": {
                "outcome": "cancelled"
            }
        }),
    }
}

fn find_option<'a>(options: &'a [AcpPermissionOption], preferred_kinds: &[&str]) -> Option<&'a str> {
    for target in preferred_kinds {
        if let Some(opt) = options.iter().find(|o| {
            o.kind.eq_ignore_ascii_case(target) || o.option_id.eq_ignore_ascii_case(target)
        }) {
            return Some(opt.option_id.as_str());
        }
    }
    None
}

fn acp_permission_mode_str(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Supervised => "supervised",
        PermissionMode::AutoAcceptEdits => "acceptEdits",
        PermissionMode::Auto => "auto",
        PermissionMode::FullAccess => "bypassPermissions",
    }
}

fn is_edit_tool_kind(kind: &str, name: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    matches!(k.as_str(), "edit" | "write" | "read" | "search")
        || n.contains("edit")
        || n.contains("write_file")
}

fn is_destructive_tool_kind(kind: &str, name: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    k == "delete" || n.contains("rm ") || n.contains("drop") || n.contains("force")
}

fn emit_usage_if_present(result: &Value, tx: &mpsc::UnboundedSender<AgentEvent>) {
    if let Some(usage) = result.get("usage") {
        let input = usage
            .get("inputTokens")
            .or_else(|| usage.get("input_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let output = usage
            .get("outputTokens")
            .or_else(|| usage.get("output_tokens"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let cost = usage
            .get("costUsd")
            .or_else(|| usage.get("total_cost_usd"))
            .and_then(|v| v.as_f64())
            .unwrap_or_else(|| (input as f64 * 0.000003) + (output as f64 * 0.000015));
        let _ = tx.send(AgentEvent::Usage {
            input_tokens: input,
            output_tokens: output,
            cost_usd: cost,
        });
    }
}

fn summarize_value(v: &Value) -> String {
    let raw = v.to_string();
    if raw.chars().count() > 100 {
        let clipped: String = raw.chars().take(97).collect();
        format!("{clipped}...")
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

    async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, val: &Value) {
        let line = format!("{}\n", serde_json::to_string(val).unwrap());
        w.write_all(line.as_bytes()).await.unwrap();
        w.flush().await.unwrap();
    }

    #[tokio::test]
    async fn run_acp_mock_exchange_initialize_stream_approve_and_complete() {
        let (client_read, mut server_write) = duplex(64 * 1024);
        let (server_read, client_write) = duplex(64 * 1024);

        // Mock ACP server task driving real bidirectional JSON-RPC 2.0 over stdio streams.
        let server = tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();

            // 1. Expect initialize
            let init_line = lines.next_line().await.unwrap().unwrap();
            let init_req: Value = serde_json::from_str(&init_line).unwrap();
            assert_eq!(init_req["jsonrpc"], "2.0");
            assert_eq!(init_req["method"], "initialize");
            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": init_req["id"],
                    "result": {
                        "protocolVersion": 1,
                        "agentInfo": { "name": "mock-agy", "version": "1.0.0" }
                    }
                }),
            )
            .await;

            // 2. Expect session/new
            let sess_line = lines.next_line().await.unwrap().unwrap();
            let sess_req: Value = serde_json::from_str(&sess_line).unwrap();
            assert_eq!(sess_req["method"], "session/new");
            assert_eq!(sess_req["params"]["model"], "gemini-4-neon");
            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": sess_req["id"],
                    "result": { "sessionId": "acp-sess-99" }
                }),
            )
            .await;

            // 3. Expect session/prompt
            let prompt_line = lines.next_line().await.unwrap().unwrap();
            let prompt_req: Value = serde_json::from_str(&prompt_line).unwrap();
            assert_eq!(prompt_req["method"], "session/prompt");
            assert_eq!(prompt_req["params"]["sessionId"], "acp-sess-99");
            let prompt_id = prompt_req["id"].clone();

            // 4. Stream thought + tool_call notifications
            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "update": {
                            "sessionUpdate": "agent_thought_chunk",
                            "content": { "type": "text", "text": "Checking Cargo tests..." }
                        }
                    }
                }),
            )
            .await;

            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "update": {
                            "sessionUpdate": "tool_call",
                            "toolCallId": "tc-1",
                            "title": "run_command",
                            "rawInput": { "command": "cargo test" }
                        }
                    }
                }),
            )
            .await;

            // 5. Send agent -> client permission request
            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 77,
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "toolCall": {
                            "toolCallId": "tc-1",
                            "title": "run_command",
                            "kind": "execute",
                            "rawInput": { "command": "cargo test" }
                        },
                        "options": [
                            { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
                            { "optionId": "reject_once", "name": "Deny", "kind": "reject_once" }
                        ]
                    }
                }),
            )
            .await;

            // 6. Wait for client's JSON-RPC permission response
            let perm_resp_line = lines.next_line().await.unwrap().unwrap();
            let perm_resp: Value = serde_json::from_str(&perm_resp_line).unwrap();
            assert_eq!(perm_resp["id"], 77);
            assert_eq!(perm_resp["result"]["outcome"]["outcome"], "selected");
            assert_eq!(perm_resp["result"]["outcome"]["optionId"], "allow_once");

            // 7. Stream tool_call_update + agent_message_chunk + completion
            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "tc-1",
                            "title": "run_command",
                            "status": "completed",
                            "rawOutput": "ok"
                        }
                    }
                }),
            )
            .await;

            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "All tests " }
                        }
                    }
                }),
            )
            .await;

            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": "acp-sess-99",
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": "passed!" }
                        }
                    }
                }),
            )
            .await;

            write_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": prompt_id,
                    "result": {
                        "stopReason": "end_turn",
                        "usage": { "inputTokens": 320, "outputTokens": 45, "costUsd": 0.002 }
                    }
                }),
            )
            .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let (approval_tx, mut approval_rx) = mpsc::unbounded_channel::<(String, ApprovalDecision)>();

        let client_task = tokio::spawn(async move {
            run_acp_exchange(
                client_read,
                client_write,
                Path::new("/tmp/workspace"),
                Some("gemini-4-neon"),
                None,
                PermissionMode::Supervised,
                Some("http://127.0.0.1:4120/mcp"),
                "Run cargo test",
                &tx,
                &mut steer_rx,
                &mut cancel_rx,
                &mut approval_rx,
            )
            .await
        });

        let mut saw_session = false;
        let mut saw_thought = false;
        let mut saw_tool_call = false;
        let mut saw_approval = false;
        let mut saw_tool_update = false;
        let mut saw_usage = false;
        let mut deltas = String::new();

        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::ConversationId(id) if id == "acp-sess-99" => saw_session = true,
                AgentEvent::ThinkingDelta(t) if t.contains("Cargo tests") => saw_thought = true,
                AgentEvent::ToolCall { name, .. } if name == "run_command" => saw_tool_call = true,
                AgentEvent::ApprovalRequested {
                    request_id,
                    tool_name,
                    options,
                    ..
                } => {
                    assert_eq!(request_id, "tc-1");
                    assert_eq!(tool_name, "run_command");
                    assert_eq!(options.len(), 2);
                    saw_approval = true;
                    approval_tx
                        .send((request_id, ApprovalDecision::AllowOnce))
                        .unwrap();
                }
                AgentEvent::ToolNotice(msg) if msg.contains("completed") => saw_tool_update = true,
                AgentEvent::TextDelta(t) => deltas.push_str(&t),
                AgentEvent::Usage {
                    input_tokens: 320,
                    output_tokens: 45,
                    ..
                } => saw_usage = true,
                _ => {}
            }
        }

        let full = client_task.await.unwrap().unwrap();
        server.await.unwrap();

        assert_eq!(full, "All tests passed!");
        assert_eq!(deltas, "All tests passed!");
        assert!(saw_session);
        assert!(saw_thought);
        assert!(saw_tool_call);
        assert!(saw_approval);
        assert!(saw_tool_update);
        assert!(saw_usage);
    }

    #[tokio::test]
    async fn acp_cancel_sends_session_cancel_notification() {
        let (client_read, mut server_write) = duplex(16 * 1024);
        let (server_read, client_write) = duplex(16 * 1024);

        let server = tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();
            let init_req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            write_frame(
                &mut server_write,
                &json!({ "jsonrpc": "2.0", "id": init_req["id"], "result": { "protocolVersion": 1 } }),
            )
            .await;

            let sess_req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            write_frame(
                &mut server_write,
                &json!({ "jsonrpc": "2.0", "id": sess_req["id"], "result": { "sessionId": "s-cancel" } }),
            )
            .await;

            let _prompt_req: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();

            let cancel_notif: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(cancel_notif["method"], "session/cancel");
            assert_eq!(cancel_notif["params"]["sessionId"], "s-cancel");
        });

        let (tx, _rx) = mpsc::unbounded_channel();
        let (_steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let (_approval_tx, mut approval_rx) = mpsc::unbounded_channel::<(String, ApprovalDecision)>();

        let cancel_trigger = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            let _ = cancel_tx.send(true);
        });

        let res = run_acp_exchange(
            client_read,
            client_write,
            Path::new("."),
            None,
            None,
            PermissionMode::FullAccess,
            None,
            "Long running task",
            &tx,
            &mut steer_rx,
            &mut cancel_rx,
            &mut approval_rx,
        )
        .await;

        cancel_trigger.await.unwrap();
        server.await.unwrap();
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("cancelled"));
    }
}
