use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, status_badge};
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

#[derive(Clone)]
enum PaletteAction {
    SwitchView(CenterView),
    NewChat,
    ToggleTerminal,
    ToggleBuddy,
    ToggleLiveCli,
    CycleAscii,
    Handoff,
    ScanTailscale,
    ProbeHealth,
    SelectThread(String),
}

pub fn render_command_palette(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let query = ws.palette_input.read(cx).value().to_lowercase();

    let mut entries: Vec<(String, String, PaletteAction)> = vec![
        ("View: Chat & Inbox".into(), "⌘1".into(), PaletteAction::SwitchView(CenterView::Chat)),
        ("View: Inline Diff Reviewer & PR".into(), "⌘2".into(), PaletteAction::SwitchView(CenterView::Diff)),
        ("View: Git Worktrees".into(), "⌘3".into(), PaletteAction::SwitchView(CenterView::Worktrees)),
        ("View: In-App Browser & Design Mode".into(), "⌘4".into(), PaletteAction::SwitchView(CenterView::Browser)),
        ("View: Device Emulators".into(), "⌘5".into(), PaletteAction::SwitchView(CenterView::Devices)),
        ("View: AGY Swarm & Teamwork Board".into(), "⌘6".into(), PaletteAction::SwitchView(CenterView::Swarm)),
        ("View: Environments, SSH & Tailscale".into(), "⌘7".into(), PaletteAction::SwitchView(CenterView::Environments)),
        ("View: Automations & Cron".into(), "⌘8".into(), PaletteAction::SwitchView(CenterView::Automations)),
        ("View: Settings & Keychain API Keys".into(), "⌘,".into(), PaletteAction::SwitchView(CenterView::Settings)),
        ("Action: New Chat (with Worktree)".into(), "⌘N".into(), PaletteAction::NewChat),
        ("Action: Toggle Terminal & PTY Drawer".into(), "⌘J".into(), PaletteAction::ToggleTerminal),
        ("Action: Toggle Right-Side Buddy".into(), "⌘B".into(), PaletteAction::ToggleBuddy),
        ("Action: Toggle Live CLI / API Mode".into(), "CLI".into(), PaletteAction::ToggleLiveCli),
        ("Action: Cycle ASCII Background Preset".into(), "UI".into(), PaletteAction::CycleAscii),
        ("Action: Create Context Handoff Packet".into(), "CTX".into(), PaletteAction::Handoff),
        ("Action: Scan Tailscale & ~/.ssh/config".into(), "NET".into(), PaletteAction::ScanTailscale),
        ("Action: Probe Live CPU/RAM/RTT Health".into(), "NET".into(), PaletteAction::ProbeHealth),
    ];

    for t in &ws.threads {
        entries.push((
            format!("Thread: {}", t.title),
            t.status.label().to_string(),
            PaletteAction::SelectThread(t.id.clone()),
        ));
    }

    let mut filtered: Vec<_> = entries
        .into_iter()
        .filter(|(label, _, _)| query.is_empty() || label.to_lowercase().contains(&query))
        .take(8)
        .collect();

    if query.len() >= 2 {
        for hit in ws.search_transcript_hits(&query, 6) {
            let clean_snip: String = hit.snippet.chars().take(68).collect();
            filtered.push((
                format!("Transcript [{}]: {}", hit.thread_title, clean_snip),
                format!("#{}", hit.seq),
                PaletteAction::SelectThread(hit.thread_id),
            ));
        }
    }

    let mut list = div().flex().flex_col().gap(px(4.0));
    for (idx, (label, tag, action)) in filtered.into_iter().enumerate() {
        list = list.child(
            div()
                .id(("pal-item", idx))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::glass_button_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .cursor_pointer()
                .hover(|s| {
                    s.bg(AthenaTheme::glass_button_active())
                        .border_color(AthenaTheme::border_focus())
                })
                .flex()
                .items_center()
                .justify_between()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.command_palette_open = false;
                    match &action {
                        PaletteAction::SwitchView(v) => this.set_center_view(*v, window, cx),
                        PaletteAction::NewChat => this.create_new_chat(cx),
                        PaletteAction::ToggleTerminal => {
                            this.show_terminal_drawer = !this.show_terminal_drawer;
                        }
                        PaletteAction::ToggleBuddy => {
                            this.show_buddy = !this.show_buddy;
                        }
                        PaletteAction::ToggleLiveCli => this.toggle_live_cli(cx),
                        PaletteAction::CycleAscii => {
                            let next = this.ascii_preset.next();
                            this.set_ascii_preset(next, cx);
                        }
                        PaletteAction::Handoff => this.trigger_context_handoff(cx),
                        PaletteAction::ScanTailscale => this.discover_tailscale_and_ssh(cx),
                        PaletteAction::ProbeHealth => this.probe_all_environment_health(cx),
                        PaletteAction::SelectThread(tid) => this.select_thread(tid.clone(), cx),
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_primary())
                        .child(label),
                )
                .child(status_badge(tag, AthenaTheme::accent_cyan())),
        );
    }

    div()
        .id("cmd-palette-backdrop")
        .absolute()
        .inset_0()
        .bg(AthenaTheme::shell_bg().opacity(0.65))
        .flex()
        .items_start()
        .justify_center()
        .pt(px(90.0))
        .on_click(cx.listener(|this, _, _, cx| {
            this.command_palette_open = false;
            cx.notify();
        }))
        .child(
            glass_card()
                .id("cmd-palette-modal")
                .w(px(560.0))
                .p(px(14.0))
                .bg(AthenaTheme::popover_bg())
                .border_color(AthenaTheme::border_focus())
                .flex()
                .flex_col()
                .gap(px(10.0))
                .on_click(|_, _, _| {})
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(8.0))
                        .bg(AthenaTheme::shell_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            Input::new(&ws.palette_input)
                                .appearance(false)
                                .bordered(false),
                        ),
                )
                .child(list),
        )
        .into_any_element()
}
