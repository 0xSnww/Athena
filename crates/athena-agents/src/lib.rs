pub mod acp;
pub mod api;
pub mod handoff;
pub mod instructions;
pub mod keychain;
pub mod manifest;
pub mod ndjson;
pub mod replay;

pub use acp::*;
pub use api::*;
pub use handoff::*;
pub use instructions::*;
pub use keychain::*;
pub use manifest::*;
pub use ndjson::*;
pub use replay::*;

use athena_core::{
    ApprovalDecision, FollowUpMode, ModelRef, PermissionMode, ProviderCapabilities, ProviderKind,
    QueuedMessage,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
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
    UsageLimit {
        reset_at: Option<String>,
        message: String,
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

/// Multi-account provider instance isolation configuration.
/// Allows running isolated binaries, config homes (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `HOME`),
/// custom environment variables, and stripping ambient API keys so multiple accounts never
/// cross-contaminate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderInstanceConfig {
    pub instance_id: String,
    pub provider: ProviderKind,
    pub display_name: String,
    pub binary_path: Option<String>,
    pub home_dir: Option<PathBuf>,
    pub env_overrides: BTreeMap<String, String>,
    pub strip_ambient_keys: bool,
}

const AMBIENT_API_KEY_VARS: &[&str] = &["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY"];

impl ProviderInstanceConfig {
    /// Resolves the executable path/name to invoke, falling back to `default_bin`.
    pub fn resolve_binary<'a>(&'a self, default_bin: &'a str) -> &'a str {
        self.binary_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_bin)
    }

    /// Returns the provider-specific config-home environment variable overridden by `home_dir`.
    pub fn home_env_var(&self) -> &'static str {
        match self.provider {
            ProviderKind::ClaudeCode => "CLAUDE_CONFIG_DIR",
            ProviderKind::Codex => "CODEX_HOME",
            _ => "HOME",
        }
    }

    /// Returns the list of ambient API key environment variables stripped before spawning.
    pub fn stripped_env_keys(&self) -> &'static [&'static str] {
        if self.strip_ambient_keys {
            AMBIENT_API_KEY_VARS
        } else {
            &[]
        }
    }

    /// Computes the final environment variables that will be injected into a spawned subprocess
    /// (`home_dir` mapped to its provider-specific home var, plus explicit `env_overrides`).
    pub fn effective_env_overrides(&self) -> BTreeMap<String, String> {
        let mut envs = BTreeMap::new();
        if let Some(ref home) = self.home_dir {
            envs.insert(
                self.home_env_var().to_string(),
                home.display().to_string(),
            );
        }
        for (k, v) in &self.env_overrides {
            envs.insert(k.clone(), v.clone());
        }
        envs
    }

    /// Applies ambient-key stripping, config home isolation, and explicit overrides to a
    /// `tokio::process::Command` before spawning.
    pub fn apply_to_tokio_command(&self, cmd: &mut tokio::process::Command) {
        for key in self.stripped_env_keys() {
            cmd.env_remove(key);
        }
        for (k, v) in self.effective_env_overrides() {
            cmd.env(k, v);
        }
    }

    /// Resolves a direct HTTP API key for this provider instance, respecting `env_overrides`
    /// and `strip_ambient_keys`.
    pub fn resolve_direct_api_key(&self, provider: ProviderKind) -> Option<String> {
        if let Some(var) = SecretStore::env_var_name(provider)
            && let Some(val) = self.env_overrides.get(var)
            && !val.trim().is_empty()
        {
            return Some(val.trim().to_string());
        }
        if self.strip_ambient_keys {
            None
        } else {
            SecretStore::get_api_key(provider)
        }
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

impl TurnRequest {
    /// Convenience constructor with sensible defaults.
    pub fn new(model: ModelRef, prompt: impl Into<String>, cwd: impl Into<PathBuf>) -> Self {
        Self {
            model,
            prompt: prompt.into(),
            cwd: cwd.into(),
            conversation_id: None,
            permission_mode: PermissionMode::FullAccess,
            history_prefix: None,
            conversation_messages: Vec::new(),
            use_live_cli: false,
            mcp_server_url: None,
        }
    }
}

/// Backwards-compatible extension payload for `AgentRunner::start_turn_configured` carrying
/// MCP bearer auth, orchestration instructions, delegated-child policy, and multi-account
/// provider instance isolation.
#[derive(Debug, Clone, Default)]
pub struct TurnExtras {
    pub mcp_bearer_token: Option<String>,
    pub system_instructions: Option<String>,
    pub instruction_sections: Vec<String>,
    pub instruction_context: Option<OrchestrationInstructionContext>,
    pub is_delegated_child: bool,
    pub provider_instance: Option<ProviderInstanceConfig>,
}

impl TurnExtras {
    /// Resolves the effective orchestration instruction context, synthesizing a minimal
    /// child-guard context when `is_delegated_child` is set without an explicit context.
    pub fn effective_instruction_context(
        &self,
        req: &TurnRequest,
        effective_mode: PermissionMode,
    ) -> Option<OrchestrationInstructionContext> {
        if let Some(mut ctx) = self.instruction_context.clone() {
            if self.is_delegated_child {
                ctx.is_delegated_child = true;
            }
            if req.mcp_server_url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                ctx.has_athena_mcp = true;
            }
            return Some(ctx);
        }
        if self.is_delegated_child {
            let mut ctx = OrchestrationInstructionContext::for_model(&req.model, effective_mode);
            ctx.is_delegated_child = true;
            ctx.has_athena_mcp = req
                .mcp_server_url
                .as_deref()
                .is_some_and(|u| !u.trim().is_empty());
            return Some(ctx);
        }
        None
    }

    /// Resolves the flattened system prompt string for Claude `--append-system-prompt`,
    /// Direct API native system fields, or Codex `developer_instructions`.
    pub fn effective_system_prompt(
        &self,
        req: &TurnRequest,
        effective_mode: PermissionMode,
    ) -> Option<String> {
        if let Some(ref sys) = self.system_instructions
            && !sys.trim().is_empty()
        {
            return Some(sys.clone());
        }
        let non_empty: Vec<&str> = self
            .instruction_sections
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !non_empty.is_empty() {
            return Some(non_empty.join("\n\n"));
        }
        self.effective_instruction_context(req, effective_mode)
            .and_then(|ctx| build_system_prompt(&ctx))
    }

    /// Resolves modular `< 3,800`-byte instruction sections for Codex `additionalContext`.
    pub fn effective_sections(
        &self,
        req: &TurnRequest,
        effective_mode: PermissionMode,
    ) -> Vec<String> {
        if !self.instruction_sections.is_empty() {
            return self
                .instruction_sections
                .iter()
                .flat_map(|s| split_to_budgeted_sections(s))
                .collect();
        }
        if let Some(ctx) = self.effective_instruction_context(req, effective_mode) {
            return build_orchestration_sections(&ctx);
        }
        if let Some(ref sys) = self.system_instructions {
            return split_to_budgeted_sections(sys);
        }
        Vec::new()
    }
}

/// RAII temporary MCP configuration file guard for Claude Code `--mcp-config <path>`.
/// Automatically removes the file (which may contain a bearer token) when dropped.
#[derive(Debug)]
pub struct TempMcpConfigFile {
    path: PathBuf,
}

impl TempMcpConfigFile {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempMcpConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Builds the Claude Code `--mcp-config` JSON object for the Athena HTTP MCP server.
pub fn build_claude_mcp_config_json(url: &str, bearer_token: Option<&str>) -> Value {
    let mut server = json!({
        "type": "http",
        "url": url,
    });
    if let Some(token) = bearer_token
        && !token.trim().is_empty()
        && let Some(obj) = server.as_object_mut()
    {
        obj.insert(
            "headers".to_string(),
            json!({
                "Authorization": format!("Bearer {}", token.trim())
            }),
        );
    }
    json!({
        "mcpServers": {
            "athena": server
        }
    })
}

/// Writes a temporary Claude Code MCP configuration JSON file with owner-only permissions
/// on Unix and returns an RAII drop guard that deletes the file when the turn finishes.
pub fn write_claude_mcp_config(
    url: &str,
    bearer_token: Option<&str>,
) -> Result<TempMcpConfigFile, String> {
    let payload = build_claude_mcp_config_json(url, bearer_token);
    let body = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("Failed to serialize MCP config JSON: {e}"))?;
    let path = std::env::temp_dir().join(format!("athena-mcp-{}.json", Uuid::new_v4()));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("Failed to create temp MCP config `{}`: {e}", path.display()))?;
        file.write_all(body.as_bytes())
            .map_err(|e| format!("Failed to write temp MCP config `{}`: {e}", path.display()))?;
    }

    #[cfg(not(unix))]
    {
        std::fs::write(&path, body)
            .map_err(|e| format!("Failed to write temp MCP config `{}`: {e}", path.display()))?;
    }

    Ok(TempMcpConfigFile { path })
}

#[derive(Debug)]
enum CliTurnError {
    Cancelled(String),
    UsageLimit,
    Failed(String),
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
        Self::start_turn_configured(req, TurnExtras::default())
    }

    /// Starts an agent turn with extended configuration (`TurnExtras`): MCP bearer auth,
    /// orchestration system/ACP/Codex instructions, delegated-child policy, and isolated
    /// multi-account `ProviderInstanceConfig`.
    pub fn start_turn_configured(req: TurnRequest, extras: TurnExtras) -> AgentTurnHandle {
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

            if *cancel_rx.borrow() {
                let _ = tx.send(AgentEvent::Error("Turn cancelled by user".into()));
                return;
            }

            if req.use_live_cli {
                match req.model.provider {
                    ProviderKind::AnthropicApi
                    | ProviderKind::OpenAiApi
                    | ProviderKind::GeminiApi
                    | ProviderKind::Ollama => {
                        let key = match extras.provider_instance.as_ref() {
                            Some(inst) => inst.resolve_direct_api_key(req.model.provider),
                            None => SecretStore::get_api_key(req.model.provider),
                        };
                        let messages = build_direct_api_messages(&req, &dispatched_prompt);
                        let system_prompt =
                            extras.effective_system_prompt(&req, effective_mode);
                        match DirectApiRunner::stream_conversation_inner(
                            &req.model,
                            system_prompt.as_deref(),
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
                            Err(DirectApiError::UsageLimit { .. }) => {
                                // `AgentEvent::UsageLimit` was already emitted; settle cleanly.
                                return;
                            }
                            Err(DirectApiError::Cancelled) => {
                                let _ = tx.send(AgentEvent::Error("Turn cancelled by user".into()));
                                return;
                            }
                            Err(DirectApiError::Other(e)) => {
                                let _ = tx.send(AgentEvent::Error(e));
                                return;
                            }
                        }
                    }
                    _ if Self::cli_available_for_instance(
                        req.model.provider,
                        extras.provider_instance.as_ref(),
                    ) =>
                    {
                        match Self::run_cli_ndjson(
                            &req,
                            &extras,
                            &dispatched_prompt,
                            effective_mode,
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
                            Err(CliTurnError::UsageLimit) => {
                                // `AgentEvent::UsageLimit` was already emitted; settle cleanly.
                                return;
                            }
                            Err(CliTurnError::Cancelled(msg)) => {
                                let _ = tx.send(AgentEvent::Error(msg));
                                return;
                            }
                            Err(CliTurnError::Failed(err)) => {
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

    fn default_cli_binary(provider: ProviderKind) -> Option<&'static str> {
        match provider {
            ProviderKind::Agy => Some("agy"),
            ProviderKind::ClaudeCode => Some("claude"),
            ProviderKind::Codex => Some("codex"),
            _ => None,
        }
    }

    fn cli_available_for_instance(
        provider: ProviderKind,
        instance: Option<&ProviderInstanceConfig>,
    ) -> bool {
        let Some(default_bin) = Self::default_cli_binary(provider) else {
            return false;
        };
        let bin = instance
            .map(|inst| inst.resolve_binary(default_bin))
            .unwrap_or(default_bin);
        if bin.contains(std::path::MAIN_SEPARATOR) || bin.contains('/') {
            return Path::new(bin).is_file();
        }
        Command::new("which")
            .arg(bin)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn agy_supports_acp(bin: &str) -> bool {
        Command::new(bin)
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

    fn codex_supports_app_server(bin: &str) -> bool {
        Command::new(bin)
            .args(["app-server", "--help"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_cli_ndjson(
        req: &TurnRequest,
        extras: &TurnExtras,
        prompt: &str,
        permission_mode: PermissionMode,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
        approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    ) -> Result<String, CliTurnError> {
        if *cancel_rx.borrow() {
            return Err(CliTurnError::Cancelled("Turn cancelled by user".into()));
        }

        let model = &req.model;
        let cwd = &req.cwd;
        let conversation_id = req.conversation_id.as_deref();
        let mcp_server_url = req.mcp_server_url.as_deref();
        let mcp_bearer_token = extras.mcp_bearer_token.as_deref();
        let provider_instance = extras.provider_instance.as_ref();
        let system_prompt = extras.effective_system_prompt(req, permission_mode);
        let instruction_sections = extras.effective_sections(req, permission_mode);
        let instruction_context = extras.effective_instruction_context(req, permission_mode);

        // 1. Prefer native ACP JSON-RPC 2.0 when `agy --acp` is supported.
        if model.provider == ProviderKind::Agy {
            let agy_bin = provider_instance
                .map(|inst| inst.resolve_binary("agy"))
                .unwrap_or("agy");
            if Self::agy_supports_acp(agy_bin) {
                let mut opts = AcpTurnOptions::for_agy(
                    cwd.to_path_buf(),
                    Some(model.model_id.clone()),
                    conversation_id.map(str::to_string),
                    permission_mode,
                    mcp_server_url.map(str::to_string),
                );
                opts.program = agy_bin.to_string();
                opts.mcp_bearer_token = mcp_bearer_token.map(str::to_string);
                opts.instruction_context = instruction_context.clone();
                opts.provider_instance = provider_instance.cloned();

                match run_acp_turn(opts, prompt, tx, steer_rx, cancel_rx, approval_rx).await {
                    Ok(text) if !text.trim().is_empty() => return Ok(text),
                    Err(e) if *cancel_rx.borrow() => return Err(CliTurnError::Cancelled(e)),
                    Err(e) => {
                        let _ = tx.send(AgentEvent::ToolNotice(format!(
                            "ACP fallback to stream-json: {e}"
                        )));
                    }
                    Ok(_) => {}
                }
            }
        }

        // 2. Prefer `codex app-server` JSON-RPC when available, falling back to `codex exec --json`.
        if model.provider == ProviderKind::Codex {
            let codex_bin = provider_instance
                .map(|inst| inst.resolve_binary("codex"))
                .unwrap_or("codex");
            if Self::codex_supports_app_server(codex_bin) {
                match Self::run_codex_app_server(
                    codex_bin,
                    model,
                    prompt,
                    cwd,
                    conversation_id,
                    permission_mode,
                    mcp_server_url,
                    mcp_bearer_token,
                    &instruction_sections,
                    provider_instance,
                    tx,
                    steer_rx,
                    cancel_rx,
                    approval_rx,
                )
                .await
                {
                    Ok(text) if !text.trim().is_empty() => return Ok(text),
                    Err(CliTurnError::Cancelled(e)) => return Err(CliTurnError::Cancelled(e)),
                    Err(CliTurnError::UsageLimit) => return Err(CliTurnError::UsageLimit),
                    Err(CliTurnError::Failed(e)) => {
                        let _ = tx.send(AgentEvent::ToolNotice(format!(
                            "Codex app-server fallback to `codex exec --json`: {e}"
                        )));
                    }
                    Ok(_) => {}
                }
            }
        }

        // 3. Bidirectional stream-json (Agy / Claude Code) or `codex exec --json`.
        if *cancel_rx.borrow() {
            return Err(CliTurnError::Cancelled("Turn cancelled by user".into()));
        }

        let mut uses_stream_stdin = false;
        let mut _claude_mcp_guard: Option<TempMcpConfigFile> = None;

        let mut cmd = match model.provider {
            ProviderKind::Agy => {
                uses_stream_stdin = true;
                let bin = provider_instance
                    .map(|inst| inst.resolve_binary("agy"))
                    .unwrap_or("agy");
                let mut c = tokio::process::Command::new(bin);
                c.args(build_agy_stream_args(&model.model_id, conversation_id));
                c
            }
            ProviderKind::ClaudeCode => {
                uses_stream_stdin = true;
                let bin = provider_instance
                    .map(|inst| inst.resolve_binary("claude"))
                    .unwrap_or("claude");
                if let Some(url) = mcp_server_url
                    && !url.trim().is_empty()
                {
                    let guard = write_claude_mcp_config(url, mcp_bearer_token)
                        .map_err(CliTurnError::Failed)?;
                    _claude_mcp_guard = Some(guard);
                }
                let mut c = tokio::process::Command::new(bin);
                c.args(build_claude_args_with_options(
                    &model.model_id,
                    conversation_id,
                    permission_mode,
                    system_prompt.as_deref(),
                    _claude_mcp_guard.as_ref().map(TempMcpConfigFile::path),
                ));
                c
            }
            ProviderKind::Codex => {
                let bin = provider_instance
                    .map(|inst| inst.resolve_binary("codex"))
                    .unwrap_or("codex");
                let mut c = tokio::process::Command::new(bin);
                c.args(build_codex_exec_args_with_options(
                    prompt,
                    permission_mode,
                    mcp_server_url,
                    mcp_bearer_token,
                    system_prompt.as_deref(),
                ));
                c
            }
            _ => return Err(CliTurnError::Failed("not a CLI provider".into())),
        };

        cmd.current_dir(cwd)
            .stdin(if uses_stream_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(inst) = provider_instance {
            inst.apply_to_tokio_command(&mut cmd);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| CliTurnError::Failed(e.to_string()))?;
        let mut stdin_opt = child.stdin.take();
        let mut turn_started = false;

        // Early-stop gating: if cancellation arrived before dispatching the turn, abort & reap immediately.
        if *cancel_rx.borrow() {
            drop(stdin_opt);
            reap_child(&mut child).await;
            return Err(CliTurnError::Cancelled("Turn cancelled by user".into()));
        }

        if let Some(stdin) = stdin_opt.as_mut() {
            let line = json!({
                "type": "user",
                "message": { "role": "user", "content": prompt }
            })
            .to_string();
            let _ = stdin.write_all(format!("{line}\n").as_bytes()).await;
            let _ = stdin.flush().await;
            turn_started = true;
        }

        let Some(stdout) = child.stdout.take() else {
            drop(stdin_opt);
            reap_child(&mut child).await;
            return Err(CliTurnError::Failed("missing stdout".into()));
        };
        let mut reader = BufReader::new(stdout).lines();
        let mut collected = String::new();
        let mut saw_usage_limit = false;

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        drop(stdin_opt);
                        reap_child(&mut child).await;
                        let reason = if turn_started {
                            "Turn cancelled by user"
                        } else {
                            "Turn cancelled before start"
                        };
                        return Err(CliTurnError::Cancelled(reason.into()));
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
                            turn_started = true;
                            let is_result_line = serde_json::from_str::<Value>(&line)
                                .ok()
                                .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "result"))
                                .unwrap_or(false);
                            for ev in parse_stream_json_line(model.provider, &line) {
                                match &ev {
                                    AgentEvent::TextDelta(t) => collected.push_str(t),
                                    AgentEvent::UsageLimit { .. } => saw_usage_limit = true,
                                    _ => {}
                                }
                                let _ = tx.send(ev);
                            }
                            if is_result_line {
                                // Close piped stdin once the turn emits its final result so the CLI exits cleanly.
                                stdin_opt = None;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            drop(stdin_opt);
                            reap_child(&mut child).await;
                            return Err(CliTurnError::Failed(e.to_string()));
                        }
                    }
                }
            }
        }

        drop(stdin_opt);
        let status = child
            .wait()
            .await
            .map_err(|e| CliTurnError::Failed(e.to_string()))?;
        if saw_usage_limit && collected.trim().is_empty() {
            return Err(CliTurnError::UsageLimit);
        }
        if status.success() || !collected.trim().is_empty() {
            Ok(collected)
        } else {
            Err(CliTurnError::Failed(format!("CLI exited with {status}")))
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_codex_app_server(
        codex_bin: &str,
        model: &ModelRef,
        prompt: &str,
        cwd: &Path,
        conversation_id: Option<&str>,
        permission_mode: PermissionMode,
        mcp_server_url: Option<&str>,
        mcp_bearer_token: Option<&str>,
        instruction_sections: &[String],
        provider_instance: Option<&ProviderInstanceConfig>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        steer_rx: &mut mpsc::UnboundedReceiver<String>,
        cancel_rx: &mut watch::Receiver<bool>,
        approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
    ) -> Result<String, CliTurnError> {
        if *cancel_rx.borrow() {
            return Err(CliTurnError::Cancelled("Turn cancelled by user".into()));
        }

        let mut cmd = tokio::process::Command::new(codex_bin);
        cmd.args(build_codex_mcp_config_args(
            mcp_server_url,
            mcp_bearer_token,
        ))
        .arg("app-server")
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if let Some(inst) = provider_instance {
            inst.apply_to_tokio_command(&mut cmd);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| CliTurnError::Failed(format!("Failed to spawn `codex app-server`: {e}")))?;
        let Some(stdin) = child.stdin.take() else {
            reap_child(&mut child).await;
            return Err(CliTurnError::Failed("codex app-server missing stdin".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            reap_child(&mut child).await;
            return Err(CliTurnError::Failed(
                "codex app-server missing stdout".into(),
            ));
        };

        let result = run_codex_app_server_exchange(
            stdout,
            stdin,
            model,
            prompt,
            cwd,
            conversation_id,
            permission_mode,
            instruction_sections,
            tx,
            steer_rx,
            cancel_rx,
            approval_rx,
        )
        .await;

        if result.is_err() {
            reap_child(&mut child).await;
        } else {
            let _ = child.wait().await;
        }
        result
    }
}

/// Kills (best-effort) and awaits a spawned child process so no zombie process is ever left behind.
async fn reap_child(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Runs a complete Codex `app-server` JSON-RPC 2.0 exchange over any bidirectional async stream.
/// Supports `additionalContext` injection (< 4 KB per section), interactive approvals, mid-turn
/// steer, usage-limit classification, and early-stop cancellation gating before `turn/start`.
#[allow(clippy::too_many_arguments)]
pub async fn run_codex_app_server_stream<R, W>(
    reader: R,
    writer: W,
    model: &ModelRef,
    prompt: &str,
    cwd: &Path,
    conversation_id: Option<&str>,
    permission_mode: PermissionMode,
    instruction_sections: &[String],
    tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut mpsc::UnboundedReceiver<String>,
    cancel_rx: &mut watch::Receiver<bool>,
    approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
) -> Result<String, String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    run_codex_app_server_exchange(
        reader,
        writer,
        model,
        prompt,
        cwd,
        conversation_id,
        permission_mode,
        instruction_sections,
        tx,
        steer_rx,
        cancel_rx,
        approval_rx,
    )
    .await
    .map_err(|err| match err {
        CliTurnError::Cancelled(msg) | CliTurnError::Failed(msg) => msg,
        CliTurnError::UsageLimit => "Provider rate or usage limit reached".into(),
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_codex_app_server_exchange<R, W>(
    reader: R,
    mut stdin: W,
    model: &ModelRef,
    prompt: &str,
    cwd: &Path,
    conversation_id: Option<&str>,
    permission_mode: PermissionMode,
    instruction_sections: &[String],
    tx: &mpsc::UnboundedSender<AgentEvent>,
    steer_rx: &mut mpsc::UnboundedReceiver<String>,
    cancel_rx: &mut watch::Receiver<bool>,
    approval_rx: &mut mpsc::UnboundedReceiver<(String, ApprovalDecision)>,
) -> Result<String, CliTurnError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    if *cancel_rx.borrow() {
        return Err(CliTurnError::Cancelled("Turn cancelled by user".into()));
    }

    let mut lines = BufReader::new(reader).lines();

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
    .await
    .map_err(CliTurnError::Failed)?;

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
    write_jsonrpc_line(&mut stdin, &thread_req)
        .await
        .map_err(CliTurnError::Failed)?;

    let mut thread_id = conversation_id.map(str::to_string);
    let mut turn_started = false;
    let mut collected = String::new();
    let mut pending_rpc_ids: std::collections::HashMap<String, Value> =
        std::collections::HashMap::new();

    loop {
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    if turn_started && let Some(ref tid) = thread_id {
                        let _ = write_jsonrpc_line(
                            &mut stdin,
                            &json!({
                                "jsonrpc": "2.0",
                                "method": "turn/interrupt",
                                "params": { "threadId": tid }
                            }),
                        ).await;
                    }
                    let reason = if turn_started {
                        "Turn cancelled by user"
                    } else {
                        "Turn cancelled before start"
                    };
                    return Err(CliTurnError::Cancelled(reason.into()));
                }
            }
            Some(steer_msg) = steer_rx.recv() => {
                if turn_started && let Some(ref tid) = thread_id {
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
            line_res = lines.next_line() => {
                let Some(line) = line_res.map_err(|e| CliTurnError::Failed(e.to_string()))? else {
                    break;
                };
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };

                if msg.get("id").and_then(|v| v.as_u64()) == Some(2) && !turn_started {
                    if let Some(err) = msg.get("error") {
                        if let Some((reset_at, message)) = classify_usage_limit(&msg) {
                            let _ = tx.send(AgentEvent::UsageLimit { reset_at, message });
                            return Err(CliTurnError::UsageLimit);
                        }
                        return Err(CliTurnError::Failed(err.to_string()));
                    }
                    let tid = msg
                        .get("result")
                        .and_then(|r| {
                            r.get("thread")
                                .and_then(|t| t.get("id"))
                                .or_else(|| r.get("threadId"))
                        })
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| thread_id.clone());
                    if let Some(tid_val) = tid {
                        thread_id = Some(tid_val.clone());
                        let _ = tx.send(AgentEvent::ConversationId(tid_val.clone()));
                        if *cancel_rx.borrow() {
                            return Err(CliTurnError::Cancelled(
                                "Turn cancelled before start".into(),
                            ));
                        }
                        let params = build_codex_turn_start_params(
                            &tid_val,
                            prompt,
                            approval_policy,
                            instruction_sections,
                        );
                        write_jsonrpc_line(
                            &mut stdin,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": 3,
                                "method": "turn/start",
                                "params": params
                            }),
                        )
                        .await
                        .map_err(CliTurnError::Failed)?;
                        turn_started = true;
                    }
                    continue;
                }

                if msg.get("id").and_then(|v| v.as_u64()) == Some(3)
                    && let Some(err) = msg.get("error")
                {
                    if let Some((reset_at, message)) = classify_usage_limit(&msg) {
                        let _ = tx.send(AgentEvent::UsageLimit { reset_at, message });
                        return Err(CliTurnError::UsageLimit);
                    }
                    return Err(CliTurnError::Failed(err.to_string()));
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
                        "turn/failed" | "error" | "rateLimit/updated" | "account/rateLimits/updated" => {
                            if let Some((reset_at, message)) = classify_usage_limit(&params)
                                .or_else(|| classify_usage_limit(&msg))
                            {
                                let _ = tx.send(AgentEvent::UsageLimit { reset_at, message });
                                return Err(CliTurnError::UsageLimit);
                            }
                            if method == "turn/failed" || method == "error" {
                                let err_msg = params
                                    .get("message")
                                    .or_else(|| {
                                        params.get("error").and_then(|e| e.get("message"))
                                    })
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Codex turn failed")
                                    .to_string();
                                return Err(CliTurnError::Failed(err_msg));
                            }
                        }
                        "turn/completed" => {
                            if let Some(usage) = params.get("usage") {
                                let input = usage
                                    .get("inputTokens")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0) as u32;
                                let output = usage
                                    .get("outputTokens")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0) as u32;
                                let _ = tx.send(AgentEvent::Usage {
                                    input_tokens: input,
                                    output_tokens: output,
                                    cost_usd: (input as f64 * 0.000002)
                                        + (output as f64 * 0.000010),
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

    Ok(collected)
}

/// Builds the JSON-RPC `turn/start` params for `codex app-server`, attaching modular
/// `additionalContext` entries (each strictly `< 3,800` UTF-8 bytes) when non-empty.
pub fn build_codex_turn_start_params(
    thread_id: &str,
    prompt: &str,
    approval_policy: &str,
    instruction_sections: &[String],
) -> Value {
    let mut params = json!({
        "threadId": thread_id,
        "input": [{ "type": "text", "text": prompt }],
        "approvalPolicy": approval_policy
    });
    let additional_context = build_codex_additional_context(instruction_sections);
    if !additional_context.is_empty()
        && let Some(obj) = params.as_object_mut()
    {
        obj.insert(
            "additionalContext".to_string(),
            json!(additional_context),
        );
    }
    params
}

async fn write_jsonrpc_line<W: AsyncWrite + Unpin>(stdin: &mut W, val: &Value) -> Result<(), String> {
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
    build_claude_args_with_options(model_id, conversation_id, permission_mode, None, None)
}

/// Builds bidirectional `claude` stream-json CLI arguments including optional
/// `--append-system-prompt` and `--mcp-config` injection.
pub fn build_claude_args_with_options(
    model_id: &str,
    conversation_id: Option<&str>,
    permission_mode: PermissionMode,
    system_prompt: Option<&str>,
    mcp_config_path: Option<&Path>,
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
    if let Some(sys) = system_prompt
        && !sys.trim().is_empty()
    {
        args.push("--append-system-prompt".to_string());
        args.push(sys.to_string());
    }
    if let Some(cfg_path) = mcp_config_path {
        args.push("--mcp-config".to_string());
        args.push(cfg_path.display().to_string());
    }
    if let Some(cid) = conversation_id
        && !cid.trim().is_empty()
    {
        args.push("--resume".to_string());
        args.push(cid.to_string());
    }
    args
}

/// Builds Codex `-c` config override flags for injecting the Athena HTTP MCP server.
pub fn build_codex_mcp_config_args(
    mcp_server_url: Option<&str>,
    mcp_bearer_token: Option<&str>,
) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(url) = mcp_server_url
        && !url.trim().is_empty()
    {
        let encoded_url = serde_json::to_string(url.trim())
            .unwrap_or_else(|_| format!("\"{}\"", url.trim()));
        args.push("-c".to_string());
        args.push(format!("mcp_servers.athena.url={encoded_url}"));

        if let Some(token) = mcp_bearer_token
            && !token.trim().is_empty()
        {
            let header_val = format!("Bearer {}", token.trim());
            let encoded_header = serde_json::to_string(&header_val)
                .unwrap_or_else(|_| format!("\"{header_val}\""));
            args.push("-c".to_string());
            args.push(format!(
                "mcp_servers.athena.http_headers.Authorization={encoded_header}"
            ));
        }
    }
    args
}

/// Builds fallback `codex exec --json` CLI arguments matching `PermissionMode`.
pub fn build_codex_exec_args(prompt: &str, permission_mode: PermissionMode) -> Vec<String> {
    build_codex_exec_args_with_options(prompt, permission_mode, None, None, None)
}

/// Builds fallback `codex exec --json` CLI arguments with optional MCP server config
/// (`-c mcp_servers.athena.url=...`) and developer/system instructions.
pub fn build_codex_exec_args_with_options(
    prompt: &str,
    permission_mode: PermissionMode,
    mcp_server_url: Option<&str>,
    mcp_bearer_token: Option<&str>,
    system_instructions: Option<&str>,
) -> Vec<String> {
    let mut args = build_codex_mcp_config_args(mcp_server_url, mcp_bearer_token);
    if let Some(sys) = system_instructions
        && !sys.trim().is_empty()
        && let Ok(encoded) = serde_json::to_string(sys.trim())
    {
        args.push("-c".to_string());
        args.push(format!("developer_instructions={encoded}"));
    }
    args.push("exec".to_string());
    args.push("--json".to_string());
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

    #[test]
    fn claude_mcp_temp_config_raii_guard_and_cli_options() {
        let guard = write_claude_mcp_config("http://127.0.0.1:4120/mcp", Some("secret-tok-1"))
            .expect("write temp mcp config");
        let path = guard.path().to_path_buf();
        assert!(path.exists());

        let raw = std::fs::read_to_string(&path).unwrap();
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["mcpServers"]["athena"]["type"], "http");
        assert_eq!(
            parsed["mcpServers"]["athena"]["url"],
            "http://127.0.0.1:4120/mcp"
        );
        assert_eq!(
            parsed["mcpServers"]["athena"]["headers"]["Authorization"],
            "Bearer secret-tok-1"
        );

        let args = build_claude_args_with_options(
            "claude-sonnet-4-5",
            None,
            PermissionMode::Auto,
            Some("Use Athena MCP tools"),
            Some(&path),
        );
        assert!(args
            .windows(2)
            .any(|w| w == ["--append-system-prompt", "Use Athena MCP tools"]));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--mcp-config" && w[1] == path.display().to_string()));

        drop(guard);
        assert!(!path.exists(), "temp MCP config file must be cleaned up on drop");
    }

    #[test]
    fn provider_instance_config_isolates_home_binary_and_ambient_keys() {
        let mut overrides = BTreeMap::new();
        overrides.insert("CUSTOM_FLAG".into(), "1".into());
        let claude_inst = ProviderInstanceConfig {
            instance_id: "work-claude".into(),
            provider: ProviderKind::ClaudeCode,
            display_name: "Claude (Work)".into(),
            binary_path: Some("/opt/claude-work/bin/claude".into()),
            home_dir: Some(PathBuf::from("/tmp/claude-work-home")),
            env_overrides: overrides,
            strip_ambient_keys: true,
        };
        assert_eq!(
            claude_inst.resolve_binary("claude"),
            "/opt/claude-work/bin/claude"
        );
        assert_eq!(claude_inst.home_env_var(), "CLAUDE_CONFIG_DIR");
        assert_eq!(
            claude_inst.stripped_env_keys(),
            &["ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY"]
        );
        let envs = claude_inst.effective_env_overrides();
        assert_eq!(
            envs.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/tmp/claude-work-home")
        );
        assert_eq!(envs.get("CUSTOM_FLAG").map(String::as_str), Some("1"));

        let codex_inst = ProviderInstanceConfig {
            instance_id: "personal-codex".into(),
            provider: ProviderKind::Codex,
            display_name: "Codex (Personal)".into(),
            binary_path: None,
            home_dir: Some(PathBuf::from("/tmp/codex-personal")),
            env_overrides: BTreeMap::new(),
            strip_ambient_keys: false,
        };
        assert_eq!(codex_inst.resolve_binary("codex"), "codex");
        assert_eq!(codex_inst.home_env_var(), "CODEX_HOME");
        assert!(codex_inst.stripped_env_keys().is_empty());

        let agy_inst = ProviderInstanceConfig {
            instance_id: "agy-2".into(),
            provider: ProviderKind::Agy,
            display_name: "Agy Alt".into(),
            binary_path: None,
            home_dir: Some(PathBuf::from("/tmp/agy-alt")),
            env_overrides: BTreeMap::new(),
            strip_ambient_keys: true,
        };
        assert_eq!(agy_inst.home_env_var(), "HOME");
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
