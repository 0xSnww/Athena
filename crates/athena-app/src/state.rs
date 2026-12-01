use athena_agents::{
    AgentEvent, AgentRunner, AgentTurnHandle, CliDetector, ContextHandoffBuilder, DetectedCli,
    FollowUpDispatch, FollowUpQueueController, ModelSwitcher, SecretStore,
};
use athena_automation::{AutomationAction, AutomationRule, AutomationScheduler, TriggerKind};
use athena_browser::{
    BrowserState, DesignAnnotation, DeviceEmulatorManager, DevicePreset, EmbeddedWebView,
    EmulatorDevice,
};
use athena_core::{
    AsciiPreset, BuildState, ChatItem, ChatItemKind, ModelRef, Project, ProviderKind,
    QueuedMessage, TerminalBuildProgress, Thread, ThreadStatus, UsageMeter,
};
use athena_env::{
    Environment, EnvironmentHealth, EnvironmentKind, LoadBalancePolicy, LoadBalancer,
    RoutingDecision, SshHostEntry, TaskRequirements, build_remote_exec_args,
    discover_tailscale_nodes, format_ssh_config_entry, load_user_ssh_hosts, probe_local_health,
    probe_remote_health, ssh_entry_to_environment, tailscale_node_to_environment,
};
use athena_git::{ChangedFile, DiffLine, GitWorktreeManager, WorktreeInfo};
use athena_store::{
    AthenaStore, StoredAutomation, StoredDesignAnnotation, StoredEnvironment, StoredSubagent,
    StoredSwarmWorker, StoredTeamworkPost,
};
use athena_swarm::{
    BuddyMood, SwarmExecEvent, SwarmExecutionEngine, SwarmWorker, SwarmWorkerState,
    SwarmWorkspaceMode, TeamworkPost, derive_buddy_mood, extract_mentions,
};
use athena_terminal::{CommandRunner, InteractivePtySession, TerminalEvent};
use chrono::{Duration, Timelike, Utc};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{AppContext, Context, Entity, Subscription, Window};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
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
pub enum ThreadFilter {
    All,
    Active,
    Snoozed,
    Settled,
    Archived,
}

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

pub struct AgentTurnMailbox {
    pub streaming_text: String,
    pub done: bool,
    pub error: Option<String>,
    pub dirty: bool,
}

pub struct AthenaWorkspace {
    pub store: AthenaStore,
    pub runtime: Arc<Runtime>,
    pub repo_root: PathBuf,

    // Navigation & visual toggles
    pub center_view: CenterView,
    pub ascii_preset: AsciiPreset,
    pub show_buddy: bool,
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
    pub usage_meters: Vec<UsageMeter>,
    pub detected_clis: Vec<DetectedCli>,

    // Agents, Live NDJSON Steer/Cancel & Follow-up
    pub follow_up_ctrl: FollowUpQueueController,
    pub pending_queue: Vec<QueuedMessage>,
    pub turn_running: bool,
    pub streaming_reply: String,
    pub active_turn_handle: Option<Arc<AgentTurnHandle>>,

    // Terminal & Interactive VT100 PTY
    pub active_build: Option<TerminalBuildProgress>,
    pub terminal_lines: Vec<String>,
    pub pty_session: Option<Arc<InteractivePtySession>>,

    // Git Worktrees, File Explorer & Inline Diff Reviewer
    pub worktrees: Vec<WorktreeInfo>,
    pub repo_files: Vec<String>,
    pub changed_files: Vec<ChangedFile>,
    pub selected_diff_path: Option<String>,
    pub diff_lines: Vec<DiffLine>,

    // Linked Environments & Load Balancer
    pub environments: Vec<Environment>,
    pub lb_policy: LoadBalancePolicy,
    pub last_routing: Option<RoutingDecision>,
    pub discovered_ssh_count: usize,
    pub discovered_ts_count: usize,

    // Buddy & AGY Swarm / Teamwork Board
    pub subagents: Vec<StoredSubagent>,
    pub swarm_workers: Vec<StoredSwarmWorker>,
    pub teamwork_posts: Vec<StoredTeamworkPost>,
    pub board_filter: Option<String>,

    // Automations & Live Scheduler
    pub automations: Vec<StoredAutomation>,
    pub last_cron_minute_key: String,

    // In-App Browser, Design Mode & Devices
    pub browser_state: BrowserState,
    pub webview: Option<EmbeddedWebView>,
    pub webview_error: Option<String>,
    pub devices: Vec<EmulatorDevice>,
    pub design_annotations: Vec<StoredDesignAnnotation>,
    pub sim_screenshot_path: Option<PathBuf>,

    // GPUI InputStates
    pub composer_input: Entity<InputState>,
    pub browser_url_input: Entity<InputState>,
    pub annotation_input: Entity<InputState>,
    pub board_input: Entity<InputState>,
    pub terminal_cmd_input: Entity<InputState>,
    pub ssh_alias_input: Entity<InputState>,
    pub ssh_host_input: Entity<InputState>,
    pub ssh_user_input: Entity<InputState>,
    pub project_path_input: Entity<InputState>,
    pub commit_msg_input: Entity<InputState>,
    pub pr_title_input: Entity<InputState>,
    pub auto_name_input: Entity<InputState>,
    pub auto_cron_input: Entity<InputState>,
    pub auto_payload_input: Entity<InputState>,
    pub palette_input: Entity<InputState>,
    pub api_anthropic_input: Entity<InputState>,
    pub api_openai_input: Entity<InputState>,
    pub api_gemini_input: Entity<InputState>,

    // Live background channel mailboxes
    pub shared_agent_stream: Arc<Mutex<AgentTurnMailbox>>,
    pub shared_build_stream: Arc<Mutex<(Option<TerminalBuildProgress>, Vec<String>, bool)>>,
    pub shared_swarm_dirty: Arc<Mutex<bool>>,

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

        let composer_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Message agent... (Enter sends · toggle Steer/Queue)")
        });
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
        let ssh_user_input = cx.new(|cx| InputState::new(window, cx).placeholder("user"));
        let project_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/git/repo"));
        let commit_msg_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Commit message..."));
        let pr_title_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("PR title (uses gh pr create)..."));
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
            &palette_input,
            window,
            |_this, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));

        let pty_session = InteractivePtySession::spawn(&repo_root, 24, 110)
            .ok()
            .map(Arc::new);

        let mut ws = Self {
            store,
            runtime,
            repo_root,
            center_view: CenterView::Chat,
            ascii_preset: saved_ascii,
            show_buddy: true,
            show_terminal_drawer: false,
            terminal_tab: TerminalTab::InteractivePty,
            model_picker_open: false,
            command_palette_open: false,
            new_chat_with_worktree: true,
            thread_filter: ThreadFilter::All,
            use_live_cli: saved_live_cli,
            status_banner: None,
            projects: Vec::new(),
            selected_project_id: String::new(),
            threads: Vec::new(),
            selected_thread_id: String::new(),
            chat_items: Vec::new(),
            usage_meters: Vec::new(),
            detected_clis: CliDetector::detect_all(),
            follow_up_ctrl: FollowUpQueueController::new(),
            pending_queue: Vec::new(),
            turn_running: false,
            streaming_reply: String::new(),
            active_turn_handle: None,
            active_build: None,
            terminal_lines: vec![
                "Athena Terminal ready. Use Interactive PTY or Build Progress.".into(),
            ],
            pty_session,
            worktrees: Vec::new(),
            repo_files: Vec::new(),
            changed_files: Vec::new(),
            selected_diff_path: None,
            diff_lines: Vec::new(),
            environments: Vec::new(),
            lb_policy: LoadBalancePolicy::LeastLoaded,
            last_routing: None,
            discovered_ssh_count: 0,
            discovered_ts_count: 0,
            subagents: Vec::new(),
            swarm_workers: Vec::new(),
            teamwork_posts: Vec::new(),
            board_filter: None,
            automations: Vec::new(),
            last_cron_minute_key: String::new(),
            browser_state: BrowserState::default(),
            webview: None,
            webview_error: None,
            devices: DeviceEmulatorManager::list_all(),
            design_annotations: Vec::new(),
            sim_screenshot_path: None,
            composer_input,
            browser_url_input,
            annotation_input,
            board_input,
            terminal_cmd_input,
            ssh_alias_input,
            ssh_host_input,
            ssh_user_input,
            project_path_input,
            commit_msg_input,
            pr_title_input,
            auto_name_input,
            auto_cron_input,
            auto_payload_input,
            palette_input,
            api_anthropic_input,
            api_openai_input,
            api_gemini_input,
            shared_agent_stream: Arc::new(Mutex::new(AgentTurnMailbox {
                streaming_text: String::new(),
                done: false,
                error: None,
                dirty: false,
            })),
            shared_build_stream: Arc::new(Mutex::new((None, Vec::new(), false))),
            shared_swarm_dirty: Arc::new(Mutex::new(false)),
            _subscriptions: subs,
        };

        ws.reload_from_store();
        ws.refresh_worktrees();
        ws.refresh_diff_state();
        ws.recompute_routing();

        // Background poller (90ms) for live NDJSON streams, PTY screen, Swarm, Design Mode & Cron scheduler
        cx.spawn(async move |this, cx| {
            let mut tick: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(90))
                    .await;
                tick = tick.wrapping_add(1);
                let ok = this
                    .update(cx, |ws, cx| {
                        ws.poll_background_streams(tick, cx);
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
                .first()
                .map(|t| t.id.clone())
                .unwrap_or_default();
        }
        self.reload_active_thread_items();
        self.usage_meters = self.store.list_usage_meters().unwrap_or_default();
        self.subagents = self.store.list_subagents().unwrap_or_default();
        self.swarm_workers = self.store.list_swarm_workers().unwrap_or_default();
        self.teamwork_posts = self.store.list_teamwork_posts().unwrap_or_default();
        self.automations = self.store.list_automations().unwrap_or_default();
        self.load_environments_from_store();
    }

    pub fn reload_active_thread_items(&mut self) {
        if self.selected_thread_id.is_empty() {
            self.chat_items.clear();
            self.pending_queue.clear();
            self.design_annotations.clear();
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
            self.turn_running,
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
            self.refresh_diff_state();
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
        let left_offset = 54.0 + 266.0 + 16.0;
        let right_offset = if self.show_buddy { 280.0 } else { 0.0 } + 300.0;
        let avail_w = (win_w as f64 - left_offset - right_offset).max(320.0);
        let (preset_w, preset_h) = self.browser_state.selected_device.dimensions();
        let w = match self.browser_state.selected_device {
            DevicePreset::Desktop1440 => avail_w,
            _ => (preset_w as f64).min(avail_w),
        };
        let top_offset = 104.0;
        let bottom_offset = if self.show_terminal_drawer {
            245.0
        } else if self.browser_state.show_console {
            165.0
        } else {
            24.0
        };
        let avail_h = (win_h as f64 - top_offset - bottom_offset).max(220.0);
        let h = match self.browser_state.selected_device {
            DevicePreset::Desktop1440 => avail_h,
            _ => (preset_h as f64).min(avail_h),
        };
        (left_offset, top_offset, w, h)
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
        self.reload_active_thread_items();
        self.refresh_diff_state();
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

        if self.new_chat_with_worktree && GitWorktreeManager::is_git_repo(&proj_root) {
            let slug = format!("chat-{count}");
            match GitWorktreeManager::create_chat_worktree(&proj_root, &slug, None) {
                Ok(wt) => {
                    thread.worktree_path = Some(wt.path);
                    thread.worktree_branch = wt.branch;
                    self.refresh_worktrees();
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
        self.center_view = CenterView::Chat;
        cx.notify();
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
        let item = ModelSwitcher::switch_thread_model(
            &mut thread,
            next_model,
            Some("Inline model switch — context preserved".into()),
        );
        let _ = self.store.upsert_thread(&thread);
        let _ = self.store.append_chat_item(&thread.id, item);
        self.model_picker_open = false;
        self.reload_from_store();
        cx.notify();
    }

    pub fn trigger_context_handoff(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread().cloned() else {
            return;
        };
        let catalog = ModelRef::default_catalog();
        let next_idx = catalog
            .iter()
            .position(|m| m.model_id == thread.active_model.model_id)
            .map(|i| (i + 1) % catalog.len())
            .unwrap_or(0);
        let target = catalog[next_idx].clone();
        let packet = ContextHandoffBuilder::build(&thread, &self.chat_items, target);
        let _ = self
            .store
            .append_chat_item(&thread.id, ChatItemKind::ContextHandoff { packet });
        self.reload_active_thread_items();
        self.status_banner = Some("Created compact Context Handoff packet in thread".into());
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

    pub fn cancel_active_turn(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.active_turn_handle.take() {
            handle.cancel();
            self.turn_running = false;
            self.status_banner = Some("Cancelled active agent turn".into());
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
            t.settle("Settled cleanly in Athena Inbox");
            let _ = self.store.upsert_thread(&t);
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

        match self.follow_up_ctrl.submit(
            &thread.id,
            &trimmed,
            thread.follow_up_mode,
            self.turn_running,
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
                if self.turn_running
                    && let Some(handle) = &self.active_turn_handle
                {
                    let _ = self.store.append_chat_item(
                        &thread.id,
                        ChatItemKind::UserMessage {
                            text: format!("[Steer] {trimmed}"),
                        },
                    );
                    handle.steer(trimmed);
                    self.reload_active_thread_items();
                    self.status_banner = Some("Injected mid-turn steering directive".into());
                    cx.notify();
                } else {
                    self.dispatch_agent_turn(thread, trimmed, cx);
                }
            }
        }
    }

    fn dispatch_agent_turn(&mut self, mut thread: Thread, prompt: String, cx: &mut Context<Self>) {
        let _ = self.store.append_chat_item(
            &thread.id,
            ChatItemKind::UserMessage {
                text: prompt.clone(),
            },
        );
        thread.context.history_tokens += (prompt.len() as u32 / 4).max(16);
        let _ = self.store.upsert_thread(&thread);

        self.turn_running = true;
        self.streaming_reply.clear();
        {
            let mut guard = self.shared_agent_stream.lock().unwrap();
            *guard = AgentTurnMailbox {
                streaming_text: String::new(),
                done: false,
                error: None,
                dirty: false,
            };
        }

        let work_dir = self.active_working_dir();
        let model = thread.active_model.clone();
        let conv_id = thread.conversation_id.clone();
        let use_live = self.use_live_cli;
        let mailbox = self.shared_agent_stream.clone();
        let store = self.store.clone();
        let thread_id = thread.id.clone();

        let mut handle = self.runtime.block_on(async {
            AgentRunner::start_turn(model.clone(), prompt, &work_dir, conv_id, use_live)
        });
        let mut rx = std::mem::replace(
            &mut handle.rx,
            tokio::sync::mpsc::unbounded_channel().1,
        );
        self.active_turn_handle = Some(Arc::new(handle));

        self.runtime.spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TextDelta(delta) => {
                        let mut g = mailbox.lock().unwrap();
                        g.streaming_text.push_str(&delta);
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
                        mailbox.lock().unwrap().dirty = true;
                    }
                    AgentEvent::ConversationId(cid) => {
                        if let Ok(Some(mut t)) = store.get_thread(&thread_id) {
                            t.conversation_id = Some(cid);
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
                        mailbox.lock().unwrap().dirty = true;
                    }
                    AgentEvent::Completed {
                        full_text,
                        tokens_est,
                    } => {
                        let _ = store.append_chat_item(
                            &thread_id,
                            ChatItemKind::AssistantMessage {
                                text: full_text.clone(),
                                model_display: model.display_name.clone(),
                                tokens: tokens_est,
                            },
                        );
                        let mut g = mailbox.lock().unwrap();
                        g.streaming_text = full_text;
                        g.done = true;
                    }
                    AgentEvent::Error(err) => {
                        let mut g = mailbox.lock().unwrap();
                        g.done = true;
                        g.error = Some(err);
                    }
                    _ => {}
                }
            }
        });

        self.reload_active_thread_items();
        cx.notify();
    }

    pub fn run_build_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let cmd = command.trim().to_string();
        if cmd.is_empty() {
            return;
        }
        self.show_terminal_drawer = true;
        self.terminal_tab = TerminalTab::BuildProgress;
        self.terminal_lines.push(format!("$ {cmd}"));

        let cwd = self.active_working_dir();
        {
            let mut g = self.shared_build_stream.lock().unwrap();
            *g = (None, Vec::new(), false);
        }

        let mailbox = self.shared_build_stream.clone();
        let store = self.store.clone();
        let thread_id = self.selected_thread_id.clone();

        self.runtime.spawn(async move {
            let mut rx = CommandRunner::spawn_command(cmd, cwd);
            while let Some(ev) = rx.recv().await {
                match ev {
                    TerminalEvent::Line(line) => {
                        mailbox.lock().unwrap().1.push(line);
                    }
                    TerminalEvent::Progress(p) => {
                        mailbox.lock().unwrap().0 = Some(p);
                    }
                    TerminalEvent::Completed { progress, .. } => {
                        if !thread_id.is_empty() {
                            let _ = store.append_chat_item(
                                &thread_id,
                                ChatItemKind::TerminalProgress {
                                    progress: progress.clone(),
                                },
                            );
                        }
                        let mut g = mailbox.lock().unwrap();
                        g.0 = Some(progress);
                        g.2 = true;
                    }
                }
            }
        });

        cx.notify();
    }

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
        let joined = format!("{prog} {}", args.join(" "));
        self.status_banner = Some(format!("Routing build to {}", decision.environment.name));
        self.run_build_command(&joined, cx);
    }

    pub fn run_terminal_input_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = self.terminal_cmd_input.read(cx).value().to_string();
        if self.terminal_tab == TerminalTab::InteractivePty {
            if let Some(pty) = &self.pty_session {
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
            last_action: format!("Starting on {target_env}"),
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
        let dirty = self.shared_swarm_dirty.clone();
        let role_owned = role.to_string();
        let prompt = format!(
            "As `{role_owned}`, audit the current workspace changes and summarize key observations concisely."
        );

        self.runtime.spawn(async move {
            let mut rx = SwarmExecutionEngine::spawn_subagent(
                sub_id,
                role_owned.clone(),
                prompt,
                model_name.clone(),
                cwd,
                use_live,
            );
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
                    *dirty.lock().unwrap() = true;
                }
            }
        });

        self.reload_from_store();
        cx.notify();
    }

    pub fn kill_subagent(&mut self, id: &str, cx: &mut Context<Self>) {
        let _ = self.store.delete_subagent(id);
        self.reload_from_store();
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
        let _ = self.store.delete_swarm_worker(id);
        self.reload_from_store();
        cx.notify();
    }

    fn run_swarm_worker_async(&self, worker: SwarmWorker) {
        let repo = self.repo_root.clone();
        let use_live = self.use_live_cli;
        let store = self.store.clone();
        let dirty = self.shared_swarm_dirty.clone();
        let worker_id = worker.id.clone();
        let worker_model = worker.model.clone();
        let worker_ws = worker.workspace.label().to_string();
        let worker_brief = worker.brief.clone();

        self.runtime.spawn(async move {
            let mut rx = SwarmExecutionEngine::spawn_swarm_worker(worker, repo, use_live);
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
                        *dirty.lock().unwrap() = true;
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
                        *dirty.lock().unwrap() = true;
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
            author: "seb".into(),
            mentions: mentions.clone(),
            group_tag: Some("board".into()),
            body: trimmed.clone(),
            created_at: Utc::now(),
        };
        let _ = self.store.append_teamwork_post(&stored_post);

        // Wake any @mentioned Swarm workers asynchronously!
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
        let dirty = self.shared_swarm_dirty.clone();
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
                    *dirty.lock().unwrap() = true;
                }
            }
        });

        self.reload_from_store();
        cx.notify();
    }

    pub fn discover_tailscale_and_ssh(&mut self, cx: &mut Context<Self>) {
        let ssh_hosts = load_user_ssh_hosts();
        self.discovered_ssh_count = ssh_hosts.len();
        for entry in ssh_hosts {
            let env = ssh_entry_to_environment(&entry);
            let _ = self.store.upsert_environment(&StoredEnvironment {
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

        if let Ok(nodes) = discover_tailscale_nodes() {
            self.discovered_ts_count = nodes.len();
            let user = std::env::var("USER").unwrap_or_else(|_| "seb".into());
            for node in nodes {
                let env = tailscale_node_to_environment(&node, &user);
                let _ = self.store.upsert_environment(&StoredEnvironment {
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

        self.load_environments_from_store();
        self.recompute_routing();
        self.status_banner = Some(format!(
            "Synced {} Tailscale nodes & {} SSH config entries",
            self.discovered_ts_count, self.discovered_ssh_count
        ));
        cx.notify();
    }

    pub fn probe_all_environment_health(&mut self, cx: &mut Context<Self>) {
        let envs_snapshot = self.environments.clone();
        let store = self.store.clone();
        let dirty = self.shared_swarm_dirty.clone();

        self.runtime.spawn(async move {
            for env in envs_snapshot {
                let env_clone = env.clone();
                let health = tokio::task::spawn_blocking(move || probe_remote_health(&env_clone))
                    .await
                    .unwrap_or_else(|_| probe_local_health());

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
            *dirty.lock().unwrap() = true;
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
            "seb".into()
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

    pub fn refresh_worktrees(&mut self) {
        if GitWorktreeManager::is_git_repo(&self.repo_root) {
            self.worktrees = GitWorktreeManager::list_worktrees(&self.repo_root).unwrap_or_default();
        }
    }

    pub fn refresh_diff_state(&mut self) {
        let dir = self.active_working_dir();
        if !GitWorktreeManager::is_git_repo(&dir) {
            self.changed_files.clear();
            self.repo_files.clear();
            self.diff_lines.clear();
            return;
        }
        self.changed_files = GitWorktreeManager::list_changed_files(&dir).unwrap_or_default();
        self.repo_files = GitWorktreeManager::list_repo_files(&dir, 140);
        if self.selected_diff_path.is_none() {
            self.selected_diff_path = self
                .changed_files
                .first()
                .map(|c| c.path.clone())
                .or_else(|| self.repo_files.first().cloned());
        }
        if let Some(path) = &self.selected_diff_path {
            self.diff_lines = GitWorktreeManager::file_diff(&dir, path).unwrap_or_default();
        } else {
            self.diff_lines.clear();
        }
    }

    pub fn select_diff_file(&mut self, rel_path: String, cx: &mut Context<Self>) {
        self.selected_diff_path = Some(rel_path.clone());
        let dir = self.active_working_dir();
        self.diff_lines = GitWorktreeManager::file_diff(&dir, &rel_path).unwrap_or_default();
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
        match GitWorktreeManager::commit_staged_or_all(&dir, &final_msg) {
            Ok(out) => {
                self.commit_msg_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh_diff_state();
                self.status_banner = Some(format!("Committed: {}", out.lines().next().unwrap_or("OK")));
            }
            Err(e) => {
                self.status_banner = Some(format!("Commit failed: {e}"));
            }
        }
        cx.notify();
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
        match GitWorktreeManager::create_github_pr(
            &dir,
            &final_title,
            "Created from Athena ADE Inline Diff Reviewer.",
        ) {
            Ok(url) => {
                self.pr_title_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.status_banner = Some(format!("Opened PR: {url}"));
            }
            Err(e) => {
                self.status_banner = Some(format!("PR note: {e}"));
            }
        }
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
        if let Some(wv) = &self.webview {
            let _ = wv.navigate(&url);
        }
        cx.notify();
    }

    pub fn toggle_design_mode(&mut self, cx: &mut Context<Self>) {
        self.browser_state.design_mode_enabled = !self.browser_state.design_mode_enabled;
        if let Some(wv) = &self.webview {
            let _ = wv.set_design_mode(self.browser_state.design_mode_enabled);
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
            trigger_kind: "Cron".into(),
            schedule_expr: if cron.is_empty() {
                "*/15 * * * *".into()
            } else {
                cron
            },
            action_kind: "RunShellCommand".into(),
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
            auto.last_status = Some("Ran cleanly".into());
            let _ = self.store.upsert_automation(&auto);
            if auto.action_kind == "RunShellCommand" {
                self.run_build_command(&auto.action_payload, cx);
            } else if auto.action_kind == "SyncEnvironments" {
                self.discover_tailscale_and_ssh(cx);
            } else if auto.action_kind == "LaunchSubagent" {
                self.delegate_subagent("Automation Agent", cx);
            }
            self.reload_from_store();
            cx.notify();
        }
    }

    pub fn boot_or_open_device(&mut self, udid: &str, cx: &mut Context<Self>) {
        let _ = DeviceEmulatorManager::boot_ios_simulator(udid);
        self.devices = DeviceEmulatorManager::list_all();
        self.status_banner = Some(format!("Requested simulator boot: {udid}"));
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
                let trigger = match a.trigger_kind.as_str() {
                    "Cron" => TriggerKind::Cron(a.schedule_expr.clone()),
                    "Interval" => TriggerKind::Cron(a.schedule_expr.clone()),
                    _ => TriggerKind::Manual,
                };
                let rule = AutomationRule {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    trigger,
                    action: AutomationAction::SyncEnvironments,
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

    fn poll_background_streams(&mut self, tick: u32, cx: &mut Context<Self>) {
        let mut changed = false;

        // 1. Poll Design Mode element + console logs from WKWebView IPC
        if let Some(wv) = &self.webview {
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

        // 2. Poll streaming NDJSON/SSE agent turn
        let mailbox_dirty = {
            let mut g = self.shared_agent_stream.lock().unwrap();
            let d = g.dirty;
            g.dirty = false;
            d
        };
        if mailbox_dirty {
            self.reload_from_store();
            changed = true;
        }
        if self.turn_running {
            let (text, done, err) = {
                let g = self.shared_agent_stream.lock().unwrap();
                (g.streaming_text.clone(), g.done, g.error.clone())
            };
            if text != self.streaming_reply {
                self.streaming_reply = text;
                changed = true;
            }
            if done {
                self.turn_running = false;
                self.active_turn_handle = None;
                self.streaming_reply.clear();
                if let Some(e) = err {
                    self.status_banner = Some(format!("Agent note: {e}"));
                }
                self.reload_from_store();

                if let Some(thread) = self.active_thread().cloned()
                    && let Some(next_q) = self.follow_up_ctrl.pop_next_for_thread(&thread.id)
                {
                    let _ = self.store.mark_follow_up_dispatched(&next_q.id);
                    self.pending_queue = self
                        .store
                        .list_pending_follow_ups(&thread.id)
                        .unwrap_or_default();
                    self.dispatch_agent_turn(thread, next_q.prompt, cx);
                    return;
                }
                changed = true;
            }
        }

        // 3. Poll streaming build progress & terminal lines
        let (build_opt, lines_drain, build_done) = {
            let mut g = self.shared_build_stream.lock().unwrap();
            let drained = std::mem::take(&mut g.1);
            let done = g.2;
            if done {
                g.2 = false;
            }
            (g.0.clone(), drained, done)
        };
        if !lines_drain.is_empty() {
            self.terminal_lines.extend(lines_drain);
            if self.terminal_lines.len() > 250 {
                let excess = self.terminal_lines.len() - 250;
                self.terminal_lines.drain(0..excess);
            }
            changed = true;
        }
        if let Some(p) = build_opt {
            self.active_build = Some(p);
            changed = true;
        }
        if build_done {
            self.reload_active_thread_items();
            self.refresh_diff_state();
            changed = true;
        }

        // 4. Poll Swarm / Subagent / Health dirty flag
        let swarm_dirty = {
            let mut g = self.shared_swarm_dirty.lock().unwrap();
            let d = *g;
            *g = false;
            d
        };
        if swarm_dirty {
            self.reload_from_store();
            self.recompute_routing();
            changed = true;
        }

        // 5. Refresh interactive PTY screen gently when drawer is open
        if self.show_terminal_drawer && self.terminal_tab == TerminalTab::InteractivePty && tick % 2 == 0 {
            changed = true;
        }

        // 6. Check AutomationScheduler once every ~10s (tick % 110 == 0)
        if tick % 110 == 0 {
            self.evaluate_due_automations(cx);
        }

        if changed {
            cx.notify();
        }
    }
}
