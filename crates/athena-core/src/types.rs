use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Resolves the current OS username without hardcoding a developer name.
pub fn default_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "user".into())
}

/// Native permission modes inspired by T3 Code (never faked if provider lacks enforcement).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum PermissionMode {
    Supervised,
    AutoAcceptEdits,
    Auto,
    #[default]
    FullAccess,
}

impl PermissionMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Supervised => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Supervised => "Supervised",
            Self::AutoAcceptEdits => "Auto-Edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full Access",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Supervised => Self::AutoAcceptEdits,
            Self::AutoAcceptEdits => Self::Auto,
            Self::Auto => Self::FullAccess,
            Self::FullAccess => Self::Supervised,
        }
    }

    /// Clamps a child/subagent mode so it can never exceed its parent ceiling.
    pub fn clamp_to_ceiling(self, ceiling: Self) -> Self {
        if self > ceiling { ceiling } else { self }
    }

    pub fn from_label(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "supervised" => Self::Supervised,
            "auto-accept edits" | "autoacceptedits" | "auto-edits" => Self::AutoAcceptEdits,
            "auto" => Self::Auto,
            _ => Self::FullAccess,
        }
    }
}

/// Underlying transport protocol for a provider adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderProtocol {
    AcpJsonRpc,
    ClaudeStreamJson,
    CodexAppServer,
    DirectHttpSse,
}

/// Honest capability matrix advertised by each provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub protocol: ProviderProtocol,
    pub supports_steer: bool,
    pub supports_fork: bool,
    pub supports_rollback: bool,
    pub supports_compact: bool,
    pub supports_subagents: bool,
    pub supports_native_approvals: bool,
    pub permission_modes: Vec<PermissionMode>,
}

impl ProviderCapabilities {
    pub fn for_provider(provider: ProviderKind) -> Self {
        match provider {
            ProviderKind::Agy => Self {
                protocol: ProviderProtocol::AcpJsonRpc,
                supports_steer: true,
                supports_fork: false,
                supports_rollback: false,
                supports_compact: true,
                supports_subagents: true,
                supports_native_approvals: true,
                permission_modes: vec![
                    PermissionMode::Supervised,
                    PermissionMode::Auto,
                    PermissionMode::FullAccess,
                ],
            },
            ProviderKind::ClaudeCode => Self {
                protocol: ProviderProtocol::ClaudeStreamJson,
                supports_steer: true,
                supports_fork: true,
                supports_rollback: true,
                supports_compact: true,
                supports_subagents: true,
                supports_native_approvals: true,
                permission_modes: vec![
                    PermissionMode::Supervised,
                    PermissionMode::AutoAcceptEdits,
                    PermissionMode::Auto,
                    PermissionMode::FullAccess,
                ],
            },
            ProviderKind::Codex => Self {
                protocol: ProviderProtocol::CodexAppServer,
                supports_steer: true,
                supports_fork: true,
                supports_rollback: true,
                supports_compact: true,
                supports_subagents: true,
                supports_native_approvals: true,
                permission_modes: vec![
                    PermissionMode::Supervised,
                    PermissionMode::Auto,
                    PermissionMode::FullAccess,
                ],
            },
            ProviderKind::AnthropicApi
            | ProviderKind::OpenAiApi
            | ProviderKind::GeminiApi
            | ProviderKind::Ollama => Self {
                protocol: ProviderProtocol::DirectHttpSse,
                supports_steer: false,
                supports_fork: true,
                supports_rollback: true,
                supports_compact: false,
                supports_subagents: false,
                supports_native_approvals: false,
                permission_modes: vec![PermissionMode::FullAccess],
            },
        }
    }

    pub fn supports_permission_mode(&self, mode: PermissionMode) -> bool {
        self.permission_modes.contains(&mode)
    }

    /// Falls back to Supervised (or FullAccess for tool-less direct APIs) when a mode is unoffered.
    pub fn effective_permission_mode(&self, requested: PermissionMode) -> PermissionMode {
        if self.supports_permission_mode(requested) {
            requested
        } else if self.permission_modes.contains(&PermissionMode::Supervised) {
            PermissionMode::Supervised
        } else {
            self.permission_modes
                .first()
                .copied()
                .unwrap_or(PermissionMode::Supervised)
        }
    }
}

/// User decision on a native provider tool/command approval prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalDecision {
    Pending,
    AllowOnce,
    AllowSession,
    Deny,
    DenyWithFeedback(String),
}

impl ApprovalDecision {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::AllowOnce => "Allowed",
            Self::AllowSession => "Allowed (Session)",
            Self::Deny => "Denied",
            Self::DenyWithFeedback(_) => "Declined w/ Feedback",
        }
    }
}

/// Strategy used when transferring thread history across providers or fresh sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HandoffStrategy {
    FullThreadBudgeted,
    DeltaSinceLastSeen,
}

/// Supported agent CLI / API providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    Agy,
    ClaudeCode,
    Codex,
    AnthropicApi,
    OpenAiApi,
    GeminiApi,
    Ollama,
}

impl ProviderKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Agy => "Antigravity (agy)",
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::AnthropicApi => "Anthropic API",
            Self::OpenAiApi => "OpenAI API",
            Self::GeminiApi => "Gemini API",
            Self::Ollama => "Ollama Local",
        }
    }

    pub fn short_tag(&self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::AnthropicApi => "anthropic",
            Self::OpenAiApi => "openai",
            Self::GeminiApi => "gemini",
            Self::Ollama => "ollama",
        }
    }
}

/// Identifies a specific model offered by a provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: ProviderKind,
    pub model_id: String,
    pub display_name: String,
    pub context_limit: u32,
}

impl ModelRef {
    pub fn new(
        provider: ProviderKind,
        model_id: impl Into<String>,
        display_name: impl Into<String>,
        context_limit: u32,
    ) -> Self {
        Self {
            provider,
            model_id: model_id.into(),
            display_name: display_name.into(),
            context_limit,
        }
    }

    /// Default curated catalog matching local CLI capabilities + direct APIs.
    pub fn default_catalog() -> Vec<Self> {
        vec![
            Self::new(
                ProviderKind::Agy,
                "gemini-4-neon",
                "Gemini 4 Neon",
                1_000_000,
            ),
            Self::new(
                ProviderKind::ClaudeCode,
                "claude-sonnet-4-5",
                "Claude Sonnet 4.5",
                200_000,
            ),
            Self::new(
                ProviderKind::ClaudeCode,
                "claude-opus-4-5",
                "Claude Opus 4.5",
                200_000,
            ),
            Self::new(
                ProviderKind::Codex,
                "gpt-5-codex",
                "GPT-5 Codex",
                256_000,
            ),
            Self::new(
                ProviderKind::AnthropicApi,
                "claude-sonnet-4-5-api",
                "Claude Sonnet (API)",
                200_000,
            ),
            Self::new(
                ProviderKind::GeminiApi,
                "gemini-2.5-pro",
                "Gemini 2.5 Pro (API)",
                1_000_000,
            ),
            Self::new(
                ProviderKind::Ollama,
                "qwen2.5-coder:32b",
                "Qwen 2.5 Coder 32B",
                64_000,
            ),
        ]
    }
}

/// Severity color hint for Context Circle rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextSeverity {
    Healthy,
    Warning,
    Critical,
}

/// Per-thread context window consumption breakdown (drives Context Circles).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextMetrics {
    pub system_tokens: u32,
    pub history_tokens: u32,
    pub files_tokens: u32,
    pub tools_tokens: u32,
    pub context_limit: u32,
}

impl Default for ContextMetrics {
    fn default() -> Self {
        Self {
            system_tokens: 4_200,
            history_tokens: 18_500,
            files_tokens: 12_400,
            tools_tokens: 5_100,
            context_limit: 200_000,
        }
    }
}

impl ContextMetrics {
    pub fn total_used(&self) -> u32 {
        self.system_tokens
            .saturating_add(self.history_tokens)
            .saturating_add(self.files_tokens)
            .saturating_add(self.tools_tokens)
    }

    /// Fraction in `[0.0, 1.0]`.
    pub fn ratio(&self) -> f32 {
        if self.context_limit == 0 {
            return 0.0;
        }
        (self.total_used() as f32 / self.context_limit as f32).clamp(0.0, 1.0)
    }

    /// Integer percentage `0..=100`.
    pub fn percentage(&self) -> u8 {
        (self.ratio() * 100.0).round().clamp(0.0, 100.0) as u8
    }

    pub fn severity(&self) -> ContextSeverity {
        let pct = self.percentage();
        if pct < 65 {
            ContextSeverity::Healthy
        } else if pct < 85 {
            ContextSeverity::Warning
        } else {
            ContextSeverity::Critical
        }
    }
}

/// Provider quota and spend tracking (drives Usage Meters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageMeter {
    pub provider: ProviderKind,
    pub label: String,
    pub tokens_used: u64,
    pub tokens_limit: u64,
    pub cost_usd: f64,
    pub window_label: String,
}

impl UsageMeter {
    pub fn percentage(&self) -> f32 {
        if self.tokens_limit == 0 {
            return 0.0;
        }
        ((self.tokens_used as f64 / self.tokens_limit as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

/// Workspace Project (Cursor-like organization root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
    pub pinned_env_id: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Project {
    pub fn new(
        name: impl Into<String>,
        root_path: impl Into<String>,
        default_branch: impl Into<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            root_path: root_path.into(),
            default_branch: default_branch.into(),
            pinned_env_id: None,
            created_at: Utc::now(),
        }
    }
}

/// T3-Code-inspired Inbox lifecycle for threads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadStatus {
    Active,
    NeedsAttention,
    Snoozed { until: DateTime<Utc> },
    Settled {
        summary: String,
        settled_at: DateTime<Utc>,
    },
    Archived,
}

impl ThreadStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::NeedsAttention => "Attention",
            Self::Snoozed { .. } => "Snoozed",
            Self::Settled { .. } => "Settled",
            Self::Archived => "Archived",
        }
    }

    pub fn is_inbox_visible(&self) -> bool {
        matches!(self, Self::Active | Self::NeedsAttention)
    }
}

/// Follow-up prompt dispatch behavior while an agent turn is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FollowUpMode {
    /// Redirect the active turn immediately at the next checkpoint.
    #[default]
    Steer,
    /// Enqueue behind the active turn and auto-send when it completes.
    Queue,
}

impl FollowUpMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Steer => "Steer",
            Self::Queue => "Queue",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Steer => Self::Queue,
            Self::Queue => Self::Steer,
        }
    }
}

/// Queued or steering follow-up message awaiting agent consumption.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessage {
    pub id: String,
    pub thread_id: String,
    pub prompt: String,
    pub mode: FollowUpMode,
    pub created_at: DateTime<Utc>,
    pub dispatched: bool,
}

/// Structured summary packet emitted during Context Handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPacket {
    pub source_thread_id: String,
    pub source_thread_title: String,
    pub target_model: ModelRef,
    pub goal: String,
    pub key_decisions: Vec<String>,
    pub touched_files: Vec<String>,
    pub open_next_steps: Vec<String>,
    pub worktree_branch: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Build / compile progress snapshot embedded inside chat or terminal drawer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalBuildProgress {
    pub command: String,
    pub state: BuildState,
    pub current_step: String,
    pub completed_steps: u32,
    pub total_steps_est: u32,
    pub warnings: u32,
    pub errors: u32,
    pub elapsed_ms: u64,
    pub recent_lines: Vec<String>,
}

impl TerminalBuildProgress {
    pub fn fraction(&self) -> f32 {
        if matches!(self.state, BuildState::Succeeded) {
            return 1.0;
        }
        if self.total_steps_est == 0 {
            return 0.15;
        }
        (self.completed_steps as f32 / self.total_steps_est as f32).clamp(0.05, 0.99)
    }
}

/// Structured chat timeline item — supports rich inline dividers and progress cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ChatItemKind {
    UserMessage {
        text: String,
    },
    AssistantMessage {
        text: String,
        model_display: String,
        tokens: u32,
    },
    /// T3-Code-style inline divider when the user swaps models mid-thread.
    ModelSwitch {
        from_model: String,
        from_provider: ProviderKind,
        to_model: String,
        to_provider: ProviderKind,
        context_carried_pct: u8,
        note: Option<String>,
    },
    /// Compact structured Context Handoff card.
    ContextHandoff {
        packet: HandoffPacket,
    },
    /// AGY-style live terminal / compile progress card inside chat.
    TerminalProgress {
        progress: TerminalBuildProgress,
    },
    /// Notification when a subagent is delegated or completes.
    SubagentEvent {
        subagent_id: String,
        role: String,
        status: String,
        summary: String,
    },
    /// Clickable-attribute Design Mode annotation attached from the in-app browser.
    DesignAnnotation {
        url: String,
        selector: String,
        attribute_name: String,
        attribute_value: String,
        note: String,
    },
    /// Structured tool call streamed from NDJSON agent harnesses.
    ToolCall {
        tool_name: String,
        summary: String,
        status: String,
    },
    /// Native tool/command approval prompt surfaced inline (also bubbles subagent approvals).
    ApprovalRequest {
        request_id: String,
        tool_name: String,
        summary: String,
        options: Vec<String>,
        decision: ApprovalDecision,
        subagent_role: Option<String>,
    },
    /// Hidden Git ref checkpoint recorded at turn boundaries for per-turn diffs & rollback.
    Checkpoint {
        checkpoint_ref: String,
        turn_seq: i64,
        files_changed: Vec<String>,
        rolled_back: bool,
    },
    /// Inline diff / workspace file review comment attached to chat.
    ReviewComment {
        file_path: String,
        start_line: u32,
        end_line: u32,
        comment: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatItem {
    pub id: String,
    pub thread_id: String,
    pub seq: i64,
    pub kind: ChatItemKind,
    pub created_at: DateTime<Utc>,
}

impl ChatItem {
    pub fn new(thread_id: impl Into<String>, seq: i64, kind: ChatItemKind) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            thread_id: thread_id.into(),
            seq,
            kind,
            created_at: Utc::now(),
        }
    }
}

/// Conversation thread inside a Project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: ThreadStatus,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub active_model: ModelRef,
    pub follow_up_mode: FollowUpMode,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    pub env_id: String,
    pub context: ContextMetrics,
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// Per-provider native session/thread IDs (`short_tag -> native_id`), keeping app thread identity independent.
    #[serde(default)]
    pub provider_conversations: BTreeMap<String, String>,
    /// Last `ChatItem.seq` observed by each provider so switching back sends only a delta handoff.
    #[serde(default)]
    pub last_seen_seq_by_provider: BTreeMap<String, i64>,
    pub updated_at: DateTime<Utc>,
}

impl Thread {
    pub fn new(
        project_id: impl Into<String>,
        title: impl Into<String>,
        active_model: ModelRef,
        env_id: impl Into<String>,
    ) -> Self {
        let context_limit = active_model.context_limit;
        Self {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.into(),
            title: title.into(),
            status: ThreadStatus::Active,
            worktree_path: None,
            worktree_branch: None,
            active_model,
            follow_up_mode: FollowUpMode::Steer,
            permission_mode: PermissionMode::FullAccess,
            env_id: env_id.into(),
            context: ContextMetrics {
                context_limit,
                ..ContextMetrics::default()
            },
            conversation_id: None,
            provider_conversations: BTreeMap::new(),
            last_seen_seq_by_provider: BTreeMap::new(),
            updated_at: Utc::now(),
        }
    }

    pub fn conversation_id_for(&self, provider: ProviderKind) -> Option<String> {
        self.provider_conversations
            .get(provider.short_tag())
            .cloned()
            .or_else(|| {
                if self.active_model.provider == provider {
                    self.conversation_id.clone()
                } else {
                    None
                }
            })
    }

    pub fn set_conversation_id_for(&mut self, provider: ProviderKind, native_id: impl Into<String>) {
        let id = native_id.into();
        self.provider_conversations
            .insert(provider.short_tag().to_string(), id.clone());
        if self.active_model.provider == provider {
            self.conversation_id = Some(id);
        }
    }

    pub fn last_seen_seq_for(&self, provider: ProviderKind) -> i64 {
        self.last_seen_seq_by_provider
            .get(provider.short_tag())
            .copied()
            .unwrap_or(0)
    }

    pub fn mark_provider_seen_seq(&mut self, provider: ProviderKind, seq: i64) {
        let entry = self
            .last_seen_seq_by_provider
            .entry(provider.short_tag().to_string())
            .or_insert(0);
        if seq > *entry {
            *entry = seq;
        }
    }

    pub fn snooze(&mut self, until: DateTime<Utc>) {
        self.status = ThreadStatus::Snoozed { until };
        self.updated_at = Utc::now();
    }

    pub fn settle(&mut self, summary: impl Into<String>) {
        self.status = ThreadStatus::Settled {
            summary: summary.into(),
            settled_at: Utc::now(),
        };
        self.updated_at = Utc::now();
    }

    pub fn archive(&mut self) {
        self.status = ThreadStatus::Archived;
        self.updated_at = Utc::now();
    }

    pub fn reopen(&mut self) {
        self.status = ThreadStatus::Active;
        self.updated_at = Utc::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn context_metrics_severity_thresholds() {
        let mut metrics = ContextMetrics {
            system_tokens: 10_000,
            history_tokens: 40_000,
            files_tokens: 5_000,
            tools_tokens: 5_000,
            context_limit: 100_000,
        };
        assert_eq!(metrics.percentage(), 60);
        assert_eq!(metrics.severity(), ContextSeverity::Healthy);

        metrics.history_tokens = 60_000;
        assert_eq!(metrics.percentage(), 80);
        assert_eq!(metrics.severity(), ContextSeverity::Warning);

        metrics.files_tokens = 25_000;
        assert_eq!(metrics.percentage(), 100);
        assert_eq!(metrics.severity(), ContextSeverity::Critical);
    }

    #[test]
    fn thread_lifecycle_transitions() {
        let model = ModelRef::default_catalog().into_iter().next().unwrap();
        let mut thread = Thread::new("proj-1", "Refactor GPU glass layer", model, "local");
        assert!(thread.status.is_inbox_visible());

        thread.snooze(Utc::now() + Duration::hours(2));
        assert_eq!(thread.status.label(), "Snoozed");
        assert!(!thread.status.is_inbox_visible());

        thread.settle("Merged glass vibrancy updates");
        assert_eq!(thread.status.label(), "Settled");

        thread.archive();
        assert_eq!(thread.status.label(), "Archived");

        thread.reopen();
        assert_eq!(thread.status.label(), "Active");
        assert!(thread.status.is_inbox_visible());
    }
}
