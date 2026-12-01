use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, status_badge};
use athena_git::{DiffLineKind, GitWorktreeManager};
use gpui_kit::component::input::Input;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_diff(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let dir = ws.active_working_dir();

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
                        .child("Inline Diff Reviewer · File Explorer · Commit & PR"),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(format!("Working tree: {}", dir.display())),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(status_badge(
                    format!("{} changed", ws.changed_files.len()),
                    if ws.changed_files.is_empty() {
                        AthenaTheme::status_emerald()
                    } else {
                        AthenaTheme::status_amber()
                    },
                ))
                .child(
                    glass_pill_btn("diff-refresh", "↻ Refresh", false, None).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.refresh_diff_state();
                            cx.notify();
                        }),
                    ),
                ),
        );

    // Left pane: Changed files + Repo File Explorer
    let mut left_list = div()
        .id("diff-file-tree")
        .w(px(260.0))
        .h_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("CHANGED FILES"),
        );

    for (idx, cf) in ws.changed_files.iter().enumerate() {
        let p_sel = cf.path.clone();
        let p_stage = cf.path.clone();
        let p_rev = cf.path.clone();
        let staged = cf.staged;
        let selected = ws.selected_diff_path.as_deref() == Some(cf.path.as_str());
        let mut row = glass_card()
            .id(("chg-file", idx))
            .p(px(8.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0));
        if selected {
            row = row
                .border_color(AthenaTheme::border_focus())
                .bg(AthenaTheme::card_hover());
        }
        row = row
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_diff_file(p_sel.clone(), cx);
            }))
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(if staged {
                        AthenaTheme::status_emerald()
                    } else {
                        AthenaTheme::status_amber()
                    })
                    .truncate()
                    .child(format!(
                        "{}{} {}",
                        cf.index_status, cf.worktree_status, cf.path
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        square_icon_btn(
                            ("stg-f", idx),
                            if staged { "−" } else { "+" },
                            staged,
                            20.0,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let d = this.active_working_dir();
                            if staged {
                                let _ = GitWorktreeManager::unstage_file(&d, &p_stage);
                            } else {
                                let _ = GitWorktreeManager::stage_file(&d, &p_stage);
                            }
                            this.refresh_diff_state();
                            cx.notify();
                        })),
                    )
                    .child(
                        square_icon_btn(("rev-f", idx), "↺", false, 20.0).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let d = this.active_working_dir();
                                let _ = GitWorktreeManager::revert_file(&d, &p_rev);
                                this.refresh_diff_state();
                                cx.notify();
                            },
                        )),
                    ),
            );
        left_list = left_list.child(row);
    }

    left_list = left_list.child(
        div()
            .mt(px(8.0))
            .text_xs()
            .text_color(AthenaTheme::text_muted())
            .child("FILE EXPLORER"),
    );
    for (idx, rel) in ws.repo_files.iter().take(60).enumerate() {
        let p_sel = rel.clone();
        let selected = ws.selected_diff_path.as_deref() == Some(rel.as_str());
        let mut item = div()
            .id(("repo-file", idx))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_xs()
            .text_color(AthenaTheme::text_secondary())
            .truncate();
        if selected {
            item = item
                .bg(AthenaTheme::glass_button_active())
                .text_color(AthenaTheme::accent_cyan());
        }
        left_list = left_list.child(
            item.on_click(cx.listener(move |this, _, _, cx| {
                this.select_diff_file(p_sel.clone(), cx);
            }))
            .child(rel.clone()),
        );
    }

    // Right pane: Color-coded Unified Diff Viewer
    let mut diff_pane = glass_card()
        .id("diff-lines-scroll")
        .flex_1()
        .h_full()
        .p(px(10.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .mb(px(6.0))
                .font_family("Menlo")
                .text_xs()
                .text_color(AthenaTheme::accent_cyan())
                .child(
                    ws.selected_diff_path
                        .clone()
                        .unwrap_or_else(|| "Select a file to inspect diff".into()),
                ),
        );

    if ws.diff_lines.is_empty() {
        diff_pane = diff_pane.child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("No uncommitted diff lines for this file."),
        );
    } else {
        for line in ws.diff_lines.iter().take(350) {
            let (bg, fg) = match line.kind {
                DiffLineKind::Header => (
                    AthenaTheme::accent_indigo().opacity(0.14),
                    AthenaTheme::accent_indigo(),
                ),
                DiffLineKind::Add => (
                    AthenaTheme::status_emerald().opacity(0.14),
                    AthenaTheme::status_emerald(),
                ),
                DiffLineKind::Remove => (
                    AthenaTheme::status_rose().opacity(0.14),
                    AthenaTheme::status_rose(),
                ),
                DiffLineKind::Context => (AthenaTheme::shell_bg().opacity(0.0), AthenaTheme::text_secondary()),
            };
            let ln_label = match (line.old_line, line.new_line) {
                (Some(o), Some(n)) => format!("{o:>4} {n:>4}"),
                (Some(o), None) => format!("{o:>4}     "),
                (None, Some(n)) => format!("     {n:>4}"),
                (None, None) => "         ".into(),
            };
            diff_pane = diff_pane.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(bg)
                    .font_family("Menlo")
                    .text_xs()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_color(AthenaTheme::text_muted())
                            .child(ln_label),
                    )
                    .child(div().text_color(fg).child(line.text.clone())),
            );
        }
    }

    // Bottom Commit & One-Click GitHub PR bar
    let commit_bar = glass_card()
        .p(px(10.0))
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
                    Input::new(&ws.commit_msg_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "commit-now-btn",
                "✓ Commit",
                true,
                Some(AthenaTheme::status_emerald()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.commit_current_changes(window, cx);
            })),
        )
        .child(
            div()
                .flex_1()
                .px(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.pr_title_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn(
                "open-pr-btn",
                "⌥ Open PR",
                true,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.create_pr_from_current(window, cx);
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
        .child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .gap(px(10.0))
                .child(left_list)
                .child(diff_pane),
        )
        .child(commit_bar)
        .into_any_element()
}
