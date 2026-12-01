use crate::state::{AthenaWorkspace, CenterView};
use crate::theme::AthenaTheme;
use crate::widgets::{context_circle, glass_card, glass_meter_bar, glass_pill_btn, status_badge};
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
            .items_center()
            .justify_center()
            .text_color(AthenaTheme::text_secondary())
            .child("Select or create a chat thread to begin.")
            .into_any_element();
    };

    let thread_id_for_items = thread.id.clone();
    let is_running = ws.active_thread_is_running();
    let caps = ProviderCapabilities::for_provider(thread.active_model.provider);
    let perm_color = match thread.permission_mode {
        PermissionMode::Supervised => AthenaTheme::status_amber(),
        PermissionMode::AutoAcceptEdits => AthenaTheme::accent_indigo(),
        PermissionMode::Auto => AthenaTheme::accent_cyan(),
        PermissionMode::FullAccess => AthenaTheme::status_emerald(),
    };

    let header = glass_card()
        .p(px(12.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child(thread.title.clone()),
                        )
                        .child(status_badge(
                            thread.status.label(),
                            AthenaTheme::status_emerald(),
                        ))
                        .children((ws.running_thread_count() > 0).then(|| {
                            status_badge(
                                format!("{} active", ws.running_thread_count()),
                                AthenaTheme::accent_cyan(),
                            )
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .text_color(AthenaTheme::text_muted())
                        .child(format!(
                            "Branch: {}",
                            thread.worktree_branch.as_deref().unwrap_or("main")
                        ))
                        .child("·")
                        .child(format!("Env: {}", thread.env_id))
                        .child("·")
                        .child(format!("{:?}", caps.protocol)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(context_circle(&thread.context, false))
                .child(
                    glass_pill_btn(
                        "perm-mode-btn",
                        format!("⛨ {}", thread.permission_mode.short_label()),
                        true,
                        Some(perm_color),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cycle_permission_mode(cx);
                    })),
                )
                .child(
                    glass_pill_btn(
                        "model-switcher-btn",
                        format!(
                            "⇄ {} ({})",
                            thread.active_model.display_name,
                            thread.active_model.provider.short_tag()
                        ),
                        ws.model_picker_open,
                        Some(AthenaTheme::accent_cyan()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model_picker_open = !this.model_picker_open;
                        cx.notify();
                    })),
                )
                .child(
                    glass_pill_btn(
                        "handoff-btn",
                        "↷ Handoff",
                        false,
                        Some(AthenaTheme::accent_indigo()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.trigger_context_handoff(cx);
                    })),
                )
                .child(
                    glass_pill_btn(
                        "live-cli-toggle",
                        if ws.use_live_cli {
                            "CLI: Live"
                        } else {
                            "CLI: Fast"
                        },
                        ws.use_live_cli,
                        Some(AthenaTheme::status_amber()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_live_cli(cx);
                    })),
                ),
        );

    let model_picker = if ws.model_picker_open {
        let catalog = ws.model_manifest.models.clone();
        let mut grid = div().flex().flex_wrap().gap(px(6.0));
        for (i, m) in catalog.into_iter().enumerate() {
            let active = m.model_id == thread.active_model.model_id;
            let label = format!("{} · {}", m.display_name, m.provider.short_tag());
            let target = m.clone();
            grid = grid.child(
                glass_pill_btn(
                    ("pick-model", i),
                    label,
                    active,
                    Some(AthenaTheme::accent_cyan()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_model(target.clone(), cx);
                })),
            );
        }
        Some(
            div()
                .bg(AthenaTheme::popover_bg())
                .border_1()
                .border_color(AthenaTheme::border_focus())
                .rounded(px(10.0))
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::text_secondary())
                        .child("Swap Model Mid-Thread (preserves per-provider sessions + auto-injects budgeted handoff):"),
                )
                .child(grid),
        )
    } else {
        None
    };

    let mut feed = div()
        .id("chat-timeline-feed")
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .pr(px(4.0));

    for (item_idx, item) in ws.chat_items.iter().enumerate() {
        match &item.kind {
            ChatItemKind::UserMessage { text } => {
                feed = feed.child(
                    div().flex().justify_end().child(
                        div()
                            .max_w(px(580.0))
                            .p(px(11.0))
                            .rounded(px(10.0))
                            .bg(AthenaTheme::accent_cyan().opacity(0.14))
                            .border_1()
                            .border_color(AthenaTheme::accent_cyan().opacity(0.35))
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
                feed = feed.child(
                    glass_card()
                        .p(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .child(
                                    div()
                                        .text_color(AthenaTheme::accent_cyan())
                                        .child(model_display.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(AthenaTheme::text_muted())
                                        .child(format!("{tokens} tok")),
                                ),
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
                feed = feed.child(
                    glass_card()
                        .p(px(9.0))
                        .border_color(AthenaTheme::accent_cyan().opacity(0.32))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(format!("⚙ {tool_name}({summary})")),
                        )
                        .child(status_badge(status.clone(), AthenaTheme::status_emerald())),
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
                let border_col = if is_pending {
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
                    .map(|r| format!("[Subagent: {r}] "))
                    .unwrap_or_default();

                let mut card = glass_card()
                    .p(px(11.0))
                    .border_color(border_col.opacity(0.55))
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
                                    .text_color(border_col)
                                    .child(format!("⛨ APPROVAL REQUEST · {role_prefix}{tool_name}")),
                            )
                            .child(status_badge(decision.label(), border_col)),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(AthenaTheme::text_primary())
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
                                    ("apr-allow", item_idx),
                                    "✓ Allow Once",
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
                                    ("apr-session", item_idx),
                                    "✓ Allow Session",
                                    false,
                                    Some(AthenaTheme::accent_cyan()),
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
                                    ("apr-deny", item_idx),
                                    "× Deny",
                                    false,
                                    Some(AthenaTheme::status_rose()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.resolve_approval(&tid_d, &rid_d, ApprovalDecision::Deny, cx);
                                })),
                            ),
                    );
                }
                feed = feed.child(card);
            }
            ChatItemKind::Checkpoint {
                checkpoint_ref,
                turn_seq,
                files_changed,
                rolled_back,
            } => {
                let cp_ref_rb = checkpoint_ref.clone();
                let cp_ref_diff = checkpoint_ref.clone();
                let pre_ref = format!(
                    "refs/athena/checkpoints/{}/pre-{}",
                    thread_id_for_items, turn_seq
                );
                feed = feed.child(
                    glass_card()
                        .p(px(10.0))
                        .border_color(AthenaTheme::accent_indigo().opacity(0.4))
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
                                        .text_xs()
                                        .text_color(AthenaTheme::accent_indigo())
                                        .child(format!(
                                            "◆ CHECKPOINT (Turn #{turn_seq}) · {} file(s){}",
                                            files_changed.len(),
                                            if *rolled_back { " · ROLLED BACK" } else { "" }
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(AthenaTheme::text_muted())
                                        .child(files_changed.join(", ")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    glass_pill_btn(
                                        ("cp-diff", item_idx),
                                        "Inspect Turn Diff",
                                        false,
                                        Some(AthenaTheme::accent_cyan()),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_diff_source(
                                            DiffSource::TurnCheckpoint {
                                                from_ref: pre_ref.clone(),
                                                to_ref: cp_ref_diff.clone(),
                                            },
                                            cx,
                                        );
                                        this.set_center_view(CenterView::Diff, window, cx);
                                    })),
                                )
                                .child(
                                    glass_pill_btn(
                                        ("cp-rb", item_idx),
                                        "↺ Rollback",
                                        false,
                                        Some(AthenaTheme::status_rose()),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.rollback_to_checkpoint(cp_ref_rb.clone(), cx);
                                    })),
                                ),
                        ),
                );
            }
            ChatItemKind::ReviewComment {
                file_path,
                start_line,
                end_line,
                comment,
            } => {
                feed = feed.child(
                    glass_card()
                        .p(px(10.0))
                        .border_color(AthenaTheme::status_amber().opacity(0.45))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::status_amber())
                                .child(format!(
                                    "✎ REVIEW COMMENT · {file_path}:{start_line}-{end_line}"
                                )),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child(comment.clone()),
                        ),
                );
            }
            ChatItemKind::ModelSwitch {
                from_model,
                from_provider,
                to_model,
                to_provider,
                context_carried_pct,
                note,
            } => {
                feed = feed.child(
                    div()
                        .my(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(div().flex_1().h(px(1.0)).bg(AthenaTheme::border_specular()))
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(8.0))
                                .bg(AthenaTheme::accent_indigo().opacity(0.16))
                                .border_1()
                                .border_color(AthenaTheme::accent_indigo().opacity(0.45))
                                .text_xs()
                                .text_color(AthenaTheme::accent_indigo())
                                .child(format!(
                                    "⇄ Switched {} ({}) → {} ({}) · {}% ctx{}",
                                    from_model,
                                    from_provider.short_tag(),
                                    to_model,
                                    to_provider.short_tag(),
                                    context_carried_pct,
                                    note.as_ref()
                                        .map(|n| format!(" · {n}"))
                                        .unwrap_or_default()
                                )),
                        )
                        .child(div().flex_1().h(px(1.0)).bg(AthenaTheme::border_specular())),
                );
            }
            ChatItemKind::ContextHandoff { packet } => {
                feed = feed.child(
                    glass_card()
                        .p(px(12.0))
                        .border_color(AthenaTheme::accent_indigo().opacity(0.48))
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
                                        .text_color(AthenaTheme::accent_indigo())
                                        .child(format!(
                                            "↷ CONTEXT HANDOFF → {}",
                                            packet.target_model.display_name
                                        )),
                                )
                                .child(status_badge(
                                    packet
                                        .worktree_branch
                                        .clone()
                                        .unwrap_or_else(|| "main".into()),
                                    AthenaTheme::accent_cyan(),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(packet.key_decisions.join(" • ")),
                        ),
                );
            }
            ChatItemKind::TerminalProgress { progress } => {
                let state_color = match progress.state {
                    BuildState::Running => AthenaTheme::status_amber(),
                    BuildState::Succeeded => AthenaTheme::status_emerald(),
                    BuildState::Failed => AthenaTheme::status_rose(),
                };
                feed = feed.child(
                    glass_card()
                        .p(px(11.0))
                        .border_color(state_color.opacity(0.42))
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
                                        .font_family("Menlo")
                                        .text_color(AthenaTheme::text_primary())
                                        .child(format!("$_ {}", progress.command)),
                                )
                                .child(status_badge(format!("{:?}", progress.state), state_color)),
                        )
                        .child(glass_meter_bar(
                            progress.current_step.clone(),
                            progress.fraction() * 100.0,
                            format!(
                                "{}/{} · {} warn · {} err · {}ms",
                                progress.completed_steps,
                                progress.total_steps_est,
                                progress.warnings,
                                progress.errors,
                                progress.elapsed_ms
                            ),
                            state_color,
                        ))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(AthenaTheme::text_muted())
                                .child(progress.recent_lines.join("\n")),
                        ),
                );
            }
            ChatItemKind::SubagentEvent {
                role,
                status,
                summary,
                ..
            } => {
                feed = feed.child(
                    glass_card()
                        .p(px(10.0))
                        .border_color(AthenaTheme::accent_cyan().opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .text_color(AthenaTheme::text_secondary())
                                .child(format!("◉ Subagent [{role}]: {summary}")),
                        )
                        .child(status_badge(status.clone(), AthenaTheme::accent_cyan())),
                );
            }
            ChatItemKind::DesignAnnotation {
                selector,
                attribute_name,
                attribute_value,
                note,
                ..
            } => {
                feed = feed.child(
                    glass_card()
                        .p(px(11.0))
                        .border_color(AthenaTheme::accent_indigo().opacity(0.45))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(AthenaTheme::accent_indigo())
                                        .child(format!("◎ DESIGN ANNOTATION · {selector}")),
                                )
                                .child(status_badge(
                                    format!("{attribute_name}={attribute_value}"),
                                    AthenaTheme::accent_cyan(),
                                )),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(AthenaTheme::text_primary())
                                .child(note.clone()),
                        ),
                );
            }
        }
    }

    if let Some((streaming_model, streaming_text)) = ws.active_streaming_reply() {
        feed = feed.child(
            glass_card()
                .p(px(12.0))
                .border_color(AthenaTheme::accent_cyan().opacity(0.5))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(AthenaTheme::accent_cyan())
                        .child(format!("{streaming_model} (streaming...)")),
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
    }

    let queue_strip = if !ws.pending_queue.is_empty() || !ws.pending_review_comments.is_empty() {
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.0));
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
                    format!("Send {} Review(s) ↵", ws.pending_review_comments.len()),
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
    let stop_btn = if is_running {
        Some(
            glass_pill_btn(
                "stop-turn-btn",
                "■ Stop",
                true,
                Some(AthenaTheme::status_rose()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.cancel_active_turn(cx);
            })),
        )
    } else {
        None
    };

    let mut action_btns = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            glass_pill_btn(
                "followup-mode-btn",
                format!("Follow-up: {}", thread.follow_up_mode.label()),
                true,
                Some(if is_steer {
                    AthenaTheme::accent_cyan()
                } else {
                    AthenaTheme::status_amber()
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_follow_up_mode(cx);
            })),
        )
        .child(
            glass_pill_btn("quick-build-btn", "⚙ Run Build", false, None).on_click(cx.listener(
                |this, _, _, cx| {
                    this.run_build_command("cargo check --workspace", cx);
                },
            )),
        )
        .child(
            glass_pill_btn("quick-sub-btn", "◉ Delegate Subagent", false, None).on_click(
                cx.listener(|this, _, _, cx| {
                    this.delegate_subagent("Code Reviewer", cx);
                }),
            ),
        );

    if let Some(cfg) = &ws.project_config {
        for (i, script) in cfg.scripts.iter().take(2).enumerate() {
            let s_clone = script.clone();
            action_btns = action_btns.child(
                glass_pill_btn(
                    ("proj-script", i),
                    format!("▶ {}", script.name),
                    false,
                    Some(AthenaTheme::accent_indigo()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_project_script(&s_clone, cx);
                })),
            );
        }
    }

    let composer = glass_card()
        .p(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .children(queue_strip)
        .child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .bg(AthenaTheme::shell_bg())
                .border_1()
                .border_color(AthenaTheme::border_hairline())
                .child(
                    Input::new(&ws.composer_input)
                        .appearance(false)
                        .bordered(false),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(action_btns)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .children(stop_btn)
                        .child(
                            glass_pill_btn(
                                "send-msg-btn",
                                if is_running && !is_steer {
                                    "Queue ↵"
                                } else if is_running {
                                    "Steer ↵"
                                } else {
                                    "Send ↵"
                                },
                                true,
                                Some(AthenaTheme::accent_cyan()),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_composer(window, cx);
                            })),
                        ),
                ),
        );

    div()
        .flex_1()
        .h_full()
        .p(px(12.0))
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(header)
        .children(model_picker)
        .child(feed)
        .child(composer)
        .into_any_element()
}
