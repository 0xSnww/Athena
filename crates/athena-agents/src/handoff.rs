use athena_core::{
    ChatItem, ChatItemKind, HandoffPacket, HandoffStrategy, ModelRef, ProviderKind, Thread,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Default token budget for portable & delta cross-provider context handoffs.
pub const DEFAULT_HANDOFF_TOKEN_BUDGET: usize = 16_000;
const MIN_HANDOFF_TOKEN_BUDGET: usize = 1_024;
const MAX_HANDOFF_TOKEN_BUDGET: usize = 64_000;

/// Token-budgeted context prefix prepared for a target provider before dispatching a new user turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedHandoff {
    pub strategy: HandoffStrategy,
    pub prompt_prefix: String,
    pub covered_through_seq: i64,
    pub included_items: usize,
    pub omitted_items: usize,
    pub estimated_tokens: usize,
}

/// Builds T3-Code-style inline ModelSwitch items and manages per-provider conversation isolation.
pub struct ModelSwitcher;

impl ModelSwitcher {
    pub fn switch_thread_model(
        thread: &mut Thread,
        next_model: ModelRef,
        note: Option<String>,
    ) -> ChatItemKind {
        let from_model = thread.active_model.display_name.clone();
        let from_provider = thread.active_model.provider;
        let carried = thread.context.percentage();

        if from_provider != next_model.provider {
            // Persist current provider's conversation ID before switching away.
            if let Some(existing) = thread.conversation_id.clone() {
                thread
                    .provider_conversations
                    .entry(from_provider.short_tag().to_string())
                    .or_insert(existing);
            }
            // Resolve target provider's own conversation ID BEFORE mutating `active_model`
            // so we NEVER leak the previous provider's session ID across providers.
            let target_conversation_id = thread.conversation_id_for(next_model.provider);
            thread.conversation_id = target_conversation_id;
        }

        thread.context.context_limit = next_model.context_limit;
        thread.active_model = next_model.clone();
        thread.updated_at = Utc::now();

        ChatItemKind::ModelSwitch {
            from_model,
            from_provider,
            to_model: next_model.display_name,
            to_provider: next_model.provider,
            context_carried_pct: carried,
            note,
        }
    }
}

pub struct ContextHandoffBuilder;

impl ContextHandoffBuilder {
    pub fn build(thread: &Thread, items: &[ChatItem], target_model: ModelRef) -> HandoffPacket {
        let mut touched = Vec::new();
        let mut decisions = Vec::new();

        for item in items.iter().rev().take(8).rev() {
            match &item.kind {
                ChatItemKind::UserMessage { text } => {
                    decisions.push(format!("User goal: {}", truncate_chars(text, 84)));
                }
                ChatItemKind::AssistantMessage { text, .. } => {
                    decisions.push(format!("Outcome: {}", truncate_chars(text, 84)));
                }
                ChatItemKind::DesignAnnotation {
                    selector,
                    attribute_name,
                    note,
                    ..
                } => {
                    touched.push(format!("{selector} [{attribute_name}]"));
                    decisions.push(format!("Design note: {}", truncate_chars(note, 72)));
                }
                ChatItemKind::TerminalProgress { progress } => {
                    decisions.push(format!(
                        "Build `{}` -> {:?}",
                        progress.command, progress.state
                    ));
                }
                ChatItemKind::ToolCall {
                    tool_name, summary, ..
                } => {
                    decisions.push(format!("Tool `{tool_name}`: {}", truncate_chars(summary, 60)));
                }
                ChatItemKind::ReviewComment {
                    file_path,
                    start_line,
                    end_line,
                    comment,
                } => {
                    touched.push(format!("{file_path}:{start_line}-{end_line}"));
                    decisions.push(format!("Review: {}", truncate_chars(comment, 72)));
                }
                _ => {}
            }
        }

        if decisions.is_empty() {
            decisions.push("Fresh handoff initialized from active thread state.".into());
        }

        HandoffPacket {
            source_thread_id: thread.id.clone(),
            source_thread_title: thread.title.clone(),
            target_model,
            goal: thread.title.clone(),
            key_decisions: decisions,
            touched_files: touched,
            open_next_steps: vec![
                "Review carried decisions and continue execution in target model".into(),
            ],
            worktree_branch: thread.worktree_branch.clone(),
            created_at: Utc::now(),
        }
    }

    /// Prepares a token-budgeted portable or delta context prefix for `target_provider`.
    ///
    /// - If `thread.last_seen_seq_for(target_provider) > 0` and there are newer items
    ///   (`item.seq > last_seen`), emits a `DeltaSinceLastSeen` handoff covering only missed items.
    /// - Otherwise, if `items` is non-empty and `target_provider` has no prior session
    ///   (`conversation_id_for(target_provider).is_none()`), emits a `FullThreadBudgeted` handoff
    ///   that always retains the original user request and prioritizes the most recent items within
    ///   the clamped token budget (`1024..=64000`, defaulting to `16000` when `0` is passed).
    /// - Returns a prefix only; the caller's new user prompt is never truncated.
    pub fn prepare_for_provider(
        thread: &Thread,
        items: &[ChatItem],
        target_provider: ProviderKind,
        token_budget: usize,
    ) -> Option<PreparedHandoff> {
        if items.is_empty() {
            return None;
        }

        let effective_budget = if token_budget == 0 {
            DEFAULT_HANDOFF_TOKEN_BUDGET
        } else {
            token_budget.clamp(MIN_HANDOFF_TOKEN_BUDGET, MAX_HANDOFF_TOKEN_BUDGET)
        };

        let mut sorted: Vec<&ChatItem> = items.iter().collect();
        sorted.sort_by_key(|item| item.seq);

        let last_seen = thread.last_seen_seq_for(target_provider);
        let (strategy, candidate_items): (HandoffStrategy, Vec<&ChatItem>) = if last_seen > 0 {
            let delta: Vec<&ChatItem> = sorted
                .iter()
                .copied()
                .filter(|item| item.seq > last_seen)
                .collect();
            if delta.is_empty() {
                return None;
            }
            (HandoffStrategy::DeltaSinceLastSeen, delta)
        } else if thread.conversation_id_for(target_provider).is_none() {
            (HandoffStrategy::FullThreadBudgeted, sorted)
        } else {
            return None;
        };

        let covered_through_seq = candidate_items
            .iter()
            .map(|item| item.seq)
            .max()
            .unwrap_or(last_seen);

        let rendered: Vec<(usize, &ChatItem, String)> = candidate_items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| format_chat_item(item).map(|text| (idx, *item, text)))
            .collect();

        if rendered.is_empty() {
            return None;
        }

        let header = build_handoff_header(thread, target_provider, strategy, last_seen);
        let omission_reserve = estimate_tokens(
            "\n[Note: 999 older thread item(s) omitted due to token budget. Call the `athena_thread_read` MCP tool with thread_id \"00000000-0000-0000-0000-000000000000\" to inspect full earlier history.]\n",
        );
        let footer = "\n--- End of Athena Thread Handoff ---";
        let base_tokens = estimate_tokens(&header) + estimate_tokens(footer);
        let mut remaining_tokens = effective_budget.saturating_sub(base_tokens + omission_reserve);

        let mut selected_indices: BTreeSet<usize> = BTreeSet::new();

        // Always retain the original user request for full-thread handoffs.
        let origin_pos = if strategy == HandoffStrategy::FullThreadBudgeted {
            rendered
                .iter()
                .position(|(_, item, _)| matches!(item.kind, ChatItemKind::UserMessage { .. }))
        } else {
            None
        };

        if let Some(pos) = origin_pos {
            let cost = estimate_tokens(&rendered[pos].2);
            selected_indices.insert(pos);
            remaining_tokens = remaining_tokens.saturating_sub(cost);
        }

        // Prioritize the most recent items (newest -> oldest) within the remaining token budget.
        for pos in (0..rendered.len()).rev() {
            if selected_indices.contains(&pos) {
                continue;
            }
            let cost = estimate_tokens(&rendered[pos].2);
            if cost <= remaining_tokens {
                selected_indices.insert(pos);
                remaining_tokens -= cost;
            } else {
                // Stop on first overflow so the retained tail remains contiguous and coherent.
                break;
            }
        }

        // Guarantee at least the newest item is represented (trimmed) if nothing else fit.
        let mut trimmed_override: Option<(usize, String)> = None;
        let newest_pos = rendered.len() - 1;
        if !selected_indices.contains(&newest_pos) && remaining_tokens >= 64 {
            let max_bytes = remaining_tokens.saturating_mul(4);
            let clipped = truncate_chars(&rendered[newest_pos].2, max_bytes.saturating_sub(16));
            selected_indices.insert(newest_pos);
            trimmed_override = Some((newest_pos, clipped));
        }

        let included_items = selected_indices.len();
        let omitted_items = rendered.len().saturating_sub(included_items);

        let mut out = String::new();
        out.push_str(&header);

        let mut inserted_omission_note = false;
        let mut prev_pos: Option<usize> = None;

        for &pos in &selected_indices {
            if omitted_items > 0
                && !inserted_omission_note
                && let Some(prev) = prev_pos
                && pos > prev + 1
            {
                out.push_str(&format_omission_note(&thread.id, omitted_items));
                inserted_omission_note = true;
            }
            if omitted_items > 0 && !inserted_omission_note && prev_pos.is_none() && pos > 0 {
                out.push_str(&format_omission_note(&thread.id, omitted_items));
                inserted_omission_note = true;
            }

            let entry_text = match &trimmed_override {
                Some((ov_pos, ov_text)) if *ov_pos == pos => ov_text.as_str(),
                _ => rendered[pos].2.as_str(),
            };
            out.push_str(entry_text);
            out.push('\n');
            prev_pos = Some(pos);
        }

        if omitted_items > 0 && !inserted_omission_note {
            out.push_str(&format_omission_note(&thread.id, omitted_items));
        }

        out.push_str(footer);
        let estimated_tokens = estimate_tokens(&out);

        Some(PreparedHandoff {
            strategy,
            prompt_prefix: out,
            covered_through_seq,
            included_items,
            omitted_items,
            estimated_tokens,
        })
    }
}

fn build_handoff_header(
    thread: &Thread,
    target_provider: ProviderKind,
    strategy: HandoffStrategy,
    last_seen: i64,
) -> String {
    let strategy_desc = match strategy {
        HandoffStrategy::FullThreadBudgeted => "Full Thread Portable Handoff".to_string(),
        HandoffStrategy::DeltaSinceLastSeen => {
            format!("Delta Handoff (missed items after seq {last_seen})")
        }
    };
    let branch_line = thread
        .worktree_branch
        .as_deref()
        .map(|b| format!("Branch: {b}\n"))
        .unwrap_or_default();

    format!(
        "--- Athena Thread Handoff ({strategy_desc}) ---\nThread: {} (id: {})\nTarget Provider: {}\n{}\n",
        thread.title,
        thread.id,
        target_provider.display_name(),
        branch_line
    )
}

fn format_omission_note(thread_id: &str, omitted: usize) -> String {
    format!(
        "\n[Note: {omitted} older thread item(s) omitted to stay within context budget. Call the `athena_thread_read` MCP tool with thread_id \"{thread_id}\" to inspect full earlier history.]\n\n"
    )
}

fn format_chat_item(item: &ChatItem) -> Option<String> {
    let seq = item.seq;
    let body = match &item.kind {
        ChatItemKind::UserMessage { text } => format!("[#{seq} User]\n{text}"),
        ChatItemKind::AssistantMessage {
            text,
            model_display,
            ..
        } => format!("[#{seq} Assistant ({model_display})]\n{text}"),
        ChatItemKind::ToolCall {
            tool_name,
            summary,
            status,
        } => format!("[#{seq} Tool `{tool_name}` ({status})]: {summary}"),
        ChatItemKind::TerminalProgress { progress } => format!(
            "[#{seq} Build `{}` -> {:?}] step: {}, warnings: {}, errors: {}",
            progress.command,
            progress.state,
            progress.current_step,
            progress.warnings,
            progress.errors
        ),
        ChatItemKind::ReviewComment {
            file_path,
            start_line,
            end_line,
            comment,
        } => format!("[#{seq} Review {file_path}:{start_line}-{end_line}]: {comment}"),
        ChatItemKind::DesignAnnotation {
            url,
            selector,
            attribute_name,
            attribute_value,
            note,
        } => format!(
            "[#{seq} Design {url} `{selector}` {attribute_name}={attribute_value}]: {note}"
        ),
        ChatItemKind::SubagentEvent {
            role,
            status,
            summary,
            ..
        } => format!("[#{seq} Subagent `{role}` ({status})]: {summary}"),
        ChatItemKind::ApprovalRequest {
            tool_name,
            summary,
            decision,
            ..
        } => format!(
            "[#{seq} Approval `{tool_name}` -> {}]: {summary}",
            decision.label()
        ),
        ChatItemKind::Checkpoint {
            checkpoint_ref,
            files_changed,
            rolled_back,
            ..
        } => format!(
            "[#{seq} Checkpoint `{checkpoint_ref}` rolled_back={rolled_back}]: {}",
            files_changed.join(", ")
        ),
        ChatItemKind::ContextHandoff { packet } => {
            format!("[#{seq} Prior Handoff]: goal={}", packet.goal)
        }
        ChatItemKind::ModelSwitch { .. } => return None,
    };
    Some(body)
}

/// Conservative token estimate (`bytes / 4` rounded up).
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_thread(provider: ProviderKind) -> Thread {
        let model = ModelRef::default_catalog()
            .into_iter()
            .find(|m| m.provider == provider)
            .unwrap();
        Thread::new("proj-1", "Implement ACP and handoff", model, "local")
    }

    #[test]
    fn model_switch_isolates_provider_conversation_ids() {
        let catalog = ModelRef::default_catalog();
        let claude = catalog
            .iter()
            .find(|m| m.provider == ProviderKind::ClaudeCode)
            .unwrap()
            .clone();
        let agy = catalog
            .iter()
            .find(|m| m.provider == ProviderKind::Agy)
            .unwrap()
            .clone();

        let mut thread = Thread::new("p1", "Cross-provider thread", claude.clone(), "local");
        thread.set_conversation_id_for(ProviderKind::ClaudeCode, "claude-sess-1");
        assert_eq!(thread.conversation_id.as_deref(), Some("claude-sess-1"));

        // Switch Claude -> Agy: MUST NOT leak claude-sess-1 to Agy.
        let switch_ev = ModelSwitcher::switch_thread_model(&mut thread, agy.clone(), None);
        assert!(matches!(switch_ev, ChatItemKind::ModelSwitch { .. }));
        assert_eq!(thread.active_model.provider, ProviderKind::Agy);
        assert_eq!(thread.conversation_id, None);
        assert_eq!(
            thread.conversation_id_for(ProviderKind::ClaudeCode).as_deref(),
            Some("claude-sess-1")
        );

        // Assign Agy session ID and switch back to Claude: restores claude-sess-1.
        thread.set_conversation_id_for(ProviderKind::Agy, "agy-sess-7");
        ModelSwitcher::switch_thread_model(&mut thread, claude, None);
        assert_eq!(thread.conversation_id.as_deref(), Some("claude-sess-1"));
        assert_eq!(
            thread.conversation_id_for(ProviderKind::Agy).as_deref(),
            Some("agy-sess-7")
        );
    }

    #[test]
    fn full_thread_budgeted_retains_origin_and_recent_with_mcp_omission_note() {
        let thread = sample_thread(ProviderKind::ClaudeCode);
        let mut items = Vec::new();
        items.push(ChatItem::new(
            &thread.id,
            1,
            ChatItemKind::UserMessage {
                text: "ORIGIN_GOAL: Build bidirectional ACP client".into(),
            },
        ));
        for seq in 2..=30 {
            let filler = "x".repeat(400);
            items.push(ChatItem::new(
                &thread.id,
                seq,
                ChatItemKind::AssistantMessage {
                    text: format!("Step {seq}: {filler}"),
                    model_display: "Claude Sonnet 4.5".into(),
                    tokens: 100,
                },
            ));
        }
        items.push(ChatItem::new(
            &thread.id,
            31,
            ChatItemKind::ReviewComment {
                file_path: "crates/athena-agents/src/acp.rs".into(),
                start_line: 10,
                end_line: 25,
                comment: "LATEST_REVIEW: Ensure cancel sends session/cancel".into(),
            },
        ));

        let handoff = ContextHandoffBuilder::prepare_for_provider(
            &thread,
            &items,
            ProviderKind::Agy,
            1024, // clamped minimum budget
        )
        .expect("expected full-thread budgeted handoff");

        assert_eq!(handoff.strategy, HandoffStrategy::FullThreadBudgeted);
        assert_eq!(handoff.covered_through_seq, 31);
        assert!(handoff.omitted_items > 0);
        assert!(handoff.prompt_prefix.contains("ORIGIN_GOAL: Build bidirectional ACP client"));
        assert!(handoff.prompt_prefix.contains("LATEST_REVIEW: Ensure cancel sends session/cancel"));
        assert!(handoff.prompt_prefix.contains("athena_thread_read"));
    }

    #[test]
    fn delta_handoff_includes_only_items_after_last_seen_seq() {
        let mut thread = sample_thread(ProviderKind::Agy);
        thread.set_conversation_id_for(ProviderKind::ClaudeCode, "claude-old");
        thread.mark_provider_seen_seq(ProviderKind::ClaudeCode, 2);

        let items = vec![
            ChatItem::new(
                &thread.id,
                1,
                ChatItemKind::UserMessage {
                    text: "SEEN_EARLIER_USER".into(),
                },
            ),
            ChatItem::new(
                &thread.id,
                2,
                ChatItemKind::AssistantMessage {
                    text: "SEEN_EARLIER_ASSISTANT".into(),
                    model_display: "Claude Sonnet 4.5".into(),
                    tokens: 40,
                },
            ),
            ChatItem::new(
                &thread.id,
                3,
                ChatItemKind::UserMessage {
                    text: "NEW_AFTER_SWITCH".into(),
                },
            ),
            ChatItem::new(
                &thread.id,
                4,
                ChatItemKind::ToolCall {
                    tool_name: "cargo_test".into(),
                    summary: "All 12 tests passed".into(),
                    status: "completed".into(),
                },
            ),
        ];

        let handoff = ContextHandoffBuilder::prepare_for_provider(
            &thread,
            &items,
            ProviderKind::ClaudeCode,
            DEFAULT_HANDOFF_TOKEN_BUDGET,
        )
        .expect("expected delta handoff");

        assert_eq!(handoff.strategy, HandoffStrategy::DeltaSinceLastSeen);
        assert_eq!(handoff.covered_through_seq, 4);
        assert_eq!(handoff.included_items, 2);
        assert_eq!(handoff.omitted_items, 0);
        assert!(!handoff.prompt_prefix.contains("SEEN_EARLIER_USER"));
        assert!(!handoff.prompt_prefix.contains("SEEN_EARLIER_ASSISTANT"));
        assert!(handoff.prompt_prefix.contains("NEW_AFTER_SWITCH"));
        assert!(handoff.prompt_prefix.contains("cargo_test"));

        // Once Claude sees seq 4, no handoff is needed.
        thread.mark_provider_seen_seq(ProviderKind::ClaudeCode, 4);
        assert!(
            ContextHandoffBuilder::prepare_for_provider(
                &thread,
                &items,
                ProviderKind::ClaudeCode,
                DEFAULT_HANDOFF_TOKEN_BUDGET
            )
            .is_none()
        );
    }
}
