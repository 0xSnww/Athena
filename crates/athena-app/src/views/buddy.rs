use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_meter_bar, glass_pill_btn, square_icon_btn, status_badge};
use athena_swarm::BuddyMood;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use std::time::Duration;

pub fn render_buddy(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let mood = ws.buddy_mood();
    let mood_color = match mood {
        BuddyMood::Idle | BuddyMood::Success => AthenaTheme::status_emerald(),
        BuddyMood::Thinking | BuddyMood::Swarming => AthenaTheme::accent_cyan(),
        BuddyMood::Building => AthenaTheme::status_amber(),
        BuddyMood::Attention => AthenaTheme::status_rose(),
    };

    let sentinel_card = glass_card()
        .p(px(12.0))
        .border_color(mood_color.opacity(0.45))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("ATHENA BUDDY"),
                )
                .child(status_badge(mood.label(), mood_color)),
        )
        .child(if matches!(mood, BuddyMood::Idle) {
            div()
                .py(px(6.0))
                .font_family("Menlo")
                .text_base()
                .text_color(mood_color)
                .child(mood.ascii_face(0))
                .into_any_element()
        } else {
            div()
                .py(px(6.0))
                .font_family("Menlo")
                .text_base()
                .text_color(mood_color)
                .with_animation(
                    "buddy-sentinel-face",
                    Animation::new(Duration::from_millis(1600))
                        .repeat()
                        .with_max_fps(4.0),
                    move |el, delta| {
                        let frame = if delta < 0.5 { 0 } else { 1 };
                        el.child(mood.ascii_face(frame))
                    },
                )
                .into_any_element()
        })
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_secondary())
                .child(format!(
                    "{} subagents · {} swarm workers",
                    ws.subagents.iter().filter(|s| s.status == "Running").count(),
                    ws.swarm_workers.iter().filter(|w| w.state == "working").count()
                )),
        );

    let mut sub_list = div()
        .id("buddy-subagents-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    for (idx, sub) in ws.subagents.iter().enumerate() {
        let sub_id = sub.id.clone();
        let color = if sub.status == "Running" {
            AthenaTheme::accent_cyan()
        } else if sub.status == "Failed" {
            AthenaTheme::status_rose()
        } else {
            AthenaTheme::status_emerald()
        };
        sub_list = sub_list.child(
            glass_card()
                .p(px(9.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_primary())
                                .child(sub.role.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(status_badge(sub.env_id.clone(), AthenaTheme::accent_indigo()))
                                .child(
                                    square_icon_btn(("kill-sub", idx), "×", false, 20.0).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.kill_subagent(&sub_id, cx);
                                        }),
                                    ),
                                ),
                        ),
                )
                .child(glass_meter_bar(
                    sub.model.clone(),
                    sub.progress_pct as f32,
                    format!("{}% · {}s", sub.progress_pct, sub.elapsed_secs),
                    color,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(sub.last_action.clone()),
                ),
        );
    }

    let quick_delegate = div()
        .flex()
        .gap(px(6.0))
        .child(
            glass_pill_btn(
                "buddy-del-review",
                "+ Reviewer",
                false,
                Some(AthenaTheme::accent_cyan()),
            )
            .flex_1()
            .on_click(cx.listener(|this, _, _, cx| {
                this.delegate_subagent("Diff Reviewer", cx);
            })),
        )
        .child(
            glass_pill_btn(
                "buddy-del-test",
                "+ Test Runner",
                false,
                Some(AthenaTheme::accent_indigo()),
            )
            .flex_1()
            .on_click(cx.listener(|this, _, _, cx| {
                this.delegate_subagent("Test Sentinel", cx);
            })),
        );

    let context_card = ws.active_thread().map(|t| {
        let limit = t.context.context_limit.max(1) as f32;
        glass_card()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_xs()
                    .text_color(AthenaTheme::text_muted())
                    .child("CONTEXT BREAKDOWN"),
            )
            .child(glass_meter_bar(
                "History",
                (t.context.history_tokens as f32 / limit) * 100.0,
                format!("{} tok", t.context.history_tokens),
                AthenaTheme::accent_cyan(),
            ))
            .child(glass_meter_bar(
                "Files & Tools",
                ((t.context.files_tokens + t.context.tools_tokens) as f32 / limit) * 100.0,
                format!("{} tok", t.context.files_tokens + t.context.tools_tokens),
                AthenaTheme::accent_indigo(),
            ))
    });

    div()
        .w(px(280.0))
        .h_full()
        .bg(AthenaTheme::sidebar_bg())
        .border_l_1()
        .border_color(AthenaTheme::border_hairline())
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(sentinel_card)
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("RUNNING SUBAGENTS"),
        )
        .child(sub_list)
        .child(quick_delegate)
        .children(context_card)
        .into_any_element()
}
