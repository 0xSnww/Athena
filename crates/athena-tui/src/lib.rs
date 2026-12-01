use anyhow::{Result, anyhow};
use athena_agents::ModelSwitcher;
use athena_core::{
    ApprovalDecision, AsciiPreset, ChatItemKind, FollowUpMode, ModelRef, PermissionMode, Thread,
    render_ascii_field,
};
use athena_daemon::{DaemonClient, DaemonRequest, DaemonSnapshot};
use athena_store::AthenaStore;
use athena_swarm::{BuddyMood, derive_buddy_mood};
use chrono::{Duration, Utc};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, Paragraph, Tabs, Wrap};
use std::collections::HashSet;
use std::future::Future;
use std::io;
use std::sync::mpsc;
use std::thread;
use std::time::Duration as StdDuration;

const AMBER: Color = Color::Rgb(245, 158, 11);
const POLL_INTERVAL_MS: u64 = 160;
const ACTIVE_IDLE_POLLS_PER_TICK: u8 = 4;
const QUIET_IDLE_POLLS_PER_TICK: u8 = 16;

type RemoteJob = Box<dyn FnOnce(&tokio::runtime::Runtime) + Send + 'static>;

struct RemoteDaemonState {
    client: DaemonClient,
    job_tx: mpsc::Sender<RemoteJob>,
}

impl RemoteDaemonState {
    fn new(client: DaemonClient) -> Result<Self> {
        let (job_tx, job_rx) = mpsc::channel::<RemoteJob>();
        thread::Builder::new()
            .name("athena-tui-remote".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                while let Ok(job) = job_rx.recv() {
                    job(&rt);
                }
            })?;
        Ok(Self { client, job_tx })
    }

    fn block_on<F, T>(&self, fut: F) -> Result<T>
    where
        F: Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(1);
        let job: RemoteJob = Box::new(move |rt| {
            let _ = tx.send(rt.block_on(fut));
        });
        self.job_tx
            .send(job)
            .map_err(|_| anyhow!("remote daemon runtime worker stopped"))?;
        rx.recv()
            .map_err(|_| anyhow!("remote daemon request channel closed"))?
    }

    fn fetch_snapshot(&self) -> Result<DaemonSnapshot> {
        let client = self.client.clone();
        self.block_on(async move { client.snapshot().await })
    }

    fn rpc(&self, req: DaemonRequest) -> Result<()> {
        let client = self.client.clone();
        self.block_on(async move {
            client.rpc(&req).await?;
            Ok(())
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiTab {
    Chat = 0,
    Swarm = 1,
    Environments = 2,
    Automations = 3,
}

pub struct AthenaTuiApp {
    store: AthenaStore,
    remote: Option<RemoteDaemonState>,
    tab: TuiTab,
    selected_thread_idx: usize,
    composing: bool,
    composer_buf: String,
    frame_tick: usize,
    idle_polls: u8,
    status_flash: String,
}

impl AthenaTuiApp {
    pub fn new(store: AthenaStore) -> Self {
        let status_flash = match store.recover_orphaned_runtime_state() {
            Ok(report)
                if report.retired_subagents > 0
                    || report.retired_swarm_workers > 0
                    || report.settled_approvals > 0 =>
            {
                format!(
                    "Recovered orphaned runtime state ({} subagents, {} swarm workers, {} approvals) · [p] perms [a]/[x] approval [m] model [q] quit",
                    report.retired_subagents,
                    report.retired_swarm_workers,
                    report.settled_approvals
                )
            }
            _ => "Terminal-only mode · [i] compose, [m] model, [p] perms, [f] Steer/Queue, [a]/[x] approval, [z] snooze, [s] settle, [A] archive, [q] quit".into(),
        };

        Self {
            store,
            remote: None,
            tab: TuiTab::Chat,
            selected_thread_idx: 0,
            composing: false,
            composer_buf: String::new(),
            frame_tick: 0,
            idle_polls: 0,
            status_flash,
        }
    }

    pub fn with_remote_daemon(store: AthenaStore, client: DaemonClient) -> Self {
        let base_url = client.base_url.clone();
        let remote = match RemoteDaemonState::new(client) {
            Ok(state) => Some(state),
            Err(err) => {
                return Self {
                    store,
                    remote: None,
                    tab: TuiTab::Chat,
                    selected_thread_idx: 0,
                    composing: false,
                    composer_buf: String::new(),
                    frame_tick: 0,
                    idle_polls: 0,
                    status_flash: format!(
                        "Failed to initialize remote runtime ({base_url}): {err}"
                    ),
                };
            }
        };

        let mut app = Self {
            store,
            remote,
            tab: TuiTab::Chat,
            selected_thread_idx: 0,
            composing: false,
            composer_buf: String::new(),
            frame_tick: 0,
            idle_polls: 0,
            status_flash: format!("Connecting to remote daemon {base_url}…"),
        };
        app.refresh_remote_snapshot();
        app
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    fn remote_base_url(&self) -> Option<&str> {
        self.remote.as_ref().map(|r| r.client.base_url.as_str())
    }

    fn refresh_remote_snapshot(&mut self) {
        let Some(remote) = self.remote.as_ref() else {
            return;
        };
        let base_url = remote.client.base_url.clone();
        match remote.fetch_snapshot() {
            Ok(snapshot) => {
                if let Err(err) = self.apply_remote_snapshot(&snapshot) {
                    self.status_flash = format!("Remote cache update failed ({base_url}): {err}");
                } else {
                    self.status_flash = format!(
                        "Synced remote {} ({} projects, {} threads, {} envs, {} autos) · [r] refresh, [i] compose, [a]/[x] approval, [q] quit",
                        base_url,
                        snapshot.projects.len(),
                        snapshot.threads.len(),
                        snapshot.environments.len(),
                        snapshot.automations.len(),
                    );
                }
            }
            Err(err) => {
                self.status_flash =
                    format!("Remote sync failed ({base_url}): {err} · press [r] to retry");
            }
        }
    }

    fn apply_remote_snapshot(&mut self, snapshot: &DaemonSnapshot) -> Result<()> {
        for project in &snapshot.projects {
            self.store.upsert_project(project)?;
        }
        for thread in &snapshot.threads {
            self.store.upsert_thread(thread)?;
        }
        for env in &snapshot.environments {
            self.store.upsert_environment(env)?;
        }
        for auto in &snapshot.automations {
            self.store.upsert_automation(auto)?;
        }
        let len = self.current_threads().len();
        if len == 0 {
            self.selected_thread_idx = 0;
        } else if self.selected_thread_idx >= len {
            self.selected_thread_idx = len - 1;
        }
        Ok(())
    }

    pub fn run(&mut self) -> Result<()> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;

        let res = self.event_loop(&mut terminal);

        disable_raw_mode()?;
        execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
        terminal.show_cursor()?;
        res
    }

    fn event_loop(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let mut needs_redraw = true;
        loop {
            if needs_redraw {
                terminal.draw(|f| self.draw(f))?;
                needs_redraw = false;
            }

            if event::poll(StdDuration::from_millis(POLL_INTERVAL_MS))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if self.handle_key(key.code)? {
                            return Ok(());
                        }
                        needs_redraw = true;
                    }
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    _ => {}
                }
            } else if self.on_idle_poll() {
                needs_redraw = true;
            }
        }
    }

    fn handle_key(&mut self, code: KeyCode) -> Result<bool> {
        self.idle_polls = 0;
        self.frame_tick = self.frame_tick.wrapping_add(1);

        if self.composing {
            match code {
                KeyCode::Esc => {
                    self.composing = false;
                }
                KeyCode::Enter => {
                    self.submit_composer()?;
                    self.composing = false;
                }
                KeyCode::Backspace => {
                    self.composer_buf.pop();
                }
                KeyCode::Char(c) => {
                    self.composer_buf.push(c);
                }
                _ => {}
            }
            return Ok(false);
        }

        match code {
            KeyCode::Char('q') => return Ok(true),
            KeyCode::Char('1') => self.tab = TuiTab::Chat,
            KeyCode::Char('2') => self.tab = TuiTab::Swarm,
            KeyCode::Char('3') => self.tab = TuiTab::Environments,
            KeyCode::Char('4') => self.tab = TuiTab::Automations,
            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
            KeyCode::Char('i') => self.composing = true,
            KeyCode::Char('m') => self.cycle_model()?,
            KeyCode::Char('p') => self.cycle_permission_mode()?,
            KeyCode::Char('f') => self.toggle_follow_up()?,
            KeyCode::Char('a') => self.resolve_latest_approval(ApprovalDecision::AllowOnce)?,
            KeyCode::Char('x') => self.resolve_latest_approval(ApprovalDecision::Deny)?,
            KeyCode::Char('z') => self.snooze_selected()?,
            KeyCode::Char('s') => self.settle_selected()?,
            KeyCode::Char('A') => self.archive_selected()?,
            KeyCode::Char('n') => self.create_new_thread()?,
            KeyCode::Char('r') => {
                if self.is_remote() {
                    self.refresh_remote_snapshot();
                } else {
                    self.status_flash = "Refreshed local workspace state".into();
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn on_idle_poll(&mut self) -> bool {
        self.idle_polls = self.idle_polls.saturating_add(1);
        if self.idle_polls >= QUIET_IDLE_POLLS_PER_TICK {
            self.idle_polls = 0;
            self.frame_tick = self.frame_tick.wrapping_add(1);
            return true;
        }
        if self.idle_polls.is_multiple_of(ACTIVE_IDLE_POLLS_PER_TICK) && self.has_active_work() {
            self.idle_polls = 0;
            self.frame_tick = self.frame_tick.wrapping_add(1);
            return true;
        }
        false
    }

    fn has_active_work(&self) -> bool {
        if self.composing {
            return true;
        }
        let running_subs = self
            .store
            .list_subagents()
            .unwrap_or_default()
            .iter()
            .any(|s| s.status == "Running");
        if running_subs {
            return true;
        }
        self.store
            .list_swarm_workers()
            .unwrap_or_default()
            .iter()
            .any(|w| w.state == "working")
    }

    fn current_threads(&self) -> Vec<Thread> {
        self.store.list_threads(None).unwrap_or_default()
    }

    fn select_thread_by_id(&mut self, thread_id: &str) {
        if let Some(pos) = self.current_threads().iter().position(|t| t.id == thread_id) {
            self.selected_thread_idx = pos;
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.current_threads().len();
        if len == 0 {
            self.selected_thread_idx = 0;
            return;
        }
        let next = (self.selected_thread_idx as isize + delta).rem_euclid(len as isize);
        self.selected_thread_idx = next as usize;
    }

    fn selected_thread(&self) -> Option<Thread> {
        let threads = self.current_threads();
        threads.get(self.selected_thread_idx).cloned()
    }

    fn cycle_model(&mut self) -> Result<()> {
        let Some(mut thread) = self.selected_thread() else {
            return Ok(());
        };
        let catalog = ModelRef::default_catalog();
        let idx = catalog
            .iter()
            .position(|m| m.model_id == thread.active_model.model_id)
            .unwrap_or(0);
        let next = catalog[(idx + 1) % catalog.len()].clone();
        let switch = ModelSwitcher::switch_thread_model(
            &mut thread,
            next.clone(),
            Some("Switched from Athena Terminal Mode".into()),
        );
        let thread_id = thread.id.clone();
        self.store.upsert_thread(&thread)?;
        self.store.append_chat_item(&thread_id, switch)?;
        self.select_thread_by_id(&thread_id);
        self.status_flash = format!(
            "Switched model to {} ({})",
            next.display_name,
            next.provider.short_tag()
        );
        Ok(())
    }

    fn cycle_permission_mode(&mut self) -> Result<()> {
        if let Some(mut thread) = self.selected_thread() {
            thread.permission_mode = thread.permission_mode.next();
            let label = thread.permission_mode.short_label();
            self.store.upsert_thread(&thread)?;
            self.status_flash = format!("Permission mode set to {label}");
        }
        Ok(())
    }

    fn latest_pending_approval(&self, thread_id: &str) -> Option<(String, String)> {
        if let Ok(reqs) = self.store.list_approval_requests(thread_id)
            && let Some(req) = reqs
                .into_iter()
                .rev()
                .find(|r| matches!(r.decision, ApprovalDecision::Pending))
        {
            return Some((req.id, req.tool_name));
        }
        if let Ok(items) = self.store.list_chat_items(thread_id) {
            for item in items.into_iter().rev() {
                if let ChatItemKind::ApprovalRequest {
                    request_id,
                    tool_name,
                    decision: ApprovalDecision::Pending,
                    ..
                } = item.kind
                {
                    return Some((request_id, tool_name));
                }
            }
        }
        None
    }

    fn count_pending_approvals(&self, thread_id: &str) -> usize {
        let mut ids = HashSet::new();
        if let Ok(reqs) = self.store.list_approval_requests(thread_id) {
            for req in reqs {
                if matches!(req.decision, ApprovalDecision::Pending) {
                    ids.insert(req.id);
                }
            }
        }
        if let Ok(items) = self.store.list_chat_items(thread_id) {
            for item in items {
                if let ChatItemKind::ApprovalRequest {
                    request_id,
                    decision: ApprovalDecision::Pending,
                    ..
                } = item.kind
                {
                    ids.insert(request_id);
                }
            }
        }
        ids.len()
    }

    fn resolve_latest_approval(&mut self, decision: ApprovalDecision) -> Result<()> {
        let Some(thread) = self.selected_thread() else {
            return Ok(());
        };
        let Some((request_id, tool_name)) = self.latest_pending_approval(&thread.id) else {
            self.status_flash = "No pending approval requests on this thread".into();
            return Ok(());
        };
        self.store.resolve_approval_request(&request_id, &decision)?;
        if let Some(remote) = self.remote.as_ref() {
            let req = DaemonRequest::ResolveApproval {
                request_id: request_id.clone(),
                decision: decision.clone(),
            };
            match remote.rpc(req) {
                Ok(()) => {
                    self.status_flash = format!(
                        "{} remote approval for `{tool_name}` ({request_id})",
                        decision.label()
                    );
                }
                Err(err) => {
                    self.status_flash = format!(
                        "{} local cache, remote ResolveApproval failed for `{tool_name}` ({request_id}): {err}",
                        decision.label()
                    );
                }
            }
        } else {
            self.status_flash = format!(
                "{} approval for `{tool_name}` ({request_id})",
                decision.label()
            );
        }
        Ok(())
    }

    fn toggle_follow_up(&mut self) -> Result<()> {
        if let Some(mut thread) = self.selected_thread() {
            thread.follow_up_mode = thread.follow_up_mode.toggle();
            let label = thread.follow_up_mode.label();
            self.store.upsert_thread(&thread)?;
            self.status_flash = format!("Follow-up behavior set to {label}");
        }
        Ok(())
    }

    fn snooze_selected(&mut self) -> Result<()> {
        if let Some(mut thread) = self.selected_thread() {
            thread.snooze(Utc::now() + Duration::hours(2));
            self.store.upsert_thread(&thread)?;
            self.status_flash = format!("Snoozed `{}` for 2h", thread.title);
        }
        Ok(())
    }

    fn settle_selected(&mut self) -> Result<()> {
        if let Some(mut thread) = self.selected_thread() {
            thread.settle("Settled from Athena Terminal Mode");
            self.store.upsert_thread(&thread)?;
            self.status_flash = format!("Settled `{}`", thread.title);
        }
        Ok(())
    }

    fn archive_selected(&mut self) -> Result<()> {
        if let Some(mut thread) = self.selected_thread() {
            thread.archive();
            self.store.upsert_thread(&thread)?;
            self.status_flash = format!("Archived `{}`", thread.title);
        }
        Ok(())
    }

    fn create_new_thread(&mut self) -> Result<()> {
        let projects = self.store.list_projects()?;
        let pid = projects
            .first()
            .map(|p| p.id.clone())
            .unwrap_or_else(|| "proj-athena".into());
        let model = ModelRef::default_catalog().remove(0);
        let t = Thread::new(pid, "CLI Session", model, "env-local");
        self.store.upsert_thread(&t)?;
        self.selected_thread_idx = 0;
        self.status_flash = "Created new chat thread".into();
        Ok(())
    }

    fn submit_composer(&mut self) -> Result<()> {
        let text = self.composer_buf.trim().to_string();
        self.composer_buf.clear();
        if text.is_empty() {
            return Ok(());
        }
        if let Some(thread) = self.selected_thread() {
            self.store
                .append_chat_item(&thread.id, ChatItemKind::UserMessage { text: text.clone() })?;
            if let Some(remote) = self.remote.as_ref() {
                let req = DaemonRequest::SendTurn {
                    thread_id: thread.id.clone(),
                    prompt: text,
                    permission_mode: Some(thread.permission_mode),
                    use_live_cli: true,
                };
                match remote.rpc(req) {
                    Ok(()) => {
                        self.status_flash = format!(
                            "Dispatched remote turn on `{}` ({}) · press [r] to refresh",
                            thread.title, remote.client.base_url
                        );
                    }
                    Err(err) => {
                        self.status_flash = format!("Remote SendTurn failed: {err}");
                    }
                }
            } else {
                self.store.append_chat_item(
                    &thread.id,
                    ChatItemKind::AssistantMessage {
                        text: format!(
                            "[CLI mode · {}] Recorded prompt (`{}` mode): {}",
                            thread.active_model.display_name,
                            thread.follow_up_mode.label(),
                            text
                        ),
                        model_display: thread.active_model.display_name,
                        tokens: 64,
                    },
                )?;
                self.status_flash = "Dispatched message".into();
            }
        }
        Ok(())
    }

    fn draw(&self, f: &mut ratatui::Frame<'_>) {
        let area = f.area();

        // Subtle ASCII background canvas
        let phase = ((self.frame_tick % 48) as f32) / 48.0;
        let bg_text = render_ascii_field(
            AsciiPreset::Topography,
            area.width as usize,
            area.height as usize,
            phase,
        );
        let bg = Paragraph::new(bg_text).style(Style::default().fg(Color::DarkGray));
        f.render_widget(bg, area);

        let root = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(10),
                Constraint::Length(3),
            ])
            .split(area);

        // Header Tabs
        let header_title: Line<'_> = if let Some(base_url) = self.remote_base_url() {
            Line::from(vec![
                Span::raw(" ATHENA ADE · TERMINAL MODE "),
                Span::styled(
                    format!("[REMOTE: {base_url}] "),
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ),
            ])
        } else {
            Line::from(" ATHENA ADE · TERMINAL MODE ")
        };
        let tabs = Tabs::new(vec![
            "[1] Chat & Inbox",
            "[2] Swarm & Teamwork",
            "[3] Envs / Tailscale / SSH",
            "[4] Automations",
        ])
        .select(self.tab as usize)
        .block(Block::default().borders(Borders::ALL).title(header_title))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
        f.render_widget(tabs, root[0]);

        // Main 3-column split with right-side Buddy
        let body = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(32),
                Constraint::Min(40),
                Constraint::Length(32),
            ])
            .split(root[1]);

        self.draw_sidebar(f, body[0]);
        match self.tab {
            TuiTab::Chat => self.draw_chat(f, body[1]),
            TuiTab::Swarm => self.draw_swarm(f, body[1]),
            TuiTab::Environments => self.draw_envs(f, body[1]),
            TuiTab::Automations => self.draw_automations(f, body[1]),
        }
        self.draw_buddy(f, body[2]);

        // Footer / Composer
        let footer_title = if self.composing {
            " COMPOSING (Enter=Send, Esc=Cancel) "
        } else {
            " STATUS "
        };
        let footer_text = if self.composing {
            format!("> {}_", self.composer_buf)
        } else {
            self.status_flash.clone()
        };
        let footer = Paragraph::new(footer_text).block(
            Block::default()
                .borders(Borders::ALL)
                .title(footer_title)
                .border_style(Style::default().fg(if self.composing {
                    Color::Cyan
                } else {
                    Color::Gray
                })),
        );
        f.render_widget(footer, root[2]);
    }

    fn draw_sidebar(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(8), Constraint::Length(7)])
            .split(area);

        let threads = self.current_threads();
        let items: Vec<ListItem<'_>> = threads
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let marker = if i == self.selected_thread_idx {
                    "▶"
                } else {
                    " "
                };
                let line = format!(
                    "{marker} [{}] {} ({}%)",
                    t.status.label(),
                    t.title,
                    t.context.percentage()
                );
                let style = if i == self.selected_thread_idx {
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                ListItem::new(line).style(style)
            })
            .collect();

        let list = List::new(items).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" THREADS & CONTEXT "),
        );
        f.render_widget(list, chunks[0]);

        let meters = self.store.list_usage_meters().unwrap_or_default();
        let meter_lines: Vec<Line<'_>> = meters
            .iter()
            .take(4)
            .map(|m| {
                Line::from(format!(
                    "{:<11} {:>4.0}%  ${:.2}",
                    m.label,
                    m.percentage(),
                    m.cost_usd
                ))
            })
            .collect();
        let meter_widget = Paragraph::new(meter_lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" USAGE METERS "),
        );
        f.render_widget(meter_widget, chunks[1]);
    }

    fn draw_chat(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let Some(thread) = self.selected_thread() else {
            f.render_widget(
                Paragraph::new("No threads yet. Press [n] to create one.")
                    .block(Block::default().borders(Borders::ALL).title(" CHAT ")),
                area,
            );
            return;
        };

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(5), Constraint::Min(6)])
            .split(area);

        let checkpoints = self.store.list_checkpoints(&thread.id).unwrap_or_default();
        let pending_approvals = self.count_pending_approvals(&thread.id);
        let follow_label = match thread.follow_up_mode {
            FollowUpMode::Steer => "Steer",
            FollowUpMode::Queue => "Queue",
        };
        let perm_label = thread.permission_mode.short_label();
        let perm_color = match thread.permission_mode {
            PermissionMode::Supervised => AMBER,
            PermissionMode::AutoAcceptEdits => Color::LightBlue,
            PermissionMode::Auto => Color::Cyan,
            PermissionMode::FullAccess => Color::Green,
        };
        let mut line1 = vec![
            Span::styled(&thread.title, Style::default().add_modifier(Modifier::BOLD)),
            Span::raw(format!("  ·  {}", thread.status.label())),
            Span::raw("  ·  Perm: "),
            Span::styled(
                perm_label,
                Style::default()
                    .fg(perm_color)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if pending_approvals > 0 {
            line1.push(Span::styled(
                format!("  ·  {pending_approvals} pending [a]/[x]"),
                Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
            ));
        }
        let header = Paragraph::new(vec![
            Line::from(line1),
            Line::from(format!(
                "Model: {} ({})  |  Follow-up: {}  |  Branch: {}  |  Ctx: {}%  |  Ckpts: {}",
                thread.active_model.display_name,
                thread.active_model.provider.short_tag(),
                follow_label,
                thread.worktree_branch.as_deref().unwrap_or("main"),
                thread.context.percentage(),
                checkpoints.len(),
            )),
        ])
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" ACTIVE THREAD "),
        );
        f.render_widget(header, chunks[0]);

        let items = self.store.list_chat_items(&thread.id).unwrap_or_default();
        let mut lines = Vec::new();
        for item in items {
            match item.kind {
                ChatItemKind::UserMessage { text } => {
                    lines.push(Line::from(Span::styled(
                        format!("You: {text}"),
                        Style::default().fg(Color::White),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::AssistantMessage {
                    text,
                    model_display,
                    ..
                } => {
                    lines.push(Line::from(Span::styled(
                        format!("{model_display}: {text}"),
                        Style::default().fg(Color::Cyan),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::ModelSwitch {
                    from_model,
                    to_model,
                    context_carried_pct,
                    ..
                } => {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "── ⇄ Switched {from_model} -> {to_model} ({context_carried_pct}% context) ──"
                        ),
                        Style::default().fg(Color::Magenta),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::TerminalProgress { progress } => {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "[Build {:?}] {} — {}/{} ({}ms)",
                            progress.state,
                            progress.command,
                            progress.completed_steps,
                            progress.total_steps_est,
                            progress.elapsed_ms
                        ),
                        Style::default().fg(Color::Green),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::ContextHandoff { packet } => {
                    lines.push(Line::from(Span::styled(
                        format!("⇄ Handoff -> {}", packet.target_model.display_name),
                        Style::default().fg(Color::Yellow),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::SubagentEvent {
                    role,
                    status,
                    summary,
                    ..
                } => {
                    lines.push(Line::from(format!("[Subagent {role} · {status}] {summary}")));
                    lines.push(Line::default());
                }
                ChatItemKind::DesignAnnotation {
                    selector,
                    attribute_name,
                    note,
                    ..
                } => {
                    lines.push(Line::from(Span::styled(
                        format!("[Design {selector} · {attribute_name}] {note}"),
                        Style::default().fg(Color::LightBlue),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::ToolCall {
                    tool_name,
                    summary,
                    status,
                } => {
                    lines.push(Line::from(Span::styled(
                        format!("[Tool {tool_name} · {status}] {summary}"),
                        Style::default().fg(Color::Green),
                    )));
                    lines.push(Line::default());
                }
                ChatItemKind::ApprovalRequest {
                    tool_name,
                    summary,
                    decision,
                    subagent_role,
                    ..
                } => {
                    let via = subagent_role
                        .as_deref()
                        .map(|r| format!(" · via {r}"))
                        .unwrap_or_default();
                    match decision {
                        ApprovalDecision::Pending => {
                            lines.push(Line::from(vec![
                                Span::styled(
                                    format!("[Approval Pending · {tool_name}{via}] "),
                                    Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(summary, Style::default().fg(AMBER)),
                            ]));
                            lines.push(Line::from(Span::styled(
                                "  -> [a] allow / [x] deny",
                                Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
                            )));
                        }
                        ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession => {
                            lines.push(Line::from(Span::styled(
                                format!(
                                    "[Approval {} · {tool_name}{via}] {summary}",
                                    decision.label()
                                ),
                                Style::default().fg(Color::Green),
                            )));
                        }
                        ApprovalDecision::Deny => {
                            lines.push(Line::from(Span::styled(
                                format!(
                                    "[Approval {} · {tool_name}{via}] {summary}",
                                    decision.label()
                                ),
                                Style::default().fg(Color::Red),
                            )));
                        }
                        ApprovalDecision::DenyWithFeedback(ref feedback) => {
                            lines.push(Line::from(Span::styled(
                                format!(
                                    "[Approval {} · {tool_name}{via}] {summary} ({feedback})",
                                    decision.label()
                                ),
                                Style::default().fg(Color::Red),
                            )));
                        }
                    }
                    lines.push(Line::default());
                }
                ChatItemKind::Checkpoint {
                    checkpoint_ref,
                    turn_seq,
                    files_changed,
                    rolled_back,
                } => {
                    let file_word = if files_changed.len() == 1 {
                        "file"
                    } else {
                        "files"
                    };
                    let mut spans = vec![Span::styled(
                        format!(
                            "── ⚑ Checkpoint {checkpoint_ref} (turn #{turn_seq} · {} {file_word}) ",
                            files_changed.len()
                        ),
                        Style::default().fg(Color::LightCyan),
                    )];
                    if rolled_back {
                        spans.push(Span::styled(
                            "[ROLLED BACK] ",
                            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                        ));
                    }
                    spans.push(Span::styled("──", Style::default().fg(Color::LightCyan)));
                    lines.push(Line::from(spans));
                    lines.push(Line::default());
                }
                ChatItemKind::ReviewComment {
                    file_path,
                    start_line,
                    end_line,
                    comment,
                } => {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("[Review {file_path}:{start_line}-{end_line}] "),
                            Style::default()
                                .fg(Color::LightYellow)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(comment, Style::default().fg(Color::White)),
                    ]));
                    lines.push(Line::default());
                }
            }
        }

        let feed = Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" TIMELINE "));
        f.render_widget(feed, chunks[1]);
    }

    fn draw_swarm(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(8), Constraint::Min(6)])
            .split(area);

        let workers = self.store.list_swarm_workers().unwrap_or_default();
        let w_items: Vec<ListItem<'_>> = workers
            .iter()
            .map(|w| {
                ListItem::new(format!(
                    "@{} [{}] ({} · {}) — {}",
                    w.name, w.state, w.model, w.workspace, w.brief
                ))
            })
            .collect();
        f.render_widget(
            List::new(w_items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" AGY SWARM ROSTER "),
            ),
            chunks[0],
        );

        let posts = self.store.list_teamwork_posts().unwrap_or_default();
        let p_items: Vec<ListItem<'_>> = posts
            .iter()
            .map(|p| {
                ListItem::new(format!(
                    "[{}] @{}: {}",
                    p.group_tag.as_deref().unwrap_or("board"),
                    p.author,
                    p.body
                ))
            })
            .collect();
        f.render_widget(
            List::new(p_items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" TEAMWORK MESSAGE BOARD "),
            ),
            chunks[1],
        );
    }

    fn draw_envs(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let envs = self.store.list_environments().unwrap_or_default();
        let items: Vec<ListItem<'_>> = envs
            .iter()
            .map(|e| {
                ListItem::new(format!(
                    "{} [{}] {}@{}:{} · CPU {:.0}% · Agents {} · {}ms",
                    if e.online { "●" } else { "○" },
                    e.kind,
                    e.user,
                    e.host,
                    e.port,
                    e.cpu_pct,
                    e.active_agents,
                    e.latency_ms
                ))
            })
            .collect();
        f.render_widget(
            List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" LINKED ENVIRONMENTS · SSH · TAILSCALE "),
            ),
            area,
        );
    }

    fn draw_automations(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let autos = self.store.list_automations().unwrap_or_default();
        let items: Vec<ListItem<'_>> = autos
            .iter()
            .map(|a| {
                ListItem::new(format!(
                    "[{}] {} ({} `{}`) -> {}",
                    if a.enabled { "ON" } else { "OFF" },
                    a.name,
                    a.trigger_kind,
                    a.schedule_expr,
                    a.action_payload
                ))
            })
            .collect();
        f.render_widget(
            List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" AUTOMATIONS & CRON "),
            ),
            area,
        );
    }

    fn draw_buddy(&self, f: &mut ratatui::Frame<'_>, area: Rect) {
        let subs = self.store.list_subagents().unwrap_or_default();
        let workers = self.store.list_swarm_workers().unwrap_or_default();
        let working_swarm = workers.iter().filter(|w| w.state == "working").count();
        let active_subs = subs.iter().filter(|s| s.status == "Running").count();
        let mood: BuddyMood = derive_buddy_mood(false, false, active_subs, working_swarm, false);

        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(6),
                Constraint::Min(6),
                Constraint::Length(4),
            ])
            .split(area);

        let mascot = Paragraph::new(vec![
            Line::from(Span::styled(
                mood.ascii_face(self.frame_tick),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(mood.label()),
            Line::from(format!("{active_subs} subagents · {working_swarm} swarm")),
        ])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" ATHENA BUDDY "),
        );
        f.render_widget(mascot, chunks[0]);

        let sub_items: Vec<ListItem<'_>> = subs
            .iter()
            .map(|s| {
                ListItem::new(format!(
                    "{} ({}%) · {}\n  {}",
                    s.role, s.progress_pct, s.env_id, s.last_action
                ))
            })
            .collect();
        f.render_widget(
            List::new(sub_items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" RUNNING SUBAGENTS "),
            ),
            chunks[1],
        );

        let avg_pct = if subs.is_empty() {
            0
        } else {
            subs.iter().map(|s| s.progress_pct as u16).sum::<u16>() / subs.len() as u16
        };
        let gauge = Gauge::default()
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" SUBAGENT PROGRESS "),
            )
            .gauge_style(Style::default().fg(Color::Cyan))
            .percent(avg_pct.min(100));
        f.render_widget(gauge, chunks[2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athena_core::ProviderKind;
    use athena_store::{
        StoredApprovalRequest, StoredCheckpoint, StoredSubagent, StoredSwarmWorker,
    };
    use ratatui::backend::TestBackend;

    fn test_store_with_thread() -> (AthenaStore, Thread) {
        let store = AthenaStore::open_in_memory().expect("in-memory store");
        let model = ModelRef::default_catalog().into_iter().next().unwrap();
        let mut thread = Thread::new("proj-test", "TUI Upgrade Verification", model, "env-local");
        thread.worktree_branch = Some("athena/tui-upgrade".into());
        store.upsert_thread(&thread).expect("upsert thread");
        (store, thread)
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn startup_recovery_sets_flash_when_orphans_exist() {
        let (store, thread) = test_store_with_thread();
        store
            .upsert_subagent(&StoredSubagent {
                id: "orphan-sub-1".into(),
                thread_id: thread.id.clone(),
                role: "Stale Runner".into(),
                model: "Claude Sonnet 4.5".into(),
                env_id: "env-local".into(),
                status: "Running".into(),
                progress_pct: 50,
                last_action: "Mid-flight before crash".into(),
                elapsed_secs: 42,
            })
            .unwrap();
        store
            .upsert_swarm_worker(&StoredSwarmWorker {
                id: "orphan-sw-1".into(),
                name: "orphan-worker".into(),
                model: "GPT-5 Codex".into(),
                workspace: "branch".into(),
                state: "working".into(),
                brief: "Orphaned worker".into(),
                updated_at: Utc::now(),
            })
            .unwrap();
        store
            .upsert_approval_request(&StoredApprovalRequest {
                id: "orphan-req-1".into(),
                thread_id: thread.id.clone(),
                tool_name: "shell_exec".into(),
                summary: "rm -rf target".into(),
                options: vec!["Allow".into(), "Deny".into()],
                decision: ApprovalDecision::Pending,
                subagent_role: None,
                created_at: Utc::now(),
                resolved_at: None,
            })
            .unwrap();

        let app = AthenaTuiApp::new(store.clone());
        assert!(app.status_flash.contains("Recovered orphaned runtime state"));
        assert!(app.status_flash.contains("1 subagents"));
        assert!(app.status_flash.contains("1 swarm workers"));
        assert!(app.status_flash.contains("1 approvals"));

        let subs = store.list_subagents().unwrap();
        assert_eq!(subs[0].status, "Interrupted");
        let workers = store.list_swarm_workers().unwrap();
        assert_eq!(workers[0].state, "stopped");
        let approvals = store.list_approval_requests(&thread.id).unwrap();
        assert_eq!(approvals[0].decision, ApprovalDecision::Deny);
    }

    #[test]
    fn permission_mode_cycles_with_p_and_persists() {
        let (store, thread) = test_store_with_thread();
        let mut app = AthenaTuiApp::new(store.clone());

        assert_eq!(
            store.get_thread(&thread.id).unwrap().unwrap().permission_mode,
            PermissionMode::FullAccess
        );

        let expected = [
            PermissionMode::Supervised,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Auto,
            PermissionMode::FullAccess,
        ];
        for mode in expected {
            assert!(!app.handle_key(KeyCode::Char('p')).unwrap());
            let persisted = store.get_thread(&thread.id).unwrap().unwrap();
            assert_eq!(persisted.permission_mode, mode);
            assert!(app.status_flash.contains(mode.short_label()));
        }
    }

    #[test]
    fn approval_resolution_with_a_and_x_updates_store_and_timeline() {
        let (store, thread) = test_store_with_thread();
        let mut app = AthenaTuiApp::new(store.clone());

        let t0 = Utc::now() - Duration::seconds(10);
        let t1 = Utc::now();

        for (id, tool, ts) in [
            ("req-older", "git_push", t0),
            ("req-latest", "bash_exec", t1),
        ] {
            store
                .upsert_approval_request(&StoredApprovalRequest {
                    id: id.into(),
                    thread_id: thread.id.clone(),
                    tool_name: tool.into(),
                    summary: format!("Run {tool}"),
                    options: vec!["Allow once".into(), "Deny".into()],
                    decision: ApprovalDecision::Pending,
                    subagent_role: None,
                    created_at: ts,
                    resolved_at: None,
                })
                .unwrap();
            store
                .append_chat_item(
                    &thread.id,
                    ChatItemKind::ApprovalRequest {
                        request_id: id.into(),
                        tool_name: tool.into(),
                        summary: format!("Run {tool}"),
                        options: vec!["Allow once".into(), "Deny".into()],
                        decision: ApprovalDecision::Pending,
                        subagent_role: None,
                    },
                )
                .unwrap();
        }

        // [a] resolves latest pending request (`req-latest`) as AllowOnce.
        app.handle_key(KeyCode::Char('a')).unwrap();
        let reqs = store.list_approval_requests(&thread.id).unwrap();
        assert_eq!(reqs[0].id, "req-older");
        assert_eq!(reqs[0].decision, ApprovalDecision::Pending);
        assert_eq!(reqs[1].id, "req-latest");
        assert_eq!(reqs[1].decision, ApprovalDecision::AllowOnce);
        assert!(app.status_flash.contains("Allowed"));
        assert!(app.status_flash.contains("bash_exec"));

        // [x] resolves remaining pending request (`req-older`) as Deny.
        app.handle_key(KeyCode::Char('x')).unwrap();
        let reqs = store.list_approval_requests(&thread.id).unwrap();
        assert_eq!(reqs[0].decision, ApprovalDecision::Deny);
        assert!(app.status_flash.contains("Denied"));
        assert!(app.status_flash.contains("git_push"));

        // Both inline ChatItemKind::ApprovalRequest entries were updated too.
        let items = store.list_chat_items(&thread.id).unwrap();
        let decisions: Vec<(&str, &ApprovalDecision)> = items
            .iter()
            .filter_map(|i| match &i.kind {
                ChatItemKind::ApprovalRequest {
                    request_id,
                    decision,
                    ..
                } => Some((request_id.as_str(), decision)),
                _ => None,
            })
            .collect();
        assert_eq!(
            decisions,
            vec![
                ("req-older", &ApprovalDecision::Deny),
                ("req-latest", &ApprovalDecision::AllowOnce),
            ]
        );

        // No pending approvals left -> graceful flash note.
        app.handle_key(KeyCode::Char('a')).unwrap();
        assert!(app.status_flash.contains("No pending approval"));
    }

    #[test]
    fn model_switch_with_m_preserves_per_provider_conversation_ids() {
        let (store, mut thread) = test_store_with_thread();
        assert_eq!(thread.active_model.provider, ProviderKind::Agy);
        thread.set_conversation_id_for(ProviderKind::Agy, "agy-session-42");
        store.upsert_thread(&thread).unwrap();

        let mut app = AthenaTuiApp::new(store.clone());
        let catalog = ModelRef::default_catalog();

        // Switch Agy -> ClaudeCode: must not leak agy-session-42 into ClaudeCode.
        app.handle_key(KeyCode::Char('m')).unwrap();
        let mut after_first = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(after_first.active_model.provider, ProviderKind::ClaudeCode);
        assert_eq!(after_first.conversation_id, None);
        assert_eq!(
            after_first
                .conversation_id_for(ProviderKind::Agy)
                .as_deref(),
            Some("agy-session-42")
        );

        // Record a ClaudeCode session ID and switch to another ClaudeCode model.
        after_first.set_conversation_id_for(ProviderKind::ClaudeCode, "claude-session-99");
        store.upsert_thread(&after_first).unwrap();
        app.handle_key(KeyCode::Char('m')).unwrap();
        let after_second = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(after_second.active_model.provider, ProviderKind::ClaudeCode);
        assert_eq!(
            after_second.conversation_id.as_deref(),
            Some("claude-session-99")
        );

        // Cycle remaining models to wrap back to Agy and verify Agy's session ID restores.
        for _ in 2..catalog.len() {
            app.handle_key(KeyCode::Char('m')).unwrap();
        }
        let back_to_agy = store.get_thread(&thread.id).unwrap().unwrap();
        assert_eq!(back_to_agy.active_model.provider, ProviderKind::Agy);
        assert_eq!(
            back_to_agy.conversation_id.as_deref(),
            Some("agy-session-42")
        );
        assert_eq!(
            back_to_agy
                .conversation_id_for(ProviderKind::ClaudeCode)
                .as_deref(),
            Some("claude-session-99")
        );

        let switch_count = store
            .list_chat_items(&thread.id)
            .unwrap()
            .iter()
            .filter(|i| matches!(i.kind, ChatItemKind::ModelSwitch { .. }))
            .count();
        assert_eq!(switch_count, catalog.len());
    }

    #[test]
    fn idle_polls_throttle_frame_tick_when_quiet_and_active() {
        let (store, thread) = test_store_with_thread();
        let mut app = AthenaTuiApp::new(store.clone());

        assert_eq!(app.frame_tick, 0);
        for _ in 0..(QUIET_IDLE_POLLS_PER_TICK - 1) {
            assert!(!app.on_idle_poll());
            assert_eq!(app.frame_tick, 0);
        }
        assert!(app.on_idle_poll());
        assert_eq!(app.frame_tick, 1);

        // Adding a running subagent switches to the faster active idle cadence.
        store
            .upsert_subagent(&StoredSubagent {
                id: "active-sub".into(),
                thread_id: thread.id,
                role: "Verifier".into(),
                model: "Gemini 4 Neon".into(),
                env_id: "env-local".into(),
                status: "Running".into(),
                progress_pct: 25,
                last_action: "Testing".into(),
                elapsed_secs: 3,
            })
            .unwrap();

        for _ in 0..(ACTIVE_IDLE_POLLS_PER_TICK - 1) {
            assert!(!app.on_idle_poll());
            assert_eq!(app.frame_tick, 1);
        }
        assert!(app.on_idle_poll());
        assert_eq!(app.frame_tick, 2);
    }

    #[test]
    fn renders_new_chat_item_kinds_and_permission_mode_with_test_backend() {
        let (store, mut thread) = test_store_with_thread();
        thread.permission_mode = PermissionMode::Supervised;
        store.upsert_thread(&thread).unwrap();

        let app = AthenaTuiApp::new(store.clone());

        store
            .upsert_checkpoint(&StoredCheckpoint {
                id: "cp-1".into(),
                thread_id: thread.id.clone(),
                turn_seq: 1,
                git_ref: "refs/athena/checkpoints/turn-1".into(),
                cwd: "/tmp/repo".into(),
                files_changed: vec!["src/lib.rs".into(), "Cargo.toml".into(), "README.md".into()],
                rolled_back: false,
                created_at: Utc::now(),
            })
            .unwrap();

        store
            .append_chat_item(
                &thread.id,
                ChatItemKind::ApprovalRequest {
                    request_id: "req-pending".into(),
                    tool_name: "cargo_publish".into(),
                    summary: "Publish crate to registry".into(),
                    options: vec!["Allow once".into(), "Deny".into()],
                    decision: ApprovalDecision::Pending,
                    subagent_role: Some("Release Bot".into()),
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &thread.id,
                ChatItemKind::ApprovalRequest {
                    request_id: "req-done".into(),
                    tool_name: "git_commit".into(),
                    summary: "Commit lockfile".into(),
                    options: vec!["Allow once".into(), "Deny".into()],
                    decision: ApprovalDecision::AllowOnce,
                    subagent_role: None,
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &thread.id,
                ChatItemKind::Checkpoint {
                    checkpoint_ref: "refs/athena/cp-1".into(),
                    turn_seq: 1,
                    files_changed: vec!["a.rs".into(), "b.rs".into(), "c.rs".into()],
                    rolled_back: false,
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &thread.id,
                ChatItemKind::Checkpoint {
                    checkpoint_ref: "refs/athena/cp-2".into(),
                    turn_seq: 2,
                    files_changed: vec!["d.rs".into(), "e.rs".into()],
                    rolled_back: true,
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &thread.id,
                ChatItemKind::ReviewComment {
                    file_path: "crates/athena-tui/src/lib.rs".into(),
                    start_line: 42,
                    end_line: 58,
                    comment: "Avoid redundant redraws when idle".into(),
                },
            )
            .unwrap();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();

        let rendered = buffer_text(&terminal);
        assert!(rendered.contains("Perm: Supervised"), "rendered:\n{rendered}");
        assert!(rendered.contains("Ckpts: 1"), "rendered:\n{rendered}");
        assert!(
            rendered.contains("[Approval Pending · cargo_publish · via Release Bot]"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("[a] allow / [x] deny"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("[Approval Allowed · git_commit] Commit lockfile"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("Checkpoint refs/athena/cp-1 (turn #1 · 3 files)"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains("Checkpoint refs/athena/cp-2 (turn #2 · 2 files) [ROLLED BACK]"),
            "rendered:\n{rendered}"
        );
        assert!(
            rendered.contains(
                "[Review crates/athena-tui/src/lib.rs:42-58] Avoid redundant redraws when idle"
            ),
            "rendered:\n{rendered}"
        );

        // Verify pending approval cells use the amber highlight color.
        let buf = terminal.backend().buffer();
        let has_amber = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| &buf[(x, y)]))
            .any(|cell| cell.fg == AMBER && cell.symbol() == "A");
        assert!(has_amber, "expected amber styling for pending approval");
        assert!(!app.is_remote());
        assert!(!rendered.contains("[REMOTE:"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_remote_daemon_syncs_snapshot_renders_badge_and_forwards_rpcs() {
        use athena_core::Project;
        use athena_daemon::{AthenaDaemon, DaemonConfig};
        use athena_store::{StoredAutomation, StoredEnvironment};
        use std::net::SocketAddr;

        let daemon_store = AthenaStore::open_in_memory().expect("daemon store");
        let project = Project::new("Remote Project", "/tmp/remote-repo", "main");
        daemon_store.upsert_project(&project).unwrap();

        let model = ModelRef::default_catalog().into_iter().next().unwrap();
        let mut thread = Thread::new(
            project.id.clone(),
            "Remote Daemon Session",
            model.clone(),
            "env-remote",
        );
        thread.worktree_branch = Some("athena/remote-tui".into());
        daemon_store.upsert_thread(&thread).unwrap();

        daemon_store
            .upsert_environment(&StoredEnvironment {
                id: "env-remote".into(),
                name: "remote-gpu-node".into(),
                kind: "Tailscale".into(),
                host: "100.64.0.9".into(),
                port: 22,
                user: "athena".into(),
                tags: vec!["gpu".into()],
                online: true,
                cpu_pct: 12.5,
                mem_pct: 34.0,
                active_agents: 1,
                latency_ms: 8,
                pinned_project_id: Some(project.id.clone()),
            })
            .unwrap();

        daemon_store
            .upsert_automation(&StoredAutomation {
                id: "auto-remote-1".into(),
                name: "Nightly Remote Sweep".into(),
                trigger_kind: "Cron".into(),
                schedule_expr: "0 3 * * *".into(),
                action_kind: "RunShellCommand".into(),
                action_payload: "cargo test".into(),
                enabled: true,
                last_run_at: None,
                last_status: None,
            })
            .unwrap();

        let config = DaemonConfig {
            bind_addr: "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
            repo_root: std::env::temp_dir(),
            bearer_token: Some("tui-remote-secret".into()),
            enable_scheduler: false,
            ..DaemonConfig::default()
        };
        let daemon = AthenaDaemon::new(daemon_store.clone(), config).expect("create daemon");
        let handle = daemon.start().await.expect("start daemon");
        let base_url = handle.base_url();

        let cache_store = AthenaStore::open_in_memory().expect("cache store");
        let client = DaemonClient::new(base_url.clone(), Some("tui-remote-secret".into()));
        let mut app = AthenaTuiApp::with_remote_daemon(cache_store.clone(), client);

        assert!(app.is_remote());
        assert_eq!(cache_store.list_projects().unwrap().len(), 1);
        assert_eq!(cache_store.list_projects().unwrap()[0].name, "Remote Project");
        assert_eq!(cache_store.list_threads(None).unwrap().len(), 1);
        assert_eq!(
            cache_store.list_threads(None).unwrap()[0].title,
            "Remote Daemon Session"
        );
        assert_eq!(cache_store.list_environments().unwrap().len(), 1);
        assert_eq!(
            cache_store.list_environments().unwrap()[0].name,
            "remote-gpu-node"
        );
        assert_eq!(cache_store.list_automations().unwrap().len(), 1);
        assert_eq!(
            cache_store.list_automations().unwrap()[0].name,
            "Nightly Remote Sweep"
        );

        // Render with TestBackend and verify [REMOTE: <base_url>] header badge and synced thread.
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| app.draw(f)).unwrap();
        let rendered = buffer_text(&terminal);
        let expected_badge = format!("[REMOTE: {base_url}]");
        assert!(
            rendered.contains(&expected_badge),
            "expected header badge `{expected_badge}` in:\n{rendered}"
        );
        assert!(
            rendered.contains("Remote Daemon Session"),
            "expected synced thread in:\n{rendered}"
        );

        // [r] refreshes snapshot from the live daemon and picks up newly added threads.
        let mut second_thread = Thread::new(
            project.id.clone(),
            "Refreshed Remote Thread",
            model,
            "env-remote",
        );
        second_thread.updated_at = Utc::now() + Duration::seconds(5);
        daemon_store.upsert_thread(&second_thread).unwrap();
        app.handle_key(KeyCode::Char('r')).unwrap();
        let cached_titles: Vec<String> = cache_store
            .list_threads(None)
            .unwrap()
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert!(cached_titles.iter().any(|t| t == "Refreshed Remote Thread"));

        // [a] forwards DaemonRequest::ResolveApproval to the remote daemon.
        app.select_thread_by_id(&thread.id);
        let pending_req = StoredApprovalRequest {
            id: "remote-req-1".into(),
            thread_id: thread.id.clone(),
            tool_name: "shell_exec".into(),
            summary: "cargo check".into(),
            options: vec!["Allow once".into(), "Deny".into()],
            decision: ApprovalDecision::Pending,
            subagent_role: None,
            created_at: Utc::now(),
            resolved_at: None,
        };
        daemon_store.upsert_approval_request(&pending_req).unwrap();
        cache_store.upsert_approval_request(&pending_req).unwrap();

        app.handle_key(KeyCode::Char('a')).unwrap();
        assert!(
            app.status_flash.contains("Allowed remote approval"),
            "unexpected status_flash: {}",
            app.status_flash
        );
        let daemon_reqs = daemon_store.list_approval_requests(&thread.id).unwrap();
        assert_eq!(daemon_reqs.len(), 1);
        assert_eq!(daemon_reqs[0].decision, ApprovalDecision::AllowOnce);

        // Composer submit while remote sends DaemonRequest::SendTurn over RPC.
        app.handle_key(KeyCode::Char('i')).unwrap();
        for ch in "Ping remote daemon".chars() {
            app.handle_key(KeyCode::Char(ch)).unwrap();
        }
        app.handle_key(KeyCode::Enter).unwrap();
        assert!(
            app.status_flash.contains("Dispatched remote turn"),
            "unexpected status_flash: {}",
            app.status_flash
        );
        let daemon_items = daemon_store.list_chat_items(&thread.id).unwrap();
        assert!(
            daemon_items.iter().any(|item| matches!(
                &item.kind,
                ChatItemKind::UserMessage { text } if text == "Ping remote daemon"
            )),
            "expected remote daemon store to record SendTurn prompt"
        );

        handle.shutdown().await;
    }
}
