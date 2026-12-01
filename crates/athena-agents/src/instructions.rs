use athena_core::{ModelRef, PermissionMode, ProviderCapabilities};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Strict upper bound (exclusive) in UTF-8 bytes for each modular instruction section
/// so Codex `additionalContext` entries never hit its 4 KB truncation ceiling.
pub const MAX_INSTRUCTION_SECTION_BYTES: usize = 3_800;

/// Context describing the active harness, model, thread, permissions, and available Athena tools
/// used to synthesize T3-Code-style orchestration & delegation instructions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchestrationInstructionContext {
    pub harness: String,
    pub model_id: String,
    pub model_name: String,
    pub thread_id: Option<String>,
    pub worktree_branch: Option<String>,
    pub permission_mode: PermissionMode,
    pub has_athena_mcp: bool,
    pub has_browser_tools: bool,
    pub has_device_tools: bool,
    pub is_delegated_child: bool,
    pub native_subagents: bool,
    pub mcp_cli_fallback: Option<String>,
}

impl Default for OrchestrationInstructionContext {
    fn default() -> Self {
        Self {
            harness: String::new(),
            model_id: String::new(),
            model_name: String::new(),
            thread_id: None,
            worktree_branch: None,
            permission_mode: PermissionMode::FullAccess,
            has_athena_mcp: false,
            has_browser_tools: false,
            has_device_tools: false,
            is_delegated_child: false,
            native_subagents: false,
            mcp_cli_fallback: None,
        }
    }
}

impl OrchestrationInstructionContext {
    /// Builds a context pre-populated from a `ModelRef` and `PermissionMode`.
    pub fn for_model(model: &ModelRef, permission_mode: PermissionMode) -> Self {
        let caps = ProviderCapabilities::for_provider(model.provider);
        Self {
            harness: model.provider.short_tag().to_string(),
            model_id: model.model_id.clone(),
            model_name: model.display_name.clone(),
            thread_id: None,
            worktree_branch: None,
            permission_mode,
            has_athena_mcp: false,
            has_browser_tools: false,
            has_device_tools: false,
            is_delegated_child: false,
            native_subagents: caps.supports_subagents,
            mcp_cli_fallback: None,
        }
    }
}

/// Builds concise, modular orchestration instruction sections, each guaranteed to be
/// strictly shorter than `MAX_INSTRUCTION_SECTION_BYTES` (3,800 UTF-8 bytes).
pub fn build_orchestration_sections(ctx: &OrchestrationInstructionContext) -> Vec<String> {
    let has_cli_fallback = ctx
        .mcp_cli_fallback
        .as_deref()
        .is_some_and(|cmd| !cmd.trim().is_empty());

    if !ctx.has_athena_mcp
        && !ctx.has_browser_tools
        && !ctx.has_device_tools
        && !ctx.is_delegated_child
        && !has_cli_fallback
    {
        return Vec::new();
    }

    let mut sections = Vec::new();

    // Section 1: Session identity & delegated-child policy.
    let mut session = String::from("## Athena Runtime Context\n");
    if !ctx.harness.trim().is_empty() || !ctx.model_id.trim().is_empty() {
        let model_label = if ctx.model_name.trim().is_empty() {
            ctx.model_id.as_str()
        } else {
            ctx.model_name.as_str()
        };
        session.push_str(&format!(
            "- Harness: `{}` | Model: `{}` (`{}`) | Permission mode: `{}`\n",
            ctx.harness.trim(),
            model_label.trim(),
            ctx.model_id.trim(),
            ctx.permission_mode.label(),
        ));
    } else {
        session.push_str(&format!(
            "- Permission mode: `{}`\n",
            ctx.permission_mode.label()
        ));
    }
    if let Some(ref tid) = ctx.thread_id
        && !tid.trim().is_empty()
    {
        session.push_str(&format!("- Active thread_id: `{}`\n", tid.trim()));
    }
    if let Some(ref branch) = ctx.worktree_branch
        && !branch.trim().is_empty()
    {
        session.push_str(&format!("- Worktree branch: `{}`\n", branch.trim()));
    }
    if ctx.is_delegated_child {
        session.push_str(
            "\nYou are a delegated subagent. Complete the assigned work directly and do not spawn further subagents unless explicitly requested.\n",
        );
    }
    sections.push(clamp_utf8_bytes(&session, MAX_INSTRUCTION_SECTION_BYTES - 1));

    // Section 2: Athena MCP orchestration, delegation, worktrees, history, and swarm board.
    if ctx.has_athena_mcp {
        let mut orch = String::from("## Athena Orchestration & Delegation\n");
        if ctx.is_delegated_child {
            orch.push_str(
                "- Do not call `athena_delegate_task` or spawn child agents unless the assignment explicitly requests nested delegation.\n\
                 - Use `athena_thread_read` if prior handoff context was omitted and you need earlier thread history.\n\
                 - Use `athena_teamwork_post` to report progress, blockers, or final deliverables to the Swarm Teamwork Board when coordinating with peers.\n",
            );
        } else {
            if ctx.native_subagents {
                orch.push_str(
                    "- Native subagents vs `athena_delegate_task`: use native subagents for quick same-provider, same-workspace helper tasks; use `athena_delegate_task` whenever you need a cross-provider model, an isolated git worktree (`isolation: \"worktree\"`), background work, or when the user explicitly requests delegation.\n",
                );
            } else {
                orch.push_str(
                    "- Use `athena_delegate_task` to delegate work to subagents (supports cross-provider models, isolated git worktrees via `isolation: \"worktree\"`, and background execution).\n",
                );
            }
            orch.push_str(
                "- Always call `athena_orchestrator_capabilities` before your first `athena_delegate_task` call to discover available providers, models, and isolation support.\n\
                 - Monitor delegated tasks with `athena_task_status` and stop unneeded runs with `athena_task_cancel`.\n\
                 - Call `athena_thread_read` whenever a cross-provider handoff omits earlier messages.\n\
                 - Call `athena_worktree_create` to spin up an isolated git worktree for parallel or risky edits.\n\
                 - Call `athena_teamwork_post` to post status updates, handoffs, or review notes to the Swarm Teamwork Board.\n",
            );
        }
        sections.push(clamp_utf8_bytes(&orch, MAX_INSTRUCTION_SECTION_BYTES - 1));
    }

    // Section 3: In-app browser preview tools.
    if ctx.has_browser_tools {
        let browser = "## Athena Browser Preview Tools\n\
- Available tools: `athena_preview_status`, `athena_preview_navigate`, `athena_preview_click`, `athena_preview_type`, `athena_preview_eval`.\n\
- Only use browser preview tools when the user asks to inspect, drive, or verify web UI.\n\
- Check `athena_preview_status` first and strictly respect user Take Control: if the user has taken manual control of the preview browser, do not navigate, click, or type until control is returned.\n";
        sections.push(clamp_utf8_bytes(browser, MAX_INSTRUCTION_SECTION_BYTES - 1));
    }

    // Section 4: Simulator / device preview tools.
    if ctx.has_device_tools {
        let devices = "## Athena Device & Simulator Tools\n\
- Available tools: `athena_device_list`, `athena_device_boot`, `athena_device_open_url`, `athena_device_screenshot`, `athena_device_appearance`.\n\
- Only invoke device tools when mobile/simulator testing or visual checks are requested.\n\
- Call `athena_device_list` before `athena_device_boot`, open target URLs with `athena_device_open_url`, toggle light/dark mode via `athena_device_appearance`, and verify UI with `athena_device_screenshot`.\n";
        sections.push(clamp_utf8_bytes(devices, MAX_INSTRUCTION_SECTION_BYTES - 1));
    }

    // Section 5: Shell CLI fallback when an ACP harness ignores injected MCP servers.
    if let Some(ref cli_cmd) = ctx.mcp_cli_fallback
        && !cli_cmd.trim().is_empty()
    {
        let cmd = cli_cmd.trim();
        let fallback = format!(
            "## Athena MCP CLI Fallback\n\
- If native MCP tools are unavailable or ignored by this harness, invoke any Athena MCP tool from the shell with:\n\
  `{cmd} <tool> '<json>'`\n\
- Example: `{cmd} athena_orchestrator_capabilities '{{}}'`\n"
        );
        sections.push(clamp_utf8_bytes(
            &fallback,
            MAX_INSTRUCTION_SECTION_BYTES - 1,
        ));
    }

    sections
}

/// Joins all modular orchestration sections into a single system prompt string for
/// Claude `--append-system-prompt`, Direct API `system` / `systemInstruction`, or Codex context.
pub fn build_system_prompt(ctx: &OrchestrationInstructionContext) -> Option<String> {
    let sections = build_orchestration_sections(ctx);
    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

/// Wraps a user prompt with `<athena_instructions>` for ACP agents that lack a dedicated
/// system-prompt parameter. Never wraps slash commands (prompts starting with `/` after
/// leading whitespace) so CLI slash commands remain intact.
pub fn wrap_acp_prompt_with_instructions(
    prompt: &str,
    ctx: &OrchestrationInstructionContext,
) -> String {
    if prompt.trim_start().starts_with('/') {
        return prompt.to_string();
    }
    let Some(instructions) = build_system_prompt(ctx) else {
        return prompt.to_string();
    };
    format!(
        "<athena_instructions>\n{instructions}\n</athena_instructions>\n\n<user_request>\n{prompt}\n</user_request>"
    )
}

/// Builds a Codex `additionalContext` key-value map from modular sections, ensuring every
/// value is strictly `< MAX_INSTRUCTION_SECTION_BYTES` (3,800 UTF-8 bytes, safely under 4 KB).
pub fn build_codex_additional_context(sections: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut idx = 1usize;
    for section in sections {
        let trimmed = section.trim();
        if trimmed.is_empty() {
            continue;
        }
        for chunk in split_to_budgeted_sections(trimmed) {
            map.insert(format!("athena_instructions_{idx}"), chunk);
            idx += 1;
        }
    }
    map
}

/// Splits an arbitrary instruction string into UTF-8 chunks strictly shorter than
/// `MAX_INSTRUCTION_SECTION_BYTES`.
pub fn split_to_budgeted_sections(text: &str) -> Vec<String> {
    let limit = MAX_INSTRUCTION_SECTION_BYTES - 1;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.len() <= limit {
        return vec![trimmed.to_string()];
    }

    let mut out = Vec::new();
    let mut current = String::new();
    for para in trimmed.split("\n\n") {
        let piece = para.trim();
        if piece.is_empty() {
            continue;
        }
        let extra = if current.is_empty() {
            piece.len()
        } else {
            current.len() + 2 + piece.len()
        };
        if extra <= limit {
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(piece);
        } else {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            if piece.len() <= limit {
                current.push_str(piece);
            } else {
                let mut rest = piece;
                while rest.len() > limit {
                    let cut = floor_char_boundary(rest, limit);
                    let split_at = rest[..cut]
                        .rfind('\n')
                        .or_else(|| rest[..cut].rfind(' '))
                        .filter(|&p| p > 0)
                        .unwrap_or(cut);
                    out.push(rest[..split_at].trim_end().to_string());
                    rest = rest[split_at..].trim_start();
                }
                if !rest.is_empty() {
                    current.push_str(rest);
                }
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let suffix = "...";
    let body_max = max_bytes.saturating_sub(suffix.len());
    let cut = floor_char_boundary(s, body_max);
    format!("{}{}", &s[..cut], suffix)
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_parent_context() -> OrchestrationInstructionContext {
        OrchestrationInstructionContext {
            harness: "claude".into(),
            model_id: "claude-sonnet-4-5".into(),
            model_name: "Claude Sonnet 4.5".into(),
            thread_id: Some("thread-42".into()),
            worktree_branch: Some("feat/hardening".into()),
            permission_mode: PermissionMode::AutoAcceptEdits,
            has_athena_mcp: true,
            has_browser_tools: true,
            has_device_tools: true,
            is_delegated_child: false,
            native_subagents: true,
            mcp_cli_fallback: Some("athena mcp-call".into()),
        }
    }

    #[test]
    fn sections_stay_strictly_below_codex_byte_cap_and_cover_all_tools() {
        let ctx = full_parent_context();
        let sections = build_orchestration_sections(&ctx);
        assert_eq!(sections.len(), 5);
        for sec in &sections {
            assert!(
                sec.len() < MAX_INSTRUCTION_SECTION_BYTES,
                "section exceeded 3800 bytes: {} bytes",
                sec.len()
            );
        }

        let prompt = build_system_prompt(&ctx).expect("expected system prompt");
        for expected in [
            "athena_delegate_task",
            "athena_orchestrator_capabilities",
            "isolation: \"worktree\"",
            "athena_task_status",
            "athena_task_cancel",
            "athena_thread_read",
            "athena_worktree_create",
            "athena_teamwork_post",
            "athena_preview_status",
            "athena_preview_navigate",
            "athena_preview_click",
            "athena_preview_type",
            "athena_preview_eval",
            "Take Control",
            "athena_device_list",
            "athena_device_boot",
            "athena_device_open_url",
            "athena_device_screenshot",
            "athena_device_appearance",
            "athena mcp-call <tool> '<json>'",
        ] {
            assert!(
                prompt.contains(expected),
                "missing expected instruction snippet: {expected}"
            );
        }
    }

    #[test]
    fn delegated_child_explicitly_forbids_nested_spawning() {
        let mut ctx = full_parent_context();
        ctx.is_delegated_child = true;
        ctx.has_browser_tools = false;
        ctx.has_device_tools = false;
        ctx.mcp_cli_fallback = None;

        let prompt = build_system_prompt(&ctx).expect("child prompt");
        assert!(prompt.contains(
            "You are a delegated subagent. Complete the assigned work directly and do not spawn further subagents unless explicitly requested."
        ));
    }

    #[test]
    fn acp_wrapper_preserves_slash_commands_and_wraps_normal_prompts() {
        let ctx = full_parent_context();

        let wrapped = wrap_acp_prompt_with_instructions("Refactor the parser", &ctx);
        assert!(wrapped.starts_with("<athena_instructions>\n"));
        assert!(wrapped.contains("</athena_instructions>\n\n<user_request>\nRefactor the parser\n</user_request>"));

        assert_eq!(wrap_acp_prompt_with_instructions("/compact", &ctx), "/compact");
        assert_eq!(
            wrap_acp_prompt_with_instructions("   /plan tighten auth", &ctx),
            "   /plan tighten auth"
        );
    }

    #[test]
    fn empty_context_emits_no_instructions() {
        let ctx = OrchestrationInstructionContext::default();
        assert!(build_orchestration_sections(&ctx).is_empty());
        assert!(build_system_prompt(&ctx).is_none());
        assert_eq!(
            wrap_acp_prompt_with_instructions("Hello world", &ctx),
            "Hello world"
        );
    }

    #[test]
    fn codex_additional_context_splits_large_sections_under_byte_limit() {
        let huge = format!("{}\n\n{}", "α".repeat(2500), "β".repeat(2500));
        let map = build_codex_additional_context(&[huge]);
        assert!(map.len() >= 2);
        for val in map.values() {
            assert!(val.len() < MAX_INSTRUCTION_SECTION_BYTES);
        }
    }
}
