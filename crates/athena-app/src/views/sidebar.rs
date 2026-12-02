use crate::state::{AthenaWorkspace, CenterView, ThreadFilter};
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, square_icon_btn, square_lucide_btn};
use athena_core::ThreadStatus;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_sidebar(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    // Collapsed mode: floating Shipspace-style minimal dock capsule on the left edge!
    if !ws.sidebar_expanded {
        let proj_initial = ws
            .active_project()
            .and_then(|p| p.name.chars().next())
            .unwrap_or('A')
            .to_ascii_uppercase()
            .to_string();
        return div()
            .pl(px(12.0))
            .pt(px(50.0))
            .flex()
            .flex_col()
            .items_start()
            .child(
                glass_card()
                    .w(px(42.0))
                    .py(px(8.0))
                    .rounded(px(13.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        square_icon_btn("mini-expand", "◧", false, 30.0).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.sidebar_expanded = true;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        div()
                            .id("mini-proj-badge")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(7.0))
                            .bg(AthenaTheme::project_tint(0).opacity(0.22))
                            .border_1()
                            .border_color(AthenaTheme::project_tint(0).opacity(0.55))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(AthenaTheme::text_primary())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_expanded = true;
                                cx.notify();
                            }))
                            .child(proj_initial),
                    )
                    .child(
                        square_lucide_btn("mini-new-chat", IconName::MessageSquare, false, 30.0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.create_new_chat(cx);
                            })),
                    ),
            )
            .into_any_element();
    }

    // Top row inside full-height sidebar (clears macOS traffic lights, exact Zeron × Grok Build chrome!)
    let sidebar_top = div()
        .h(px(44.0))
        .pl(px(76.0))
        .pr(px(10.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    square_icon_btn("sb-collapse", "◧", false, 26.0).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.sidebar_expanded = false;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    square_lucide_btn("sb-top-search", IconName::Search, false, 26.0).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.command_palette_open = !this.command_palette_open;
                            cx.notify();
                        }),
                    ),
                ),
        )
        .child(
            square_icon_btn("sb-top-new", "+", false, 26.0).on_click(cx.listener(
                |this, _, _, cx| {
                    this.create_new_chat(cx);
                },
            )),
        );

    // Clean borderless ghost action rows
    let nav_row = |id: &'static str, icon: IconName, label: &'static str, shortcut: &'static str| {
        div()
            .id(id)
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(AthenaTheme::text_secondary())
            .hover(|s| {
                s.bg(AthenaTheme::glass_button_hover())
                    .text_color(AthenaTheme::text_primary())
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(AthenaTheme::text_muted())
                            .child(icon),
                    )
                    .child(label),
            )
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(10.0))
                    .text_color(AthenaTheme::text_muted())
                    .child(shortcut),
            )
    };

    let top_actions = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            nav_row("sb-new-chat", IconName::Plus, "New chat", "⌘N").on_click(cx.listener(
                |this, _, _, cx| {
                    this.create_new_chat(cx);
                },
            )),
        )
        .child(
            nav_row("sb-search", IconName::Search, "Search", "⌘K").on_click(cx.listener(
                |this, _, _, cx| {
                    this.command_palette_open = !this.command_palette_open;
                    cx.notify();
                },
            )),
        )
        .child(
            nav_row("sb-prs", IconName::FileDiff, "Changes & PRs", "⌘2").on_click(cx.listener(
                |this, _, window, cx| {
                    this.set_center_view(CenterView::Diff, window, cx);
                },
            )),
        )
        .child(
            nav_row("sb-autos", IconName::Clock, "Automations", "⌘8").on_click(cx.listener(
                |this, _, window, cx| {
                    this.set_center_view(CenterView::Automations, window, cx);
                },
            )),
        );

    // Compact 3-way filter segmented control (never overflows 236px!)
    let filters = [
        (ThreadFilter::All, "All"),
        (ThreadFilter::Active, "Active"),
        (ThreadFilter::Settled, "Done"),
        (ThreadFilter::Snoozed, "Snoozed"),
    ];
    let mut filter_row = div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .px(px(4.0));
    for (idx, (target, label)) in filters.iter().enumerate() {
        let target = *target;
        let is_active = ws.thread_filter == target;
        filter_row = filter_row.child(
            div()
                .id(("sb-filter", idx))
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .cursor_pointer()
                .bg(if is_active {
                    AthenaTheme::glass_button_active()
                } else {
                    AthenaTheme::shell_bg().opacity(0.0)
                })
                .text_size(px(10.5))
                .text_color(if is_active {
                    AthenaTheme::text_primary()
                } else {
                    AthenaTheme::text_muted()
                })
                .hover(|s| s.text_color(AthenaTheme::text_primary()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.thread_filter = target;
                    cx.notify();
                }))
                .child(*label),
        );
    }

    // Grouped Projects -> Threads tree (exact Zeron & Grok Build layout!)
    let mut tree = div()
        .id("sidebar-project-tree")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(10.0));

    for (p_idx, proj) in ws.projects.iter().enumerate() {
        let pid = proj.id.clone();
        let tint = AthenaTheme::project_tint(p_idx);
        let proj_initial = proj
            .name
            .chars()
            .next()
            .unwrap_or('P')
            .to_ascii_uppercase()
            .to_string();
        let proj_threads: Vec<_> = ws
            .threads
            .iter()
            .filter(|t| {
                t.project_id == proj.id
                    && match ws.thread_filter {
                        ThreadFilter::All => !matches!(t.status, ThreadStatus::Archived),
                        ThreadFilter::Active => matches!(
                            t.status,
                            ThreadStatus::Active | ThreadStatus::NeedsAttention
                        ),
                        ThreadFilter::Snoozed => matches!(t.status, ThreadStatus::Snoozed { .. }),
                        ThreadFilter::Settled => matches!(t.status, ThreadStatus::Settled { .. }),
                        ThreadFilter::Archived => matches!(t.status, ThreadStatus::Archived),
                    }
            })
            .collect();

        let mut section = div().flex().flex_col().gap(px(2.0)).child(
            div()
                .id(("sb-proj-hdr", p_idx))
                .h(px(26.0))
                .px(px(6.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .hover(|s| s.bg(AthenaTheme::glass_button_bg()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_project_id = pid.clone();
                    this.refresh_diff_state_async();
                    this.recompute_routing();
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(4.0))
                                .bg(tint.opacity(0.22))
                                .border_1()
                                .border_color(tint.opacity(0.5))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.0))
                                .text_color(tint)
                                .child(proj_initial),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if ws.selected_project_id == proj.id {
                                    AthenaTheme::text_primary()
                                } else {
                                    AthenaTheme::text_secondary()
                                })
                                .child(proj.name.clone()),
                        ),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(AthenaTheme::text_muted())
                        .child(format!("{}", proj_threads.len())),
                ),
        );

        for (t_idx, t) in proj_threads.iter().enumerate() {
            let tid = t.id.clone();
            let tid_snooze = t.id.clone();
            let tid_settle = t.id.clone();
            let tid_arch = t.id.clone();
            let is_archived_or_settled =
                matches!(t.status, ThreadStatus::Archived | ThreadStatus::Settled { .. });
            let pid_sel = proj.id.clone();
            let selected = ws.selected_thread_id == t.id;
            let running = ws.is_thread_running(&t.id);

            let (dot_color, right_glyph) = if running {
                (AthenaTheme::status_amber(), "now")
            } else {
                match &t.status {
                    ThreadStatus::Active => (AthenaTheme::text_muted(), "●"),
                    ThreadStatus::NeedsAttention => (AthenaTheme::status_amber(), "!"),
                    ThreadStatus::Snoozed { .. } => (AthenaTheme::accent_indigo(), "◷"),
                    ThreadStatus::Settled { .. } => (AthenaTheme::status_emerald(), "✓"),
                    ThreadStatus::Archived => (AthenaTheme::text_muted(), "·"),
                }
            };

            let right_slot = if selected {
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        square_icon_btn(("sb-snz", p_idx * 1000 + t_idx), "◷", false, 18.0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.snooze_thread(&tid_snooze, cx);
                            })),
                    )
                    .child(
                        square_icon_btn(
                            ("sb-stl", p_idx * 1000 + t_idx),
                            if is_archived_or_settled { "↺" } else { "✓" },
                            false,
                            18.0,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_archived_or_settled {
                                this.reopen_thread(&tid_settle, cx);
                            } else {
                                this.settle_thread(&tid_settle, cx);
                            }
                        })),
                    )
                    .child(
                        square_icon_btn(("sb-arc", p_idx * 1000 + t_idx), "×", false, 18.0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.archive_thread(&tid_arch, cx);
                            })),
                    )
                    .into_any_element()
            } else {
                div()
                    .text_size(px(10.0))
                    .text_color(if running {
                        AthenaTheme::text_primary()
                    } else if matches!(t.status, ThreadStatus::Settled { .. }) {
                        AthenaTheme::status_emerald()
                    } else {
                        AthenaTheme::text_muted()
                    })
                    .child(right_glyph)
                    .into_any_element()
            };

            let row = div()
                .id(("sb-thread", p_idx * 1000 + t_idx))
                .h(px(30.0))
                .pl(px(14.0))
                .pr(px(6.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .bg(if selected {
                    AthenaTheme::card_hover()
                } else {
                    AthenaTheme::shell_bg().opacity(0.0)
                })
                .hover(|s| s.bg(AthenaTheme::glass_button_hover()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected_project_id = pid_sel.clone();
                    this.select_thread(tid.clone(), cx);
                    if this.center_view != CenterView::Chat {
                        this.set_center_view(CenterView::Chat, window, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_xs()
                                .text_color(if selected {
                                    AthenaTheme::text_primary()
                                } else {
                                    AthenaTheme::text_secondary()
                                })
                                .child(t.title.clone()),
                        ),
                )
                .child(right_slot);
            section = section.child(row);
        }

        tree = tree.child(section);
    }

    // Optional inline Add Repository box (only visible when user clicks `+` next to PROJECTS!)
    let add_proj_inline = ws.show_add_project_input.then(|| {
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(7.0))
                    .bg(AthenaTheme::input_well())
                    .border_1()
                    .border_color(AthenaTheme::border_hairline())
                    .child(
                        Input::new(&ws.project_path_input)
                            .appearance(false)
                            .bordered(false),
                    ),
            )
            .child(
                square_icon_btn("sb-add-proj-go", "↵", false, 24.0).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.add_project(window, cx);
                        this.show_add_project_input = false;
                        cx.notify();
                    },
                )),
            )
    });

    // Sleek monochrome bottom workspace bar (Worktrees, Devices, Swarm, Machines, Backdrop)
    let bottom_dock = div()
        .pt(px(8.0))
        .border_t_1()
        .border_color(AthenaTheme::border_hairline())
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    square_lucide_btn(
                        "sb-nav-wt",
                        IconName::GitBranch,
                        ws.center_view == CenterView::Worktrees,
                        28.0,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_center_view(CenterView::Worktrees, window, cx);
                    })),
                )
                .child(
                    square_lucide_btn(
                        "sb-nav-dev",
                        IconName::Smartphone,
                        ws.center_view == CenterView::Devices,
                        28.0,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_center_view(CenterView::Devices, window, cx);
                    })),
                )
                .child(
                    square_lucide_btn(
                        "sb-nav-swarm",
                        IconName::Sparkles,
                        ws.center_view == CenterView::Swarm,
                        28.0,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_center_view(CenterView::Swarm, window, cx);
                    })),
                )
                .child(
                    square_lucide_btn(
                        "sb-nav-env",
                        IconName::Network,
                        ws.center_view == CenterView::Environments,
                        28.0,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_center_view(CenterView::Environments, window, cx);
                    })),
                ),
        )
        .child(
            square_lucide_btn(
                "sb-nav-ascii",
                IconName::Moon,
                !matches!(ws.ascii_preset, athena_core::AsciiPreset::Off),
                28.0,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let next = this.ascii_preset.next();
                this.set_ascii_preset(next, cx);
            })),
        );

    div()
        .w(px(236.0))
        .h_full()
        .bg(AthenaTheme::sidebar_bg())
        .border_r_1()
        .border_color(AthenaTheme::border_hairline())
        .flex()
        .flex_col()
        .child(sidebar_top)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px(px(10.0))
                .pb(px(10.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(top_actions)
                .child(
                    div()
                        .pt(px(4.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(6.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(AthenaTheme::text_muted())
                                .child("PROJECTS"),
                        )
                        .child(
                            square_icon_btn(
                                "sb-toggle-add-proj",
                                if ws.show_add_project_input { "−" } else { "+" },
                                ws.show_add_project_input,
                                18.0,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_add_project_input = !this.show_add_project_input;
                                cx.notify();
                            })),
                        ),
                )
                .children(add_proj_inline)
                .child(filter_row)
                .child(tree)
                .child(bottom_dock),
        )
        .into_any_element()
}
