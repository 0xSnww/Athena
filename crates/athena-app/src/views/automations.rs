use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, status_badge};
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

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(create_form)
        .child(list)
        .into_any_element()
}
