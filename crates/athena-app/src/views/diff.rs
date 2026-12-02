use crate::state::AthenaWorkspace;
use crate::theme::AthenaTheme;
use crate::widgets::{glass_card, glass_pill_btn, square_icon_btn, status_badge};
use athena_git::{DiffLineKind, DiffSource, build_split_diff_rows};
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
    let base_branch = ws
        .active_project()
        .map(|p| p.default_branch.clone())
        .unwrap_or_else(|| "main".into());
    let latest_cp = ws.thread_checkpoints.last().cloned();
    let latest_commit = ws.recent_commits.first().cloned();

    let is_uncommitted = matches!(ws.diff_source, DiffSource::Uncommitted);
    let is_turn = matches!(ws.diff_source, DiffSource::TurnCheckpoint { .. });
    let is_branch = matches!(ws.diff_source, DiffSource::BranchVsBase { .. });
    let is_commit = matches!(ws.diff_source, DiffSource::Commit { .. });

    let header = glass_card()
        .p(px(12.0))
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
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child("Inline Diff Reviewer · Checkpoints · Review Comments · PR"),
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
                        .children(ws.current_pr_info.as_ref().map(|pr| {
                            let label = if pr.checks_summary.is_empty() {
                                format!("{} #{} · {}", pr.forge.label(), pr.number, pr.state)
                            } else {
                                format!(
                                    "{} #{} · {} · {}",
                                    pr.forge.label(),
                                    pr.number,
                                    pr.state,
                                    pr.checks_summary
                                )
                            };
                            status_badge(label, AthenaTheme::accent_indigo())
                        }))
                        .children((ws.current_pr_info.is_none()
                            && ws.detected_forge != athena_git::ForgeKind::Unknown)
                            .then(|| {
                                status_badge(
                                    format!("Forge: {}", ws.detected_forge.label()),
                                    AthenaTheme::accent_cyan(),
                                )
                            }))
                        .child(
                            glass_pill_btn(
                                "diff-layout-toggle",
                                if ws.diff_split_mode {
                                    "Layout: Split"
                                } else {
                                    "Layout: Unified"
                                },
                                ws.diff_split_mode,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.diff_split_mode = !this.diff_split_mode;
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn(
                                "diff-ws-toggle",
                                if ws.diff_ignore_whitespace {
                                    "Hide WS: ON"
                                } else {
                                    "Hide WS: OFF"
                                },
                                ws.diff_ignore_whitespace,
                                None,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.diff_ignore_whitespace = !this.diff_ignore_whitespace;
                                this.refresh_diff_state_async();
                                cx.notify();
                            })),
                        )
                        .child(
                            glass_pill_btn("diff-refresh", "↻ Refresh", false, None).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_diff_state_async();
                                    this.refresh_pr_status_async();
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
                .gap(px(6.0))
                .child(
                    glass_pill_btn("src-uncommitted", "Uncommitted", is_uncommitted, Some(AthenaTheme::accent_cyan()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_diff_source(DiffSource::Uncommitted, cx);
                        })),
                )
                .child(
                    glass_pill_btn(
                        "src-turn",
                        format!("Turn Changes ({})", ws.thread_checkpoints.len()),
                        is_turn,
                        Some(AthenaTheme::accent_indigo()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(cp) = &latest_cp {
                            let pre = format!(
                                "refs/athena/checkpoints/{}/pre-{}",
                                cp.thread_id, cp.turn_seq
                            );
                            this.set_diff_source(
                                DiffSource::TurnCheckpoint {
                                    from_ref: pre,
                                    to_ref: cp.git_ref.clone(),
                                },
                                cx,
                            );
                        } else {
                            this.status_banner =
                                Some("No turn checkpoints recorded yet for this thread".into());
                            cx.notify();
                        }
                    })),
                )
                .child(
                    glass_pill_btn(
                        "src-branch",
                        format!("Branch vs {base_branch}"),
                        is_branch,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_diff_source(
                            DiffSource::BranchVsBase {
                                base_branch: base_branch.clone(),
                            },
                            cx,
                        );
                    })),
                )
                .child(
                    glass_pill_btn(
                        "src-commit",
                        format!("Commits ({})", ws.recent_commits.len()),
                        is_commit,
                        Some(AthenaTheme::accent_indigo()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(c) = &latest_commit {
                            this.set_diff_source(
                                DiffSource::Commit { sha: c.sha.clone() },
                                cx,
                            );
                        }
                    })),
                ),
        );

    // Left pane: Changed files + Recent Commits + Repo File Explorer
    let mut left_list = div()
        .id("diff-file-tree")
        .w(px(270.0))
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
            );
        if is_uncommitted {
            row = row.child(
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
                            this.stage_or_unstage_file(p_stage.clone(), staged, cx);
                        })),
                    )
                    .child(
                        square_icon_btn(("rev-f", idx), "↺", false, 20.0).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.revert_diff_file(p_rev.clone(), cx);
                            },
                        )),
                    ),
            );
        }
        left_list = left_list.child(row);
    }

    if is_commit && !ws.recent_commits.is_empty() {
        left_list = left_list.child(
            div()
                .mt(px(8.0))
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("RECENT COMMITS"),
        );
        for (idx, c) in ws.recent_commits.iter().take(12).enumerate() {
            let sha = c.sha.clone();
            let active = matches!(&ws.diff_source, DiffSource::Commit { sha: cur } if cur == &c.sha);
            left_list = left_list.child(
                div()
                    .id(("commit-row", idx))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        AthenaTheme::glass_button_active()
                    } else {
                        AthenaTheme::shell_bg().opacity(0.0)
                    })
                    .text_xs()
                    .text_color(AthenaTheme::text_secondary())
                    .truncate()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_diff_source(DiffSource::Commit { sha: sha.clone() }, cx);
                    }))
                    .child(format!("{} {}", c.short_sha, c.subject)),
            );
        }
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

    // Right pane: Clickable Color-coded Unified Diff Viewer (click line -> attach inline review comment!)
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
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(AthenaTheme::accent_cyan())
                        .child(
                            ws.selected_diff_path
                                .clone()
                                .unwrap_or_else(|| "Select a file to inspect diff".into()),
                        ),
                )
                .children(ws.selected_diff_line.map(|ln| {
                    status_badge(
                        format!("Selected line :{ln} — write review note below"),
                        AthenaTheme::status_amber(),
                    )
                })),
        );

    if ws.diff_lines.is_empty() {
        diff_pane = diff_pane.child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("No diff lines for the current selection."),
        );
    } else if ws.diff_split_mode {
        let split_rows = build_split_diff_rows(&ws.diff_lines);
        for (row_idx, srow) in split_rows.into_iter().take(400).enumerate() {
            let render_half = |opt: Option<athena_git::DiffLine>| {
                if let Some(line) = opt {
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
                        DiffLineKind::Context => (
                            AthenaTheme::shell_bg().opacity(0.0),
                            AthenaTheme::text_secondary(),
                        ),
                    };
                    let ln = line
                        .new_line
                        .or(line.old_line)
                        .map(|n| format!("{n:>4}"))
                        .unwrap_or_else(|| "    ".into());
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(bg)
                        .flex()
                        .gap(px(6.0))
                        .child(div().text_color(AthenaTheme::text_muted()).child(ln))
                        .child(div().flex_1().truncate().text_color(fg).child(line.text))
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .bg(AthenaTheme::shell_bg().opacity(0.18))
                }
            };
            let click_ln = srow
                .right
                .as_ref()
                .and_then(|l| l.new_line.or(l.old_line))
                .or_else(|| srow.left.as_ref().and_then(|l| l.old_line.or(l.new_line)));
            let is_sel = click_ln.is_some() && ws.selected_diff_line == click_ln;
            let mut row = div()
                .id(("diff-split-ln", row_idx))
                .font_family("Menlo")
                .text_xs()
                .flex()
                .gap(px(6.0))
                .cursor_pointer()
                .rounded(px(4.0))
                .bg(if is_sel {
                    AthenaTheme::status_amber().opacity(0.18)
                } else {
                    AthenaTheme::shell_bg().opacity(0.0)
                })
                .child(render_half(srow.left))
                .child(render_half(srow.right));
            if let Some(ln) = click_ln {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_diff_line = Some(ln);
                    cx.notify();
                }));
            }
            diff_pane = diff_pane.child(row);
        }
    } else {
        for (line_idx, line) in ws.diff_lines.iter().take(500).enumerate() {
            let line_num = line.new_line.or(line.old_line);
            let is_sel = line_num.is_some() && ws.selected_diff_line == line_num;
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
                DiffLineKind::Context => (
                    AthenaTheme::shell_bg().opacity(0.0),
                    AthenaTheme::text_secondary(),
                ),
            };
            let ln_label = match (line.old_line, line.new_line) {
                (Some(o), Some(n)) => format!("{o:>4} {n:>4}"),
                (Some(o), None) => format!("{o:>4}     "),
                (None, Some(n)) => format!("     {n:>4}"),
                (None, None) => "         ".into(),
            };
            let mut row = div()
                .id(("diff-ln", line_idx))
                .px(px(6.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(if is_sel {
                    AthenaTheme::status_amber().opacity(0.22)
                } else {
                    bg
                })
                .cursor_pointer()
                .font_family("Menlo")
                .text_xs()
                .flex()
                .gap(px(8.0))
                .child(
                    div()
                        .text_color(AthenaTheme::text_muted())
                        .child(ln_label),
                )
                .child(div().text_color(fg).child(line.text.clone()));
            if let Some(ln) = line_num {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    this.selected_diff_line = Some(ln);
                    cx.notify();
                }));
            }
            diff_pane = diff_pane.child(row);
        }
    }

    // Inline Review Comment bar (T3-Code-style line-level feedback chips -> chat)
    let review_bar = glass_card()
        .p(px(9.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(status_badge(
            format!(
                "✎ Line {}",
                ws.selected_diff_line
                    .map(|l| l.to_string())
                    .unwrap_or_else(|| "1".into())
            ),
            AthenaTheme::status_amber(),
        ))
        .child(
            div()
                .flex_1()
                .px(px(8.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.review_comment_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            glass_pill_btn("stage-rc-btn", "+ Attach Chip", false, Some(AthenaTheme::status_amber()))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.stage_review_comment(window, cx);
                })),
        )
        .children((!ws.pending_review_comments.is_empty()).then(|| {
            glass_pill_btn(
                "send-rc-diff-btn",
                format!("Send {} Review(s) to Chat ↵", ws.pending_review_comments.len()),
                true,
                Some(AthenaTheme::accent_indigo()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.dispatch_review_comments_to_chat(cx);
            }))
        }));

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
        .gap(px(8.0))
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
        .child(review_bar)
        .child(commit_bar)
        .into_any_element()
}
