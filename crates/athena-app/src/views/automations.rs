use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, status_badge};
use athena_automation::WorkflowRunStatus;
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_automations(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let header = glass_card()
        .p(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child("Automations & Scheduled Tasks"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("Live background 5-field Cron scheduler + manual triggers"),
                ),
        )
        .child(status_badge(
            format!(
                "Scheduler Live · {} Active",
                ws.automations.iter().filter(|a| a.enabled).count()
            ),
            AthenaTheme::status_emerald(),
        ));

    let create_form = glass_card()
        .p(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            glass_pill_btn(
                "auto-trig-cycle",
                format!("Trigger: {}", ws.auto_trigger_kind),
                true,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.auto_trigger_kind = match this.auto_trigger_kind.as_str() {
                    "Cron" => "Interval".into(),
                    "Interval" => "OnBuildFail".into(),
                    _ => "Cron".into(),
                };
                cx.notify();
            })),
        )
        .child(
            glass_pill_btn(
                "auto-act-cycle",
                format!("Action: {}", ws.auto_action_kind),
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.auto_action_kind = match this.auto_action_kind.as_str() {
                    "RunShellCommand" => "SyncEnvironments".into(),
                    "SyncEnvironments" => "LaunchSubagent".into(),
                    "LaunchSubagent" => "AgentPrompt".into(),
                    _ => "RunShellCommand".into(),
                };
                cx.notify();
            })),
        )
        .child(
            div()
                .w(px(150.0))
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.auto_name_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .w(px(110.0))
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.auto_cron_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .flex_1()
                .px(px(6.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.auto_payload_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "create-auto-btn",
                "+ Add Rule",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.create_automation(window, cx);
            })),
        );

    let mut list = div()
        .id("automations-scroll-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    for (idx, auto) in ws.automations.iter().enumerate() {
        let id_toggle = auto.id.clone();
        let id_run = auto.id.clone();
        let id_del = auto.id.clone();
        list = list.child(
            glass_card()
                .p(px(11.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(AthenaTheme::text_primary())
                                        .child(auto.name.clone()),
                                )
                                .child(status_badge(
                                    format!("{} · {}", auto.trigger_kind, auto.schedule_expr),
                                    AthenaTheme::accent_indigo(),
                                )),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(format!(
                                    "{} -> {}{}",
                                    auto.action_kind,
                                    auto.action_payload,
                                    auto.last_status
                                        .as_ref()
                                        .map(|s| format!(" · Last: {s}"))
                                        .unwrap_or_default()
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            glass_pill_btn(
                                ("auto-toggle", idx),
                                if auto.enabled { "Enabled" } else { "Paused" },
                                auto.enabled,
                                Some(if auto.enabled {
                                    AthenaTheme::status_emerald()
                                } else {
                                    AthenaTheme::text_muted()
                                }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_automation(&id_toggle, cx);
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                ("auto-run", idx),
                                "▶ Run Now",
                                false,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_automation_now(&id_run, cx);
                            })),
                        )
                        .child(
                            square_icon_btn(("auto-del", idx), "×", false, 26.0).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.delete_automation(&id_del, cx);
                                }),
                            ),
                        ),
                ),
        );
    }

    // Durable Multi-Stage Workflows (SQLite-persisted with Approval Gates)
    let mut workflows_panel = glass_card()
        .p(px(11.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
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
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child("Durable Workflows & Approval Gates"),
                        )
                        .child(status_badge(
                            format!("{} runs persisted", ws.workflow_runs.len()),
                            AthenaTheme::accent_indigo(),
                        )),
                )
                .child(
                    glass_pill_btn(
                        "start-release-wf-btn",
                        "+ Start Release Gate Workflow",
                        true,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_release_workflow(cx);
                    })),
                ),
        );

    if ws.workflow_runs.is_empty() {
        workflows_panel = workflows_panel.child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("No durable workflow runs yet. Launch a Release Gate workflow or trigger via `athena workflow start` / MCP."),
        );
    } else {
        for (wf_idx, wf) in ws.workflow_runs.iter().take(6).enumerate() {
            let status: WorkflowRunStatus =
                serde_json::from_str(&wf.status_json).unwrap_or(WorkflowRunStatus::Pending);
            let (status_label, status_color) = match &status {
                WorkflowRunStatus::Pending => ("Pending".to_string(), AthenaTheme::text_muted()),
                WorkflowRunStatus::Running => ("Running".to_string(), AthenaTheme::accent_cyan()),
                WorkflowRunStatus::WaitingForApproval { title, .. } => (
                    format!("Awaiting Approval: {title}"),
                    AthenaTheme::status_amber(),
                ),
                WorkflowRunStatus::Completed => {
                    ("Completed".to_string(), AthenaTheme::status_emerald())
                }
                WorkflowRunStatus::Failed { error } => {
                    (format!("Failed: {error}"), AthenaTheme::status_rose())
                }
                WorkflowRunStatus::Cancelled => {
                    ("Cancelled".to_string(), AthenaTheme::text_muted())
                }
            };
            let mut action_row = div().flex().items_center().gap(px(6.0));
            if let WorkflowRunStatus::WaitingForApproval { choices, .. } = &status {
                for (c_idx, choice) in choices.iter().enumerate() {
                    let rid = wf.id.clone();
                    let ch = choice.clone();
                    let is_approve = !ch.eq_ignore_ascii_case("reject") && !ch.eq_ignore_ascii_case("deny");
                    action_row = action_row.child(
                        glass_pill_btn(
                            ("wf-choice", wf_idx * 16 + c_idx),
                            ch.clone(),
                            is_approve,
                            Some(if is_approve {
                                AthenaTheme::status_emerald()
                            } else {
                                AthenaTheme::status_rose()
                            }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.approve_workflow_run(&rid, &ch, cx);
                        })),
                    );
                }
            }
            if !matches!(status, WorkflowRunStatus::Completed | WorkflowRunStatus::Cancelled) {
                let rid_cancel = wf.id.clone();
                action_row = action_row.child(
                    square_icon_btn(("wf-cancel", wf_idx), "×", false, 24.0).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.cancel_workflow_run(&rid_cancel, cx);
                        }),
                    ),
                );
            }
            workflows_panel = workflows_panel.child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(AthenaTheme::shell_bg())
                    .border_1()
                    .border_color(AthenaTheme::border_hairline())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(AthenaTheme::text_primary())
                                            .child(format!("{} (v{})", wf.name, wf.version)),
                                    )
                                    .child(status_badge(status_label, status_color)),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(AthenaTheme::text_muted())
                                    .child(format!(
                                        "id: {} · step index: {}",
                                        wf.id, wf.current_step_index
                                    )),
                            ),
                    )
                    .child(action_row),
            );
        }
    }

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(workflows_panel)
        .child(create_form)
        .child(list)
        .into_any_element()
}
