use crate::state::{AthenaWorkspace, ThreadFilter};
use crate::theme::AthenaTheme;
use crate::widgets::{context_circle, glass_card, glass_meter_bar, glass_pill_btn, square_icon_btn};
use athena_core::ThreadStatus;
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
    // 1. Project Switcher (Cursor-like organization) + Add Project bar
    let mut proj_row = div().flex().flex_wrap().gap(px(6.0));
    for (i, proj) in ws.projects.iter().enumerate() {
        let pid = proj.id.clone();
        let active = ws.selected_project_id == pid;
        proj_row = proj_row.child(
            glass_pill_btn(("proj-btn", i), proj.name.clone(), active, None).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.selected_project_id = pid.clone();
                    if let Some(first) = this.filtered_threads().first() {
                        this.selected_thread_id = first.id.clone();
                        this.reload_active_thread_items();
                    }
                    this.refresh_diff_state_async();
                    this.recompute_routing();
                    cx.notify();
                }),
            ),
        );
    }

    let add_proj_row = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .flex_1()
                .px(px(6.0))
                .rounded(px(7.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.project_path_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            square_icon_btn("add-proj-btn", "+", false, 26.0).on_click(cx.listener(
                |this, _, window, cx| {
                    this.add_project(window, cx);
                },
            )),
        );

    // 2. + New Chat & New Worktree toggle
    let new_chat_controls = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            glass_pill_btn(
                "new-chat-btn",
                "+ New Chat",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .flex_1()
            .on_click(cx.listener(|this, _, _, cx| {
                this.create_new_chat(cx);
            })),
        )
        .child(
            glass_pill_btn(
                "toggle-new-wt",
                if ws.new_chat_with_worktree {
                    "⌥ WT: ON"
                } else {
                    "⌥ WT: OFF"
                },
                ws.new_chat_with_worktree,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.new_chat_with_worktree = !this.new_chat_with_worktree;
                cx.notify();
            })),
        );

    // 3. T3-Code-style Inbox Filter Bar
    let filters = [
        ThreadFilter::All,
        ThreadFilter::Active,
        ThreadFilter::Snoozed,
        ThreadFilter::Settled,
        ThreadFilter::Archived,
    ];
    let mut filter_row = div().flex().flex_wrap().gap(px(4.0));
    for (idx, f) in filters.iter().enumerate() {
        let target = *f;
        filter_row = filter_row.child(
            glass_pill_btn(("filter", idx), f.label(), ws.thread_filter == target, None).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.thread_filter = target;
                    cx.notify();
                }),
            ),
        );
    }

    // 4. Thread list
    let threads = ws.filtered_threads();
    let mut thread_list = div()
        .id("sidebar-thread-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0));

    for (idx, t) in threads.iter().enumerate() {
        let tid = t.id.clone();
        let tid_select = tid.clone();
        let tid_snooze = tid.clone();
        let tid_settle = tid.clone();
        let tid_arch = tid.clone();
        let selected = ws.selected_thread_id == t.id;

        let status_color = match &t.status {
            ThreadStatus::Active => AthenaTheme::status_emerald(),
            ThreadStatus::NeedsAttention => AthenaTheme::status_amber(),
            ThreadStatus::Snoozed { .. } => AthenaTheme::accent_indigo(),
            ThreadStatus::Settled { .. } => AthenaTheme::accent_cyan(),
            ThreadStatus::Archived => AthenaTheme::text_muted(),
        };

        let mut card = glass_card()
            .id(("thread-card", idx))
            .p(px(9.0))
            .cursor_pointer();
        if selected {
            card = card
                .border_color(AthenaTheme::border_focus())
                .bg(AthenaTheme::card_hover());
        }
        let card = card
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_thread(tid_select.clone(), cx);
            }))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(AthenaTheme::text_primary())
                            .truncate()
                            .child(t.title.clone()),
                    )
                    .child(context_circle(&t.context, true)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .child(div().text_color(status_color).child(format!(
                        "{}{} · {}",
                        if ws.is_thread_running(&t.id) {
                            "● "
                        } else {
                            ""
                        },
                        t.status.label(),
                        t.active_model.provider.short_tag()
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                square_icon_btn(("snz", idx), "z", false, 22.0).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.snooze_thread(&tid_snooze, cx);
                                    }),
                                ),
                            )
                            .child(
                                square_icon_btn(("stl", idx), "✓", false, 22.0).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.settle_thread(&tid_settle, cx);
                                    }),
                                ),
                            )
                            .child(
                                square_icon_btn(("arc", idx), "×", false, 22.0).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if matches!(
                                            this.threads
                                                .iter()
                                                .find(|x| x.id == tid_arch)
                                                .map(|x| &x.status),
                                            Some(ThreadStatus::Archived)
                                        ) {
                                            this.reopen_thread(&tid_arch, cx);
                                        } else {
                                            this.archive_thread(&tid_arch, cx);
                                        }
                                    }),
                                ),
                            ),
                    ),
            );

        let card = if let Some(branch) = &t.worktree_branch {
            card.child(
                div()
                    .text_xs()
                    .text_color(AthenaTheme::text_muted())
                    .child(format!("⌥ {branch}")),
            )
        } else {
            card
        };

        thread_list = thread_list.child(card);
    }

    // 5. Usage Meters footer
    let mut meters_box = glass_card()
        .p(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .text_color(AthenaTheme::text_primary())
                        .child("USAGE METERS"),
                )
                .child(div().text_color(AthenaTheme::text_muted()).child(format!(
                    "{} CLIs",
                    ws.detected_clis.iter().filter(|c| c.installed).count()
                ))),
        );

    for meter in &ws.usage_meters {
        let pct = meter.percentage();
        let color = if pct > 80.0 {
            AthenaTheme::status_rose()
        } else if pct > 60.0 {
            AthenaTheme::status_amber()
        } else {
            AthenaTheme::accent_cyan()
        };
        meters_box = meters_box.child(glass_meter_bar(
            meter.label.clone(),
            pct,
            format!("{pct:.0}% · ${:.2}", meter.cost_usd),
            color,
        ));
    }

    div()
        .w(px(266.0))
        .h_full()
        .bg(AthenaTheme::sidebar_bg())
        .border_r_1()
        .border_color(AthenaTheme::border_hairline())
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(9.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("PROJECTS"),
                )
                .children(ws.active_project().map(|p| {
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(p.default_branch.clone())
                })),
        )
        .child(proj_row)
        .child(add_proj_row)
        .child(new_chat_controls)
        .child(filter_row)
        .child(thread_list)
        .child(meters_box)
        .into_any_element()
}
