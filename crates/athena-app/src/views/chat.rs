use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::{
    context_circle, ghost_meta_btn, glass_card, glass_pill_btn, primary_circle_btn,
    square_icon_btn, status_badge,
};
use athena_core::{
    ApprovalDecision, BuildState, ChatItemKind, FollowUpMode, PermissionMode, ProviderCapabilities,
};
use athena_git::DiffSource;
use gpui_kit::component::input::Input;
use gpui_kit::component::text::TextView;
use gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};

pub fn render_chat(
    ws: &AthenaWorkspace,
    _window: &mut Window,
    cx: &mut Context<AthenaWorkspace>,
) -> AnyElement {
    let Some(thread) = ws.active_thread() else {
        return div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .child(
                div()
                    .text_sm()
                    .text_color(AthenaTheme::text_secondary())
                    .child("Start a new conversation to begin."),
            )
            .child(
                glass_pill_btn("empty-new-chat", "+ New chat", true, None).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.create_new_chat(cx);
                    },
                )),
            )
            .into_any_element();
    };

    let thread_id_for_items = thread.id.clone();
    let is_running = ws.active_thread_is_running();
    let caps = ProviderCapabilities::for_provider(thread.active_model.provider);
    let perm_dot = match thread.permission_mode {
        PermissionMode::Supervised => AthenaTheme::status_amber(),
        PermissionMode::AutoAcceptEdits => AthenaTheme::accent_indigo(),
        PermissionMode::Auto => AthenaTheme::accent_cyan(),
        PermissionMode::FullAccess => AthenaTheme::status_emerald(),
    };

    // Centered editorial chat timeline (max 740px — exact Zeron / Grok Build / Shipspace layout)
    let mut feed_inner = div()
        .w_full()
        .max_w(px(740.0))
        .mx_auto()
        .py(px(18.0))
        .px(px(20.0))
        .flex()
        .flex_col()
        .gap(px(18.0));

    if ws.chat_items.is_empty() && !is_running {
        let starters = [
            ("Review uncommitted diff", "Inspect the current git diff and summarize any risks or improvements."),
            ("Run workspace tests", "Run the full workspace test suite and report any failures."),
            ("Audit architecture", "Review the project structure and suggest the highest-leverage refactor."),
        ];
        let mut chips = div().flex().flex_wrap().justify_center().gap(px(8.0));
        for (i, (label, prompt)) in starters.iter().enumerate() {
            let p_str = (*prompt).to_string();
            chips = chips.child(
                glass_pill_btn(("starter-chip", i), *label, false, None).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(t) = this.active_thread().cloned() {
                            this.dispatch_agent_turn(t, p_str.clone(), cx);
                        }
                    },
                )),
            );
        }
        feed_inner = feed_inner.child(
            div()
                .w_full()
                .pt(px(120.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .w(px(38.0))
                        .h(px(38.0))
                        .rounded_full()
                        .bg(AthenaTheme::card_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_specular())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_base()
                        .text_color(AthenaTheme::text_primary())
                        .child("✦"),
                )
                .child(
                    div()
                        .text_base()
                        .text_color(AthenaTheme::text_primary())
                        .child(thread.title.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("Ask anything, delegate to a subagent, or start from a quick action below."),
                )
                .child(chips),
        );
    }

    for (item_idx, item) in ws.chat_items.iter().enumerate() {
        match &item.kind {
            ChatItemKind::UserMessage { text } => {
                feed_inner = feed_inner.child(
                    div().w_full().flex().justify_end().child(
                        div()
                            .max_w(px(520.0))
                            .px(px(15.0))
                            .py(px(11.0))
                            .rounded(px(15.0))
                            .bg(AthenaTheme::bubble_bg())
                            .border_1()
                            .border_color(AthenaTheme::border_hairline())
                            .text_sm()
                            .text_color(AthenaTheme::text_primary())
                            .child(text.clone()),
                    ),
                );
            }
            ChatItemKind::AssistantMessage {
                text,
                model_display,
                tokens,
            } => {
                // Borderless, cardless editorial prose straight on the obsidian canvas!
                feed_inner = feed_inner.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child("›")
                                .child(model_display.clone())
                                .child("·")
                                .child(format!("{tokens} tok")),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child(TextView::markdown(("chat-md", item_idx), text.clone())),
                        ),
                );
            }
            ChatItemKind::ToolCall {
                tool_name,
                summary,
                status,
            } => {
                // Quiet single-line tool trace directly on canvas (Grok Build style: `Read file.rs`)
                let is_ok = status.eq_ignore_ascii_case("done")
                    || status.eq_ignore_ascii_case("ok")
                    || status.eq_ignore_ascii_case("completed");
                feed_inner = feed_inner.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_xs()
                        .child(
                            div()
                                .w(px(5.0))
                                .h(px(5.0))
                                .rounded_full()
                                .bg(if is_ok {
                                    AthenaTheme::status_emerald()
                                } else {
                                    AthenaTheme::text_muted()
                                }),
                        )
                        .child(
                            div()
                                .text_color(AthenaTheme::text_secondary())
                                .child(tool_name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .font_family("Menlo")
                                .text_color(AthenaTheme::text_muted())
                                .child(summary.clone()),
                        ),
                );
            }
            ChatItemKind::ApprovalRequest {
                request_id,
                tool_name,
                summary,
                decision,
                subagent_role,
                ..
            } => {
                let is_pending = matches!(decision, ApprovalDecision::Pending);
                let dot_col = if is_pending {
                    AthenaTheme::status_amber()
                } else {
                    AthenaTheme::status_emerald()
                };
                let tid_a = thread_id_for_items.clone();
                let tid_s = thread_id_for_items.clone();
                let tid_d = thread_id_for_items.clone();
                let rid_a = request_id.clone();
                let rid_s = request_id.clone();
                let rid_d = request_id.clone();
                let role_prefix = subagent_role
                    .as_ref()
                    .map(|r| format!("[{r}] "))
                    .unwrap_or_default();

                let mut card = glass_card()
                    .p(px(12.0))
                    .border_color(if is_pending {
                        AthenaTheme::status_amber().opacity(0.42)
                    } else {
                        AthenaTheme::border_hairline()
                    })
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
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded_full()
                                            .bg(dot_col),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(AthenaTheme::text_primary())
                                            .child(format!("{role_prefix}Approval · {tool_name}")),
                                    ),
                            )
                            .child(status_badge(decision.label(), dot_col)),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(AthenaTheme::text_secondary())
                            .child(summary.clone()),
                    );

                if is_pending {
                    card = card.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                glass_pill_btn(
                                    ("appr-once", item_idx),
                                    "Allow once",
                                    true,
                                    Some(AthenaTheme::status_emerald()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_approval(
                                        &tid_a,
                                        &rid_a,
                                        ApprovalDecision::AllowOnce,
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                glass_pill_btn(
                                    ("appr-sess", item_idx),
                                    "Allow for session",
                                    false,
                                    None,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_approval(
                                        &tid_s,
                                        &rid_s,
                                        ApprovalDecision::AllowSession,
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                glass_pill_btn(
                                    ("appr-deny", item_idx),
                                    "Deny",
                                    false,
                                    Some(AthenaTheme::status_rose()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_approval(
                                        &tid_d,
                                        &rid_d,
                                        ApprovalDecision::Deny,
                                        cx,
                                    );
                                })),
                            ),
                    );
                }
                feed_inner = feed_inner.child(card);
            }
            ChatItemKind::Checkpoint {
                checkpoint_ref,
                turn_seq,
                files_changed,
                rolled_back,
            } => {
                let cp_ref_view = checkpoint_ref.clone();
                let cp_ref_rb = checkpoint_ref.clone();
                let tid_cp = thread_id_for_items.clone();
                let seq = *turn_seq;
                let files_label = if files_changed.is_empty() {
                    "0 files".into()
                } else {
                    format!("{} file(s)", files_changed.len())
                };
                feed_inner = feed_inner.child(
                    div()
                        .py(px(4.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .border_t_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child("◈")
                                .child(format!("Checkpoint #{seq} · {files_label}"))
                                .children(rolled_back.then(|| {
                                    status_badge("Rolled back", AthenaTheme::status_amber())
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    ghost_meta_btn(("cp-diff", item_idx), "Inspect diff", None)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let pre = format!(
                                                "refs/athena/checkpoints/{tid_cp}/pre-{seq}"
                                            );
                                            this.set_diff_source(
                                                DiffSource::TurnCheckpoint {
                                                    from_ref: pre,
                                                    to_ref: cp_ref_view.clone(),
                                                },
                                                cx,
                                            );
                                            this.set_center_view(CenterView::Diff, window, cx);
                                        })),
                                )
                                .children((!*rolled_back).then(|| {
                                    ghost_meta_btn(
                                        ("cp-rb", item_idx),
                                        "↺ Rollback",
                                        if caps.supports_rollback {
                                            None
                                        } else {
                                            Some(AthenaTheme::text_muted())
                                        },
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.rollback_to_checkpoint(cp_ref_rb.clone(), cx);
                                    }))
                                })),
                        ),
                );
            }
            ChatItemKind::ReviewComment {
                file_path,
                start_line,
                comment,
                ..
            } => {
                feed_inner = feed_inner.child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(AthenaTheme::glass_button_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_color(AthenaTheme::accent_indigo())
                                .child(format!("{file_path}:{start_line}")),
                        )
                        .child(
                            div()
                                .text_color(AthenaTheme::text_secondary())
                                .child(comment.clone()),
                        ),
                );
            }
            ChatItemKind::ModelSwitch {
                from_model,
                to_model,
                note,
                ..
            } => {
                let label = match note {
                    Some(n) if !n.is_empty() => format!("{from_model} → {to_model} · {n}"),
                    _ => format!("Switched to {to_model}"),
                };
                feed_inner = feed_inner.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .h(px(1.0))
                                .bg(AthenaTheme::border_hairline()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(1.0))
                                .bg(AthenaTheme::border_hairline()),
                        ),
                );
            }
            ChatItemKind::ContextHandoff { packet } => {
                feed_inner = feed_inner.child(
                    glass_card()
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!(
                                    "↷ Context Handoff → {}",
                                    packet.target_model.display_name
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(packet.goal.clone()),
                        ),
                );
            }
            ChatItemKind::TerminalProgress { progress } => {
                let color = match progress.state {
                    BuildState::Running => AthenaTheme::status_amber(),
                    BuildState::Succeeded => AthenaTheme::status_emerald(),
                    BuildState::Failed => AthenaTheme::status_rose(),
                };
                feed_inner = feed_inner.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(9.0))
                        .bg(AthenaTheme::glass_button_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .text_xs()
                                .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_color(AthenaTheme::text_secondary())
                                        .child(format!("Ran {}", progress.command)),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(format!("{}ms", progress.elapsed_ms)),
                        ),
                );
            }
            ChatItemKind::SubagentEvent {
                role,
                status,
                summary,
                ..
            } => {
                // Exact Shipspace inline subagent chip (`Started ◈ Reviewer · summary`)
                feed_inner = feed_inner.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .child(
                            div()
                                .text_color(AthenaTheme::text_muted())
                                .child(status.clone()),
                        )
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(6.0))
                                .bg(AthenaTheme::glass_button_bg())
                                .border_1()
                                .border_color(AthenaTheme::border_hairline())
                                .text_color(AthenaTheme::text_primary())
                                .child(format!("◈ {role}")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(AthenaTheme::text_muted())
                                .child(summary.clone()),
                        ),
                );
            }
            ChatItemKind::DesignAnnotation {
                selector,
                attribute_name,
                attribute_value,
                note,
                ..
            } => {
                feed_inner = feed_inner.child(
                    div()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(10.0))
                        .bg(AthenaTheme::glass_button_bg())
                        .border_1()
                        .border_color(AthenaTheme::border_hairline())
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::accent_indigo())
                                .child(format!("{selector} · {attribute_name}={attribute_value}")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(note.clone()),
                        ),
                );
            }
        }
    }

    if let Some((streaming_model, streaming_text)) = ws.active_streaming_reply() {
        feed_inner = feed_inner.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child("✦")
                        .child(format!("Riffing · {streaming_model}...")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(AthenaTheme::text_primary())
                        .child(TextView::markdown(
                            "chat-stream-md",
                            streaming_text.to_string(),
                        )),
                ),
        );
    } else if is_running {
        feed_inner = feed_inner.child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child("✦")
                .child("Thinking..."),
        );
    }

    let feed = div()
        .id("chat-timeline-feed")
        .flex_1()
        .w_full()
        .overflow_y_scroll()
        .child(feed_inner);

    // Floating Model Picker popover right above the composer pill (Grok Build & Zeron style!)
    let model_picker = if ws.model_picker_open {
        let catalog = ws.model_manifest.models.clone();
        let mut grid = div().flex().flex_wrap().gap(px(5.0));
        for (i, m) in catalog.into_iter().enumerate() {
            let active = m.model_id == thread.active_model.model_id;
            let label = format!("{} · {}", m.display_name, m.provider.short_tag());
            let target = m.clone();
            grid = grid.child(
                glass_pill_btn(
                    ("pick-model", i),
                    label,
                    active,
                    Some(AthenaTheme::status_emerald()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_model(target.clone(), cx);
                })),
            );
        }
        Some(
            div()
                .w_full()
                .mb(px(8.0))
                .bg(AthenaTheme::popover_bg())
                .border_1()
                .border_color(AthenaTheme::border_specular())
                .rounded(px(14.0))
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
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child("Switch Model (auto-preserves sessions & budgeted handoff)"),
                        )
                        .child(
                            square_icon_btn("close-model-picker", "×", false, 20.0).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.model_picker_open = false;
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .child(grid),
        )
    } else {
        None
    };

    // Optional pending follow-up queue / review chips strip above composer
    let queue_strip = if !ws.pending_queue.is_empty() || !ws.pending_review_comments.is_empty() {
        let mut row = div()
            .w_full()
            .mb(px(6.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        for q in &ws.pending_queue {
            row = row.child(status_badge(
                format!("Queued: {}", q.prompt),
                AthenaTheme::status_amber(),
            ));
        }
        for rc in &ws.pending_review_comments {
            row = row.child(status_badge(
                format!("✎ {}:{} {}", rc.file_path, rc.start_line, rc.comment),
                AthenaTheme::accent_indigo(),
            ));
        }
        if !ws.pending_review_comments.is_empty() {
            row = row.child(
                glass_pill_btn(
                    "send-rc-chat-btn",
                    format!("Send {} review(s) ↵", ws.pending_review_comments.len()),
                    true,
                    Some(AthenaTheme::accent_indigo()),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dispatch_review_comments_to_chat(cx);
                })),
            );
        }
        Some(row)
    } else {
        None
    };

    let is_steer = matches!(thread.follow_up_mode, FollowUpMode::Steer);
    let env_label = ws
        .last_routing
        .as_ref()
        .map(|r| r.environment.name.clone())
        .unwrap_or_else(|| "This Mac".into());
    let branch_label = thread
        .worktree_branch
        .clone()
        .unwrap_or_else(|| "main".into());

    // Signature floating pill composer + quiet metadata strip directly underneath (Shipspace × Zeron × Grok Build!)
    let composer_dock = div()
        .w_full()
        .max_w(px(740.0))
        .mx_auto()
        .px(px(20.0))
        .pb(px(14.0))
        .pt(px(4.0))
        .flex()
        .flex_col()
        .children(model_picker)
        .children(queue_strip)
        .child(
            // Single sleek dark capsule pill (`rounded(22px)`)
            div()
                .w_full()
                .min_h(px(46.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(22.0))
                .bg(AthenaTheme::composer_bg())
                .border_1()
                .border_color(AthenaTheme::border_specular())
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    // Left `+` circular button (triggers handoff packet)
                    square_icon_btn("comp-plus-handoff", "+", false, 28.0)
                        .rounded_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_context_handoff(cx);
                        })),
                )
                .child(
                    div().flex_1().child(
                        Input::new(&ws.composer_input)
                            .appearance(false)
                            .bordered(false),
                    ),
                )
                .child(
                    // Quiet inline model dropdown trigger (`Claude Sonnet 4.5 ⌄`)
                    ghost_meta_btn(
                        "model-switcher-btn",
                        format!("{} ⌄", thread.active_model.display_name),
                        None,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model_picker_open = !this.model_picker_open;
                        cx.notify();
                    })),
                )
                .child(
                    // Signature high-contrast solid white circle CTA (Stop when running, Send when idle)
                    if is_running {
                        primary_circle_btn("stop-turn-btn", "■", 28.0).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.cancel_active_turn(cx);
                            },
                        ))
                    } else {
                        primary_circle_btn("send-msg-btn", "↑", 28.0).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.submit_composer(window, cx);
                            },
                        ))
                    },
                ),
        )
        .child(
            // Quiet metadata bar below the composer pill (exact Shipspace / Grok Build / Zeron pattern!)
            div()
                .w_full()
                .px(px(8.0))
                .pt(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            ghost_meta_btn(
                                "perm-mode-btn",
                                thread.permission_mode.short_label(),
                                Some(perm_dot),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cycle_permission_mode(cx);
                            })),
                        )
                        .child(
                            ghost_meta_btn("meta-branch-btn", format!("⌥ {branch_label}"), None)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_center_view(CenterView::Worktrees, window, cx);
                                })),
                        )
                        .child(
                            ghost_meta_btn(
                                "followup-mode-btn",
                                if is_steer { "Steer" } else { "Queue" },
                                None,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_follow_up_mode(cx);
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            ghost_meta_btn(
                                "live-cli-toggle",
                                if ws.use_live_cli { "Live CLI" } else { "Fast" },
                                Some(if ws.use_live_cli {
                                    AthenaTheme::status_emerald()
                                } else {
                                    AthenaTheme::text_muted()
                                }),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_live_cli(cx);
                            })),
                        )
                        .child(
                            ghost_meta_btn("meta-env-btn", env_label, None).on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.set_center_view(CenterView::Environments, window, cx);
                                },
                            )),
                        )
                        .child(context_circle(&thread.context, true)),
                ),
        );

    div()
        .flex_1()
        .h_full()
        .flex()
        .flex_col()
        .child(feed)
        .child(composer_dock)
        .into_any_element()
}
