use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, status_badge};
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_swarm(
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
                        .child("AGY Swarm & Teamwork Message Board"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("Live worker spawning + @mention dispatch wakeups on the board"),
                ),
        )
        .child(
            glass_pill_btn(
                "add-swarm-worker",
                "+ Spawn Live Worker",
                true,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.add_swarm_worker(cx);
            })),
        );

    let mut roster = div().flex().flex_wrap().gap(px(8.0));
    for (idx, w) in ws.swarm_workers.iter().enumerate() {
        let wid = w.id.clone();
        let color = if w.state == "working" {
            AthenaTheme::status_emerald()
        } else {
            AthenaTheme::status_amber()
        };
        roster = roster.child(
            glass_card()
                .w(px(236.0))
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::accent_cyan())
                                .child(format!("@{}", w.name)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(status_badge(w.state.clone(), color))
                                .child(
                                    square_icon_btn(("kill-sw", idx), "×", false, 20.0).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.kill_swarm_worker(&wid, cx);
                                        }),
                                    ),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(format!("{} · ws:{}", w.model, w.workspace)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_secondary())
                        .child(w.brief.clone()),
                ),
        );
    }

    let mut filter_row = div().flex().items_center().gap(px(6.0)).child(
        glass_pill_btn("board-f-all", "All Posts", ws.board_filter.is_none(), None).on_click(
            cx.listener(|this, _, _, cx| {
                this.board_filter = None;
                cx.notify();
            }),
        ),
    );
    for (idx, w) in ws.swarm_workers.iter().enumerate() {
        let name = w.name.clone();
        let active = ws.board_filter.as_deref() == Some(name.as_str());
        filter_row = filter_row.child(
            glass_pill_btn(("board-f-w", idx), format!("@{name}"), active, None).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.board_filter = Some(name.clone());
                    cx.notify();
                }),
            ),
        );
    }

    let mut board = div()
        .id("teamwork-board-feed")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));
    for post in ws.teamwork_posts.iter().filter(|p| {
        ws.board_filter
            .as_ref()
            .is_none_or(|f| p.author == *f || p.mentions.iter().any(|m| m == f))
    }) {
        let mut mentions_row = div().flex().items_center().gap(px(6.0));
        mentions_row = mentions_row.child(
            div()
                .text_xs()
                .text_color(AthenaTheme::accent_cyan())
                .child(format!("@{}", post.author)),
        );
        if let Some(tag) = &post.group_tag {
            mentions_row =
                mentions_row.child(status_badge(tag.clone(), AthenaTheme::accent_indigo()));
        }
        for m in &post.mentions {
            mentions_row = mentions_row
                .child(status_badge(format!("@{m}"), AthenaTheme::status_emerald()));
        }

        board = board.child(
            glass_card()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(mentions_row)
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child(post.body.clone()),
                ),
        );
    }

    let board_composer = glass_card()
        .p(px(10.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.board_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "post-board-btn",
                "Post & Wake @mentions ↵",
                true,
                Some(AthenaTheme::accent_cyan()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.post_to_teamwork_board(window, cx);
            })),
        );

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(roster)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("TEAMWORK MESSAGE BOARD"),
                )
                .child(filter_row),
        )
        .child(board)
        .child(board_composer)
        .into_any_element()
}
