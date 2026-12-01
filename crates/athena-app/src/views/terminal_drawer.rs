use crate::state::{AthenaWorkspace, TerminalTab};
use crate::theme::AthenaTheme;
use crate::widgets::{glass_meter_bar, glass_pill_btn, status_badge};
use athena_core::BuildState;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window, div,
    px,
};

pub fn render_terminal_drawer(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let build_bar = if ws.terminal_tab == TerminalTab::BuildProgress {
        ws.active_build.as_ref().map(|b| {
            let color = match b.state {
                BuildState::Running => AthenaTheme::status_amber(),
                BuildState::Succeeded => AthenaTheme::status_emerald(),
                BuildState::Failed => AthenaTheme::status_rose(),
            };
            glass_meter_bar(
                format!("{} — {}", b.command, b.current_step),
                b.fraction() * 100.0,
                format!(
                    "{}/{} · {}ms",
                    b.completed_steps, b.total_steps_est, b.elapsed_ms
                ),
                color,
            )
        })
    } else {
        None
    };

    let body_text = match ws.terminal_tab {
        TerminalTab::InteractivePty => {
            if let Some(pty) = &ws.pty_session {
                let lines = pty.screen_lines();
                let non_empty: Vec<String> = lines
                    .into_iter()
                    .rev()
                    .skip_while(|l| l.trim().is_empty())
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                if non_empty.is_empty() {
                    "Interactive VT100 shell ready. Type below and press Enter.".into()
                } else {
                    non_empty.join("\n")
                }
            } else {
                "Interactive PTY unavailable on this host.".into()
            }
        }
        TerminalTab::BuildProgress => ws
            .terminal_lines
            .iter()
            .rev()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n"),
    };

    div()
        .h(px(215.0))
        .w_full()
        .bg(AthenaTheme::panel_bg())
        .border_t_1()
        .border_color(AthenaTheme::border_hairline())
        .p(px(10.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(status_badge("TERMINAL", AthenaTheme::accent_cyan()))
                        .child(
                            glass_pill_btn(
                                "tab-pty",
                                "Interactive PTY",
                                ws.terminal_tab == TerminalTab::InteractivePty,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.terminal_tab = TerminalTab::InteractivePty;
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                "tab-build",
                                "Build Progress",
                                ws.terminal_tab == TerminalTab::BuildProgress,
                                Some(AthenaTheme::accent_indigo()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.terminal_tab = TerminalTab::BuildProgress;
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn("term-check", "cargo check", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.run_build_command("cargo check --workspace", cx);
                                }),
                            ),
                        )
                        .child(
                            glass_pill_btn("term-test", "cargo test", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.run_build_command("cargo test --workspace", cx);
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            glass_pill_btn(
                                "pty-ctrlc",
                                "Ctrl+C",
                                false,
                                Some(AthenaTheme::status_rose()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(pty) = &this.pty_session {
                                    let _ = pty.send_ctrl_c();
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn("pty-clear", "Clear", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(pty) = &this.pty_session {
                                        let _ = pty.clear_screen();
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            glass_pill_btn("term-close", "Hide", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.show_terminal_drawer = false;
                                    cx.notify();
                                }),
                            ),
                        ),
                ),
        )
        .children(build_bar)
        .child(
            div()
                .flex_1()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .overflow_hidden()
                .font_family("Menlo")
                .text_xs()
                .text_color(AthenaTheme::text_secondary())
                .child(body_text),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .px(px(8.0))
                        .rounded(px(8.0))
                        .bg(AthenaTheme::shell_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            Input::new(&ws.terminal_cmd_input)
                                .appearance(false)
                                .bordered(false),
                        ),
                )
                .child(
                    glass_pill_btn(
                        "term-run-btn",
                        if ws.terminal_tab == TerminalTab::InteractivePty {
                            "Send PTY ↵"
                        } else {
                            "Run Build ↵"
                        },
                        true,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_terminal_input_command(window, cx);
                    })),
                ),
        )
        .into_any_element()
}
