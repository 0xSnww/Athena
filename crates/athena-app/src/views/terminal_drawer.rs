use crate::state::{AthenaWorkspace, TerminalTab};
use crate::theme::AthenaTheme;
use crate::widgets::{glass_meter_bar, glass_pill_btn, square_icon_btn, status_badge};
use athena_core::BuildState;
use athena_terminal::TerminalColor;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Rgba, StatefulInteractiveElement, Styled, Window, div, px,
};

fn terminal_color_to_hsla(color: TerminalColor, fallback: Hsla) -> Hsla {
    match color {
        TerminalColor::Default => fallback,
        TerminalColor::Rgb(r, g, b) => Rgba {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
        .into(),
        TerminalColor::Indexed(idx) => {
            let rgb = match idx {
                0 => (0x24, 0x28, 0x3b),
                1 | 9 => (0xf7, 0x76, 0x8e),
                2 | 10 => (0x9e, 0xce, 0x6a),
                3 | 11 => (0xe0, 0xaf, 0x68),
                4 | 12 => (0x7a, 0xa2, 0xf7),
                5 | 13 => (0xbb, 0x9a, 0xf7),
                6 | 14 => (0x7d, 0xcf, 0xff),
                7 | 15 => (0xc0, 0xca, 0xf5),
                8 => (0x56, 0x5f, 0x89),
                _ => return fallback,
            };
            Rgba {
                r: rgb.0 as f32 / 255.0,
                g: rgb.1 as f32 / 255.0,
                b: rgb.2 as f32 / 255.0,
                a: 1.0,
            }
            .into()
        }
    }
}

pub fn render_terminal_drawer(
    ws: &AthenaWorkspace,
    window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let pty_focused = ws.pty_focus_handle.is_focused(window);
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

    // Per-thread multi-tab PTY tabs
    let pty_tabs = ws.active_thread_pty_tabs();
    let mut tab_strip = div().flex().items_center().gap(px(4.0));
    for (idx, tab) in pty_tabs.iter().enumerate() {
        let tid_sel = tab.id.clone();
        let tid_close = tab.id.clone();
        let active = ws.terminal_tab == TerminalTab::InteractivePty
            && ws.active_pty_tab_id.as_deref() == Some(tab.id.as_str());
        tab_strip = tab_strip
            .child(
                glass_pill_btn(
                    ("pty-tab", idx),
                    tab.title.clone(),
                    active,
                    Some(AthenaTheme::accent_cyan()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.terminal_tab = TerminalTab::InteractivePty;
                    this.active_pty_tab_id = Some(tid_sel.clone());
                    cx.notify();
                })),
            )
            .children((pty_tabs.len() > 1).then(|| {
                square_icon_btn(("pty-close", idx), "×", false, 18.0).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.close_pty_tab(&tid_close, cx);
                    },
                ))
            }));
    }
    tab_strip = tab_strip.child(
        square_icon_btn("pty-add-tab", "+", false, 20.0).on_click(cx.listener(|this, _, _, cx| {
            this.spawn_new_pty_tab(cx);
        })),
    );

    // Rich ANSI-colored PTY screen or CommandOutputHub build log
    let body_view = match ws.terminal_tab {
        TerminalTab::InteractivePty => {
            if let Some(pty) = ws.active_pty_session() {
                let styled_rows = pty.screen_styled_rows();
                let visible: Vec<_> = styled_rows
                    .into_iter()
                    .rev()
                    .skip_while(|r| r.iter().all(|s| s.text.trim().is_empty()))
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();

                if visible.is_empty() {
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("Interactive ANSI VT100 shell ready (5k scrollback). Type below and press Enter.")
                        .into_any_element()
                } else {
                    let mut col = div().flex().flex_col().gap(px(1.0));
                    for row in visible {
                        let mut line_el = div().flex().flex_row().whitespace_nowrap();
                        for span in row {
                            let fg =
                                terminal_color_to_hsla(span.fg, AthenaTheme::text_secondary());
                            let mut s = div().text_color(fg).child(span.text);
                            if !matches!(span.bg, TerminalColor::Default) {
                                s = s.bg(terminal_color_to_hsla(span.bg, AthenaTheme::shell_bg()));
                            }
                            line_el = line_el.child(s);
                        }
                        col = col.child(line_el);
                    }
                    col.into_any_element()
                }
            } else {
                div()
                    .text_xs()
                    .text_color(AthenaTheme::text_muted())
                    .child("Interactive PTY unavailable on this host.")
                    .into_any_element()
            }
        }
        TerminalTab::BuildProgress => {
            let text = ws.build_output_lines(10).join("\n");
            div()
                .text_color(AthenaTheme::text_secondary())
                .child(text)
                .into_any_element()
        }
    };

    let scrollback_offset = if ws.terminal_tab == TerminalTab::InteractivePty {
        ws.active_pty_session()
            .map(|p| p.scrollback_offset())
            .unwrap_or(0)
    } else {
        0
    };

    div()
        .h(px(225.0))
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
                        .child(tab_strip)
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
                        .children((ws.terminal_tab == TerminalTab::InteractivePty).then(|| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    square_icon_btn("pty-scroll-up", "↑", false, 22.0).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(pty) = this.active_pty_session() {
                                                let _ = pty.scroll_scrollback(5);
                                            }
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(
                                    square_icon_btn("pty-scroll-down", "↓", false, 22.0).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(pty) = this.active_pty_session() {
                                                let _ = pty.scroll_scrollback(-5);
                                            }
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .children((scrollback_offset > 0).then(|| {
                                    glass_pill_btn(
                                        "pty-scroll-live",
                                        format!("Live (+{scrollback_offset}L)"),
                                        true,
                                        Some(AthenaTheme::status_amber()),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(pty) = this.active_pty_session() {
                                            pty.reset_scrollback();
                                        }
                                        cx.notify();
                                    }))
                                }))
                        }))
                        .child(
                            glass_pill_btn(
                                "pty-ctrlc",
                                "Ctrl+C",
                                false,
                                Some(AthenaTheme::status_rose()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(pty) = this.active_pty_session() {
                                    let _ = pty.send_ctrl_c();
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn("pty-clear", "Clear", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(pty) = this.active_pty_session() {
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
                .id("pty-viewport-focus")
                .track_focus(&ws.pty_focus_handle)
                .flex_1()
                .p(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(if pty_focused && ws.terminal_tab == TerminalTab::InteractivePty {
                    AthenaTheme::accent_cyan()
                } else {
                    AthenaTheme::border_hairline()
                })
                .overflow_hidden()
                .font_family("Menlo")
                .text_xs()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.pty_focus_handle, cx);
                        cx.notify();
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                    if this.terminal_tab == TerminalTab::InteractivePty {
                        this.handle_pty_key_down(ev, cx);
                    }
                }))
                .child(body_view),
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
