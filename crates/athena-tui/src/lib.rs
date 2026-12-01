use anyhow::Result;
use athena_agents::ModelSwitcher;
use athena_core::{
    AsciiPreset, ChatItemKind, FollowUpMode, ModelRef, Thread, render_ascii_field,
};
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
use std::io;
use std::time::Duration as StdDuration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TuiTab {
    Chat = 0,
    Swarm = 1,
    Environments = 2,
    Automations = 3,
}

pub struct AthenaTuiApp {
    store: AthenaStore,
    tab: TuiTab,
    selected_thread_idx: usize,
    composing: bool,
    composer_buf: String,
    frame_tick: usize,
    status_flash: String,
}

impl AthenaTuiApp {
    pub fn new(store: AthenaStore) -> Self {
        Self {
            store,
            tab: TuiTab::Chat,
            selected_thread_idx: 0,
            composing: false,
            composer_buf: String::new(),
            frame_tick: 0,
            status_flash: "Terminal-only mode · Press [i] to compose, [m] swap model, [f] Steer/Queue, [z] snooze, [s] settle, [q] quit".into(),
        }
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
        loop {
            terminal.draw(|f| self.draw(f))?;

            if event::poll(StdDuration::from_millis(160))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    if self.composing {
                        match key.code {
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
                    } else {
                        match key.code {
                            KeyCode::Char('q') => return Ok(()),
                            KeyCode::Char('1') => self.tab = TuiTab::Chat,
                            KeyCode::Char('2') => self.tab = TuiTab::Swarm,
                            KeyCode::Char('3') => self.tab = TuiTab::Environments,
                            KeyCode::Char('4') => self.tab = TuiTab::Automations,
                            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
                            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
                            KeyCode::Char('i') => self.composing = true,
                            KeyCode::Char('m') => self.cycle_model()?,
                            KeyCode::Char('f') => self.toggle_follow_up()?,
                            KeyCode::Char('z') => self.snooze_selected()?,
                            KeyCode::Char('s') => self.settle_selected()?,
                            KeyCode::Char('a') => self.archive_selected()?,
                            KeyCode::Char('n') => self.create_new_thread()?,
                            _ => {}
                        }
                    }
                }
            }
            self.frame_tick = self.frame_tick.wrapping_add(1);
        }
    }

    fn current_threads(&self) -> Vec<Thread> {
        self.store.list_threads(None).unwrap_or_default()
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
        self.store.upsert_thread(&thread)?;
        self.store.append_chat_item(&thread.id, switch)?;
        self.status_flash = format!("Switched model to {}", next.display_name);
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
        let tabs = Tabs::new(vec![
            "[1] Chat & Inbox",
            "[2] Swarm & Teamwork",
            "[3] Envs / Tailscale / SSH",
            "[4] Automations",
        ])
        .select(self.tab as usize)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" ATHENA ADE · TERMINAL MODE "),
        )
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
            .constraints([Constraint::Length(4), Constraint::Min(6)])
            .split(area);

        let follow_label = match thread.follow_up_mode {
            FollowUpMode::Steer => "Steer",
            FollowUpMode::Queue => "Queue",
        };
        let header = Paragraph::new(vec![
            Line::from(vec![
                Span::styled(&thread.title, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  ·  {}", thread.status.label())),
            ]),
            Line::from(format!(
                "Model: {} ({})  |  Follow-up: {}  |  Branch: {}  |  Ctx: {}%",
                thread.active_model.display_name,
                thread.active_model.provider.short_tag(),
                follow_label,
                thread.worktree_branch.as_deref().unwrap_or("main"),
                thread.context.percentage()
            )),
        ])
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
