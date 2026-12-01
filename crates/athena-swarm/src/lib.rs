pub mod runner;
pub use runner::*;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuddyMood {
    Idle,
    Thinking,
    Building,
    Swarming,
    Attention,
    Success,
}

impl BuddyMood {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Calm · Standby",
            Self::Thinking => "Reasoning",
            Self::Building => "Compiling",
            Self::Swarming => "Swarm Active",
            Self::Attention => "Needs Review",
            Self::Success => "All Clear",
        }
    }

    pub fn ascii_face(&self, frame: usize) -> &'static str {
        match self {
            Self::Idle => {
                if frame % 2 == 0 {
                    "( ◉ ◡ ◉ )"
                } else {
                    "( ◡ ◡ ◡ )"
                }
            }
            Self::Thinking => {
                if frame % 2 == 0 {
                    "( ◔ ︵ ◔ )"
                } else {
                    "( ◕ ︵ ◕ )"
                }
            }
            Self::Building => {
                if frame % 2 == 0 {
                    "[ ⚙ ▽ ⚙ ]"
                } else {
                    "[ ⚒ ▽ ⚒ ]"
                }
            }
            Self::Swarming => {
                if frame % 2 == 0 {
                    "⟨ ✦ ◡ ✦ ⟩"
                } else {
                    "⟨ ◈ ◡ ◈ ⟩"
                }
            }
            Self::Attention => "( ! ︿ ! )",
            Self::Success => "( ★ ◡ ★ )",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubagentStatus {
    Running,
    Waiting,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentTask {
    pub id: String,
    pub thread_id: String,
    pub role: String,
    pub model: String,
    pub env_id: String,
    pub status: SubagentStatus,
    pub progress_pct: u8,
    pub last_action: String,
    pub elapsed_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmWorkspaceMode {
    Inherit,
    Share,
    Branch,
}

impl SwarmWorkspaceMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::Share => "share",
            Self::Branch => "branch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmWorkerState {
    Working,
    Waiting,
    Stopped,
    Killed,
}

impl SwarmWorkerState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Stopped => "stopped",
            Self::Killed => "killed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmWorker {
    pub id: String,
    pub name: String,
    pub model: String,
    pub workspace: SwarmWorkspaceMode,
    pub state: SwarmWorkerState,
    pub brief: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamworkPost {
    pub id: String,
    pub author: String,
    pub mentions: Vec<String>,
    pub group_tag: Option<String>,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

impl TeamworkPost {
    pub fn new(
        author: impl Into<String>,
        group_tag: Option<String>,
        body: impl Into<String>,
    ) -> Self {
        let body_str = body.into();
        let mentions = extract_mentions(&body_str);
        Self {
            id: Uuid::new_v4().to_string(),
            author: author.into(),
            mentions,
            group_tag,
            body: body_str,
            created_at: Utc::now(),
        }
    }
}

/// Extracts `@worker` mentions cleanly from Teamwork Message Board posts.
pub fn extract_mentions(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in body.split_whitespace() {
        if let Some(rest) = token.strip_prefix('@') {
            let clean: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !clean.is_empty() && !out.contains(&clean) {
                out.push(clean);
            }
        }
    }
    out
}

/// Derives Athena Buddy's live mood from active subagents, swarm state, and build status.
pub fn derive_buddy_mood(
    is_building: bool,
    is_thinking: bool,
    active_subagents: usize,
    working_swarm_workers: usize,
    needs_attention: bool,
) -> BuddyMood {
    if needs_attention {
        BuddyMood::Attention
    } else if is_building {
        BuddyMood::Building
    } else if working_swarm_workers > 0 || active_subagents > 1 {
        BuddyMood::Swarming
    } else if is_thinking || active_subagents == 1 {
        BuddyMood::Thinking
    } else {
        BuddyMood::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mentions_and_derives_buddy_mood() {
        let post = TeamworkPost::new(
            "coordinator",
            Some("phase-1".into()),
            "@glass-ui @net-router Please verify @glass-ui layout!",
        );
        assert_eq!(post.mentions, vec!["glass-ui", "net-router"]);

        assert_eq!(derive_buddy_mood(true, false, 2, 1, false), BuddyMood::Building);
        assert_eq!(derive_buddy_mood(false, false, 2, 0, false), BuddyMood::Swarming);
        assert_eq!(derive_buddy_mood(false, true, 0, 0, false), BuddyMood::Thinking);
        assert_eq!(derive_buddy_mood(false, false, 0, 0, true), BuddyMood::Attention);
    }
}
