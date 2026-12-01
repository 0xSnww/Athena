use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, status_badge};
use athena_git::GitWorktreeManager;
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, px,
};

pub fn render_worktrees(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> impl IntoElement {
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
                        .child("Per-Chat Git Worktrees"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(format!("Repository: {}", ws.repo_root.display())),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    glass_pill_btn("wt-refresh", "↻ Refresh", false, None).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.refresh_worktrees();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    glass_pill_btn(
                        "wt-new-chat",
                        "+ New Worktree Chat",
                        true,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.new_chat_with_worktree = true;
                        this.create_new_chat(cx);
                    })),
                ),
        );

    let mut list = div()
        .id("worktrees-scroll-list")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    for (idx, wt) in ws.worktrees.iter().enumerate() {
        let wt_path = wt.path.clone();
        let is_athena_wt = wt.path.contains(".athena-worktrees");
        let mut card = glass_card()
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
                                    .child(
                                        wt.branch
                                            .clone()
                                            .unwrap_or_else(|| "detached HEAD".into()),
                                    ),
                            )
                            .child(status_badge(
                                if is_athena_wt { "Chat Worktree" } else { "Main" },
                                if is_athena_wt {
                                    AthenaTheme::accent_indigo()
                                } else {
                                    AthenaTheme::status_emerald()
                                },
                            )),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(AthenaTheme::text_muted())
                            .child(wt.path.clone()),
                    ),
            );
        if is_athena_wt {
            card = card.child(
                glass_pill_btn(
                    ("rm-wt", idx),
                    "Remove",
                    false,
                    Some(AthenaTheme::status_rose()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = GitWorktreeManager::remove_worktree(&this.repo_root, &wt_path);
                    this.refresh_worktrees();
                    cx.notify();
                })),
            );
        }
        list = list.child(card);
    }

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .child(list)
}
