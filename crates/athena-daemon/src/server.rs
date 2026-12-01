use crate::preview_tunnel::{build_preview_http_client, proxy_loopback_preview};
use crate::protocol::{
    DaemonCapabilities, DaemonEvent, DaemonRequest, DaemonRpcResponse, DaemonSnapshot,
    HealthResponse,
};
use anyhow::{Context, Result, anyhow, bail};
use athena_agents::{
    AgentEvent, AgentRunner, AgentTurnHandle, ContextHandoffBuilder, DEFAULT_HANDOFF_TOKEN_BUDGET,
    OrchestrationInstructionContext, TurnExtras, TurnRequest, build_orchestration_sections,
    build_system_prompt,
};
use athena_automation::{AutomationAction, AutomationRule, AutomationScheduler, TriggerKind};
use athena_browser::PreviewBridge;
use athena_core::{
    ApprovalDecision, ChatItemKind, FollowUpMode, ModelRef, PermissionMode, QueuedMessage, Thread,
};
use athena_git::{CheckpointManager, GitWorktreeManager};
use athena_mcp::{
    DelegatedTaskRequest, DelegatedTaskStatus, DelegationBackend, LocalDelegationRuntime,
    McpAuthConfig, McpServer,
};
use athena_store::{
    AthenaStore, RecoveryReport, StoredApprovalRequest, StoredCheckpoint, StoredTeamworkPost,
};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Timelike, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Configuration for the headless [`AthenaDaemon`] server.
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub bind_addr: SocketAddr,
    pub repo_root: PathBuf,
    pub bearer_token: Option<String>,
    pub max_permission_mode: PermissionMode,
    pub enable_scheduler: bool,
    pub preview_bridge: Option<PreviewBridge>,
    pub use_live_cli: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 7337),
            repo_root: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            bearer_token: None,
            max_permission_mode: PermissionMode::FullAccess,
            enable_scheduler: true,
            preview_bridge: None,
            use_live_cli: false,
        }
    }
}

impl DaemonConfig {
    pub fn with_preview_bridge(mut self, preview_bridge: PreviewBridge) -> Self {
        self.preview_bridge = Some(preview_bridge);
        self
    }

    pub fn with_use_live_cli(mut self, use_live_cli: bool) -> Self {
        self.use_live_cli = use_live_cli;
        self
    }
}

/// Live handle to a running HTTP + WebSocket + MCP daemon instance.
pub struct DaemonServerHandle {
    pub addr: SocketAddr,
    pub daemon: AthenaDaemon,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_task: JoinHandle<()>,
    scheduler_task: Option<JoinHandle<()>>,
}

impl DaemonServerHandle {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn ws_url(&self) -> String {
        format!("ws://{}/ws", self.addr)
    }

    pub fn mcp_url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    pub fn bearer_token(&self) -> Option<&str> {
        self.daemon.config.bearer_token.as_deref()
    }

    pub fn daemon(&self) -> Arc<AthenaDaemon> {
        Arc::new(self.daemon.clone())
    }

    pub fn store(&self) -> &AthenaStore {
        &self.daemon.store
    }

    /// Gracefully stops the HTTP/WS server and optional automation scheduler loop.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(sched) = self.scheduler_task.take() {
            sched.abort();
            let _ = sched.await;
        }
        let _ = self.server_task.await;
    }

    /// Blocks until Ctrl+C (`SIGINT`) is received, then shuts down cleanly.
    pub async fn wait_until_ctrl_c(self) -> Result<()> {
        tokio::signal::ctrl_c()
            .await
            .context("listening for ctrl_c signal")?;
        self.shutdown().await;
        Ok(())
    }
}

/// Thin wrapper around [`LocalDelegationRuntime`] that broadcasts [`DaemonEvent::SubagentUpdated`]
/// over the daemon WebSocket bus whenever delegated tasks change state.
#[derive(Clone)]
struct NotifyingDelegationBackend {
    inner: LocalDelegationRuntime,
    events_tx: broadcast::Sender<DaemonEvent>,
}

impl DelegationBackend for NotifyingDelegationBackend {
    fn spawn_task(
        &self,
        req: DelegatedTaskRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DelegatedTaskStatus>> + Send>> {
        let inner = self.inner.clone();
        let events_tx = self.events_tx.clone();
        let task_id = req.task_id.clone();
        Box::pin(async move {
            let _ = events_tx.send(DaemonEvent::SubagentUpdated {
                subagent_id: task_id.clone(),
                status: "Running".into(),
            });
            let res = inner.spawn_task(req).await;
            if let Ok(ref status) = res {
                let _ = events_tx.send(DaemonEvent::SubagentUpdated {
                    subagent_id: status.task_id.clone(),
                    status: status.status.clone(),
                });
            } else {
                let _ = events_tx.send(DaemonEvent::SubagentUpdated {
                    subagent_id: task_id,
                    status: "Failed".into(),
                });
            }
            res
        })
    }

    fn task_status(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Option<DelegatedTaskStatus>> + Send>> {
        self.inner.task_status(task_id)
    }

    fn cancel_task(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + Send>> {
        let inner = self.inner.clone();
        let events_tx = self.events_tx.clone();
        let tid = task_id.clone();
        Box::pin(async move {
            let res = inner.cancel_task(task_id).await;
            if matches!(res, Ok(true)) {
                let _ = events_tx.send(DaemonEvent::SubagentUpdated {
                    subagent_id: tid,
                    status: "Cancelled".into(),
                });
            }
            res
        })
    }
}

fn build_mcp_server(
    store: &AthenaStore,
    config: &DaemonConfig,
    mcp_url: String,
    events_tx: broadcast::Sender<DaemonEvent>,
) -> McpServer {
    let mcp_auth = McpAuthConfig::new(config.bearer_token.clone(), config.max_permission_mode);
    let delegation = LocalDelegationRuntime::new(
        store.clone(),
        config.repo_root.clone(),
        Some(mcp_url),
        config.bearer_token.clone(),
        config.use_live_cli,
    )
    .with_max_permission_ceiling(config.max_permission_mode);
    let notifying = NotifyingDelegationBackend {
        inner: delegation,
        events_tx,
    };

    let mut mcp = McpServer::new(store.clone(), config.repo_root.clone(), mcp_auth)
        .with_delegation(Arc::new(notifying));
    if let Some(bridge) = config.preview_bridge.clone() {
        mcp = mcp.with_preview_bridge(bridge);
    }
    mcp
}

/// Headless Athena ADE orchestration daemon supporting concurrent multi-thread turns,
/// embedded MCP JSON-RPC 2.0, WebSocket event streaming, and a 24/7 automation scheduler.
#[derive(Clone)]
pub struct AthenaDaemon {
    pub store: AthenaStore,
    pub config: DaemonConfig,
    pub mcp: McpServer,
    pub recovery_report: RecoveryReport,
    pub recovery_report_summary: String,
    pub active_turns: Arc<Mutex<HashMap<String, Arc<AgentTurnHandle>>>>,
    pending_approvals: Arc<Mutex<HashMap<String, String>>>,
    events_tx: broadcast::Sender<DaemonEvent>,
    bound_addr: Arc<Mutex<SocketAddr>>,
    mcp_url: Arc<Mutex<String>>,
    preview_http: reqwest::Client,
    host_name: String,
}

impl AthenaDaemon {
    /// Creates a new headless daemon, running crash/orphan recovery against `store` immediately.
    pub fn new(store: AthenaStore, config: DaemonConfig) -> Result<Self> {
        let recovery_report = store
            .recover_orphaned_runtime_state()
            .context("recovering orphaned runtime state on daemon boot")?;
        let recovery_report_summary = format_recovery_summary(recovery_report);

        let (events_tx, _) = broadcast::channel(1024);
        let initial_mcp_url = format!("http://{}/mcp", config.bind_addr);
        let mcp = build_mcp_server(&store, &config, initial_mcp_url.clone(), events_tx.clone());
        let bound_addr = Arc::new(Mutex::new(config.bind_addr));
        let mcp_url = Arc::new(Mutex::new(initial_mcp_url));
        let preview_http = build_preview_http_client();
        let host_name = detect_host_name();

        Ok(Self {
            store,
            config,
            mcp,
            recovery_report,
            recovery_report_summary,
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            events_tx,
            bound_addr,
            mcp_url,
            preview_http,
            host_name,
        })
    }

    /// Returns the bound HTTP MCP endpoint URL (`http://<local_addr>/mcp`).
    pub fn mcp_url(&self) -> String {
        self.mcp_url.lock().expect("mcp_url mutex poisoned").clone()
    }

    /// Returns a live broadcast receiver for [`DaemonEvent`]s.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events_tx.subscribe()
    }

    /// Advertised capabilities of this daemon instance.
    pub fn capabilities(&self) -> DaemonCapabilities {
        DaemonCapabilities {
            version: env!("CARGO_PKG_VERSION").to_string(),
            mcp_enabled: true,
            checkpoints_enabled: true,
            acp_enabled: true,
            host_name: self.host_name.clone(),
        }
    }

    /// Builds a point-in-time [`DaemonSnapshot`] from the backing [`AthenaStore`].
    pub fn snapshot(&self) -> Result<DaemonSnapshot> {
        Ok(DaemonSnapshot {
            capabilities: self.capabilities(),
            projects: self.store.list_projects()?,
            threads: self.store.list_threads(None)?,
            environments: self.store.list_environments()?,
            automations: self.store.list_automations()?,
            recovery_report_summary: self.recovery_report_summary.clone(),
        })
    }

    /// Builds the `axum::Router` exposing `/api/health`, `/api/snapshot`, `/api/rpc`,
    /// `/api/preview/proxy`, `/mcp`, and `/ws`.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/api/health", get(health_handler))
            .route("/api/snapshot", get(snapshot_handler))
            .route("/api/rpc", post(rpc_handler))
            .route("/api/preview/proxy", get(preview_proxy_handler))
            .route("/mcp", post(mcp_handler))
            .route("/ws", get(ws_handler))
            .with_state(self.clone())
    }

    /// Binds `self.config.bind_addr` and starts serving HTTP, WebSocket, MCP, and scheduler tasks.
    pub async fn start(self) -> Result<DaemonServerHandle> {
        let listener = TcpListener::bind(self.config.bind_addr)
            .await
            .with_context(|| format!("binding AthenaDaemon on {}", self.config.bind_addr))?;
        self.start_on_listener(listener).await
    }

    /// Starts the daemon on an existing [`TcpListener`] (ideal for `127.0.0.1:0` in tests).
    pub async fn start_on_listener(mut self, listener: TcpListener) -> Result<DaemonServerHandle> {
        let addr = listener.local_addr().context("reading bound socket addr")?;
        let bound_mcp_url = format!("http://{addr}/mcp");
        {
            let mut guard = self.bound_addr.lock().expect("bound_addr mutex poisoned");
            *guard = addr;
        }
        {
            let mut guard = self.mcp_url.lock().expect("mcp_url mutex poisoned");
            *guard = bound_mcp_url.clone();
        }
        // Re-wire McpServer with the actual bound MCP URL so delegated subagents callback cleanly.
        self.mcp = build_mcp_server(
            &self.store,
            &self.config,
            bound_mcp_url,
            self.events_tx.clone(),
        );

        let app = self.router();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let daemon_for_handle = self.clone();
        let server_task = tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                warn!("AthenaDaemon HTTP server exited with error: {err}");
            }
        });

        let scheduler_task = if self.config.enable_scheduler {
            let sched_daemon = self.clone();
            Some(tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(30));
                // Avoid firing immediately on the exact millisecond of boot before clients settle.
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    if let Err(err) = sched_daemon.evaluate_automations_once().await {
                        warn!("Automation scheduler tick failed: {err}");
                    }
                }
            }))
        } else {
            None
        };

        info!("AthenaDaemon listening on http://{addr}");

        Ok(DaemonServerHandle {
            addr,
            daemon: daemon_for_handle,
            shutdown_tx: Some(shutdown_tx),
            server_task,
            scheduler_task,
        })
    }

    /// Dispatches a typed [`DaemonRequest`] and returns the serialized JSON payload.
    pub async fn handle_rpc(&self, req: DaemonRequest) -> Result<Value> {
        match req {
            DaemonRequest::GetSnapshot => Ok(serde_json::to_value(self.snapshot()?)?),
            DaemonRequest::ListThreads { project_id } => {
                let threads = self.store.list_threads(project_id.as_deref())?;
                Ok(serde_json::to_value(threads)?)
            }
            DaemonRequest::GetThreadItems { thread_id } => {
                if self.store.get_thread(&thread_id)?.is_none() {
                    bail!("Thread not found: {thread_id}");
                }
                let items = self.store.list_chat_items(&thread_id)?;
                Ok(serde_json::to_value(items)?)
            }
            DaemonRequest::CreateThread {
                project_id,
                title,
                create_worktree,
                base_branch,
                permission_mode,
            } => {
                let thread = self
                    .create_thread(
                        project_id,
                        title,
                        create_worktree,
                        base_branch,
                        permission_mode,
                    )
                    .await?;
                Ok(serde_json::to_value(thread)?)
            }
            DaemonRequest::SendTurn {
                thread_id,
                prompt,
                permission_mode,
                use_live_cli,
            } => {
                let effective = self
                    .send_turn(thread_id.clone(), prompt, permission_mode, use_live_cli)
                    .await?;
                Ok(json!({
                    "thread_id": thread_id,
                    "status": "started",
                    "effective_permission_mode": effective.label(),
                }))
            }
            DaemonRequest::SteerTurn { thread_id, prompt } => {
                let steered = self.steer_turn(&thread_id, &prompt)?;
                Ok(json!({
                    "thread_id": thread_id,
                    "steered": steered,
                    "queued": !steered,
                }))
            }
            DaemonRequest::CancelTurn { thread_id } => {
                let cancelled = self.cancel_turn(&thread_id);
                Ok(json!({
                    "thread_id": thread_id,
                    "cancelled": cancelled,
                }))
            }
            DaemonRequest::ResolveApproval {
                request_id,
                decision,
            } => {
                let forwarded = self.resolve_approval(&request_id, decision)?;
                Ok(json!({
                    "request_id": request_id,
                    "resolved": true,
                    "forwarded_to_active_turn": forwarded,
                }))
            }
            DaemonRequest::ListCheckpoints { thread_id } => {
                let cps = self.store.list_checkpoints(&thread_id)?;
                Ok(serde_json::to_value(cps)?)
            }
            DaemonRequest::RollbackCheckpoint { thread_id, git_ref } => {
                self.rollback_checkpoint(&thread_id, &git_ref).await?;
                Ok(json!({
                    "thread_id": thread_id,
                    "git_ref": git_ref,
                    "rolled_back": true,
                }))
            }
        }
    }

    /// Creates and persists a new [`Thread`], optionally allocating an isolated Git worktree.
    pub async fn create_thread(
        &self,
        project_id: String,
        title: String,
        create_worktree: bool,
        base_branch: Option<String>,
        permission_mode: Option<PermissionMode>,
    ) -> Result<Thread> {
        let title = title.trim().to_string();
        if title.is_empty() {
            bail!("Thread title cannot be empty");
        }
        let effective_mode = permission_mode
            .unwrap_or(self.config.max_permission_mode)
            .clamp_to_ceiling(self.config.max_permission_mode);

        let default_model = ModelRef::default_catalog()
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("default model catalog is empty"))?;

        let mut thread = Thread::new(project_id.clone(), title.clone(), default_model, "env-local");
        thread.permission_mode = effective_mode;

        if create_worktree {
            let repo_root = self.resolve_project_repo(&project_id);
            let slug = title.clone();
            let base = base_branch.clone();
            let wt = tokio::task::spawn_blocking(move || {
                GitWorktreeManager::create_chat_worktree(&repo_root, &slug, base.as_deref())
            })
            .await
            .context("joining worktree creation task")??;
            thread.worktree_path = Some(wt.path);
            thread.worktree_branch = wt.branch;
        }

        self.store.upsert_thread(&thread)?;
        Ok(thread)
    }

    /// Starts a concurrent agent turn for `thread_id`, preparing cross-provider handoff,
    /// capturing pre/post hidden Git checkpoints when in a Git repo, streaming events over `/ws`,
    /// and persisting results to [`AthenaStore`].
    pub async fn send_turn(
        &self,
        thread_id: String,
        prompt: String,
        permission_mode: Option<PermissionMode>,
        use_live_cli: bool,
    ) -> Result<PermissionMode> {
        if prompt.trim().is_empty() {
            bail!("Prompt cannot be empty");
        }

        let thread = self
            .store
            .get_thread(&thread_id)?
            .ok_or_else(|| anyhow!("Thread not found: {thread_id}"))?;

        {
            let active = self.active_turns.lock().expect("active_turns mutex poisoned");
            if active.contains_key(&thread_id) {
                bail!(
                    "Thread '{thread_id}' already has an active turn; use SteerTurn or CancelTurn"
                );
            }
        }

        let effective_mode = permission_mode
            .unwrap_or(thread.permission_mode)
            .clamp_to_ceiling(self.config.max_permission_mode);

        let prior_items = self.store.list_chat_items(&thread_id)?;
        let prepared_handoff = ContextHandoffBuilder::prepare_for_provider(
            &thread,
            &prior_items,
            thread.active_model.provider,
            DEFAULT_HANDOFF_TOKEN_BUDGET,
        );

        let conversation_messages: Vec<(String, String)> = prior_items
            .iter()
            .filter_map(|item| match &item.kind {
                ChatItemKind::UserMessage { text } => Some(("user".to_string(), text.clone())),
                ChatItemKind::AssistantMessage { text, .. } => {
                    Some(("assistant".to_string(), text.clone()))
                }
                _ => None,
            })
            .collect();

        let user_item = self.store.append_chat_item(
            &thread_id,
            ChatItemKind::UserMessage {
                text: prompt.clone(),
            },
        )?;

        let cwd = self.resolve_thread_cwd(&thread);
        let pre_checkpoint_ref = self
            .try_capture_checkpoint(&thread_id, user_item.seq, "pre", &cwd, None)
            .await;

        let mcp_url = self.mcp_url();

        let mut instruction_ctx =
            OrchestrationInstructionContext::for_model(&thread.active_model, effective_mode);
        instruction_ctx.thread_id = Some(thread_id.clone());
        instruction_ctx.worktree_branch = thread.worktree_branch.clone();
        instruction_ctx.has_athena_mcp = true;
        instruction_ctx.has_browser_tools = self.config.preview_bridge.is_some();
        instruction_ctx.has_device_tools = true;
        instruction_ctx.is_delegated_child = false;
        instruction_ctx.mcp_cli_fallback = Some("athena mcp-call".into());

        let instruction_sections = build_orchestration_sections(&instruction_ctx);
        let system_instructions = build_system_prompt(&instruction_ctx);

        let turn_req = TurnRequest {
            model: thread.active_model.clone(),
            prompt,
            cwd: cwd.clone(),
            conversation_id: thread.conversation_id_for(thread.active_model.provider),
            permission_mode: effective_mode,
            history_prefix: prepared_handoff.map(|h| h.prompt_prefix),
            conversation_messages,
            use_live_cli,
            mcp_server_url: Some(mcp_url),
        };
        let turn_extras = TurnExtras {
            mcp_bearer_token: self.config.bearer_token.clone(),
            system_instructions,
            instruction_sections,
            instruction_context: Some(instruction_ctx),
            is_delegated_child: false,
            provider_instance: None,
        };

        let mut handle = AgentRunner::start_turn_configured(turn_req, turn_extras);
        let (_dummy_tx, dummy_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut rx = std::mem::replace(&mut handle.rx, dummy_rx);
        let handle = Arc::new(handle);

        {
            let mut active = self.active_turns.lock().expect("active_turns mutex poisoned");
            active.insert(thread_id.clone(), handle);
        }

        let daemon = self.clone();
        let tid = thread_id.clone();
        let mut thread_state = thread;
        let provider = thread_state.active_model.provider;
        let model_display = thread_state.active_model.display_name.clone();

        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::Started { model, .. } => {
                        let _ = daemon.events_tx.send(DaemonEvent::TurnStarted {
                            thread_id: tid.clone(),
                            model,
                        });
                    }
                    AgentEvent::PermissionModeApplied(_)
                    | AgentEvent::ThinkingDelta(_)
                    | AgentEvent::ToolNotice(_) => {}
                    AgentEvent::TextDelta(delta) => {
                        let _ = daemon.events_tx.send(DaemonEvent::TextDelta {
                            thread_id: tid.clone(),
                            delta,
                        });
                    }
                    AgentEvent::ToolCall { name, summary } => {
                        let _ = daemon.store.append_chat_item(
                            &tid,
                            ChatItemKind::ToolCall {
                                tool_name: name.clone(),
                                summary: summary.clone(),
                                status: "running".into(),
                            },
                        );
                        let _ = daemon.events_tx.send(DaemonEvent::ToolCall {
                            thread_id: tid.clone(),
                            name,
                            summary,
                        });
                    }
                    AgentEvent::ApprovalRequested {
                        request_id,
                        tool_name,
                        summary,
                        options,
                    } => {
                        {
                            let mut pending = daemon
                                .pending_approvals
                                .lock()
                                .expect("pending_approvals mutex poisoned");
                            pending.insert(request_id.clone(), tid.clone());
                        }
                        let stored = StoredApprovalRequest {
                            id: request_id.clone(),
                            thread_id: tid.clone(),
                            tool_name: tool_name.clone(),
                            summary: summary.clone(),
                            options: options.clone(),
                            decision: ApprovalDecision::Pending,
                            subagent_role: None,
                            created_at: Utc::now(),
                            resolved_at: None,
                        };
                        let _ = daemon.store.upsert_approval_request(&stored);
                        let _ = daemon.store.append_chat_item(
                            &tid,
                            ChatItemKind::ApprovalRequest {
                                request_id: request_id.clone(),
                                tool_name: tool_name.clone(),
                                summary: summary.clone(),
                                options: options.clone(),
                                decision: ApprovalDecision::Pending,
                                subagent_role: None,
                            },
                        );
                        let _ = daemon.events_tx.send(DaemonEvent::ApprovalRequested {
                            thread_id: tid.clone(),
                            request_id,
                            tool_name,
                            summary,
                            options,
                        });
                    }
                    AgentEvent::ConversationId(cid) => {
                        thread_state.set_conversation_id_for(provider, cid);
                        thread_state.updated_at = Utc::now();
                        let _ = daemon.store.upsert_thread(&thread_state);
                    }
                    AgentEvent::Usage {
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    } => {
                        let _ = daemon.store.record_usage_delta(
                            provider,
                            u64::from(input_tokens).saturating_add(u64::from(output_tokens)),
                            cost_usd,
                        );
                    }
                    AgentEvent::Completed {
                        full_text,
                        tokens_est,
                    } => {
                        let assistant_seq = match daemon.store.append_chat_item(
                            &tid,
                            ChatItemKind::AssistantMessage {
                                text: full_text.clone(),
                                model_display: model_display.clone(),
                                tokens: tokens_est,
                            },
                        ) {
                            Ok(item) => item.seq,
                            Err(err) => {
                                warn!("Failed to persist assistant message for {tid}: {err}");
                                user_item.seq + 1
                            }
                        };

                        thread_state.mark_provider_seen_seq(provider, assistant_seq);
                        thread_state.context.history_tokens = thread_state
                            .context
                            .history_tokens
                            .saturating_add(tokens_est);
                        thread_state.updated_at = Utc::now();
                        let _ = daemon.store.upsert_thread(&thread_state);

                        let _ = daemon
                            .try_capture_checkpoint(
                                &tid,
                                assistant_seq,
                                "post",
                                &cwd,
                                pre_checkpoint_ref.as_deref(),
                            )
                            .await;

                        let _ = daemon.events_tx.send(DaemonEvent::TurnCompleted {
                            thread_id: tid.clone(),
                            full_text,
                        });
                    }
                    AgentEvent::UsageLimit { reset_at, message } => {
                        let note = match &reset_at {
                            Some(ts) if !ts.trim().is_empty() => {
                                format!("Usage limit reached (resets at {ts}): {message}")
                            }
                            _ => format!("Usage limit reached: {message}"),
                        };
                        warn!("Usage limit hit on thread {tid}: {note}");
                        let _ = daemon.store.append_chat_item(
                            &tid,
                            ChatItemKind::AssistantMessage {
                                text: note.clone(),
                                model_display: model_display.clone(),
                                tokens: 0,
                            },
                        );
                        let _ = daemon.events_tx.send(DaemonEvent::UsageLimit {
                            thread_id: tid.clone(),
                            reset_at,
                            message,
                        });
                        let _ = daemon.events_tx.send(DaemonEvent::TurnError {
                            thread_id: tid.clone(),
                            error: note,
                        });
                    }
                    AgentEvent::Error(error) => {
                        let _ = daemon.events_tx.send(DaemonEvent::TurnError {
                            thread_id: tid.clone(),
                            error,
                        });
                    }
                }
            }

            {
                let mut active = daemon
                    .active_turns
                    .lock()
                    .expect("active_turns mutex poisoned");
                active.remove(&tid);
            }
            {
                let mut pending = daemon
                    .pending_approvals
                    .lock()
                    .expect("pending_approvals mutex poisoned");
                pending.retain(|_, owner| owner != &tid);
            }
        });

        Ok(effective_mode)
    }

    /// Steers a live active turn mid-flight; if no turn is currently running on `thread_id`,
    /// persists a `FollowUpMode::Steer` entry in `AthenaStore`'s follow-up queue.
    /// Returns `true` if delivered immediately to an active turn, `false` if queued.
    pub fn steer_turn(&self, thread_id: &str, message: &str) -> Result<bool> {
        let handle_opt = {
            let active = self.active_turns.lock().expect("active_turns mutex poisoned");
            active.get(thread_id).cloned()
        };
        if let Some(handle) = handle_opt {
            handle.steer(message);
            return Ok(true);
        }

        if self.store.get_thread(thread_id)?.is_none() {
            bail!("Thread not found: {thread_id}");
        }
        let queued = QueuedMessage {
            id: Uuid::new_v4().to_string(),
            thread_id: thread_id.to_string(),
            prompt: message.to_string(),
            mode: FollowUpMode::Steer,
            created_at: Utc::now(),
            dispatched: false,
        };
        self.store.enqueue_follow_up(&queued)?;
        Ok(false)
    }

    /// Cancels a live active turn for `thread_id`. Returns `true` if a live turn was signalled.
    pub fn cancel_turn(&self, thread_id: &str) -> bool {
        let handle_opt = {
            let active = self.active_turns.lock().expect("active_turns mutex poisoned");
            active.get(thread_id).cloned()
        };
        if let Some(handle) = handle_opt {
            handle.cancel();
            true
        } else {
            false
        }
    }

    /// Persists an approval decision and forwards it to the owning live turn handle if active.
    pub fn resolve_approval(&self, request_id: &str, decision: ApprovalDecision) -> Result<bool> {
        self.store
            .resolve_approval_request(request_id, &decision)?;

        let owner_thread = {
            let mut pending = self
                .pending_approvals
                .lock()
                .expect("pending_approvals mutex poisoned");
            pending.remove(request_id)
        };

        let active_handles: Vec<Arc<AgentTurnHandle>> = {
            let active = self.active_turns.lock().expect("active_turns mutex poisoned");
            if let Some(ref tid) = owner_thread {
                active.get(tid).cloned().into_iter().collect()
            } else {
                active.values().cloned().collect()
            }
        };

        let forwarded = !active_handles.is_empty();
        for handle in active_handles {
            handle.respond_approval(request_id, decision.clone());
        }
        Ok(forwarded)
    }

    /// Restores the working tree of `thread_id` to `git_ref` and marks the checkpoint rolled back.
    pub async fn rollback_checkpoint(&self, thread_id: &str, git_ref: &str) -> Result<()> {
        let thread = self
            .store
            .get_thread(thread_id)?
            .ok_or_else(|| anyhow!("Thread not found: {thread_id}"))?;

        let stored_cwd = self
            .store
            .list_checkpoints(thread_id)?
            .into_iter()
            .find(|cp| cp.git_ref == git_ref)
            .map(|cp| PathBuf::from(cp.cwd))
            .filter(|p| p.is_dir());

        let cwd = stored_cwd.unwrap_or_else(|| self.resolve_thread_cwd(&thread));
        let ref_owned = git_ref.to_string();

        tokio::task::spawn_blocking(move || {
            CheckpointManager::restore_checkpoint(&cwd, &ref_owned)
        })
        .await
        .context("joining checkpoint restore task")??;

        self.store.mark_checkpoint_rolled_back(git_ref)?;
        Ok(())
    }

    /// Evaluates all stored automations once, executing due rules and broadcasting
    /// [`DaemonEvent::AutomationFired`] for each rule that ran. Returns the number fired.
    pub async fn evaluate_automations_once(&self) -> Result<usize> {
        let automations = self.store.list_automations()?;
        let now = Utc::now();
        let mut fired = 0usize;

        for mut auto in automations {
            let trigger = TriggerKind::from_parts(&auto.trigger_kind, &auto.schedule_expr);
            let action = AutomationAction::from_parts(&auto.action_kind, &auto.action_payload);

            // Prevent cron rules from firing multiple times within the same UTC minute.
            if matches!(trigger, TriggerKind::Cron(_))
                && let Some(last) = auto.last_run_at
                && last.date_naive() == now.date_naive()
                && last.hour() == now.hour()
                && last.minute() == now.minute()
            {
                continue;
            }

            let rule = AutomationRule {
                id: auto.id.clone(),
                name: auto.name.clone(),
                trigger,
                action: action.clone(),
                enabled: auto.enabled,
                last_run_at: auto.last_run_at,
            };

            if !AutomationScheduler::is_due(&rule, now) {
                continue;
            }

            let status = self.execute_automation_action(&auto.name, action).await;
            auto.last_run_at = Some(now);
            auto.last_status = Some(status.clone());
            self.store.upsert_automation(&auto)?;

            let _ = self.events_tx.send(DaemonEvent::AutomationFired {
                automation_id: auto.id,
                name: auto.name,
                status,
            });
            fired += 1;
        }

        Ok(fired)
    }

    async fn execute_automation_action(&self, name: &str, action: AutomationAction) -> String {
        match action {
            AutomationAction::RunShellCommand { command } => {
                let output = tokio::process::Command::new("sh")
                    .args(["-lc", &command])
                    .current_dir(&self.config.repo_root)
                    .output()
                    .await;
                match output {
                    Ok(out) if out.status.success() => "ok".to_string(),
                    Ok(out) => format!("failed (exit {:?})", out.status.code()),
                    Err(err) => format!("error: {err}"),
                }
            }
            AutomationAction::SyncEnvironments => "synced".to_string(),
            AutomationAction::LaunchSubagent { brief }
            | AutomationAction::LaunchSwarm { brief } => {
                let post = StoredTeamworkPost {
                    id: Uuid::new_v4().to_string(),
                    author: "scheduler".into(),
                    mentions: Vec::new(),
                    group_tag: Some("automation".into()),
                    body: format!("[{name}] {brief}"),
                    created_at: Utc::now(),
                };
                match self.store.append_teamwork_post(&post) {
                    Ok(()) => "dispatched".to_string(),
                    Err(err) => format!("error: {err}"),
                }
            }
            AutomationAction::RunAgentPrompt { prompt }
            | AutomationAction::AgentPrompt { prompt } => {
                let post = StoredTeamworkPost {
                    id: Uuid::new_v4().to_string(),
                    author: "scheduler".into(),
                    mentions: Vec::new(),
                    group_tag: Some("automation".into()),
                    body: format!("[{name}] Scheduled prompt: {prompt}"),
                    created_at: Utc::now(),
                };
                match self.store.append_teamwork_post(&post) {
                    Ok(()) => "scheduled".to_string(),
                    Err(err) => format!("error: {err}"),
                }
            }
        }
    }

    async fn try_capture_checkpoint(
        &self,
        thread_id: &str,
        turn_seq: i64,
        phase: &str,
        cwd: &Path,
        previous_ref_override: Option<&str>,
    ) -> Option<String> {
        let cwd_buf = cwd.to_path_buf();
        let is_repo = tokio::task::spawn_blocking(move || GitWorktreeManager::is_git_repo(&cwd_buf))
            .await
            .unwrap_or(false);
        if !is_repo {
            return None;
        }

        let prev_ref = previous_ref_override.map(str::to_string).or_else(|| {
            self.store
                .list_checkpoints(thread_id)
                .ok()
                .and_then(|list| list.last().map(|c| c.git_ref.clone()))
        });
        let ref_name = format!(
            "{}/{phase}-turn-{turn_seq}",
            sanitize_ref_segment(thread_id)
        );
        let cwd_for_cap = cwd.to_path_buf();
        let prev_clone = prev_ref.clone();
        let cap_res = tokio::task::spawn_blocking(move || {
            CheckpointManager::capture_checkpoint(&cwd_for_cap, &ref_name, prev_clone.as_deref())
        })
        .await;

        match cap_res {
            Ok(Ok(snapshot)) => {
                let stored = StoredCheckpoint {
                    id: Uuid::new_v4().to_string(),
                    thread_id: thread_id.to_string(),
                    turn_seq,
                    git_ref: snapshot.git_ref.clone(),
                    cwd: cwd.to_string_lossy().to_string(),
                    files_changed: snapshot.files_changed.clone(),
                    rolled_back: false,
                    created_at: Utc::now(),
                };
                let _ = self.store.upsert_checkpoint(&stored);
                let _ = self.store.append_chat_item(
                    thread_id,
                    ChatItemKind::Checkpoint {
                        checkpoint_ref: snapshot.git_ref.clone(),
                        turn_seq,
                        files_changed: snapshot.files_changed.clone(),
                        rolled_back: false,
                    },
                );
                let _ = self.events_tx.send(DaemonEvent::CheckpointCaptured {
                    thread_id: thread_id.to_string(),
                    git_ref: snapshot.git_ref.clone(),
                    files_changed: snapshot.files_changed,
                });
                Some(snapshot.git_ref)
            }
            Ok(Err(err)) => {
                debug!("Skipping {phase} checkpoint for thread {thread_id}: {err}");
                None
            }
            Err(err) => {
                debug!("Checkpoint task join failed for thread {thread_id}: {err}");
                None
            }
        }
    }

    fn resolve_project_repo(&self, project_id: &str) -> PathBuf {
        if let Ok(projects) = self.store.list_projects()
            && let Some(proj) = projects.into_iter().find(|p| p.id == project_id)
        {
            let p = PathBuf::from(&proj.root_path);
            if p.is_dir() && GitWorktreeManager::is_git_repo(&p) {
                return p;
            }
        }
        self.config.repo_root.clone()
    }

    fn resolve_thread_cwd(&self, thread: &Thread) -> PathBuf {
        if let Some(ref wt) = thread.worktree_path {
            let p = PathBuf::from(wt);
            if p.is_dir() {
                return p;
            }
        }
        if let Ok(projects) = self.store.list_projects()
            && let Some(proj) = projects.into_iter().find(|p| p.id == thread.project_id)
        {
            let p = PathBuf::from(&proj.root_path);
            if p.is_dir() {
                return p;
            }
        }
        self.config.repo_root.clone()
    }

    fn verify_http_auth(&self, headers: &HeaderMap) -> bool {
        let auth_header = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        self.mcp.auth.verify_bearer(auth_header)
    }
}

async fn health_handler(State(daemon): State<AthenaDaemon>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        capabilities: daemon.capabilities(),
    })
}

async fn snapshot_handler(
    State(daemon): State<AthenaDaemon>,
    headers: HeaderMap,
) -> Response {
    if !daemon.verify_http_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(DaemonRpcResponse::err("Unauthorized: invalid or missing bearer token")),
        )
            .into_response();
    }
    match daemon.snapshot() {
        Ok(snap) => (StatusCode::OK, Json(snap)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(DaemonRpcResponse::err(err.to_string())),
        )
            .into_response(),
    }
}

async fn rpc_handler(
    State(daemon): State<AthenaDaemon>,
    headers: HeaderMap,
    Json(req): Json<DaemonRequest>,
) -> Response {
    if !daemon.verify_http_auth(&headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(DaemonRpcResponse::err("Unauthorized: invalid or missing bearer token")),
        )
            .into_response();
    }
    match daemon.handle_rpc(req).await {
        Ok(data) => (StatusCode::OK, Json(DaemonRpcResponse::ok(data))).into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(DaemonRpcResponse::err(err.to_string())),
        )
            .into_response(),
    }
}

async fn mcp_handler(
    State(daemon): State<AthenaDaemon>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let resp = daemon
        .mcp
        .handle_json_rpc_authorized(payload, auth_header)
        .await;
    let is_unauth = resp
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(|c| c.as_i64())
        == Some(-32001);
    let status = if is_unauth {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    (status, Json(resp)).into_response()
}

#[derive(Debug, Deserialize, Default)]
struct PreviewProxyQuery {
    url: Option<String>,
    token: Option<String>,
}

async fn preview_proxy_handler(
    State(daemon): State<AthenaDaemon>,
    headers: HeaderMap,
    Query(query): Query<PreviewProxyQuery>,
) -> Response {
    let header_ok = daemon.verify_http_auth(&headers);
    let query_ok = query.token.as_deref().is_some_and(|tok| {
        let synth = format!("Bearer {tok}");
        daemon.mcp.auth.verify_bearer(Some(&synth))
    });
    if !header_ok && !query_ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(DaemonRpcResponse::err("Unauthorized: invalid or missing bearer token")),
        )
            .into_response();
    }
    let target = query.url.as_deref().unwrap_or("");
    proxy_loopback_preview(&daemon.preview_http, target).await
}

#[derive(Debug, Deserialize, Default)]
struct WsQuery {
    token: Option<String>,
}

async fn ws_handler(
    State(daemon): State<AthenaDaemon>,
    headers: HeaderMap,
    Query(query): Query<WsQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    let header_ok = daemon.verify_http_auth(&headers);
    let query_ok = query.token.as_deref().is_some_and(|tok| {
        let synth = format!("Bearer {tok}");
        daemon.mcp.auth.verify_bearer(Some(&synth))
    });
    if !header_ok && !query_ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(DaemonRpcResponse::err("Unauthorized: invalid or missing bearer token")),
        )
            .into_response();
    }
    ws.on_upgrade(move |socket| handle_ws_socket(daemon, socket))
}

async fn handle_ws_socket(daemon: AthenaDaemon, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut event_rx = daemon.subscribe_events();

    loop {
        tokio::select! {
            ev_res = event_rx.recv() => {
                match ev_res {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev)
                            && ws_tx.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        debug!("WebSocket client lagged by {skipped} daemon events");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let resp = match serde_json::from_str::<DaemonRequest>(text.as_str()) {
                            Ok(req) => match daemon.handle_rpc(req).await {
                                Ok(data) => DaemonRpcResponse::ok(data),
                                Err(err) => DaemonRpcResponse::err(err.to_string()),
                            },
                            Err(err) => DaemonRpcResponse::err(format!("Invalid DaemonRequest: {err}")),
                        };
                        if let Ok(encoded) = serde_json::to_string(&resp)
                            && ws_tx.send(Message::Text(encoded.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

fn format_recovery_summary(report: RecoveryReport) -> String {
    if report.retired_subagents == 0
        && report.retired_swarm_workers == 0
        && report.settled_approvals == 0
    {
        "Clean boot (0 orphaned runtime records)".to_string()
    } else {
        format!(
            "Recovered {} orphaned subagent(s), {} swarm worker(s), {} pending approval(s)",
            report.retired_subagents, report.retired_swarm_workers, report.settled_approvals
        )
    }
}

fn sanitize_ref_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "thread".to_string()
    } else {
        cleaned
    }
}

fn detect_host_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".to_string())
}
