use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_meter_bar, square_icon_btn};
use athena_swarm::BuddyMood;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

/// Floating right-hand workspace, agent team & services card stack
/// inspired directly by the Shipspace reference screenshot & Zeron's clean chrome.
pub fn render_buddy(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let mood = ws.buddy_mood();
    let mood_dot = match mood {
        BuddyMood::Idle | BuddyMood::Success => AthenaTheme::status_emerald(),
        BuddyMood::Thinking | BuddyMood::Swarming => AthenaTheme::accent_cyan(),
        BuddyMood::Building => AthenaTheme::status_amber(),
        BuddyMood::Attention => AthenaTheme::status_rose(),
    };

    let machine_name = ws
        .last_routing
        .as_ref()
        .map(|r| r.environment.name.clone())
        .unwrap_or_else(|| "This Mac".into());
    let proj_name = ws
        .active_project()
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Athena".into());
    let branch_name = ws
        .active_thread()
        .and_then(|t| t.worktree_branch.clone())
        .unwrap_or_else(|| "main".into());

    // Floating Card 1: Machine, Workspace, Branch & Quick Actions
    let mut actions_col = div().flex().flex_col().gap(px(2.0)).child(
        div()
            .id("rp-act-build")
            .h(px(26.0))
            .px(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_xs()
            .text_color(AthenaTheme::text_secondary())
            .hover(|s| {
                s.bg(AthenaTheme::glass_button_hover())
                    .text_color(AthenaTheme::text_primary())
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.run_build_command("cargo check --workspace", cx);
            }))
            .child("+ Run cargo check"),
    );

    if let Some(cfg) = &ws.project_config {
        for (i, script) in cfg.scripts.iter().take(2).enumerate() {
            let sc = script.clone();
            actions_col = actions_col.child(
                div()
                    .id(("rp-proj-script", i))
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_xs()
                    .text_color(AthenaTheme::text_secondary())
                    .hover(|s| {
                        s.bg(AthenaTheme::glass_button_hover())
                            .text_color(AthenaTheme::text_primary())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_project_script(&sc, cx);
                    }))
                    .child(format!("▶ {}", script.name)),
            );
        }
    }

    let workspace_card = glass_card()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(AthenaTheme::status_emerald()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_secondary())
                        .truncate()
                        .child(machine_name),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(4.0))
                                .bg(AthenaTheme::project_tint(0).opacity(0.24))
                                .border_1()
                                .border_color(AthenaTheme::project_tint(0).opacity(0.5))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.0))
                                .text_color(AthenaTheme::project_tint(0))
                                .child(
                                    proj_name
                                        .chars()
                                        .next()
                                        .unwrap_or('A')
                                        .to_ascii_uppercase()
                                        .to_string(),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_primary())
                                .child(proj_name.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            square_icon_btn("rp-open-diff", "±", false, 22.0).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.set_center_view(CenterView::Diff, window, cx);
                                }),
                            ),
                        )
                        .child(
                            square_icon_btn("rp-open-term", ">_", false, 22.0).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.show_terminal_drawer = !this.show_terminal_drawer;
                                    cx.notify();
                                }),
                            ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("⌥")
                .child(branch_name),
        )
        .child(div().h(px(1.0)).w_full().bg(AthenaTheme::border_hairline()))
        .child(
            div()
                .text_size(px(9.5))
                .text_color(AthenaTheme::text_muted())
                .child("ACTIONS"),
        )
        .child(actions_col);

    // Floating Card 2: Active Agent Session + Agent Team roster (exact Shipspace reference card!)
    let active_model = ws
        .active_thread()
        .map(|t| t.active_model.display_name.clone())
        .unwrap_or_else(|| "Claude Sonnet 4.5".into());
    let team_count = ws.subagents.len() + ws.swarm_workers.len();

    let mut team_rows = div()
        .id("rp-team-list")
        .max_h(px(220.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (idx, sub) in ws.subagents.iter().enumerate() {
        let sub_id = sub.id.clone();
        let tint = AthenaTheme::project_tint(idx);
        let running = sub.status == "Running";
        team_rows = team_rows.child(
            div()
                .id(("rp-sub", idx))
                .px(px(6.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .hover(|s| s.bg(AthenaTheme::glass_button_bg()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w(px(7.0))
                                .h(px(7.0))
                                .rounded_full()
                                .bg(if running {
                                    tint
                                } else {
                                    AthenaTheme::status_emerald()
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_primary())
                                .child(sub.role.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(sub.last_action.clone()),
                        ),
                )
                .child(
                    square_icon_btn(("kill-sub", idx), "×", false, 18.0).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.kill_subagent(&sub_id, cx);
                        },
                    )),
                ),
        );
    }

    for (idx, w) in ws.swarm_workers.iter().take(4).enumerate() {
        let tint = AthenaTheme::project_tint(idx + 2);
        team_rows = team_rows.child(
            div()
                .px(px(6.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded(px(2.0))
                        .bg(if w.state == "working" {
                            tint
                        } else {
                            AthenaTheme::text_muted()
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_primary())
                        .child(w.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(w.brief.clone()),
                ),
        );
    }

    let agent_team_card = glass_card()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(
                            div()
                                .w(px(28.0))
                                .h(px(28.0))
                                .rounded_full()
                                .bg(AthenaTheme::card_hover())
                                .border_1()
                                .border_color(AthenaTheme::border_specular())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(mood_dot)
                                .child("✦"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(AthenaTheme::text_primary())
                                        .child(format!("Athena · {proj_name}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(AthenaTheme::text_muted())
                                        .child(active_model),
                                ),
                        ),
                )
                .child(
                    square_icon_btn("rp-open-swarm", "↗", false, 24.0).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.set_center_view(CenterView::Swarm, window, cx);
                        },
                    )),
                ),
        )
        .child(div().h(px(1.0)).w_full().bg(AthenaTheme::border_hairline()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child("Agent team"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!("{team_count}")),
                        ),
                )
                .child(
                    square_icon_btn("buddy-del-review", "+", false, 22.0).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.delegate_subagent("Code Reviewer", cx);
                        },
                    )),
                ),
        )
        .child(team_rows);

    // Floating Card 3: Live Ports, MCP Daemon & Context Meter (exact Shipspace `PORTS` card!)
    let daemon_port = ws
        .embedded_daemon
        .as_ref()
        .map(|d| format!(":{}", d.addr.port()))
        .unwrap_or_else(|| "offline".into());
    let context_bar = ws.active_thread().map(|t| {
        let limit = t.context.context_limit.max(1) as f32;
        let used = t.context.total_used() as f32;
        glass_meter_bar(
            "Context window",
            (used / limit) * 100.0,
            format!("{}%", t.context.percentage()),
            AthenaTheme::accent_cyan(),
        )
    });

    let services_card = glass_card()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(9.5))
                .text_color(AthenaTheme::text_muted())
                .child("PORTS & RUNTIME"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(AthenaTheme::status_emerald()),
                        )
                        .child(
                            div()
                                .text_color(AthenaTheme::text_secondary())
                                .child("Athena MCP"),
                        ),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_color(AthenaTheme::text_muted())
                        .child(daemon_port),
                ),
        )
        .children(ws.remote_daemon_url.as_ref().map(|url| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .text_color(AthenaTheme::text_secondary())
                        .child("Remote Daemon"),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_color(AthenaTheme::text_muted())
                        .truncate()
                        .child(url.clone()),
                )
        }))
        .children(context_bar);

    // Transparent floating right column so the monochrome halftone backdrop breathes around the cards!
    div()
        .w(px(276.0))
        .h_full()
        .pr(px(14.0))
        .py(px(10.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(workspace_card)
        .child(agent_team_card)
        .child(services_card)
        .into_any_element()
}
