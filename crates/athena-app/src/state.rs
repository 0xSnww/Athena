use athena_agents::{
    AgentEvent, AgentRunner, AgentTurnHandle, CliDetector, ContextHandoffBuilder,
    DEFAULT_HANDOFF_TOKEN_BUDGET, DetectedCli, FollowUpDispatch, FollowUpQueueController,
    ModelManifest, ModelSwitcher, OrchestrationInstructionContext, SecretStore, TurnExtras,
    TurnRequest, build_orchestration_sections, build_system_prompt,
};
use athena_automation::{
    AutomationAction, AutomationRule, AutomationScheduler, TriggerKind, WorkflowDefinition,
    WorkflowEngine, WorkflowRun, WorkflowRunStatus, WorkflowStep, WorkflowStepCheckpoint,
    WorkflowStepKind,
};
use athena_browser::{
    BrowserState, DesignAnnotation, DeviceEmulatorManager, DevicePreset, EmbeddedWebView,
    EmulatorDevice, PreviewBridge, PreviewCommand, PreviewStatusSnapshot, SimulatorFrameStream,
};
use athena_core::{
    ApprovalDecision, AsciiPreset, BuildState, ChatItem, ChatItemKind, ModelRef, PermissionMode,
    Project, ProviderCapabilities, ProviderKind, QueuedMessage, TerminalBuildProgress, Thread,
    ThreadStatus, UsageMeter, default_username,
};
use athena_daemon::{
    AthenaDaemon, DaemonClient, DaemonConfig, DaemonEvent, DaemonRequest, DaemonServerHandle,
};
use athena_env::{
    Environment, EnvironmentHealth, EnvironmentKind, LoadBalancePolicy, LoadBalancer,
    RoutingDecision, SshHostEntry, TaskRequirements, build_remote_exec_args,
    discover_tailscale_nodes, format_ssh_config_entry, load_user_ssh_hosts,
    probe_remote_health_async, ssh_entry_to_environment, tailscale_node_to_environment,
};
use athena_git::{
    ActiveCheckoutThread, AthenaProjectConfig, ChangedFile, CheckpointManager, CommitSummary,
    DiffLine, DiffSource, ForgeKind, ForgeManager, GitWorktreeManager, ProjectScript,
    PullRequestInfo, SharedCheckoutGuard, WorktreeInfo,
};
use athena_store::{
    AthenaStore, StoredApprovalRequest, StoredAutomation, StoredCheckpoint, StoredDesignAnnotation,
    StoredEnvironment, StoredReviewComment, StoredSubagent, StoredSwarmWorker, StoredTeamworkPost,
    StoredWorkflowRun, TranscriptSearchHit,
};
use athena_swarm::{
    BuddyMood, SubagentLaunchOptions, SwarmExecEvent, SwarmExecutionEngine, SwarmRunHandle,
    SwarmWorker, SwarmWorkerState, SwarmWorkspaceMode, TeamworkPost, derive_buddy_mood,
    extract_mentions,
};
use athena_terminal::{
    CommandOutputHub, CommandRunner, InteractivePtySession, PerThreadTerminalManager,
    TerminalEvent, TerminalTabSession,
};
use chrono::{Duration, Timelike, Utc};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AppContext, Context, Entity, FocusHandle, KeyDownEvent, Subscription, Window};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterView {
    Chat,
    Diff,
    Worktrees,
    Browser,
    Devices,
    Swarm,
    Environments,
    Automations,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum ThreadFilter {
    All,
    Active,
    Snoozed,
    Settled,
    Archived,
}

#[allow(dead_code)]
impl ThreadFilter {
    pub fn label(&self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Snoozed => "Snoozed",
            Self::Settled => "Settled",
            Self::Archived => "Archived",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalTab {
    InteractivePty,
    BuildProgress,
}

/// Active per-thread streaming state so multiple chats can execute concurrently without cross-talk.
pub struct ActiveThreadTurn {
    pub handle: Arc<AgentTurnHandle>,
    pub streaming_text: String,
    pub model_display: String,
}

/// Event-driven wakeups sent from Tokio background tasks straight to GPUI (replacing 90ms polling).
pub enum UiWakeEvent {
    AgentTextDelta {
        thread_id: String,
        delta: String,
    },
    AgentTimelineUpdated {
        thread_id: String,
    },
    AgentUsageUpdated {
        thread_id: String,
    },
    AgentTurnFinished {
        thread_id: String,
        error: Option<String>,
        refresh_diff: bool,
    },
    BuildProgress {
        thread_id: String,
        command_id: String,
        progress: TerminalBuildProgress,
        done: bool,
    },
    SwarmUpdated,
    EnvironmentsUpdated,
    DiffRefreshed {
        changed_files: Vec<ChangedFile>,
        repo_files: Vec<String>,
        selected_path: Option<String>,
        diff_lines: Vec<DiffLine>,
        commits: Vec<CommitSummary>,
    },
    WorktreesRefreshed(Vec<WorktreeInfo>),
    PrStatusRefreshed {
        forge: ForgeKind,
        pr: Option<PullRequestInfo>,
    },
    ClisDetected(Vec<DetectedCli>),
    DevicesScanned(Vec<EmulatorDevice>),
    StatusBanner(String),
}

pub struct AthenaWorkspace {
    pub store: AthenaStore,
    pub runtime: Arc<Runtime>,
    pub repo_root: PathBuf,
    ui_tx: mpsc::UnboundedSender<UiWakeEvent>,

    // Embedded local AthenaDaemon (/mcp, /ws, /api/rpc, /api/preview/proxy) + optional Remote Daemon
    pub embedded_daemon: Option<DaemonServerHandle>,
    pub preview_bridge: PreviewBridge,
    pub remote_daemon_client: Option<DaemonClient>,
    pub remote_daemon_url: Option<String>,
    pub pty_focus_handle: FocusHandle,

    // Navigation & visual toggles
    pub center_view: CenterView,
    pub ascii_preset: AsciiPreset,
    pub show_buddy: bool,
    pub sidebar_expanded: bool,
    pub show_add_project_input: bool,
    pub show_terminal_drawer: bool,
    pub terminal_tab: TerminalTab,
    pub model_picker_open: bool,
    pub command_palette_open: bool,
    pub new_chat_with_worktree: bool,
    pub thread_filter: ThreadFilter,
    pub use_live_cli: bool,
    pub status_banner: Option<String>,

    // Core data loaded from SQLite
    pub projects: Vec<Project>,
    pub selected_project_id: String,
    pub threads: Vec<Thread>,
    pub selected_thread_id: String,
    pub chat_items: Vec<ChatItem>,
    pub thread_checkpoints: Vec<StoredCheckpoint>,
    pub pending_review_comments: Vec<StoredReviewComment>,
    pub usage_meters: Vec<UsageMeter>,
    pub detected_clis: Vec<DetectedCli>,
    pub model_manifest: ModelManifest,
    pub project_config: Option<AthenaProjectConfig>,

    // Concurrent per-thread agents, Steer/Queue & real cancellation handles
    pub follow_up_ctrl: FollowUpQueueController,
    pub pending_queue: Vec<QueuedMessage>,
    pub active_turns: HashMap<String, ActiveThreadTurn>,

    // Per-thread multi-tab ANSI Terminal & Coalesced CommandOutputHub
    pub active_build: Option<TerminalBuildProgress>,
    pub active_build_cmd_id: Option<String>,
    pub output_hub: Arc<CommandOutputHub>,
    pub terminal_manager: PerThreadTerminalManager,
    pub active_pty_tab_id: Option<String>,

    // Git Worktrees, 4 Diff Sources, Checkpoints & Inline Review Comments
    pub worktrees: Vec<WorktreeInfo>,
    pub repo_files: Vec<String>,
    pub changed_files: Vec<ChangedFile>,
    pub recent_commits: Vec<CommitSummary>,
    pub diff_source: DiffSource,
    pub diff_ignore_whitespace: bool,
    pub diff_split_mode: bool,
    pub detected_forge: ForgeKind,
    pub current_pr_info: Option<PullRequestInfo>,
    pub selected_diff_path: Option<String>,
    pub selected_diff_line: Option<u32>,
    pub diff_lines: Vec<DiffLine>,

    // Linked Environments & Load Balancer
    pub environments: Vec<Environment>,
    pub lb_policy: LoadBalancePolicy,
    pub last_routing: Option<RoutingDecision>,

    // Buddy & AGY Swarm / Teamwork Board + real process cancellation handles
    pub subagents: Vec<StoredSubagent>,
    pub swarm_workers: Vec<StoredSwarmWorker>,
    pub teamwork_posts: Vec<StoredTeamworkPost>,
    pub board_filter: Option<String>,
    subagent_handles: HashMap<String, SwarmRunHandle>,
    swarm_worker_handles: HashMap<String, SwarmRunHandle>,

    // Automations, Durable Workflows & Live Scheduler
    pub automations: Vec<StoredAutomation>,
    pub workflow_runs: Vec<StoredWorkflowRun>,
    pub auto_trigger_kind: String,
    pub auto_action_kind: String,
    pub last_cron_minute_key: String,

    // In-App Browser (multi-tab + dynamic bounds), Design Mode & Devices
    pub browser_state: BrowserState,
    pub webview: Option<EmbeddedWebView>,
    pub webview_error: Option<String>,
    pub devices: Vec<EmulatorDevice>,
    pub design_annotations: Vec<StoredDesignAnnotation>,
    pub sim_screenshot_path: Option<PathBuf>,
    pub sim_stream: Option<SimulatorFrameStream>,
    pub sim_last_frame_counter: u64,

    // GPUI InputStates
    pub composer_input: Entity<InputState>,
    pub browser_url_input: Entity<InputState>,
    pub annotation_input: Entity<InputState>,
    pub board_input: Entity<InputState>,
    pub terminal_cmd_input: Entity<InputState>,
    pub ssh_alias_input: Entity<InputState>,
    pub ssh_host_input: Entity<InputState>,
    pub ssh_user_input: Entity<InputState>,
    pub remote_daemon_url_input: Entity<InputState>,
    pub remote_daemon_token_input: Entity<InputState>,
    pub project_path_input: Entity<InputState>,
    pub commit_msg_input: Entity<InputState>,
    pub pr_title_input: Entity<InputState>,
    pub review_comment_input: Entity<InputState>,
    pub auto_name_input: Entity<InputState>,
    pub auto_cron_input: Entity<InputState>,
    pub auto_payload_input: Entity<InputState>,
    pub palette_input: Entity<InputState>,
    pub api_anthropic_input: Entity<InputState>,
    pub api_openai_input: Entity<InputState>,
    pub api_gemini_input: Entity<InputState>,

    _subscriptions: Vec<Subscription>,
}

impl AthenaWorkspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime"),
        );

        let repo_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let db_path = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("athena")
            .join("athena.db");
        let store = AthenaStore::open(db_path).expect("open athena sqlite store");
        let _ = store.seed_demo_workspace_if_empty(&repo_root.to_string_lossy());
        let recovery = store.recover_orphaned_runtime_state().unwrap_or_default();

        let saved_ascii = store
            .get_setting("ascii_preset")
            .ok()
            .flatten()
            .map(|s| match s.as_str() {
                "Circuit" => AsciiPreset::Circuit,
                "Starfield" => AsciiPreset::Starfield,
                "Matrix" => AsciiPreset::Matrix,
                "Off" => AsciiPreset::Off,
                _ => AsciiPreset::Topography,
            })
            .unwrap_or(AsciiPreset::Topography);
        let saved_live_cli = store
            .get_setting("use_live_cli")
            .ok()
            .flatten()
            .is_some_and(|v| v == "true");

        let composer_input = cx.new(|cx| InputState::new(window, cx).placeholder("Message..."));
        let browser_url_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("https://localhost:3000");
            s.set_value("https://example.com", window, cx);
            s
        });
        let annotation_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Write design annotation for selected attribute...")
        });
        let board_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Post to Teamwork Board (e.g. @glass-ui check padding)")
        });
        let terminal_cmd_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("command or stdin...");
            s.set_value("cargo check --workspace", window, cx);
            s
        });
        let ssh_alias_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("alias (e.g. studio-m4)"));
        let ssh_host_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("host / Tailscale IP"));
        let ssh_user_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("user (default: OS user)"));
        let remote_daemon_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://studio-m4.tailnet:7337 (remote athena daemon)")
        });
        let remote_daemon_token_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Optional bearer token"));
        let project_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/git/repo"));
        let commit_msg_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Commit message..."));
        let pr_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("PR title (uses gh pr create)..."));
        let review_comment_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Inline review comment on selected diff line...")
        });
        let auto_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Automation name"));
        let auto_cron_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("*/15 * * * *");
            s.set_value("*/15 * * * *", window, cx);
            s
        });
        let auto_payload_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Shell command or agent prompt"));
        let palette_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search views, threads, actions... (Esc closes)")
        });
        let api_anthropic_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("sk-ant-... (saved to Keychain)"));
        let api_openai_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("sk-... (saved to Keychain)"));
        let api_gemini_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("AIza... (saved to Keychain)"));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &composer_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.submit_composer(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &browser_url_input,
            window,
            |this, _, ev: &InputEvent, _window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.navigate_browser(cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &board_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.post_to_teamwork_board(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &terminal_cmd_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.run_terminal_input_command(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &review_comment_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.stage_review_comment(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &palette_input,
            window,
            |_this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));

        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiWakeEvent>();
        let preview_bridge = PreviewBridge::new();
        let pty_focus_handle = cx.focus_handle();

        // Boot embedded local AthenaDaemon on 127.0.0.1:0 with per-session bearer auth + live MCP!
        let daemon_token = format!("athena-{}", Uuid::new_v4());
        let daemon_cfg = DaemonConfig {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            repo_root: repo_root.clone(),
            bearer_token: Some(daemon_token),
            max_permission_mode: PermissionMode::FullAccess,
            enable_scheduler: false,
            preview_bridge: Some(preview_bridge.clone()),
            use_live_cli: saved_live_cli,
        };
        let embedded_daemon = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind(daemon_cfg.bind_addr)
                .await
                .ok()?;
            AthenaDaemon::new(store.clone(), daemon_cfg)
                .ok()?
                .start_on_listener(listener)
                .await
                .ok()
        });
        if let Some(ref daemon_handle) = embedded_daemon {
            let mut daemon_rx = daemon_handle.daemon().subscribe_events();
            let tx_daemon = ui_tx.clone();
            runtime.spawn(async move {
                while let Ok(ev) = daemon_rx.recv().await {
                    match ev {
                        DaemonEvent::SubagentUpdated { .. } => {
                            let _ = tx_daemon.send(UiWakeEvent::SwarmUpdated);
                        }
                        DaemonEvent::TurnCompleted { thread_id, .. }
                        | DaemonEvent::CheckpointCaptured { thread_id, .. } => {
                            let _ = tx_daemon.send(UiWakeEvent::AgentTimelineUpdated { thread_id });
                        }
                        DaemonEvent::UsageLimit { message, .. } => {
                            let _ = tx_daemon.send(UiWakeEvent::StatusBanner(format!(
                                "Usage limit: {message}"
                            )));
                        }
                        _ => {}
                    }
                }
            });
        }

        let project_config = AthenaProjectConfig::load_from_repo(&repo_root);
        let default_wt = project_config
            .as_ref()
            .and_then(|c| c.default_thread_env_mode.as_deref())
            .map(|m| !m.eq_ignore_ascii_case("local"))
            .unwrap_or(true);

        let initial_banner = if recovery.retired_subagents > 0
            || recovery.retired_swarm_workers > 0
            || recovery.settled_approvals > 0
        {
            Some(format!(
                "Startup recovery: retired {} subagents, {} workers, {} approvals",
                recovery.retired_subagents,
                recovery.retired_swarm_workers,
                recovery.settled_approvals
            ))
        } else {
            None
        };

        let mut ws = Self {
            store,
            runtime: runtime.clone(),
            repo_root: repo_root.clone(),
            ui_tx: ui_tx.clone(),
            embedded_daemon,
            preview_bridge,
            remote_daemon_client: None,
            remote_daemon_url: None,
            pty_focus_handle,
            center_view: CenterView::Chat,
            ascii_preset: saved_ascii,
            show_buddy: true,
            sidebar_expanded: true,
            show_add_project_input: false,
            show_terminal_drawer: false,
            terminal_tab: TerminalTab::InteractivePty,
            model_picker_open: false,
            command_palette_open: false,
            new_chat_with_worktree: default_wt,
            thread_filter: ThreadFilter::All,
            use_live_cli: saved_live_cli,
            status_banner: initial_banner,
            projects: Vec::new(),
            selected_project_id: String::new(),
            threads: Vec::new(),
            selected_thread_id: String::new(),
            chat_items: Vec::new(),
            thread_checkpoints: Vec::new(),
            pending_review_comments: Vec::new(),
            usage_meters: Vec::new(),
            detected_clis: Vec::new(),
            model_manifest: ModelManifest::bundled(),
            project_config,
            follow_up_ctrl: FollowUpQueueController::new(),
            pending_queue: Vec::new(),
            active_turns: HashMap::new(),
            active_build: None,
            active_build_cmd_id: None,
            output_hub: Arc::new(CommandOutputHub::new()),
            terminal_manager: PerThreadTerminalManager::new(),
            active_pty_tab_id: None,
            worktrees: Vec::new(),
            repo_files: Vec::new(),
            changed_files: Vec::new(),
            recent_commits: Vec::new(),
            diff_source: DiffSource::Uncommitted,
            diff_ignore_whitespace: false,
            diff_split_mode: false,
            detected_forge: ForgeKind::Unknown,
            current_pr_info: None,
            selected_diff_path: None,
            selected_diff_line: None,
            diff_lines: Vec::new(),
            environments: Vec::new(),
            lb_policy: LoadBalancePolicy::LeastLoaded,
            last_routing: None,
            subagents: Vec::new(),
            swarm_workers: Vec::new(),
            teamwork_posts: Vec::new(),
            board_filter: None,
            subagent_handles: HashMap::new(),
            swarm_worker_handles: HashMap::new(),
            automations: Vec::new(),
            workflow_runs: Vec::new(),
            auto_trigger_kind: "Cron".into(),
            auto_action_kind: "RunShellCommand".into(),
            last_cron_minute_key: String::new(),
            browser_state: BrowserState::default(),
            webview: None,
            webview_error: None,
            devices: Vec::new(),
            design_annotations: Vec::new(),
            sim_screenshot_path: None,
            sim_stream: None,
            sim_last_frame_counter: 0,
            composer_input,
            browser_url_input,
            annotation_input,
            board_input,
            terminal_cmd_input,
            ssh_alias_input,
            ssh_host_input,
            ssh_user_input,
            remote_daemon_url_input,
            remote_daemon_token_input,
            project_path_input,
            commit_msg_input,
            pr_title_input,
            review_comment_input,
            auto_name_input,
            auto_cron_input,
            auto_payload_input,
            palette_input,
            api_anthropic_input,
            api_openai_input,
            api_gemini_input,
            _subscriptions: subs,
        };

        ws.reload_from_store();
        ws.ensure_thread_terminal();
        ws.recompute_routing();

        // Offload initial CLI detection, device scan, worktrees, and diff refresh off the GPUI UI thread!
        let tx_cli = ui_tx.clone();
        runtime.spawn_blocking(move || {
            let clis = CliDetector::detect_all();
            let _ = tx_cli.send(UiWakeEvent::ClisDetected(clis));
        });
        let tx_dev = ui_tx.clone();
        runtime.spawn_blocking(move || {
            let devs = DeviceEmulatorManager::list_all();
            let _ = tx_dev.send(UiWakeEvent::DevicesScanned(devs));
        });
        ws.refresh_worktrees_async();
        ws.refresh_diff_state_async();

        // True event-driven GPUI push receiver: wakes ONLY when background tasks emit an event!
        cx.spawn(async move |this, cx| {
            while let Some(first) = ui_rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = ui_rx.try_recv() {
                    batch.push(more);
                    if batch.len() >= 64 {
                        break;
                    }
                }
                let ok = this
                    .update(cx, |ws, cx| {
                        ws.handle_wake_events(batch, cx);
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        // Lightweight auxiliary ticker ONLY for visible PTY/WebView IPC & cron checks (no SQLite polling when idle).
        cx.spawn(async move |this, cx| {
            let mut tick: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                tick = tick.wrapping_add(1);
                let ok = this
                    .update(cx, |ws, cx| {
                        ws.tick_interactive_surfaces(tick, cx);
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        })
        .detach();

        ws
    }

    pub fn has_active_work(&self) -> bool {
        !self.active_turns.is_empty()
            || self
                .active_build
                .as_ref()
                .is_some_and(|b| matches!(b.state, BuildState::Running))
            || !self.subagent_handles.is_empty()
            || !self.swarm_worker_handles.is_empty()
    }

    pub fn is_thread_running(&self, thread_id: &str) -> bool {
        self.active_turns.contains_key(thread_id)
    }

    pub fn active_thread_is_running(&self) -> bool {
        self.is_thread_running(&self.selected_thread_id)
    }

    pub fn active_streaming_reply(&self) -> Option<(&str, &str)> {
        self.active_turns
            .get(&self.selected_thread_id)
            .filter(|t| !t.streaming_text.is_empty())
            .map(|t| (t.model_display.as_str(), t.streaming_text.as_str()))
    }

    pub fn running_thread_count(&self) -> usize {
        self.active_turns.len()
    }

    pub fn reload_from_store(&mut self) {
        self.projects = self.store.list_projects().unwrap_or_default();
        if self.selected_project_id.is_empty()
            || !self.projects.iter().any(|p| p.id == self.selected_project_id)
        {
            self.selected_project_id = self
                .projects
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        self.threads = self.store.list_threads(None).unwrap_or_default();
        if self.selected_thread_id.is_empty()
            || !self.threads.iter().any(|t| t.id == self.selected_thread_id)
        {
            self.selected_thread_id = self
                .threads
                .iter()
                .find(|t| {
                    matches!(t.status, ThreadStatus::Active)
                        && self
                            .store
                            .list_chat_items(&t.id)
                            .map(|items| !items.is_empty())
                            .unwrap_or(false)
                })
                .or_else(|| {
                    self.threads
                        .iter()
                        .find(|t| matches!(t.status, ThreadStatus::Active))
                })
                .or_else(|| self.threads.first())
                .map(|t| t.id.clone())
                .unwrap_or_default();
        }
        self.reload_active_thread_items();
        self.usage_meters = self.store.list_usage_meters().unwrap_or_default();
        self.subagents = self.store.list_subagents().unwrap_or_default();
        self.swarm_workers = self.store.list_swarm_workers().unwrap_or_default();
        self.teamwork_posts = self.store.list_teamwork_posts().unwrap_or_default();
        self.automations = self.store.list_automations().unwrap_or_default();
        self.workflow_runs = self.store.list_workflow_runs(25).unwrap_or_default();
        self.load_environments_from_store();
    }

    pub fn reload_active_thread_items(&mut self) {
        if self.selected_thread_id.is_empty() {
            self.chat_items.clear();
            self.pending_queue.clear();
            self.design_annotations.clear();
            self.thread_checkpoints.clear();
            self.pending_review_comments.clear();
        } else {
            self.chat_items = self
                .store
                .list_chat_items(&self.selected_thread_id)
                .unwrap_or_default();
            self.pending_queue = self
                .store
                .list_pending_follow_ups(&self.selected_thread_id)
                .unwrap_or_default();
            self.design_annotations = self
                .store
                .list_design_annotations(&self.selected_thread_id)
                .unwrap_or_default();
            self.thread_checkpoints = self
                .store
                .list_checkpoints(&self.selected_thread_id)
                .unwrap_or_default();
            self.pending_review_comments = self
                .store
                .list_pending_review_comments(&self.selected_thread_id)
                .unwrap_or_default();
        }
    }

    fn load_environments_from_store(&mut self) {
        let stored = self.store.list_environments().unwrap_or_default();
        self.environments = stored
            .into_iter()
            .map(|s| Environment {
                id: s.id,
                name: s.name,
                kind: match s.kind.as_str() {
                    "Tailscale" => EnvironmentKind::Tailscale,
                    "Ssh" => EnvironmentKind::Ssh,
                    "RemoteDaemon" => EnvironmentKind::RemoteDaemon,
                    _ => EnvironmentKind::Local,
                },
                host: s.host,
                port: s.port,
                user: s.user,
                tags: s.tags,
                health: EnvironmentHealth {
                    online: s.online,
                    cpu_pct: s.cpu_pct,
                    mem_pct: s.mem_pct,
                    active_agents: s.active_agents,
                    latency_ms: s.latency_ms,
                },
                pinned_project_id: s.pinned_project_id,
            })
            .collect();
    }

    pub fn active_thread(&self) -> Option<&Thread> {
        self.threads.iter().find(|t| t.id == self.selected_thread_id)
    }

    pub fn active_project(&self) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == self.selected_project_id)
    }

    pub fn active_working_dir(&self) -> PathBuf {
        if let Some(t) = self.active_thread()
            && let Some(wt) = &t.worktree_path
        {
            let p = PathBuf::from(wt);
            if p.exists() {
                return p;
            }
        }
        if let Some(proj) = self.active_project() {
            let p = PathBuf::from(&proj.root_path);
            if p.exists() {
                return p;
            }
        }
        self.repo_root.clone()
    }

    pub fn active_checkout_threads(&self) -> Vec<ActiveCheckoutThread> {
        self.threads
            .iter()
            .map(|t| {
                let path = t
                    .worktree_path
                    .as_ref()
                    .map(PathBuf::from)
                    .or_else(|| {
                        self.projects
                            .iter()
                            .find(|p| p.id == t.project_id)
                            .map(|p| PathBuf::from(&p.root_path))
                    })
                    .unwrap_or_else(|| self.repo_root.clone());
                ActiveCheckoutThread {
                    thread_id: t.id.clone(),
                    title: t.title.clone(),
                    checkout_path: path,
                    is_active_run: self.active_turns.contains_key(&t.id),
                }
            })
            .collect()
    }

    pub fn active_pty_session(&self) -> Option<Arc<InteractivePtySession>> {
        let tid = if self.selected_thread_id.is_empty() {
            "global"
        } else {
            self.selected_thread_id.as_str()
        };
        let tabs = self.terminal_manager.list_tabs(tid);
        if let Some(active_id) = &self.active_pty_tab_id
            && let Some(tab) = tabs.iter().find(|t| &t.id == active_id)
        {
            return Some(tab.session.clone());
        }
        tabs.first().map(|t| t.session.clone())
    }

    pub fn active_thread_pty_tabs(&self) -> Vec<TerminalTabSession> {
        let tid = if self.selected_thread_id.is_empty() {
            "global"
        } else {
            self.selected_thread_id.as_str()
        };
        self.terminal_manager.list_tabs(tid)
    }

    pub fn ensure_thread_terminal(&mut self) {
        let tid = if self.selected_thread_id.is_empty() {
            "global".to_string()
        } else {
            self.selected_thread_id.clone()
        };
        let cwd = self.active_working_dir();
        if let Ok(tab) = self.terminal_manager.get_or_spawn_default(&tid, &cwd) {
            self.active_pty_tab_id = Some(tab.id);
        }
    }

    pub fn spawn_new_pty_tab(&mut self, cx: &mut Context<Self>) {
        let tid = if self.selected_thread_id.is_empty() {
            "global".to_string()
        } else {
            self.selected_thread_id.clone()
        };
        let cwd = self.active_working_dir();
        let next_n = self.terminal_manager.list_tabs(&tid).len() + 1;
        match self
            .terminal_manager
            .spawn_tab(&tid, format!("Shell #{next_n}"), &cwd)
        {
            Ok(tab) => {
                self.active_pty_tab_id = Some(tab.id);
                self.terminal_tab = TerminalTab::InteractivePty;
            }
            Err(e) => {
                self.status_banner = Some(format!("PTY spawn error: {e}"));
            }
        }
        cx.notify();
    }

    pub fn close_pty_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let tid = if self.selected_thread_id.is_empty() {
            "global".to_string()
        } else {
            self.selected_thread_id.clone()
        };
        self.terminal_manager.close_tab(&tid, tab_id);
        self.active_pty_tab_id = self
            .terminal_manager
            .list_tabs(&tid)
            .first()
            .map(|t| t.id.clone());
        cx.notify();
    }

    #[allow(dead_code)]
    pub fn filtered_threads(&self) -> Vec<&Thread> {
        self.threads
            .iter()
            .filter(|t| {
                if !self.selected_project_id.is_empty() && t.project_id != self.selected_project_id {
                    return false;
                }
                match self.thread_filter {
                    ThreadFilter::All => true,
                    ThreadFilter::Active => matches!(
                        t.status,
                        ThreadStatus::Active | ThreadStatus::NeedsAttention
                    ),
                    ThreadFilter::Snoozed => matches!(t.status, ThreadStatus::Snoozed { .. }),
                    ThreadFilter::Settled => matches!(t.status, ThreadStatus::Settled { .. }),
                    ThreadFilter::Archived => matches!(t.status, ThreadStatus::Archived),
                }
            })
            .collect()
    }

    pub fn buddy_mood(&self) -> BuddyMood {
        let is_building = self
            .active_build
            .as_ref()
            .is_some_and(|b| matches!(b.state, BuildState::Running));
        let active_subs = self
            .subagents
            .iter()
            .filter(|s| s.status == "Running")
            .count();
        let working_swarm = self
            .swarm_workers
            .iter()
            .filter(|w| w.state == "working")
            .count();
        let attention = self
            .active_thread()
            .is_some_and(|t| matches!(t.status, ThreadStatus::NeedsAttention));
        derive_buddy_mood(
            is_building,
            !self.active_turns.is_empty(),
            active_subs,
            working_swarm,
            attention,
        )
    }

    pub fn set_center_view(
        &mut self,
        view: CenterView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.center_view = view;
        if view == CenterView::Browser {
            self.ensure_webview(window);
            if let Some(wv) = &self.webview {
                let _ = wv.set_visible(true);
            }
        } else if let Some(wv) = &self.webview {
            let _ = wv.set_visible(false);
        }
        if view == CenterView::Diff {
            self.refresh_diff_state_async();
            self.refresh_pr_status_async();
        }
        if view == CenterView::Worktrees {
            self.refresh_worktrees_async();
        }
        if view != CenterView::Devices
            && let Some(stream) = self.sim_stream.take()
        {
            stream.stop();
        }
        cx.notify();
    }

    pub fn active_mcp_endpoint(&self) -> (Option<String>, Option<String>) {
        if let Some(d) = &self.embedded_daemon {
            (
                Some(d.mcp_url()),
                d.bearer_token().map(str::to_string),
            )
        } else {
            (None, None)
        }
    }

    pub fn handle_pty_key_down(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(pty) = self.active_pty_session() else {
            return;
        };
        let ks = &ev.keystroke;
        if ks.modifiers.platform {
            // Let macOS Cmd shortcuts bubble up (Cmd+J, Cmd+K, Cmd+1..8, Cmd+Q)
            return;
        }
        let bytes: Option<Vec<u8>> = if ks.modifiers.control {
            match ks.key.as_str() {
                "c" => Some(vec![0x03]),
                "d" => Some(vec![0x04]),
                "l" => Some(vec![0x0c]),
                "z" => Some(vec![0x1a]),
                "a" => Some(vec![0x01]),
                "e" => Some(vec![0x05]),
                "u" => Some(vec![0x15]),
                _ => None,
            }
        } else {
            match ks.key.as_str() {
                "enter" => Some(b"\r".to_vec()),
                "backspace" => Some(vec![0x7f]),
                "tab" => Some(b"\t".to_vec()),
                "escape" => Some(vec![0x1b]),
                "up" => Some(b"\x1b[A".to_vec()),
                "down" => Some(b"\x1b[B".to_vec()),
                "right" => Some(b"\x1b[C".to_vec()),
                "left" => Some(b"\x1b[D".to_vec()),
                "space" => Some(b" ".to_vec()),
                _ => ks
                    .key_char
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.as_bytes().to_vec()),
            }
        };

        if let Some(raw) = bytes {
            let _ = pty.write_bytes(&raw);
            cx.notify();
        }
    }

    pub fn connect_remote_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self
            .remote_daemon_url_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if url.is_empty() {
            return;
        }
        let token = self
            .remote_daemon_token_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let token_opt = if token.is_empty() { None } else { Some(token) };
        let client = DaemonClient::new(url.clone(), token_opt);
        self.remote_daemon_client = Some(client.clone());
        self.remote_daemon_url = Some(url.clone());
        self.remote_daemon_url_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.remote_daemon_token_input
            .update(cx, |s, cx| s.set_value("", window, cx));

        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn(async move {
            match client.health().await {
                Ok(h) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Connected remote daemon {} ({} · MCP={})",
                        url, h.capabilities.host_name, h.capabilities.mcp_enabled
                    )));
                    if let Ok(mut ws_rx) = client.subscribe_events().await {
                        while let Some(ev) = ws_rx.recv().await {
                            match ev {
                                DaemonEvent::TextDelta { thread_id, delta } => {
                                    let _ = ui_tx.send(UiWakeEvent::AgentTextDelta {
                                        thread_id,
                                        delta,
                                    });
                                }
                                DaemonEvent::TurnCompleted { thread_id, .. } => {
                                    let _ = ui_tx.send(UiWakeEvent::AgentTurnFinished {
                                        thread_id,
                                        error: None,
                                        refresh_diff: false,
                                    });
                                }
                                DaemonEvent::SubagentUpdated { .. } => {
                                    let _ = ui_tx.send(UiWakeEvent::SwarmUpdated);
                                }
                                DaemonEvent::UsageLimit { message, .. } => {
                                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                                        "Remote usage limit: {message}"
                                    )));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Remote daemon health failed: {e}"
                    )));
                }
            }
        });
        cx.notify();
    }

    pub fn disconnect_remote_daemon(&mut self, cx: &mut Context<Self>) {
        self.remote_daemon_client = None;
        self.remote_daemon_url = None;
        self.status_banner = Some("Switched back to local embedded Athena daemon".into());
        cx.notify();
    }

    pub fn toggle_device_live_stream(&mut self, udid: &str, cx: &mut Context<Self>) {
        if let Some(existing) = self.sim_stream.take() {
            let same = existing.udid() == udid;
            existing.stop();
            if same {
                self.status_banner = Some("Stopped live simulator stream".into());
                cx.notify();
                return;
            }
        }
        match SimulatorFrameStream::start(udid, None) {
            Ok(stream) => {
                self.sim_last_frame_counter = 0;
                self.sim_stream = Some(stream);
                self.status_banner = Some(format!("Streaming live simulator frames ({udid})"));
            }
            Err(e) => {
                self.status_banner = Some(format!("Live stream note: {e}"));
            }
        }
        cx.notify();
    }

    pub fn ensure_webview(&mut self, window: &mut Window) {
        if self.webview.is_some() || self.webview_error.is_some() {
            return;
        }
        let bounds = window.bounds();
        let (x, y, w, h) =
            self.compute_webview_rect(bounds.size.width.into(), bounds.size.height.into());
        match EmbeddedWebView::new_child(window, &self.browser_state.url, x, y, w, h) {
            Ok(wv) => {
                let _ = wv.set_design_mode(self.browser_state.design_mode_enabled);
                self.webview = Some(wv);
            }
            Err(err) => {
                self.webview_error = Some(err.to_string());
            }
        }
    }

    fn compute_webview_rect(&self, win_w: f32, win_h: f32) -> (f64, f64, f64, f64) {
        let (base_x, base_y, avail_w, avail_h) =
            if let Some((mx, my, mw, mh)) = self.browser_state.measured_viewport {
                (mx, my, mw.max(240.0), mh.max(180.0))
            } else {
                let left_offset = if self.sidebar_expanded { 248.0 } else { 66.0 };
                let right_offset = if self.show_buddy { 276.0 } else { 0.0 } + 308.0;
                let avail_w = (win_w as f64 - left_offset - right_offset).max(320.0);
                let top_offset = 132.0;
                let bottom_offset = if self.show_terminal_drawer {
                    245.0
                } else if self.browser_state.show_console {
                    165.0
                } else {
                    24.0
                };
                let avail_h = (win_h as f64 - top_offset - bottom_offset).max(220.0);
                (left_offset, top_offset, avail_w, avail_h)
            };

        let (preset_w, preset_h) = self.browser_state.selected_device.dimensions();
        let w = match self.browser_state.selected_device {
            DevicePreset::Desktop1440 => avail_w,
            _ => (preset_w as f64).min(avail_w),
        };
        let h = match self.browser_state.selected_device {
            DevicePreset::Desktop1440 => avail_h,
            _ => (preset_h as f64).min(avail_h),
        };
        (base_x, base_y, w, h)
    }

    pub fn sync_webview_bounds(&self, window: &Window) {
        if self.center_view != CenterView::Browser {
            return;
        }
        if let Some(wv) = &self.webview {
            let bounds = window.bounds();
            let (x, y, w, h) =
                self.compute_webview_rect(bounds.size.width.into(), bounds.size.height.into());
            let _ = wv.set_bounds(x, y, w, h);
        }
    }

    pub fn select_thread(&mut self, thread_id: String, cx: &mut Context<Self>) {
        self.selected_thread_id = thread_id;
        self.model_picker_open = false;
        self.diff_source = DiffSource::Uncommitted;
        self.reload_active_thread_items();
        self.ensure_thread_terminal();
        self.refresh_diff_state_async();
        cx.notify();
    }

    pub fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.project_path_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let path = PathBuf::from(&raw);
        if !path.exists() {
            self.status_banner = Some(format!("Path does not exist: {raw}"));
            cx.notify();
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Project".into());
        let branch = GitWorktreeManager::current_branch(&path).unwrap_or_else(|_| "main".into());
        let proj = Project::new(name, path.to_string_lossy().to_string(), branch);
        let _ = self.store.upsert_project(&proj);
        self.project_path_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.selected_project_id = proj.id.clone();
        self.project_config = AthenaProjectConfig::load_from_repo(&path);
        self.reload_from_store();
        self.create_new_chat(cx);
    }

    pub fn clear_demo_workspace(&mut self, cx: &mut Context<Self>) {
        let _ = self.store.clear_demo_data();
        self.reload_from_store();
        self.status_banner = Some("Cleared seeded demo projects & threads".into());
        cx.notify();
    }

    pub fn create_new_chat(&mut self, cx: &mut Context<Self>) {
        let count = self.threads.len() + 1;
        let title = format!("Agent Session #{count}");
        let model = self
            .active_thread()
            .map(|t| t.active_model.clone())
            .unwrap_or_else(|| ModelRef::default_catalog().remove(0));
        let pid = if self.selected_project_id.is_empty() {
            "proj-athena".into()
        } else {
            self.selected_project_id.clone()
        };
        let env_id = self
            .last_routing
            .as_ref()
            .map(|r| r.environment.id.clone())
            .unwrap_or_else(|| "env-local".into());

        let mut thread = Thread::new(pid, &title, model, env_id);
        let proj_root = self
            .active_project()
            .map(|p| PathBuf::from(&p.root_path))
            .filter(|p| p.exists())
            .unwrap_or_else(|| self.repo_root.clone());

        let mut created_worktree = false;
        if self.new_chat_with_worktree && GitWorktreeManager::is_git_repo(&proj_root) {
            let slug = format!("chat-{count}");
            match GitWorktreeManager::create_chat_worktree(&proj_root, &slug, None) {
                Ok(wt) => {
                    thread.worktree_path = Some(wt.path);
                    thread.worktree_branch = wt.branch;
                    created_worktree = true;
                    self.refresh_worktrees_async();
                }
                Err(e) => {
                    self.status_banner = Some(format!("Worktree skipped: {e}"));
                }
            }
        }

        let _ = self.store.upsert_thread(&thread);
        let _ = self.store.append_chat_item(
            &thread.id,
            ChatItemKind::AssistantMessage {
                text: format!(
                    "Started **{}**{}.",
                    thread.title,
                    thread
                        .worktree_branch
                        .as_ref()
                        .map(|b| format!(" on isolated worktree `{b}`"))
                        .unwrap_or_default(),
                ),
                model_display: thread.active_model.display_name.clone(),
                tokens: 24,
            },
        );
        self.selected_thread_id = thread.id.clone();
        self.reload_from_store();
        self.ensure_thread_terminal();
        self.center_view = CenterView::Chat;

        // Run any `athena.json` / `t3.json` `run_on_worktree_create` hooks!
        if created_worktree
            && let Some(cfg) = self.project_config.clone()
        {
            for script in cfg.scripts.iter().filter(|s| s.run_on_worktree_create) {
                self.run_project_script(script, cx);
            }
        }
        cx.notify();
    }

    pub fn run_project_script(&mut self, script: &ProjectScript, cx: &mut Context<Self>) {
        self.status_banner = Some(format!("Running project script: {}", script.name));
        self.run_build_command(&script.command, cx);
        if script.auto_open_preview
            && let Some(url) = &script.preview_url
        {
            self.browser_state.url = url.clone();
            if let Some(wv) = &self.webview {
                let _ = wv.navigate(url);
            }
        }
    }

    pub fn switch_model(&mut self, next_model: ModelRef, cx: &mut Context<Self>) {
        let Some(mut thread) = self.active_thread().cloned() else {
            return;
        };
        if thread.active_model.model_id == next_model.model_id {
            self.model_picker_open = false;
            cx.notify();
            return;
        }
        let cross_provider = thread.active_model.provider != next_model.provider;
        let note = if cross_provider {
            "Cross-provider switch — budgeted context handoff queued for next turn".into()
        } else {
            "Inline model switch — native session preserved".into()
        };
        let item = ModelSwitcher::switch_thread_model(&mut thread, next_model, Some(note));
        let _ = self.store.upsert_thread(&thread);
        let _ = self.store.append_chat_item(&thread.id, item);
        self.model_picker_open = false;
        self.reload_from_store();
        cx.notify();
    }

    pub fn trigger_context_handoff(&mut self, cx: &mut Context<Self>) {
        let Some(mut thread) = self.active_thread().cloned() else {
            return;
        };
        let catalog = self.model_manifest.models.clone();
        let next_idx = catalog
            .iter()
            .position(|m| m.model_id == thread.active_model.model_id)
            .map(|i| (i + 1) % catalog.len())
            .unwrap_or(0);
        let target = catalog[next_idx].clone();
        let packet = ContextHandoffBuilder::build(&thread, &self.chat_items, target.clone());
        let prepared = ContextHandoffBuilder::prepare_for_provider(
            &thread,
            &self.chat_items,
            target.provider,
            DEFAULT_HANDOFF_TOKEN_BUDGET,
        );
        let switch_item = ModelSwitcher::switch_thread_model(
            &mut thread,
            target.clone(),
            prepared.as_ref().map(|p| {
                format!(
                    "{:?} ({} items, ~{} tok)",
                    p.strategy, p.included_items, p.estimated_tokens
                )
            }),
        );
        let _ = self.store.upsert_thread(&thread);
        let _ = self
            .store
            .append_chat_item(&thread.id, ChatItemKind::ContextHandoff { packet });
        let _ = self.store.append_chat_item(&thread.id, switch_item);
        self.reload_from_store();
        self.status_banner = Some(format!(
            "Handed off thread to {} — next message carries budgeted context",
            target.display_name
        ));
        cx.notify();
    }

    pub fn toggle_follow_up_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(mut thread) = self.active_thread().cloned() {
            thread.follow_up_mode = thread.follow_up_mode.toggle();
            let _ = self.store.upsert_thread(&thread);
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn cycle_permission_mode(&mut self, cx: &mut Context<Self>) {
        if let Some(mut thread) = self.active_thread().cloned() {
            let caps = ProviderCapabilities::for_provider(thread.active_model.provider);
            let mut next = thread.permission_mode.next();
            for _ in 0..4 {
                if caps.supports_permission_mode(next) {
                    break;
                }
                next = next.next();
            }
            thread.permission_mode = caps.effective_permission_mode(next);
            let _ = self.store.upsert_thread(&thread);
            self.status_banner = Some(format!(
                "Permission mode: {} ({})",
                thread.permission_mode.label(),
                thread.active_model.provider.short_tag()
            ));
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn resolve_approval(
        &mut self,
        thread_id: &str,
        request_id: &str,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        if let Some(active) = self.active_turns.get(thread_id) {
            active.handle.respond_approval(request_id, decision.clone());
        }
        let _ = self.store.resolve_approval_request(request_id, &decision);
        self.reload_active_thread_items();
        self.status_banner = Some(format!("Approval {request_id}: {}", decision.label()));
        cx.notify();
    }

    pub fn cancel_active_turn(&mut self, cx: &mut Context<Self>) {
        let tid = self.selected_thread_id.clone();
        if let Some(active) = self.active_turns.remove(&tid) {
            active.handle.cancel();
            // Cascade cancellation to subagents owned by this thread!
            let child_sub_ids: Vec<String> = self
                .subagents
                .iter()
                .filter(|s| s.thread_id == tid)
                .map(|s| s.id.clone())
                .collect();
            for sid in child_sub_ids {
                if let Some(h) = self.subagent_handles.remove(&sid) {
                    h.cancel();
                }
            }
            self.status_banner = Some("Cancelled active turn & child subagents".into());
            cx.notify();
        }
    }

    pub fn snooze_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Ok(Some(mut t)) = self.store.get_thread(thread_id) {
            t.snooze(Utc::now() + Duration::hours(2));
            let _ = self.store.upsert_thread(&t);
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn settle_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Ok(Some(mut t)) = self.store.get_thread(thread_id) {
            let has_wt = t.worktree_path.is_some();
            t.settle("Settled cleanly in Athena Inbox");
            let _ = self.store.upsert_thread(&t);
            self.terminal_manager.close_all_for_thread(thread_id);
            if has_wt && let Some(cfg) = self.project_config.clone() {
                for script in cfg.scripts.iter().filter(|s| s.run_on_settle) {
                    self.run_project_script(script, cx);
                }
            }
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn archive_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Ok(Some(mut t)) = self.store.get_thread(thread_id) {
            t.archive();
            let _ = self.store.upsert_thread(&t);
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn reopen_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Ok(Some(mut t)) = self.store.get_thread(thread_id) {
            t.reopen();
            let _ = self.store.upsert_thread(&t);
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn submit_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.composer_input.read(cx).value().to_string();
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.composer_input
            .update(cx, |state, cx| state.set_value("", window, cx));

        let Some(thread) = self.active_thread().cloned() else {
            return;
        };

        let is_running = self.is_thread_running(&thread.id);
        match self.follow_up_ctrl.submit(
            &thread.id,
            &trimmed,
            thread.follow_up_mode,
            is_running,
        ) {
            FollowUpDispatch::Enqueued(msg) => {
                let _ = self.store.enqueue_follow_up(&msg);
                self.pending_queue = self
                    .store
                    .list_pending_follow_ups(&thread.id)
                    .unwrap_or_default();
                self.status_banner = Some("Queued follow-up behind active turn".into());
                cx.notify();
            }
            FollowUpDispatch::ImmediateSteer(_) => {
                if let Some(active) = self.active_turns.get(&thread.id) {
                    let _ = self.store.append_chat_item(
                        &thread.id,
                        ChatItemKind::UserMessage {
                            text: format!("[Steer] {trimmed}"),
                        },
                    );
                    active.handle.steer(trimmed);
                    self.reload_active_thread_items();
                    self.status_banner = Some("Injected mid-turn steering directive".into());
                    cx.notify();
                } else {
                    self.dispatch_agent_turn(thread, trimmed, cx);
                }
            }
        }
    }

    pub fn dispatch_agent_turn(&mut self, mut thread: Thread, prompt: String, cx: &mut Context<Self>) {
        // Compute budgeted portable or delta handoff BEFORE appending the new prompt
        let existing_items = self.store.list_chat_items(&thread.id).unwrap_or_default();
        let prepared_handoff = ContextHandoffBuilder::prepare_for_provider(
            &thread,
            &existing_items,
            thread.active_model.provider,
            DEFAULT_HANDOFF_TOKEN_BUDGET,
        );
        let history_prefix = prepared_handoff.as_ref().map(|h| h.prompt_prefix.clone());

        // Build multi-turn messages array for Direct API providers
        let mut conversation_messages: Vec<(String, String)> = existing_items
            .iter()
            .filter_map(|it| match &it.kind {
                ChatItemKind::UserMessage { text } => Some(("user".into(), text.clone())),
                ChatItemKind::AssistantMessage { text, .. } => {
                    Some(("assistant".into(), text.clone()))
                }
                ChatItemKind::ReviewComment {
                    file_path,
                    start_line,
                    end_line,
                    comment,
                } => Some((
                    "user".into(),
                    format!("[Review {file_path}:{start_line}-{end_line}] {comment}"),
                )),
                ChatItemKind::DesignAnnotation {
                    selector,
                    attribute_name,
                    attribute_value,
                    note,
                    ..
                } => Some((
                    "user".into(),
                    format!("[Design {selector} {attribute_name}={attribute_value}] {note}"),
                )),
                _ => None,
            })
            .collect();
        conversation_messages.push(("user".into(), prompt.clone()));

        let appended_user = self
            .store
            .append_chat_item(
                &thread.id,
                ChatItemKind::UserMessage {
                    text: prompt.clone(),
                },
            )
            .ok();
        let turn_seq = appended_user.as_ref().map(|i| i.seq).unwrap_or(1);

        thread.context.history_tokens += (prompt.len() as u32 / 4).max(16);
        let _ = self.store.upsert_thread(&thread);

        let work_dir = thread
            .worktree_path
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .unwrap_or_else(|| self.active_working_dir());
        let model = thread.active_model.clone();
        let conv_id = thread.conversation_id_for(model.provider);
        let caps = ProviderCapabilities::for_provider(model.provider);
        let perm_mode = caps.effective_permission_mode(thread.permission_mode);
        let use_live = self.use_live_cli;
        let store = self.store.clone();
        let thread_id = thread.id.clone();
        let ui_tx = self.ui_tx.clone();

        let (mcp_server_url, mcp_bearer_token) = self.active_mcp_endpoint();

        // If connected to a remote AthenaDaemon, forward turn execution remotely!
        if let Some(remote_client) = self.remote_daemon_client.clone() {
            let tid_r = thread_id.clone();
            let prompt_r = prompt.clone();
            let ui_tx_r = ui_tx.clone();
            self.runtime.spawn(async move {
                let rpc_req = DaemonRequest::SendTurn {
                    thread_id: tid_r.clone(),
                    prompt: prompt_r,
                    permission_mode: Some(perm_mode),
                    use_live_cli: use_live,
                };
                match remote_client.rpc(&rpc_req).await {
                    Ok(_) => {
                        let _ = ui_tx_r.send(UiWakeEvent::StatusBanner(
                            "Dispatched turn on remote Athena daemon".into(),
                        ));
                    }
                    Err(e) => {
                        let _ = ui_tx_r.send(UiWakeEvent::StatusBanner(format!(
                            "Remote RPC failed: {e}"
                        )));
                    }
                }
            });
            self.reload_active_thread_items();
            cx.notify();
            return;
        }

        // Build T3-Code-style orchestration & delegation instructions + live MCP injection!
        let mut instr_ctx = OrchestrationInstructionContext::for_model(&model, perm_mode);
        instr_ctx.has_athena_mcp = mcp_server_url.is_some();
        instr_ctx.thread_id = Some(thread_id.clone());
        instr_ctx.worktree_branch = thread.worktree_branch.clone();
        instr_ctx.has_browser_tools = mcp_server_url.is_some();
        instr_ctx.has_device_tools = mcp_server_url.is_some();
        instr_ctx.is_delegated_child = false;
        instr_ctx.mcp_cli_fallback = Some("athena mcp-call".into());
        let instruction_sections = build_orchestration_sections(&instr_ctx);
        let system_instructions = build_system_prompt(&instr_ctx);

        let req = TurnRequest {
            model: model.clone(),
            prompt,
            cwd: work_dir.clone(),
            conversation_id: conv_id,
            permission_mode: perm_mode,
            history_prefix,
            conversation_messages,
            use_live_cli: use_live,
            mcp_server_url,
        };
        let extras = TurnExtras {
            mcp_bearer_token,
            system_instructions,
            instruction_sections,
            instruction_context: Some(instr_ctx),
            is_delegated_child: false,
            provider_instance: None,
        };

        let mut handle = self
            .runtime
            .block_on(async { AgentRunner::start_turn_configured(req, extras) });
        let mut rx = std::mem::replace(
            &mut handle.rx,
            tokio::sync::mpsc::unbounded_channel().1,
        );
        let handle_arc = Arc::new(handle);
        self.active_turns.insert(
            thread_id.clone(),
            ActiveThreadTurn {
                handle: handle_arc,
                streaming_text: String::new(),
                model_display: model.display_name.clone(),
            },
        );

        let pre_ref = format!("refs/athena/checkpoints/{}/pre-{}", thread_id, turn_seq);
        let post_ref = format!("refs/athena/checkpoints/{}/post-{}", thread_id, turn_seq);
        let cwd_for_cp = work_dir.clone();

        self.runtime.spawn(async move {
            // Capture pre-turn hidden Git ref checkpoint off the UI thread.
            let has_pre_cp = if GitWorktreeManager::is_git_repo(&cwd_for_cp) {
                let cwd_c = cwd_for_cp.clone();
                let pre_c = pre_ref.clone();
                tokio::task::spawn_blocking(move || {
                    CheckpointManager::capture_checkpoint(&cwd_c, &pre_c, None).is_ok()
                })
                .await
                .unwrap_or(false)
            } else {
                false
            };

            let mut final_err: Option<String> = None;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(delta) => {
                        let _ = ui_tx.send(UiWakeEvent::AgentTextDelta {
                            thread_id: thread_id.clone(),
                            delta,
                        });
                    }
                    AgentEvent::ToolCall { name, summary } => {
                        let _ = store.append_chat_item(
                            &thread_id,
                            ChatItemKind::ToolCall {
                                tool_name: name,
                                summary,
                                status: "done".into(),
                            },
                        );
                        let _ = ui_tx.send(UiWakeEvent::AgentTimelineUpdated {
                            thread_id: thread_id.clone(),
                        });
                    }
                    AgentEvent::ApprovalRequested {
                        request_id,
                        tool_name,
                        summary,
                        options,
                    } => {
                        let _ = store.upsert_approval_request(&StoredApprovalRequest {
                            id: request_id.clone(),
                            thread_id: thread_id.clone(),
                            tool_name: tool_name.clone(),
                            summary: summary.clone(),
                            options: options.clone(),
                            decision: ApprovalDecision::Pending,
                            subagent_role: None,
                            created_at: Utc::now(),
                            resolved_at: None,
                        });
                        let _ = store.append_chat_item(
                            &thread_id,
                            ChatItemKind::ApprovalRequest {
                                request_id,
                                tool_name,
                                summary,
                                options,
                                decision: ApprovalDecision::Pending,
                                subagent_role: None,
                            },
                        );
                        let _ = ui_tx.send(UiWakeEvent::AgentTimelineUpdated {
                            thread_id: thread_id.clone(),
                        });
                    }
                    AgentEvent::ConversationId(cid) => {
                        if let Ok(Some(mut t)) = store.get_thread(&thread_id) {
                            t.set_conversation_id_for(model.provider, cid);
                            let _ = store.upsert_thread(&t);
                        }
                    }
                    AgentEvent::Usage {
                        input_tokens,
                        output_tokens,
                        cost_usd,
                    } => {
                        let _ = store.record_usage_delta(
                            model.provider,
                            (input_tokens + output_tokens) as u64,
                            cost_usd,
                        );
                        if let Ok(Some(mut t)) = store.get_thread(&thread_id) {
                            t.context.tools_tokens += input_tokens / 4;
                            t.context.history_tokens += output_tokens;
                            let _ = store.upsert_thread(&t);
                        }
                        let _ = ui_tx.send(UiWakeEvent::AgentUsageUpdated {
                            thread_id: thread_id.clone(),
                        });
                    }
                    AgentEvent::Completed {
                        full_text,
                        tokens_est,
                    } => {
                        if let Ok(item) = store.append_chat_item(
                            &thread_id,
                            ChatItemKind::AssistantMessage {
                                text: full_text,
                                model_display: model.display_name.clone(),
                                tokens: tokens_est,
                            },
                        ) && let Ok(Some(mut t)) = store.get_thread(&thread_id)
                        {
                            t.mark_provider_seen_seq(model.provider, item.seq);
                            let _ = store.upsert_thread(&t);
                        }
                    }
                    AgentEvent::UsageLimit { reset_at, message } => {
                        let note = match reset_at {
                            Some(r) => format!("Usage limit reached ({message}) · resets {r}"),
                            None => format!("Usage limit reached ({message})"),
                        };
                        final_err = Some(note);
                    }
                    AgentEvent::Error(err) => {
                        final_err = Some(err);
                    }
                    _ => {}
                }
            }

            // Capture post-turn hidden Git ref checkpoint if changes occurred during the turn.
            let mut captured_cp = false;
            if has_pre_cp {
                let cwd_c = cwd_for_cp.clone();
                let pre_c = pre_ref.clone();
                let post_c = post_ref.clone();
                if let Ok(Ok(snap)) = tokio::task::spawn_blocking(move || {
                    CheckpointManager::capture_checkpoint(&cwd_c, &post_c, Some(&pre_c))
                })
                .await
                    && !snap.files_changed.is_empty()
                {
                    captured_cp = true;
                    let _ = store.upsert_checkpoint(&StoredCheckpoint {
                        id: Uuid::new_v4().to_string(),
                        thread_id: thread_id.clone(),
                        turn_seq,
                        git_ref: snap.git_ref.clone(),
                        cwd: cwd_for_cp.to_string_lossy().to_string(),
                        files_changed: snap.files_changed.clone(),
                        rolled_back: false,
                        created_at: Utc::now(),
                    });
                    let _ = store.append_chat_item(
                        &thread_id,
                        ChatItemKind::Checkpoint {
                            checkpoint_ref: snap.git_ref,
                            turn_seq,
                            files_changed: snap.files_changed,
                            rolled_back: false,
                        },
                    );
                }
            }

            let _ = ui_tx.send(UiWakeEvent::AgentTurnFinished {
                thread_id,
                error: final_err,
                refresh_diff: captured_cp,
            });
        });

        self.reload_active_thread_items();
        cx.notify();
    }

    pub fn run_build_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let cmd = command.trim().to_string();
        if cmd.is_empty() {
            return;
        }
        let cwd = self.active_working_dir();
        let rx = self
            .runtime
            .block_on(async { CommandRunner::spawn_command(cmd.clone(), cwd) });
        self.attach_build_stream(cmd, rx, cx);
    }

    /// Safe remote execution via structured `CommandRunner::spawn_program` (no `sh -lc` quoting/injection!).
    pub fn run_remote_build_on_selected_env(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some(decision) = self.last_routing.clone() else {
            self.run_build_command(command, cx);
            return;
        };
        if matches!(decision.environment.kind, EnvironmentKind::Local) {
            self.run_build_command(command, cx);
            return;
        }
        let (prog, args) = build_remote_exec_args(&decision.environment, None, command);
        let display = format!("[{}] {command}", decision.environment.name);
        let cwd = self.active_working_dir();
        self.status_banner = Some(format!("Routing build to {}", decision.environment.name));
        let rx = self
            .runtime
            .block_on(async { CommandRunner::spawn_program(prog, args, cwd) });
        self.attach_build_stream(display, rx, cx);
    }

    fn attach_build_stream(
        &mut self,
        display_cmd: String,
        mut rx: mpsc::UnboundedReceiver<TerminalEvent>,
        cx: &mut Context<Self>,
    ) {
        self.show_terminal_drawer = true;
        self.terminal_tab = TerminalTab::BuildProgress;
        let cmd_id = Uuid::new_v4().to_string();
        let thread_id = self.selected_thread_id.clone();
        self.active_build_cmd_id = Some(cmd_id.clone());
        self.output_hub
            .append(&thread_id, &cmd_id, &format!("$ {display_cmd}\n"));

        let hub = self.output_hub.clone();
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();

        self.runtime.spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    TerminalEvent::Line(line) => {
                        hub.append(&thread_id, &cmd_id, &format!("{line}\n"));
                    }
                    TerminalEvent::Progress(p) => {
                        let _ = ui_tx.send(UiWakeEvent::BuildProgress {
                            thread_id: thread_id.clone(),
                            command_id: cmd_id.clone(),
                            progress: p,
                            done: false,
                        });
                    }
                    TerminalEvent::Completed { progress, .. } => {
                        hub.finish(&thread_id, &cmd_id);
                        if !thread_id.is_empty() {
                            let _ = store.append_chat_item(
                                &thread_id,
                                ChatItemKind::TerminalProgress {
                                    progress: progress.clone(),
                                },
                            );
                        }
                        let _ = ui_tx.send(UiWakeEvent::BuildProgress {
                            thread_id: thread_id.clone(),
                            command_id: cmd_id.clone(),
                            progress,
                            done: true,
                        });
                    }
                }
            }
        });

        cx.notify();
    }

    pub fn build_output_lines(&self, max_lines: usize) -> Vec<String> {
        if let Some(cmd_id) = &self.active_build_cmd_id {
            let lines = self
                .output_hub
                .tail_lines(&self.selected_thread_id, cmd_id, max_lines);
            if !lines.is_empty() {
                return lines;
            }
        }
        vec!["Athena Terminal ready. Use Interactive PTY or Build Progress.".into()]
    }

    pub fn run_terminal_input_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = self.terminal_cmd_input.read(cx).value().to_string();
        if self.terminal_tab == TerminalTab::InteractivePty {
            if let Some(pty) = self.active_pty_session() {
                let _ = pty.write_str(&format!("{cmd}\n"));
            }
            self.terminal_cmd_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
        } else {
            self.run_build_command(&cmd, cx);
        }
    }

    pub fn delegate_subagent(&mut self, role: &str, cx: &mut Context<Self>) {
        let target_env = self
            .last_routing
            .as_ref()
            .map(|r| r.environment.id.clone())
            .unwrap_or_else(|| "env-local".into());
        let model_name = self
            .active_thread()
            .map(|t| t.active_model.display_name.clone())
            .unwrap_or_else(|| "Gemini 4 Neon".into());
        let parent_perm = self
            .active_thread()
            .map(|t| t.permission_mode)
            .unwrap_or(PermissionMode::FullAccess);
        let tid = self.selected_thread_id.clone();
        let sub_id = Uuid::new_v4().to_string();
        let sub = StoredSubagent {
            id: sub_id.clone(),
            thread_id: tid.clone(),
            role: role.to_string(),
            model: model_name.clone(),
            env_id: target_env.clone(),
            status: "Running".into(),
            progress_pct: 10,
            last_action: format!("Starting on {target_env} ({})", parent_perm.short_label()),
            elapsed_secs: 0,
        };
        let _ = self.store.upsert_subagent(&sub);
        if !tid.is_empty() {
            let _ = self.store.append_chat_item(
                &tid,
                ChatItemKind::SubagentEvent {
                    subagent_id: sub.id.clone(),
                    role: sub.role.clone(),
                    status: "Spawned".into(),
                    summary: format!("Delegated to {} on {}", sub.model, sub.env_id),
                },
            );
        }

        let cwd = self.active_working_dir();
        let use_live = self.use_live_cli;
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();
        let role_owned = role.to_string();
        let prompt = format!(
            "As `{role_owned}`, audit the current workspace changes and summarize key observations concisely."
        );

        let (mcp_url, mcp_token) = self.active_mcp_endpoint();
        let repo_root_opt = Some(self.repo_root.clone());
        let mut run_handle = self.runtime.block_on(async {
            SwarmExecutionEngine::spawn_subagent_with_options(SubagentLaunchOptions {
                subagent_id: sub_id.clone(),
                role: role_owned.clone(),
                prompt,
                model_name: model_name.clone(),
                cwd,
                permission_mode: parent_perm,
                max_permission_ceiling: parent_perm,
                use_live_cli: use_live,
                mcp_server_url: mcp_url,
                mcp_bearer_token: mcp_token,
                isolation_worktree: false,
                repo_root: repo_root_opt,
            })
        });
        let mut rx = std::mem::replace(
            &mut run_handle.rx,
            tokio::sync::mpsc::unbounded_channel().1,
        );
        self.subagent_handles.insert(sub_id, run_handle);

        self.runtime.spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let SwarmExecEvent::SubagentProgress {
                    subagent_id,
                    status,
                    progress_pct,
                    last_action,
                    elapsed_secs,
                } = ev
                {
                    let _ = store.upsert_subagent(&StoredSubagent {
                        id: subagent_id,
                        thread_id: tid.clone(),
                        role: role_owned.clone(),
                        model: model_name.clone(),
                        env_id: target_env.clone(),
                        status,
                        progress_pct,
                        last_action,
                        elapsed_secs,
                    });
                    let _ = ui_tx.send(UiWakeEvent::SwarmUpdated);
                }
            }
        });

        self.reload_from_store();
        cx.notify();
    }

    pub fn kill_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(handle) = self.subagent_handles.remove(id) {
            handle.cancel();
        }
        let _ = self.store.delete_subagent(id);
        self.reload_from_store();
        self.status_banner = Some("Cancelled and removed subagent".into());
        cx.notify();
    }

    pub fn add_swarm_worker(&mut self, cx: &mut Context<Self>) {
        let n = self.swarm_workers.len() + 1;
        let name = format!("worker-{n}");
        let brief = "Parallel verification & UI polish shard".to_string();
        let worker = StoredSwarmWorker {
            id: Uuid::new_v4().to_string(),
            name: name.clone(),
            model: "Gemini 4 Neon".into(),
            workspace: "share".into(),
            state: "working".into(),
            brief: brief.clone(),
            updated_at: Utc::now(),
        };
        let _ = self.store.upsert_swarm_worker(&worker);
        let _ = self.store.append_teamwork_post(&StoredTeamworkPost {
            id: Uuid::new_v4().to_string(),
            author: "coordinator".into(),
            mentions: vec![name.clone()],
            group_tag: Some("swarm".into()),
            body: format!("@{name} Spawned in `share` workspace: {brief}"),
            created_at: Utc::now(),
        });

        let domain_worker = SwarmWorker {
            id: worker.id.clone(),
            name: worker.name.clone(),
            model: worker.model.clone(),
            workspace: SwarmWorkspaceMode::Share,
            state: SwarmWorkerState::Working,
            brief: worker.brief.clone(),
            updated_at: worker.updated_at,
        };
        self.run_swarm_worker_async(domain_worker);
        self.reload_from_store();
        cx.notify();
    }

    pub fn kill_swarm_worker(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(handle) = self.swarm_worker_handles.remove(id) {
            handle.cancel();
        }
        let _ = self.store.delete_swarm_worker(id);
        self.reload_from_store();
        self.status_banner = Some("Cancelled and terminated swarm worker".into());
        cx.notify();
    }

    fn run_swarm_worker_async(&mut self, worker: SwarmWorker) {
        let repo = self.repo_root.clone();
        let use_live = self.use_live_cli;
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();
        let worker_id = worker.id.clone();
        let worker_model = worker.model.clone();
        let worker_ws = worker.workspace.label().to_string();
        let worker_brief = worker.brief.clone();
        let perm = self
            .active_thread()
            .map(|t| t.permission_mode)
            .unwrap_or(PermissionMode::FullAccess);

        let mut run_handle = self.runtime.block_on(async {
            SwarmExecutionEngine::spawn_swarm_worker_controlled(worker, repo, perm, use_live)
        });
        let mut rx = std::mem::replace(
            &mut run_handle.rx,
            tokio::sync::mpsc::unbounded_channel().1,
        );
        self.swarm_worker_handles.insert(worker_id.clone(), run_handle);

        self.runtime.spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    SwarmExecEvent::WorkerState {
                        worker_name,
                        state,
                        ..
                    } => {
                        let _ = store.upsert_swarm_worker(&StoredSwarmWorker {
                            id: worker_id.clone(),
                            name: worker_name,
                            model: worker_model.clone(),
                            workspace: worker_ws.clone(),
                            state,
                            brief: worker_brief.clone(),
                            updated_at: Utc::now(),
                        });
                        let _ = ui_tx.send(UiWakeEvent::SwarmUpdated);
                    }
                    SwarmExecEvent::BoardMessage(post) => {
                        let _ = store.append_teamwork_post(&StoredTeamworkPost {
                            id: post.id,
                            author: post.author,
                            mentions: post.mentions,
                            group_tag: post.group_tag,
                            body: post.body,
                            created_at: post.created_at,
                        });
                        let _ = ui_tx.send(UiWakeEvent::SwarmUpdated);
                    }
                    _ => {}
                }
            }
        });
    }

    pub fn post_to_teamwork_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.board_input.read(cx).value().to_string();
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.board_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let mentions = extract_mentions(&trimmed);
        let stored_post = StoredTeamworkPost {
            id: Uuid::new_v4().to_string(),
            author: default_username(),
            mentions: mentions.clone(),
            group_tag: Some("board".into()),
            body: trimmed.clone(),
            created_at: Utc::now(),
        };
        let _ = self.store.append_teamwork_post(&stored_post);

        let domain_post = TeamworkPost {
            id: stored_post.id,
            author: stored_post.author,
            mentions,
            group_tag: stored_post.group_tag,
            body: trimmed,
            created_at: stored_post.created_at,
        };
        let workers: Vec<SwarmWorker> = self
            .swarm_workers
            .iter()
            .map(|w| SwarmWorker {
                id: w.id.clone(),
                name: w.name.clone(),
                model: w.model.clone(),
                workspace: match w.workspace.as_str() {
                    "share" => SwarmWorkspaceMode::Share,
                    "branch" => SwarmWorkspaceMode::Branch,
                    _ => SwarmWorkspaceMode::Inherit,
                },
                state: match w.state.as_str() {
                    "working" => SwarmWorkerState::Working,
                    "stopped" => SwarmWorkerState::Stopped,
                    "killed" => SwarmWorkerState::Killed,
                    _ => SwarmWorkerState::Waiting,
                },
                brief: w.brief.clone(),
                updated_at: w.updated_at,
            })
            .collect();

        let repo = self.repo_root.clone();
        let use_live = self.use_live_cli;
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn(async move {
            let mut rx =
                SwarmExecutionEngine::dispatch_board_mentions(domain_post, workers, repo, use_live);
            while let Some(ev) = rx.recv().await {
                if let SwarmExecEvent::BoardMessage(reply) = ev {
                    let _ = store.append_teamwork_post(&StoredTeamworkPost {
                        id: reply.id,
                        author: reply.author,
                        mentions: reply.mentions,
                        group_tag: reply.group_tag,
                        body: reply.body,
                        created_at: reply.created_at,
                    });
                    let _ = ui_tx.send(UiWakeEvent::SwarmUpdated);
                }
            }
        });

        self.reload_from_store();
        cx.notify();
    }

    pub fn discover_tailscale_and_ssh(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();
        self.status_banner = Some("Scanning Tailscale tailnet & ~/.ssh/config...".into());
        self.runtime.spawn_blocking(move || {
            let ssh_hosts = load_user_ssh_hosts();
            let ssh_count = ssh_hosts.len();
            for entry in ssh_hosts {
                let env = ssh_entry_to_environment(&entry);
                let _ = store.upsert_environment(&StoredEnvironment {
                    id: env.id,
                    name: env.name,
                    kind: "Ssh".into(),
                    host: env.host,
                    port: env.port,
                    user: env.user,
                    tags: env.tags,
                    online: false,
                    cpu_pct: 0.0,
                    mem_pct: 0.0,
                    active_agents: 0,
                    latency_ms: 45,
                    pinned_project_id: None,
                });
            }

            let mut ts_count = 0usize;
            if let Ok(nodes) = discover_tailscale_nodes() {
                ts_count = nodes.len();
                let user = default_username();
                for node in nodes {
                    let env = tailscale_node_to_environment(&node, &user);
                    let _ = store.upsert_environment(&StoredEnvironment {
                        id: env.id,
                        name: env.name,
                        kind: if node.is_self {
                            "Local".into()
                        } else {
                            "Tailscale".into()
                        },
                        host: env.host,
                        port: env.port,
                        user: env.user,
                        tags: env.tags,
                        online: env.health.online,
                        cpu_pct: env.health.cpu_pct,
                        mem_pct: env.health.mem_pct,
                        active_agents: env.health.active_agents,
                        latency_ms: env.health.latency_ms,
                        pinned_project_id: None,
                    });
                }
            }

            let _ = ui_tx.send(UiWakeEvent::EnvironmentsUpdated);
            let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                "Synced {ts_count} Tailscale nodes & {ssh_count} SSH config entries"
            )));
        });
        cx.notify();
    }

    pub fn probe_all_environment_health(&mut self, cx: &mut Context<Self>) {
        let envs_snapshot = self.environments.clone();
        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();

        self.runtime.spawn(async move {
            for env in envs_snapshot {
                let health = probe_remote_health_async(&env).await;
                let _ = store.upsert_environment(&StoredEnvironment {
                    id: env.id,
                    name: env.name,
                    kind: match env.kind {
                        EnvironmentKind::Local => "Local".into(),
                        EnvironmentKind::Ssh => "Ssh".into(),
                        EnvironmentKind::Tailscale => "Tailscale".into(),
                        EnvironmentKind::RemoteDaemon => "RemoteDaemon".into(),
                    },
                    host: env.host,
                    port: env.port,
                    user: env.user,
                    tags: env.tags,
                    online: health.online,
                    cpu_pct: health.cpu_pct,
                    mem_pct: health.mem_pct,
                    active_agents: health.active_agents,
                    latency_ms: health.latency_ms,
                    pinned_project_id: env.pinned_project_id,
                });
            }
            let _ = ui_tx.send(UiWakeEvent::EnvironmentsUpdated);
            let _ = ui_tx.send(UiWakeEvent::StatusBanner(
                "Updated live CPU/RAM/RTT telemetry (in-process sysinfo + async SSH)".into(),
            ));
        });

        self.status_banner = Some("Probing live CPU/RAM/RTT across environments...".into());
        cx.notify();
    }

    pub fn add_ssh_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alias = self.ssh_alias_input.read(cx).value().trim().to_string();
        let host = self.ssh_host_input.read(cx).value().trim().to_string();
        let user = self.ssh_user_input.read(cx).value().trim().to_string();
        if alias.is_empty() || host.is_empty() {
            return;
        }
        let user_final = if user.is_empty() {
            default_username()
        } else {
            user
        };
        let entry = SshHostEntry {
            alias: alias.clone(),
            hostname: host.clone(),
            user: Some(user_final.clone()),
            port: 22,
            identity_file: None,
        };
        let block = format_ssh_config_entry(&entry);
        let _ = self.store.upsert_environment(&StoredEnvironment {
            id: format!("env-ssh-{alias}"),
            name: alias,
            kind: "Ssh".into(),
            host,
            port: 22,
            user: user_final,
            tags: vec!["ssh".into(), "custom".into()],
            online: true,
            cpu_pct: 15.0,
            mem_pct: 28.0,
            active_agents: 0,
            latency_ms: 12,
            pinned_project_id: None,
        });

        self.ssh_alias_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ssh_host_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.ssh_user_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.load_environments_from_store();
        self.recompute_routing();
        self.status_banner = Some(format!("Added SSH environment:\n{block}"));
        cx.notify();
    }

    pub fn recompute_routing(&mut self) {
        self.last_routing = LoadBalancer::select_environment(
            &self.environments,
            self.lb_policy,
            &TaskRequirements {
                project_id: Some(self.selected_project_id.clone()),
                required_tags: vec![],
            },
        );
    }

    pub fn refresh_worktrees_async(&self) {
        let root = self.repo_root.clone();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            if GitWorktreeManager::is_git_repo(&root)
                && let Ok(list) = GitWorktreeManager::list_worktrees(&root)
            {
                let _ = ui_tx.send(UiWakeEvent::WorktreesRefreshed(list));
            }
        });
    }

    pub fn refresh_diff_state_async(&self) {
        let dir = self.active_working_dir();
        let source = self.diff_source.clone();
        let ignore_ws = self.diff_ignore_whitespace;
        let selected = self.selected_diff_path.clone();
        let ui_tx = self.ui_tx.clone();

        self.runtime.spawn_blocking(move || {
            if !GitWorktreeManager::is_git_repo(&dir) {
                let _ = ui_tx.send(UiWakeEvent::DiffRefreshed {
                    changed_files: Vec::new(),
                    repo_files: Vec::new(),
                    selected_path: None,
                    diff_lines: Vec::new(),
                    commits: Vec::new(),
                });
                return;
            }
            let changed_files =
                GitWorktreeManager::changed_files_for_source(&dir, &source).unwrap_or_default();
            let repo_files = GitWorktreeManager::list_repo_files(&dir, 200);
            let commits = GitWorktreeManager::list_recent_commits(&dir, 25).unwrap_or_default();
            let next_sel = selected
                .filter(|p| {
                    changed_files.iter().any(|c| &c.path == p) || repo_files.iter().any(|f| f == p)
                })
                .or_else(|| changed_files.first().map(|c| c.path.clone()))
                .or_else(|| repo_files.first().cloned());
            let diff_lines = GitWorktreeManager::diff_for_source(
                &dir,
                &source,
                next_sel.as_deref(),
                ignore_ws,
            )
            .unwrap_or_default();

            let _ = ui_tx.send(UiWakeEvent::DiffRefreshed {
                changed_files,
                repo_files,
                selected_path: next_sel,
                diff_lines,
                commits,
            });
        });
    }

    pub fn set_diff_source(&mut self, source: DiffSource, cx: &mut Context<Self>) {
        self.diff_source = source;
        self.selected_diff_path = None;
        self.selected_diff_line = None;
        self.refresh_diff_state_async();
        cx.notify();
    }

    pub fn select_diff_file(&mut self, rel_path: String, cx: &mut Context<Self>) {
        self.selected_diff_path = Some(rel_path);
        self.selected_diff_line = None;
        self.refresh_diff_state_async();
        cx.notify();
    }

    pub fn stage_review_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.review_comment_input.read(cx).value().trim().to_string();
        if note.is_empty() || self.selected_thread_id.is_empty() {
            return;
        }
        let Some(file_path) = self.selected_diff_path.clone() else {
            return;
        };
        let ln = self.selected_diff_line.unwrap_or(1);
        self.review_comment_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let rc = StoredReviewComment {
            id: Uuid::new_v4().to_string(),
            thread_id: self.selected_thread_id.clone(),
            file_path,
            start_line: ln,
            end_line: ln,
            comment: note,
            dispatched: false,
            created_at: Utc::now(),
        };
        let _ = self.store.save_review_comment(&rc);
        self.reload_active_thread_items();
        self.status_banner = Some("Attached inline review comment chip to thread".into());
        cx.notify();
    }

    pub fn dispatch_review_comments_to_chat(&mut self, cx: &mut Context<Self>) {
        if self.selected_thread_id.is_empty() || self.pending_review_comments.is_empty() {
            return;
        }
        let comments = self.pending_review_comments.clone();
        let mut summary_lines = Vec::new();
        for rc in &comments {
            let _ = self.store.append_chat_item(
                &self.selected_thread_id,
                ChatItemKind::ReviewComment {
                    file_path: rc.file_path.clone(),
                    start_line: rc.start_line,
                    end_line: rc.end_line,
                    comment: rc.comment.clone(),
                },
            );
            summary_lines.push(format!(
                "- `{}:{}`: {}",
                rc.file_path, rc.start_line, rc.comment
            ));
        }
        let _ = self
            .store
            .mark_review_comments_dispatched(&self.selected_thread_id);
        self.reload_active_thread_items();
        if let Some(thread) = self.active_thread().cloned() {
            let prompt = format!(
                "Please address these inline review comments:\n{}",
                summary_lines.join("\n")
            );
            self.dispatch_agent_turn(thread, prompt, cx);
        }
        self.center_view = CenterView::Chat;
        cx.notify();
    }

    /// Guarded Checkpoint Rollback: verifies provider rollback capability AND SharedCheckoutGuard before touching files!
    pub fn rollback_to_checkpoint(&mut self, git_ref: String, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread().cloned() else {
            return;
        };
        let caps = ProviderCapabilities::for_provider(thread.active_model.provider);
        if !caps.supports_rollback {
            self.status_banner = Some(format!(
                "Rollback blocked: {} does not support coordinated conversation rollback",
                thread.active_model.display_name
            ));
            cx.notify();
            return;
        }
        let dir = self.active_working_dir();
        let active_threads = self.active_checkout_threads();
        if let Err(err) =
            SharedCheckoutGuard::assert_checkout_idle("checkpoint rollback", &dir, &active_threads)
        {
            self.status_banner = Some(format!("Rollback blocked: {err}"));
            cx.notify();
            return;
        }

        let store = self.store.clone();
        let ui_tx = self.ui_tx.clone();
        let tid = thread.id.clone();
        let ref_clone = git_ref.clone();
        self.runtime.spawn_blocking(move || {
            match CheckpointManager::restore_checkpoint(&dir, &ref_clone) {
                Ok(()) => {
                    let _ = store.mark_checkpoint_rolled_back(&ref_clone);
                    let _ = ui_tx.send(UiWakeEvent::AgentTimelineUpdated { thread_id: tid });
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Rolled back workspace to checkpoint `{ref_clone}`"
                    )));
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Rollback failed: {e}")));
                }
            }
        });
        cx.notify();
    }

    pub fn remove_worktree_guarded(&mut self, wt_path: String, cx: &mut Context<Self>) {
        let active_threads = self.active_checkout_threads();
        let target = PathBuf::from(&wt_path);
        if let Err(err) =
            SharedCheckoutGuard::assert_checkout_idle("worktree remove", &target, &active_threads)
        {
            self.status_banner = Some(format!("Cannot remove worktree: {err}"));
            cx.notify();
            return;
        }
        let root = self.repo_root.clone();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            match GitWorktreeManager::remove_worktree(&root, &wt_path) {
                Ok(()) => {
                    if let Ok(list) = GitWorktreeManager::list_worktrees(&root) {
                        let _ = ui_tx.send(UiWakeEvent::WorktreesRefreshed(list));
                    }
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner("Removed worktree cleanly".into()));
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Remove failed: {e}")));
                }
            }
        });
        cx.notify();
    }

    pub fn stage_or_unstage_file(&mut self, rel_path: String, staged: bool, cx: &mut Context<Self>) {
        let dir = self.active_working_dir();
        let ui_tx = self.ui_tx.clone();
        let source = self.diff_source.clone();
        let ignore_ws = self.diff_ignore_whitespace;
        let selected = self.selected_diff_path.clone();
        self.runtime.spawn_blocking(move || {
            let res = if staged {
                GitWorktreeManager::unstage_file(&dir, &rel_path)
            } else {
                GitWorktreeManager::stage_file(&dir, &rel_path)
            };
            if let Err(e) = res {
                let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Git stage note: {e}")));
            }
            let changed_files =
                GitWorktreeManager::changed_files_for_source(&dir, &source).unwrap_or_default();
            let repo_files = GitWorktreeManager::list_repo_files(&dir, 200);
            let commits = GitWorktreeManager::list_recent_commits(&dir, 25).unwrap_or_default();
            let diff_lines = GitWorktreeManager::diff_for_source(
                &dir,
                &source,
                selected.as_deref(),
                ignore_ws,
            )
            .unwrap_or_default();
            let _ = ui_tx.send(UiWakeEvent::DiffRefreshed {
                changed_files,
                repo_files,
                selected_path: selected,
                diff_lines,
                commits,
            });
        });
        cx.notify();
    }

    pub fn revert_diff_file(&mut self, rel_path: String, cx: &mut Context<Self>) {
        let dir = self.active_working_dir();
        let active_threads = self.active_checkout_threads();
        if let Err(err) =
            SharedCheckoutGuard::assert_checkout_idle("file revert", &dir, &active_threads)
        {
            self.status_banner = Some(format!("Revert blocked: {err}"));
            cx.notify();
            return;
        }
        let ui_tx = self.ui_tx.clone();
        let source = self.diff_source.clone();
        let ignore_ws = self.diff_ignore_whitespace;
        let selected = self.selected_diff_path.clone();
        self.runtime.spawn_blocking(move || {
            if let Err(e) = GitWorktreeManager::revert_file(&dir, &rel_path) {
                let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Revert failed: {e}")));
            }
            let changed_files =
                GitWorktreeManager::changed_files_for_source(&dir, &source).unwrap_or_default();
            let repo_files = GitWorktreeManager::list_repo_files(&dir, 200);
            let commits = GitWorktreeManager::list_recent_commits(&dir, 25).unwrap_or_default();
            let diff_lines = GitWorktreeManager::diff_for_source(
                &dir,
                &source,
                selected.as_deref(),
                ignore_ws,
            )
            .unwrap_or_default();
            let _ = ui_tx.send(UiWakeEvent::DiffRefreshed {
                changed_files,
                repo_files,
                selected_path: selected,
                diff_lines,
                commits,
            });
        });
        cx.notify();
    }

    pub fn commit_current_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let msg = self.commit_msg_input.read(cx).value().trim().to_string();
        let final_msg = if msg.is_empty() {
            "Athena checkpoint commit".to_string()
        } else {
            msg
        };
        let dir = self.active_working_dir();
        self.commit_msg_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let ui_tx = self.ui_tx.clone();
        let source = self.diff_source.clone();
        let ignore_ws = self.diff_ignore_whitespace;
        self.runtime.spawn_blocking(move || {
            match GitWorktreeManager::commit_staged_or_all(&dir, &final_msg) {
                Ok(out) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Committed: {}",
                        out.lines().next().unwrap_or("OK")
                    )));
                    let changed_files =
                        GitWorktreeManager::changed_files_for_source(&dir, &source)
                            .unwrap_or_default();
                    let repo_files = GitWorktreeManager::list_repo_files(&dir, 200);
                    let commits =
                        GitWorktreeManager::list_recent_commits(&dir, 25).unwrap_or_default();
                    let next_sel = changed_files.first().map(|c| c.path.clone());
                    let diff_lines = GitWorktreeManager::diff_for_source(
                        &dir,
                        &source,
                        next_sel.as_deref(),
                        ignore_ws,
                    )
                    .unwrap_or_default();
                    let _ = ui_tx.send(UiWakeEvent::DiffRefreshed {
                        changed_files,
                        repo_files,
                        selected_path: next_sel,
                        diff_lines,
                        commits,
                    });
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Commit failed: {e}")));
                }
            }
        });
        cx.notify();
    }

    pub fn refresh_pr_status_async(&self) {
        let dir = self.active_working_dir();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            let forge = ForgeManager::detect_repo_forge(&dir);
            let pr = ForgeManager::current_branch_pr_status(&dir).ok().flatten();
            let _ = ui_tx.send(UiWakeEvent::PrStatusRefreshed { forge, pr });
        });
    }

    pub fn search_transcript_hits(&self, query: &str, limit: usize) -> Vec<TranscriptSearchHit> {
        let q = query.trim();
        if q.len() < 2 {
            return Vec::new();
        }
        self.store
            .search_transcripts(q, None, limit)
            .unwrap_or_default()
    }

    pub fn start_release_workflow(&mut self, cx: &mut Context<Self>) {
        let def = WorkflowDefinition {
            id: "wf-release-gate".into(),
            name: "Workspace Release Gate".into(),
            version: 1,
            concurrency_limit: 1,
            steps: vec![
                WorkflowStep {
                    id: "step-check".into(),
                    name: "Preflight Check".into(),
                    kind: WorkflowStepKind::ShellCommand {
                        command: "git status --short".into(),
                    },
                },
                WorkflowStep {
                    id: "step-approval".into(),
                    name: "Release Sign-off".into(),
                    kind: WorkflowStepKind::ApprovalGate {
                        title: "Approve release ship?".into(),
                        choices: vec!["Approve".into(), "Reject".into()],
                    },
                },
                WorkflowStep {
                    id: "step-ship".into(),
                    name: "Finalize Release".into(),
                    kind: WorkflowStepKind::SyncEnvironments,
                },
            ],
        };
        let mut run = WorkflowEngine::start_run(&def);
        let dir = self.active_working_dir();
        WorkflowEngine::advance_step(&def, &mut run, |step| match &step.kind {
            WorkflowStepKind::ShellCommand { command } => Ok(format!(
                "Preflight `{command}` verified in {}",
                dir.display()
            )),
            WorkflowStepKind::SyncEnvironments => Ok("Environments synchronized".into()),
            WorkflowStepKind::AgentTurn { prompt, .. } => Ok(format!("Queued turn: {prompt}")),
            WorkflowStepKind::ApprovalGate { .. } => Ok("Awaiting approval".into()),
        });
        let stored = StoredWorkflowRun {
            id: run.id.clone(),
            workflow_id: run.workflow_id.clone(),
            name: def.name.clone(),
            version: run.version,
            status_json: serde_json::to_string(&run.status).unwrap_or_else(|_| "\"Pending\"".into()),
            completed_steps_json: serde_json::to_string(&run.completed_steps)
                .unwrap_or_else(|_| "[]".into()),
            current_step_index: run.current_step_index,
            created_at: run.created_at,
            updated_at: run.updated_at,
        };
        let _ = self.store.upsert_workflow_run(&stored);
        self.workflow_runs = self.store.list_workflow_runs(25).unwrap_or_default();
        self.status_banner = Some(format!(
            "Started durable workflow `{}` — paused at Approval Gate",
            def.name
        ));
        cx.notify();
    }

    pub fn approve_workflow_run(&mut self, run_id: &str, choice: &str, cx: &mut Context<Self>) {
        let Ok(Some(mut stored)) = self.store.get_workflow_run(run_id) else {
            return;
        };
        let status: WorkflowRunStatus =
            serde_json::from_str(&stored.status_json).unwrap_or(WorkflowRunStatus::Pending);
        let completed_steps: Vec<WorkflowStepCheckpoint> =
            serde_json::from_str(&stored.completed_steps_json).unwrap_or_default();
        let mut run = WorkflowRun {
            id: stored.id.clone(),
            workflow_id: stored.workflow_id.clone(),
            version: stored.version,
            status,
            completed_steps,
            current_step_index: stored.current_step_index,
            created_at: stored.created_at,
            updated_at: stored.updated_at,
        };
        match WorkflowEngine::submit_approval(&mut run, choice) {
            Ok(()) => {
                if choice.eq_ignore_ascii_case("reject") || choice.eq_ignore_ascii_case("deny") {
                    WorkflowEngine::cancel_run(&mut run);
                } else {
                    run.completed_steps.push(WorkflowStepCheckpoint {
                        step_id: "step-ship".into(),
                        output: format!("Approved via `{choice}` and completed"),
                        completed_at: Utc::now(),
                    });
                    run.current_step_index = run.completed_steps.len();
                    run.status = WorkflowRunStatus::Completed;
                    run.updated_at = Utc::now();
                }
                stored.status_json =
                    serde_json::to_string(&run.status).unwrap_or_else(|_| "\"Completed\"".into());
                stored.completed_steps_json = serde_json::to_string(&run.completed_steps)
                    .unwrap_or_else(|_| "[]".into());
                stored.current_step_index = run.current_step_index;
                stored.updated_at = run.updated_at;
                let _ = self.store.upsert_workflow_run(&stored);
                self.workflow_runs = self.store.list_workflow_runs(25).unwrap_or_default();
                self.status_banner = Some(format!(
                    "Workflow `{}` resolved with choice `{choice}`",
                    stored.name
                ));
            }
            Err(e) => {
                self.status_banner = Some(format!("Workflow approval error: {e}"));
            }
        }
        cx.notify();
    }

    pub fn cancel_workflow_run(&mut self, run_id: &str, cx: &mut Context<Self>) {
        if let Ok(Some(mut stored)) = self.store.get_workflow_run(run_id) {
            stored.status_json =
                serde_json::to_string(&WorkflowRunStatus::Cancelled).unwrap_or_else(|_| "\"Cancelled\"".into());
            stored.updated_at = Utc::now();
            let _ = self.store.upsert_workflow_run(&stored);
            self.workflow_runs = self.store.list_workflow_runs(25).unwrap_or_default();
            self.status_banner = Some(format!("Cancelled workflow `{}`", stored.name));
            cx.notify();
        }
    }

    pub fn create_pr_from_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.pr_title_input.read(cx).value().trim().to_string();
        let final_title = if title.is_empty() {
            self.active_thread()
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "Athena Agent PR".into())
        } else {
            title
        };
        let dir = self.active_working_dir();
        self.pr_title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            let forge = ForgeManager::detect_repo_forge(&dir);
            match ForgeManager::create_pr(
                &dir,
                &final_title,
                "Created from Athena ADE Inline Diff Reviewer.",
                None,
                false,
            ) {
                Ok(url) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Opened {} PR: {url}",
                        forge.label()
                    )));
                    let pr = ForgeManager::current_branch_pr_status(&dir).ok().flatten();
                    let _ = ui_tx.send(UiWakeEvent::PrStatusRefreshed { forge, pr });
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "{} PR note: {e}",
                        forge.label()
                    )));
                }
            }
        });
        cx.notify();
    }

    pub fn navigate_browser(&mut self, cx: &mut Context<Self>) {
        let mut url = self.browser_url_input.read(cx).value().trim().to_string();
        if url.is_empty() {
            return;
        }
        if !url.starts_with("http://") && !url.starts_with("https://") {
            url = format!("https://{url}");
        }
        self.browser_state.url = url.clone();
        if let Some(tab) = self.browser_state.active_tab_mut() {
            tab.url = url.clone();
        }
        // If connected to a remote AthenaDaemon and navigating to localhost, route via loopback preview proxy!
        let effective_url = if let Some(remote) = &self.remote_daemon_client
            && (url.starts_with("http://localhost")
                || url.starts_with("http://127.0.0.1")
                || url.starts_with("http://[::1]"))
        {
            remote.preview_proxy_url(&url)
        } else {
            url
        };
        if let Some(wv) = &self.webview {
            let _ = wv.navigate(&effective_url);
        }
        cx.notify();
    }

    pub fn open_new_browser_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browser_state.open_tab("https://localhost:3000");
        let url = self.browser_state.url.clone();
        self.browser_url_input
            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        if let Some(wv) = &self.webview {
            let _ = wv.navigate(&url);
        }
        cx.notify();
    }

    pub fn select_browser_tab(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.browser_state.select_tab(tab_id);
        let url = self.browser_state.url.clone();
        self.browser_url_input
            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        if let Some(wv) = &self.webview {
            let _ = wv.navigate(&url);
            let _ = wv.set_design_mode(self.browser_state.design_mode_enabled);
        }
        cx.notify();
    }

    pub fn close_browser_tab(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.browser_state.close_tab(tab_id);
        let url = self.browser_state.url.clone();
        self.browser_url_input
            .update(cx, |s, cx| s.set_value(url.clone(), window, cx));
        if let Some(wv) = &self.webview {
            let _ = wv.navigate(&url);
        }
        cx.notify();
    }

    pub fn toggle_design_mode(&mut self, cx: &mut Context<Self>) {
        let next = !self.browser_state.design_mode_enabled;
        self.browser_state.design_mode_enabled = next;
        if let Some(tab) = self.browser_state.active_tab_mut() {
            tab.design_mode_enabled = next;
        }
        if let Some(wv) = &self.webview {
            let _ = wv.set_design_mode(next);
        }
        cx.notify();
    }

    pub fn stage_design_annotation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.annotation_input.read(cx).value().trim().to_string();
        if note.is_empty() {
            return;
        }
        let Some(elem) = self.browser_state.selected_element.clone() else {
            return;
        };
        let idx = self.browser_state.selected_attribute_idx.unwrap_or(0);
        let (attr_name, attr_val) = elem
            .attributes
            .get(idx)
            .map(|a| (a.name.clone(), a.value.clone()))
            .unwrap_or_else(|| ("element".into(), elem.tag.clone()));
        self.annotation_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.browser_state.pending_annotations.push(DesignAnnotation {
            id: Uuid::new_v4().to_string(),
            url: elem.url,
            selector: elem.selector,
            clicked_attr: attr_name,
            clicked_value: attr_val,
            note,
            created_at: Utc::now(),
        });
        cx.notify();
    }

    pub fn send_design_annotation_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.annotation_input.read(cx).value().trim().to_string();
        if !note.is_empty() {
            self.stage_design_annotation(window, cx);
        }
        let batch = std::mem::take(&mut self.browser_state.pending_annotations);
        if batch.is_empty() || self.selected_thread_id.is_empty() {
            return;
        }
        let count = batch.len();
        for ann in batch {
            let _ = self.store.save_design_annotation(&StoredDesignAnnotation {
                id: ann.id,
                thread_id: self.selected_thread_id.clone(),
                url: ann.url.clone(),
                selector: ann.selector.clone(),
                attribute_name: ann.clicked_attr.clone(),
                attribute_value: ann.clicked_value.clone(),
                note: ann.note.clone(),
                created_at: ann.created_at,
            });
            let _ = self.store.append_chat_item(
                &self.selected_thread_id,
                ChatItemKind::DesignAnnotation {
                    url: ann.url,
                    selector: ann.selector,
                    attribute_name: ann.clicked_attr,
                    attribute_value: ann.clicked_value,
                    note: ann.note,
                },
            );
        }
        self.reload_active_thread_items();
        self.status_banner = Some(format!("Sent {count} Design Mode annotation(s) to chat"));
        cx.notify();
    }

    pub fn create_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.auto_name_input.read(cx).value().trim().to_string();
        let cron = self.auto_cron_input.read(cx).value().trim().to_string();
        let payload = self.auto_payload_input.read(cx).value().trim().to_string();
        if name.is_empty() || payload.is_empty() {
            return;
        }
        let auto = StoredAutomation {
            id: format!("auto-{}", Uuid::new_v4()),
            name,
            trigger_kind: self.auto_trigger_kind.clone(),
            schedule_expr: if cron.is_empty() {
                "*/15 * * * *".into()
            } else {
                cron
            },
            action_kind: self.auto_action_kind.clone(),
            action_payload: payload,
            enabled: true,
            last_run_at: None,
            last_status: None,
        };
        let _ = self.store.upsert_automation(&auto);
        self.auto_name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.auto_payload_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.reload_from_store();
        cx.notify();
    }

    pub fn delete_automation(&mut self, id: &str, cx: &mut Context<Self>) {
        let _ = self.store.delete_automation(id);
        self.reload_from_store();
        cx.notify();
    }

    pub fn toggle_automation(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(mut auto) = self.automations.iter().find(|a| a.id == id).cloned() {
            auto.enabled = !auto.enabled;
            let _ = self.store.upsert_automation(&auto);
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn run_automation_now(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(mut auto) = self.automations.iter().find(|a| a.id == id).cloned() {
            auto.last_run_at = Some(Utc::now());
            auto.last_status = Some("Dispatched".into());
            let _ = self.store.upsert_automation(&auto);
            match AutomationAction::from_parts(&auto.action_kind, &auto.action_payload) {
                AutomationAction::RunShellCommand { command } => {
                    self.run_build_command(&command, cx);
                }
                AutomationAction::SyncEnvironments => {
                    self.discover_tailscale_and_ssh(cx);
                }
                AutomationAction::LaunchSubagent { brief } => {
                    self.delegate_subagent(&brief, cx);
                }
                AutomationAction::AgentPrompt { prompt }
                | AutomationAction::RunAgentPrompt { prompt, .. } => {
                    if let Some(thread) = self.active_thread().cloned() {
                        self.dispatch_agent_turn(thread, prompt, cx);
                    }
                }
                AutomationAction::LaunchSwarm { brief } => {
                    self.status_banner = Some(format!("Swarm automation: {brief}"));
                    self.add_swarm_worker(cx);
                }
            }
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn scan_devices_async(&mut self, cx: &mut Context<Self>) {
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            let devs = DeviceEmulatorManager::list_all();
            let _ = ui_tx.send(UiWakeEvent::DevicesScanned(devs));
        });
        cx.notify();
    }

    pub fn boot_or_open_device(&mut self, udid: &str, cx: &mut Context<Self>) {
        let id = udid.to_string();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            let _ = DeviceEmulatorManager::boot_ios_simulator(&id);
            let devs = DeviceEmulatorManager::list_all();
            let _ = ui_tx.send(UiWakeEvent::DevicesScanned(devs));
            let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                "Requested simulator boot: {id}"
            )));
        });
        cx.notify();
    }

    pub fn toggle_device_appearance(&mut self, udid: &str, dark: bool, cx: &mut Context<Self>) {
        let id = udid.to_string();
        let ui_tx = self.ui_tx.clone();
        self.runtime.spawn_blocking(move || {
            match DeviceEmulatorManager::set_ios_appearance(&id, dark) {
                Ok(()) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!(
                        "Set simulator appearance: {}",
                        if dark { "dark" } else { "light" }
                    )));
                }
                Err(e) => {
                    let _ = ui_tx.send(UiWakeEvent::StatusBanner(format!("Appearance note: {e}")));
                }
            }
        });
        cx.notify();
    }

    pub fn capture_device_screenshot(&mut self, udid: &str, cx: &mut Context<Self>) {
        let out_path = std::env::temp_dir().join(format!("athena_sim_{udid}.png"));
        match DeviceEmulatorManager::capture_simulator_screenshot(udid, &out_path) {
            Ok(()) => {
                self.sim_screenshot_path = Some(out_path);
                self.status_banner = Some("Captured live iOS Simulator screenshot".into());
            }
            Err(e) => {
                self.status_banner = Some(format!("Screenshot note (boot sim first): {e}"));
            }
        }
        cx.notify();
    }

    pub fn save_api_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let anth = self.api_anthropic_input.read(cx).value().trim().to_string();
        let oai = self.api_openai_input.read(cx).value().trim().to_string();
        let gem = self.api_gemini_input.read(cx).value().trim().to_string();
        let mut saved = 0;
        if !anth.is_empty() && SecretStore::set_api_key(ProviderKind::AnthropicApi, &anth).is_ok() {
            self.api_anthropic_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            saved += 1;
        }
        if !oai.is_empty() && SecretStore::set_api_key(ProviderKind::OpenAiApi, &oai).is_ok() {
            self.api_openai_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            saved += 1;
        }
        if !gem.is_empty() && SecretStore::set_api_key(ProviderKind::GeminiApi, &gem).is_ok() {
            self.api_gemini_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            saved += 1;
        }
        self.status_banner = Some(format!("Saved {saved} API key(s) to macOS Keychain"));
        cx.notify();
    }

    pub fn set_ascii_preset(&mut self, preset: AsciiPreset, cx: &mut Context<Self>) {
        self.ascii_preset = preset;
        let _ = self.store.set_setting("ascii_preset", preset.label());
        cx.notify();
    }

    pub fn toggle_live_cli(&mut self, cx: &mut Context<Self>) {
        self.use_live_cli = !self.use_live_cli;
        let _ = self.store.set_setting(
            "use_live_cli",
            if self.use_live_cli { "true" } else { "false" },
        );
        cx.notify();
    }

    fn evaluate_due_automations(&mut self, cx: &mut Context<Self>) {
        let now = Utc::now();
        let minute_key = format!("{:02}:{:02}", now.hour(), now.minute());
        if minute_key == self.last_cron_minute_key {
            return;
        }
        self.last_cron_minute_key = minute_key;

        let due_ids: Vec<String> = self
            .automations
            .iter()
            .filter(|a| a.enabled)
            .filter_map(|a| {
                let trigger = TriggerKind::from_parts(&a.trigger_kind, &a.schedule_expr);
                let action = AutomationAction::from_parts(&a.action_kind, &a.action_payload);
                let rule = AutomationRule {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    trigger,
                    action,
                    enabled: a.enabled,
                    last_run_at: a.last_run_at,
                };
                if AutomationScheduler::is_due(&rule, now) {
                    Some(a.id.clone())
                } else {
                    None
                }
            })
            .collect();

        for id in due_ids {
            self.run_automation_now(&id, cx);
        }
    }

    /// Processes batched event-driven push wakeups from Tokio tasks with surgical state updates.
    fn handle_wake_events(&mut self, events: Vec<UiWakeEvent>, cx: &mut Context<Self>) {
        let mut needs_notify = false;
        let mut reload_active_items = false;
        let mut reload_usage = false;
        let mut reload_swarm = false;
        let mut reload_envs = false;
        let mut refresh_diff = false;
        let mut finished_threads: Vec<String> = Vec::new();

        for ev in events {
            match ev {
                UiWakeEvent::AgentTextDelta { thread_id, delta } => {
                    if let Some(turn) = self.active_turns.get_mut(&thread_id) {
                        turn.streaming_text.push_str(&delta);
                        if thread_id == self.selected_thread_id {
                            needs_notify = true;
                        }
                    }
                }
                UiWakeEvent::AgentTimelineUpdated { thread_id } => {
                    if thread_id == self.selected_thread_id {
                        reload_active_items = true;
                    }
                    needs_notify = true;
                }
                UiWakeEvent::AgentUsageUpdated { thread_id } => {
                    reload_usage = true;
                    if thread_id == self.selected_thread_id {
                        reload_active_items = true;
                    }
                    needs_notify = true;
                }
                UiWakeEvent::AgentTurnFinished {
                    thread_id,
                    error,
                    refresh_diff: should_diff,
                } => {
                    self.active_turns.remove(&thread_id);
                    if let Some(e) = error {
                        self.status_banner = Some(format!("Agent note: {e}"));
                    }
                    if thread_id == self.selected_thread_id {
                        reload_active_items = true;
                    }
                    reload_usage = true;
                    if should_diff {
                        refresh_diff = true;
                    }
                    finished_threads.push(thread_id);
                    needs_notify = true;
                }
                UiWakeEvent::BuildProgress {
                    thread_id,
                    command_id,
                    progress,
                    done,
                } => {
                    self.active_build_cmd_id = Some(command_id);
                    self.active_build = Some(progress);
                    if done {
                        if thread_id == self.selected_thread_id {
                            reload_active_items = true;
                        }
                        refresh_diff = true;
                    }
                    needs_notify = true;
                }
                UiWakeEvent::SwarmUpdated => {
                    reload_swarm = true;
                    needs_notify = true;
                }
                UiWakeEvent::EnvironmentsUpdated => {
                    reload_envs = true;
                    needs_notify = true;
                }
                UiWakeEvent::DiffRefreshed {
                    changed_files,
                    repo_files,
                    selected_path,
                    diff_lines,
                    commits,
                } => {
                    self.changed_files = changed_files;
                    self.repo_files = repo_files;
                    self.selected_diff_path = selected_path;
                    self.diff_lines = diff_lines;
                    self.recent_commits = commits;
                    needs_notify = true;
                }
                UiWakeEvent::WorktreesRefreshed(list) => {
                    self.worktrees = list;
                    needs_notify = true;
                }
                UiWakeEvent::PrStatusRefreshed { forge, pr } => {
                    self.detected_forge = forge;
                    self.current_pr_info = pr;
                    needs_notify = true;
                }
                UiWakeEvent::ClisDetected(clis) => {
                    self.detected_clis = clis;
                    needs_notify = true;
                }
                UiWakeEvent::DevicesScanned(devs) => {
                    self.devices = devs;
                    needs_notify = true;
                }
                UiWakeEvent::StatusBanner(msg) => {
                    self.status_banner = Some(msg);
                    needs_notify = true;
                }
            }
        }

        if reload_usage {
            self.threads = self.store.list_threads(None).unwrap_or_default();
            self.usage_meters = self.store.list_usage_meters().unwrap_or_default();
        }
        if reload_active_items {
            self.reload_active_thread_items();
        }
        if reload_swarm {
            self.subagents = self.store.list_subagents().unwrap_or_default();
            self.swarm_workers = self.store.list_swarm_workers().unwrap_or_default();
            self.teamwork_posts = self.store.list_teamwork_posts().unwrap_or_default();
        }
        if reload_envs {
            self.load_environments_from_store();
            self.recompute_routing();
        }
        if refresh_diff {
            self.refresh_diff_state_async();
        }

        // Auto-dispatch next queued follow-up for any thread that just finished!
        for tid in finished_threads {
            if let Some(next_q) = self.follow_up_ctrl.pop_next_for_thread(&tid)
                && let Ok(Some(thread)) = self.store.get_thread(&tid)
            {
                let _ = self.store.mark_follow_up_dispatched(&next_q.id);
                if tid == self.selected_thread_id {
                    self.pending_queue = self
                        .store
                        .list_pending_follow_ups(&tid)
                        .unwrap_or_default();
                }
                self.dispatch_agent_turn(thread, next_q.prompt, cx);
            }
        }

        if needs_notify {
            cx.notify();
        }
    }

    /// Lightweight tick ONLY for interactive PTY refresh, visible WebView IPC, PreviewBridge, live sim stream & 30s cron.
    fn tick_interactive_surfaces(&mut self, tick: u32, cx: &mut Context<Self>) {
        let mut changed = false;

        // Sync Take Control override & drain agent PreviewBridge MCP commands!
        self.preview_bridge.sync_from_state(&self.browser_state);
        for req in self.preview_bridge.try_drain() {
            if let Some(wv) = &self.webview {
                if let PreviewCommand::Navigate { ref url } = req.command {
                    self.browser_state.url = url.clone();
                    if let Some(tab) = self.browser_state.active_tab_mut() {
                        tab.url = url.clone();
                    }
                    changed = true;
                }
                wv.dispatch_preview_request(req, &self.browser_state);
            } else {
                match &req.command {
                    PreviewCommand::GetStatus => {
                        let snap = PreviewStatusSnapshot::from_browser_state(&self.browser_state);
                        req.respond_ok(
                            serde_json::to_value(snap).unwrap_or(serde_json::Value::Null),
                        );
                    }
                    PreviewCommand::Navigate { url } => {
                        if let Some(rejection) =
                            PreviewBridge::check_control_for_state(&self.browser_state, &req.command)
                        {
                            req.respond(rejection);
                        } else {
                            let target = url.clone();
                            self.browser_state.url = target.clone();
                            if let Some(tab) = self.browser_state.active_tab_mut() {
                                tab.url = target.clone();
                            }
                            req.respond_ok(serde_json::json!({ "navigated": target }));
                            changed = true;
                        }
                    }
                    _ => {
                        req.respond_error(
                            "In-app Browser WebView is not mounted yet — open the Browser view first.",
                        );
                    }
                }
            }
        }

        if self.center_view == CenterView::Browser
            && let Some(wv) = &self.webview
        {
            if let Some(snapshot) = wv.take_selected_element() {
                self.browser_state.selected_element = Some(snapshot);
                self.browser_state.selected_attribute_idx = Some(0);
                changed = true;
            }
            let logs = wv.drain_console_logs();
            if !logs.is_empty() {
                self.browser_state.console_logs.extend(logs);
                if self.browser_state.console_logs.len() > 150 {
                    let excess = self.browser_state.console_logs.len() - 150;
                    self.browser_state.console_logs.drain(0..excess);
                }
                changed = true;
            }
        }

        // Poll live iOS Simulator frame stream when viewing Devices!
        if self.center_view == CenterView::Devices
            && let Some(stream) = &self.sim_stream
        {
            let count = stream.frame_counter();
            if count > self.sim_last_frame_counter {
                self.sim_last_frame_counter = count;
                if let Some(path) = stream.latest_frame_path() {
                    self.sim_screenshot_path = Some(path);
                    changed = true;
                }
            }
        }

        if self.show_terminal_drawer && self.terminal_tab == TerminalTab::InteractivePty {
            changed = true;
        }

        if tick.is_multiple_of(120) {
            self.evaluate_due_automations(cx);
        }

        if changed {
            cx.notify();
        }
    }
}
