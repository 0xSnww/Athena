use anyhow::{Context, Result};
use athena_core::{
    ApprovalDecision, BuildState, ChatItem, ChatItemKind, ContextMetrics, FollowUpMode, ModelRef,
    PermissionMode, Project, ProviderKind, QueuedMessage, TerminalBuildProgress, Thread,
    ThreadStatus, UsageMeter, default_username,
};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCheckpoint {
    pub id: String,
    pub thread_id: String,
    pub turn_seq: i64,
    pub git_ref: String,
    pub cwd: String,
    pub files_changed: Vec<String>,
    pub rolled_back: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredReviewComment {
    pub id: String,
    pub thread_id: String,
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub comment: String,
    pub dispatched: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredApprovalRequest {
    pub id: String,
    pub thread_id: String,
    pub tool_name: String,
    pub summary: String,
    pub options: Vec<String>,
    pub decision: ApprovalDecision,
    pub subagent_role: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub retired_subagents: usize,
    pub retired_swarm_workers: usize,
    pub settled_approvals: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEnvironment {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub tags: Vec<String>,
    pub online: bool,
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub active_agents: u32,
    pub latency_ms: u32,
    pub pinned_project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSubagent {
    pub id: String,
    pub thread_id: String,
    pub role: String,
    pub model: String,
    pub env_id: String,
    pub status: String,
    pub progress_pct: u8,
    pub last_action: String,
    pub elapsed_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredSwarmWorker {
    pub id: String,
    pub name: String,
    pub model: String,
    pub workspace: String,
    pub state: String,
    pub brief: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredTeamworkPost {
    pub id: String,
    pub author: String,
    pub mentions: Vec<String>,
    pub group_tag: Option<String>,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredAutomation {
    pub id: String,
    pub name: String,
    pub trigger_kind: String,
    pub schedule_expr: String,
    pub action_kind: String,
    pub action_payload: String,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredDesignAnnotation {
    pub id: String,
    pub thread_id: String,
    pub url: String,
    pub selector: String,
    pub attribute_name: String,
    pub attribute_value: String,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWorkflowRun {
    pub id: String,
    pub workflow_id: String,
    pub name: String,
    pub version: u32,
    pub status_json: String,
    pub completed_steps_json: String,
    pub current_step_index: usize,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptSearchHit {
    pub thread_id: String,
    pub thread_title: String,
    pub item_id: String,
    pub seq: i64,
    pub snippet: String,
    pub created_at: DateTime<Utc>,
}

/// Thread-safe SQLite repository powering both `athena-app` and `athena-cli` / `athena-tui`.
#[derive(Clone)]
pub struct AthenaStore {
    conn: Arc<Mutex<Connection>>,
}

impl AthenaStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating db directory {}", parent.display()))?;
        }
        let conn = Connection::open(path)?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL,
                default_branch TEXT NOT NULL,
                pinned_env_id TEXT,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS threads (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status_json TEXT NOT NULL,
                worktree_path TEXT,
                worktree_branch TEXT,
                active_model_json TEXT NOT NULL,
                follow_up_mode TEXT NOT NULL,
                env_id TEXT NOT NULL,
                context_json TEXT NOT NULL,
                conversation_id TEXT,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS kv_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS chat_items (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                kind_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS follow_up_queue (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                prompt TEXT NOT NULL,
                mode TEXT NOT NULL,
                created_at TEXT NOT NULL,
                dispatched INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS environments (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                host TEXT NOT NULL,
                port INTEGER NOT NULL,
                user_name TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                online INTEGER NOT NULL,
                cpu_pct REAL NOT NULL,
                mem_pct REAL NOT NULL,
                active_agents INTEGER NOT NULL,
                latency_ms INTEGER NOT NULL,
                pinned_project_id TEXT
            );

            CREATE TABLE IF NOT EXISTS subagents (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                role TEXT NOT NULL,
                model TEXT NOT NULL,
                env_id TEXT NOT NULL,
                status TEXT NOT NULL,
                progress_pct INTEGER NOT NULL,
                last_action TEXT NOT NULL,
                elapsed_secs INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS swarm_workers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                model TEXT NOT NULL,
                workspace TEXT NOT NULL,
                state TEXT NOT NULL,
                brief TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS teamwork_posts (
                id TEXT PRIMARY KEY,
                author TEXT NOT NULL,
                mentions_json TEXT NOT NULL,
                group_tag TEXT,
                body TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS automations (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                trigger_kind TEXT NOT NULL,
                schedule_expr TEXT NOT NULL,
                action_kind TEXT NOT NULL,
                action_payload TEXT NOT NULL,
                enabled INTEGER NOT NULL,
                last_run_at TEXT,
                last_status TEXT
            );

            CREATE TABLE IF NOT EXISTS design_annotations (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                url TEXT NOT NULL,
                selector TEXT NOT NULL,
                attribute_name TEXT NOT NULL,
                attribute_value TEXT NOT NULL,
                note TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS usage_meters (
                provider TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                tokens_used INTEGER NOT NULL,
                tokens_limit INTEGER NOT NULL,
                cost_usd REAL NOT NULL,
                window_label TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS checkpoints (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                turn_seq INTEGER NOT NULL,
                git_ref TEXT NOT NULL,
                cwd TEXT NOT NULL,
                files_changed_json TEXT NOT NULL,
                rolled_back INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS review_comments (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                file_path TEXT NOT NULL,
                start_line INTEGER NOT NULL,
                end_line INTEGER NOT NULL,
                comment TEXT NOT NULL,
                dispatched INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS approval_requests (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                tool_name TEXT NOT NULL,
                summary TEXT NOT NULL,
                options_json TEXT NOT NULL,
                decision_json TEXT NOT NULL,
                subagent_role TEXT,
                created_at TEXT NOT NULL,
                resolved_at TEXT
            );

            CREATE TABLE IF NOT EXISTS workflow_runs (
                id TEXT PRIMARY KEY,
                workflow_id TEXT NOT NULL,
                name TEXT NOT NULL,
                version INTEGER NOT NULL,
                status_json TEXT NOT NULL,
                completed_steps_json TEXT NOT NULL,
                current_step_index INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_chat_items_thread_seq ON chat_items(thread_id, seq);
            CREATE INDEX IF NOT EXISTS idx_chat_items_created_at ON chat_items(created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_checkpoints_thread_seq ON checkpoints(thread_id, turn_seq);
            CREATE INDEX IF NOT EXISTS idx_review_comments_thread ON review_comments(thread_id, dispatched);
            CREATE INDEX IF NOT EXISTS idx_workflow_runs_updated ON workflow_runs(updated_at DESC);
            ",
        )?;
        // Backwards-compatible migrations for existing SQLite databases.
        let _ = conn.execute("ALTER TABLE threads ADD COLUMN conversation_id TEXT", []);
        let _ = conn.execute(
            "ALTER TABLE threads ADD COLUMN permission_mode TEXT NOT NULL DEFAULT 'Full access'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE threads ADD COLUMN provider_conversations_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        let _ = conn.execute(
            "ALTER TABLE threads ADD COLUMN last_seen_seq_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        Ok(())
    }

    pub fn upsert_project(&self, project: &Project) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO projects (id, name, root_path, default_branch, pinned_env_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               root_path = excluded.root_path,
               default_branch = excluded.default_branch,
               pinned_env_id = excluded.pinned_env_id",
            params![
                project.id,
                project.name,
                project.root_path,
                project.default_branch,
                project.pinned_env_id,
                project.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, default_branch, pinned_env_id, created_at
             FROM projects ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let created: String = row.get(5)?;
            Ok(Project {
                id: row.get(0)?,
                name: row.get(1)?,
                root_path: row.get(2)?,
                default_branch: row.get(3)?,
                pinned_env_id: row.get(4)?,
                created_at: DateTime::parse_from_rfc3339(&created)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_thread(&self, thread: &Thread) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO threads (
                id, project_id, title, status_json, worktree_path, worktree_branch,
                active_model_json, follow_up_mode, env_id, context_json, conversation_id,
                permission_mode, provider_conversations_json, last_seen_seq_json, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
                project_id = excluded.project_id,
                title = excluded.title,
                status_json = excluded.status_json,
                worktree_path = excluded.worktree_path,
                worktree_branch = excluded.worktree_branch,
                active_model_json = excluded.active_model_json,
                follow_up_mode = excluded.follow_up_mode,
                env_id = excluded.env_id,
                context_json = excluded.context_json,
                conversation_id = excluded.conversation_id,
                permission_mode = excluded.permission_mode,
                provider_conversations_json = excluded.provider_conversations_json,
                last_seen_seq_json = excluded.last_seen_seq_json,
                updated_at = excluded.updated_at",
            params![
                thread.id,
                thread.project_id,
                thread.title,
                serde_json::to_string(&thread.status)?,
                thread.worktree_path,
                thread.worktree_branch,
                serde_json::to_string(&thread.active_model)?,
                thread.follow_up_mode.label(),
                thread.env_id,
                serde_json::to_string(&thread.context)?,
                thread.conversation_id,
                thread.permission_mode.label(),
                serde_json::to_string(&thread.provider_conversations)?,
                serde_json::to_string(&thread.last_seen_seq_by_provider)?,
                thread.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_thread(&self, thread_id: &str) -> Result<Option<Thread>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT id, project_id, title, status_json, worktree_path, worktree_branch,
                    active_model_json, follow_up_mode, env_id, context_json, updated_at,
                    conversation_id, permission_mode, provider_conversations_json, last_seen_seq_json
             FROM threads WHERE id = ?1",
            params![thread_id],
            Self::row_to_thread,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_threads(&self, project_id: Option<&str>) -> Result<Vec<Thread>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut out = Vec::new();
        if let Some(pid) = project_id {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, title, status_json, worktree_path, worktree_branch,
                        active_model_json, follow_up_mode, env_id, context_json, updated_at,
                        conversation_id, permission_mode, provider_conversations_json, last_seen_seq_json
                 FROM threads WHERE project_id = ?1 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map(params![pid], Self::row_to_thread)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, project_id, title, status_json, worktree_path, worktree_branch,
                        active_model_json, follow_up_mode, env_id, context_json, updated_at,
                        conversation_id, permission_mode, provider_conversations_json, last_seen_seq_json
                 FROM threads ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map([], Self::row_to_thread)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    fn row_to_thread(row: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
        let status_json: String = row.get(3)?;
        let model_json: String = row.get(6)?;
        let follow_str: String = row.get(7)?;
        let context_json: String = row.get(9)?;
        let updated_str: String = row.get(10)?;
        let conversation_id: Option<String> = row.get(11)?;
        let perm_str: String = row.get::<_, Option<String>>(12)?.unwrap_or_else(|| "Full access".into());
        let prov_conv_json: String = row.get::<_, Option<String>>(13)?.unwrap_or_else(|| "{}".into());
        let last_seen_json: String = row.get::<_, Option<String>>(14)?.unwrap_or_else(|| "{}".into());

        let status: ThreadStatus =
            serde_json::from_str(&status_json).unwrap_or(ThreadStatus::Active);
        let active_model: ModelRef = serde_json::from_str(&model_json)
            .unwrap_or_else(|_| ModelRef::default_catalog().remove(0));
        let follow_up_mode = if follow_str.eq_ignore_ascii_case("Queue") {
            FollowUpMode::Queue
        } else {
            FollowUpMode::Steer
        };
        let permission_mode = PermissionMode::from_label(&perm_str);
        let context: ContextMetrics = serde_json::from_str(&context_json).unwrap_or_default();
        let provider_conversations: BTreeMap<String, String> =
            serde_json::from_str(&prov_conv_json).unwrap_or_default();
        let last_seen_seq_by_provider: BTreeMap<String, i64> =
            serde_json::from_str(&last_seen_json).unwrap_or_default();
        let updated_at = DateTime::parse_from_rfc3339(&updated_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        Ok(Thread {
            id: row.get(0)?,
            project_id: row.get(1)?,
            title: row.get(2)?,
            status,
            worktree_path: row.get(4)?,
            worktree_branch: row.get(5)?,
            active_model,
            follow_up_mode,
            permission_mode,
            env_id: row.get(8)?,
            context,
            conversation_id,
            provider_conversations,
            last_seen_seq_by_provider,
            updated_at,
        })
    }

    pub fn append_chat_item(&self, thread_id: &str, kind: ChatItemKind) -> Result<ChatItem> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let next_seq: i64 = conn.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM chat_items WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )?;
        let item = ChatItem::new(thread_id, next_seq, kind);
        conn.execute(
            "INSERT INTO chat_items (id, thread_id, seq, kind_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                item.id,
                item.thread_id,
                item.seq,
                serde_json::to_string(&item.kind)?,
                item.created_at.to_rfc3339()
            ],
        )?;
        conn.execute(
            "UPDATE threads SET updated_at = ?2 WHERE id = ?1",
            params![thread_id, item.created_at.to_rfc3339()],
        )?;
        Ok(item)
    }

    fn row_to_chat_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatItem> {
        let kind_json: String = row.get(3)?;
        let created_str: String = row.get(4)?;
        let kind: ChatItemKind = serde_json::from_str(&kind_json).unwrap_or(
            ChatItemKind::AssistantMessage {
                text: "[corrupt item]".into(),
                model_display: "unknown".into(),
                tokens: 0,
            },
        );
        let created_at = DateTime::parse_from_rfc3339(&created_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        Ok(ChatItem {
            id: row.get(0)?,
            thread_id: row.get(1)?,
            seq: row.get(2)?,
            kind,
            created_at,
        })
    }

    pub fn list_chat_items(&self, thread_id: &str) -> Result<Vec<ChatItem>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, seq, kind_json, created_at
             FROM chat_items WHERE thread_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], Self::row_to_chat_item)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Returns a bounded chronological page of chat items plus `has_more` indicating whether older
    /// items exist prior to the returned slice.
    pub fn list_chat_items_page(
        &self,
        thread_id: &str,
        before_seq: Option<i64>,
        limit: usize,
    ) -> Result<(Vec<ChatItem>, bool)> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let page_limit = limit.min(i64::MAX as usize - 1);
        let fetch_limit = (page_limit as i64) + 1;
        let mut items: Vec<ChatItem> = if let Some(seq_cursor) = before_seq {
            let mut stmt = conn.prepare(
                "SELECT id, thread_id, seq, kind_json, created_at
                 FROM chat_items
                 WHERE thread_id = ?1 AND seq < ?2
                 ORDER BY seq DESC
                 LIMIT ?3",
            )?;
            let rows =
                stmt.query_map(params![thread_id, seq_cursor, fetch_limit], Self::row_to_chat_item)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, thread_id, seq, kind_json, created_at
                 FROM chat_items
                 WHERE thread_id = ?1
                 ORDER BY seq DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![thread_id, fetch_limit], Self::row_to_chat_item)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        let has_more = items.len() > page_limit;
        if has_more {
            items.truncate(page_limit);
        }
        items.reverse();
        Ok((items, has_more))
    }

    /// Case-insensitive `LIKE` search across `threads.title` and `chat_items.kind_json`,
    /// returning clean human-readable snippets (never leaking raw JSON) ordered newest first.
    pub fn search_transcripts(
        &self,
        query: &str,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<TranscriptSearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let max_results = limit.clamp(1, 200);
        let like_pattern = escape_like_pattern(trimmed);
        let query_lower = trimmed.to_lowercase();

        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut hits: Vec<TranscriptSearchHit> = Vec::new();
        let mut matched_threads: HashSet<String> = HashSet::new();

        // 1. Search chat items joined with threads.
        {
            let mut process_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<bool> {
                let item_id: String = row.get(0)?;
                let thread_id: String = row.get(1)?;
                let thread_title: String = row.get(2)?;
                let seq: i64 = row.get(3)?;
                let kind_json: String = row.get(4)?;
                let created_str: String = row.get(5)?;

                let Ok(kind) = serde_json::from_str::<ChatItemKind>(&kind_json) else {
                    return Ok(false);
                };
                let plain_text = chat_item_searchable_text(&kind);
                if !plain_text.to_lowercase().contains(&query_lower) {
                    return Ok(false);
                }

                let created_at = DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());

                matched_threads.insert(thread_id.clone());
                hits.push(TranscriptSearchHit {
                    thread_id,
                    thread_title,
                    item_id,
                    seq,
                    snippet: build_clean_snippet(&plain_text, trimmed, 160),
                    created_at,
                });
                Ok(hits.len() >= max_results)
            };

            if let Some(pid) = project_id {
                let mut stmt = conn.prepare(
                    "SELECT c.id, c.thread_id, t.title, c.seq, c.kind_json, c.created_at
                     FROM chat_items c
                     INNER JOIN threads t ON t.id = c.thread_id
                     WHERE t.project_id = ?1
                       AND LOWER(c.kind_json) LIKE LOWER(?2) ESCAPE '\\'
                     ORDER BY c.created_at DESC, c.seq DESC",
                )?;
                let mut rows = stmt.query(params![pid, &like_pattern])?;
                while let Some(row) = rows.next()? {
                    if process_row(row)? {
                        break;
                    }
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT c.id, c.thread_id, t.title, c.seq, c.kind_json, c.created_at
                     FROM chat_items c
                     INNER JOIN threads t ON t.id = c.thread_id
                     WHERE LOWER(c.kind_json) LIKE LOWER(?1) ESCAPE '\\'
                     ORDER BY c.created_at DESC, c.seq DESC",
                )?;
                let mut rows = stmt.query(params![&like_pattern])?;
                while let Some(row) = rows.next()? {
                    if process_row(row)? {
                        break;
                    }
                }
            }
        }

        // 2. Also include threads whose title matches the query when not already represented
        //    by a matching chat item.
        {
            let title_limit = max_results as i64;
            let mut title_hits: Vec<TranscriptSearchHit> = Vec::new();
            let mut process_thread_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<()> {
                let thread_id: String = row.get(0)?;
                if matched_threads.contains(&thread_id) {
                    return Ok(());
                }
                let thread_title: String = row.get(1)?;
                let updated_str: String = row.get(2)?;
                let created_at = DateTime::parse_from_rfc3339(&updated_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                let snippet = build_clean_snippet(&thread_title, trimmed, 160);
                title_hits.push(TranscriptSearchHit {
                    thread_id,
                    thread_title,
                    item_id: String::new(),
                    seq: 0,
                    snippet,
                    created_at,
                });
                Ok(())
            };

            if let Some(pid) = project_id {
                let mut stmt = conn.prepare(
                    "SELECT id, title, updated_at
                     FROM threads
                     WHERE project_id = ?1
                       AND LOWER(title) LIKE LOWER(?2) ESCAPE '\\'
                     ORDER BY updated_at DESC
                     LIMIT ?3",
                )?;
                let mut rows = stmt.query(params![pid, &like_pattern, title_limit])?;
                while let Some(row) = rows.next()? {
                    process_thread_row(row)?;
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, title, updated_at
                     FROM threads
                     WHERE LOWER(title) LIKE LOWER(?1) ESCAPE '\\'
                     ORDER BY updated_at DESC
                     LIMIT ?2",
                )?;
                let mut rows = stmt.query(params![&like_pattern, title_limit])?;
                while let Some(row) = rows.next()? {
                    process_thread_row(row)?;
                }
            }

            hits.extend(title_hits);
        }

        hits.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.seq.cmp(&a.seq))
        });
        hits.truncate(max_results);
        Ok(hits)
    }

    pub fn enqueue_follow_up(&self, msg: &QueuedMessage) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO follow_up_queue (id, thread_id, prompt, mode, created_at, dispatched)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                msg.id,
                msg.thread_id,
                msg.prompt,
                msg.mode.label(),
                msg.created_at.to_rfc3339(),
                if msg.dispatched { 1 } else { 0 }
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_follow_ups(&self, thread_id: &str) -> Result<Vec<QueuedMessage>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, prompt, mode, created_at, dispatched
             FROM follow_up_queue WHERE thread_id = ?1 AND dispatched = 0
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], |row| {
            let mode_str: String = row.get(3)?;
            let created_str: String = row.get(4)?;
            let disp: i64 = row.get(5)?;
            Ok(QueuedMessage {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                prompt: row.get(2)?,
                mode: if mode_str == "Queue" {
                    FollowUpMode::Queue
                } else {
                    FollowUpMode::Steer
                },
                created_at: DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                dispatched: disp != 0,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn mark_follow_up_dispatched(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE follow_up_queue SET dispatched = 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn upsert_environment(&self, env: &StoredEnvironment) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO environments (
                id, name, kind, host, port, user_name, tags_json,
                online, cpu_pct, mem_pct, active_agents, latency_ms, pinned_project_id
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                kind = excluded.kind,
                host = excluded.host,
                port = excluded.port,
                user_name = excluded.user_name,
                tags_json = excluded.tags_json,
                online = excluded.online,
                cpu_pct = excluded.cpu_pct,
                mem_pct = excluded.mem_pct,
                active_agents = excluded.active_agents,
                latency_ms = excluded.latency_ms,
                pinned_project_id = excluded.pinned_project_id",
            params![
                env.id,
                env.name,
                env.kind,
                env.host,
                env.port as i64,
                env.user,
                serde_json::to_string(&env.tags)?,
                if env.online { 1 } else { 0 },
                env.cpu_pct,
                env.mem_pct,
                env.active_agents as i64,
                env.latency_ms as i64,
                env.pinned_project_id
            ],
        )?;
        Ok(())
    }

    pub fn list_environments(&self) -> Result<Vec<StoredEnvironment>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, host, port, user_name, tags_json,
                    online, cpu_pct, mem_pct, active_agents, latency_ms, pinned_project_id
             FROM environments ORDER BY latency_ms ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let tags_json: String = row.get(6)?;
            let online: i64 = row.get(7)?;
            Ok(StoredEnvironment {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                host: row.get(3)?,
                port: row.get::<_, i64>(4)? as u16,
                user: row.get(5)?,
                tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                online: online != 0,
                cpu_pct: row.get(8)?,
                mem_pct: row.get(9)?,
                active_agents: row.get::<_, i64>(10)? as u32,
                latency_ms: row.get::<_, i64>(11)? as u32,
                pinned_project_id: row.get(12)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_subagent(&self, sub: &StoredSubagent) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO subagents (id, thread_id, role, model, env_id, status, progress_pct, last_action, elapsed_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               status = excluded.status,
               progress_pct = excluded.progress_pct,
               last_action = excluded.last_action,
               elapsed_secs = excluded.elapsed_secs",
            params![
                sub.id,
                sub.thread_id,
                sub.role,
                sub.model,
                sub.env_id,
                sub.status,
                sub.progress_pct as i64,
                sub.last_action,
                sub.elapsed_secs as i64,
            ],
        )?;
        Ok(())
    }

    pub fn list_subagents(&self) -> Result<Vec<StoredSubagent>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, role, model, env_id, status, progress_pct, last_action, elapsed_secs
             FROM subagents ORDER BY elapsed_secs ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StoredSubagent {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                role: row.get(2)?,
                model: row.get(3)?,
                env_id: row.get(4)?,
                status: row.get(5)?,
                progress_pct: row.get::<_, i64>(6)? as u8,
                last_action: row.get(7)?,
                elapsed_secs: row.get::<_, i64>(8)? as u64,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_swarm_worker(&self, w: &StoredSwarmWorker) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO swarm_workers (id, name, model, workspace, state, brief, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               model = excluded.model,
               workspace = excluded.workspace,
               state = excluded.state,
               brief = excluded.brief,
               updated_at = excluded.updated_at",
            params![
                w.id,
                w.name,
                w.model,
                w.workspace,
                w.state,
                w.brief,
                w.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_swarm_workers(&self) -> Result<Vec<StoredSwarmWorker>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, model, workspace, state, brief, updated_at
             FROM swarm_workers ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let ts: String = row.get(6)?;
            Ok(StoredSwarmWorker {
                id: row.get(0)?,
                name: row.get(1)?,
                model: row.get(2)?,
                workspace: row.get(3)?,
                state: row.get(4)?,
                brief: row.get(5)?,
                updated_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn append_teamwork_post(&self, post: &StoredTeamworkPost) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO teamwork_posts (id, author, mentions_json, group_tag, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                post.id,
                post.author,
                serde_json::to_string(&post.mentions)?,
                post.group_tag,
                post.body,
                post.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_teamwork_posts(&self) -> Result<Vec<StoredTeamworkPost>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, author, mentions_json, group_tag, body, created_at
             FROM teamwork_posts ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let mentions_json: String = row.get(2)?;
            let ts: String = row.get(5)?;
            Ok(StoredTeamworkPost {
                id: row.get(0)?,
                author: row.get(1)?,
                mentions: serde_json::from_str(&mentions_json).unwrap_or_default(),
                group_tag: row.get(3)?,
                body: row.get(4)?,
                created_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_automation(&self, auto: &StoredAutomation) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO automations (
                id, name, trigger_kind, schedule_expr, action_kind, action_payload,
                enabled, last_run_at, last_status
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                trigger_kind = excluded.trigger_kind,
                schedule_expr = excluded.schedule_expr,
                action_kind = excluded.action_kind,
                action_payload = excluded.action_payload,
                enabled = excluded.enabled,
                last_run_at = excluded.last_run_at,
                last_status = excluded.last_status",
            params![
                auto.id,
                auto.name,
                auto.trigger_kind,
                auto.schedule_expr,
                auto.action_kind,
                auto.action_payload,
                if auto.enabled { 1 } else { 0 },
                auto.last_run_at.map(|d| d.to_rfc3339()),
                auto.last_status
            ],
        )?;
        Ok(())
    }

    pub fn list_automations(&self) -> Result<Vec<StoredAutomation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, name, trigger_kind, schedule_expr, action_kind, action_payload,
                    enabled, last_run_at, last_status
             FROM automations ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let enabled: i64 = row.get(6)?;
            let last_run: Option<String> = row.get(7)?;
            Ok(StoredAutomation {
                id: row.get(0)?,
                name: row.get(1)?,
                trigger_kind: row.get(2)?,
                schedule_expr: row.get(3)?,
                action_kind: row.get(4)?,
                action_payload: row.get(5)?,
                enabled: enabled != 0,
                last_run_at: last_run.and_then(|s| {
                    DateTime::parse_from_rfc3339(&s)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                }),
                last_status: row.get(8)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn save_design_annotation(&self, ann: &StoredDesignAnnotation) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO design_annotations (id, thread_id, url, selector, attribute_name, attribute_value, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ann.id,
                ann.thread_id,
                ann.url,
                ann.selector,
                ann.attribute_name,
                ann.attribute_value,
                ann.note,
                ann.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_design_annotations(&self, thread_id: &str) -> Result<Vec<StoredDesignAnnotation>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, url, selector, attribute_name, attribute_value, note, created_at
             FROM design_annotations WHERE thread_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![thread_id], |row| {
            let ts: String = row.get(7)?;
            Ok(StoredDesignAnnotation {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                url: row.get(2)?,
                selector: row.get(3)?,
                attribute_name: row.get(4)?,
                attribute_value: row.get(5)?,
                note: row.get(6)?,
                created_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn upsert_usage_meter(&self, meter: &UsageMeter) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO usage_meters (provider, label, tokens_used, tokens_limit, cost_usd, window_label)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(provider) DO UPDATE SET
               label = excluded.label,
               tokens_used = excluded.tokens_used,
               tokens_limit = excluded.tokens_limit,
               cost_usd = excluded.cost_usd,
               window_label = excluded.window_label",
            params![
                meter.provider.short_tag(),
                meter.label,
                meter.tokens_used as i64,
                meter.tokens_limit as i64,
                meter.cost_usd,
                meter.window_label,
            ],
        )?;
        Ok(())
    }

    pub fn list_usage_meters(&self) -> Result<Vec<UsageMeter>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT provider, label, tokens_used, tokens_limit, cost_usd, window_label
             FROM usage_meters ORDER BY label ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let p: String = row.get(0)?;
            let provider = match p.as_str() {
                "agy" => ProviderKind::Agy,
                "claude" => ProviderKind::ClaudeCode,
                "codex" => ProviderKind::Codex,
                "anthropic" => ProviderKind::AnthropicApi,
                "openai" => ProviderKind::OpenAiApi,
                "gemini" => ProviderKind::GeminiApi,
                _ => ProviderKind::Ollama,
            };
            Ok(UsageMeter {
                provider,
                label: row.get(1)?,
                tokens_used: row.get::<_, i64>(2)? as u64,
                tokens_limit: row.get::<_, i64>(3)? as u64,
                cost_usd: row.get(4)?,
                window_label: row.get(5)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn delete_project(&self, project_id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "DELETE FROM chat_items WHERE thread_id IN (SELECT id FROM threads WHERE project_id = ?1)",
            params![project_id],
        )?;
        conn.execute("DELETE FROM threads WHERE project_id = ?1", params![project_id])?;
        conn.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
        Ok(())
    }

    pub fn delete_automation(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM automations WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_swarm_worker(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM swarm_workers WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_subagent(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM subagents WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn upsert_checkpoint(&self, cp: &StoredCheckpoint) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO checkpoints (id, thread_id, turn_seq, git_ref, cwd, files_changed_json, rolled_back, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               files_changed_json = excluded.files_changed_json,
               rolled_back = excluded.rolled_back",
            params![
                cp.id,
                cp.thread_id,
                cp.turn_seq,
                cp.git_ref,
                cp.cwd,
                serde_json::to_string(&cp.files_changed)?,
                if cp.rolled_back { 1 } else { 0 },
                cp.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_checkpoints(&self, thread_id: &str) -> Result<Vec<StoredCheckpoint>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, turn_seq, git_ref, cwd, files_changed_json, rolled_back, created_at
             FROM checkpoints WHERE thread_id = ?1 ORDER BY turn_seq ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], |row| {
            let files_json: String = row.get(5)?;
            let rolled: i64 = row.get(6)?;
            let ts: String = row.get(7)?;
            Ok(StoredCheckpoint {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                turn_seq: row.get(2)?,
                git_ref: row.get(3)?,
                cwd: row.get(4)?,
                files_changed: serde_json::from_str(&files_json).unwrap_or_default(),
                rolled_back: rolled != 0,
                created_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn mark_checkpoint_rolled_back(&self, git_ref: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE checkpoints SET rolled_back = 1 WHERE git_ref = ?1",
            params![git_ref],
        )?;
        Ok(())
    }

    pub fn save_review_comment(&self, rc: &StoredReviewComment) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO review_comments (id, thread_id, file_path, start_line, end_line, comment, dispatched, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               comment = excluded.comment,
               dispatched = excluded.dispatched",
            params![
                rc.id,
                rc.thread_id,
                rc.file_path,
                rc.start_line as i64,
                rc.end_line as i64,
                rc.comment,
                if rc.dispatched { 1 } else { 0 },
                rc.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_pending_review_comments(&self, thread_id: &str) -> Result<Vec<StoredReviewComment>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, file_path, start_line, end_line, comment, dispatched, created_at
             FROM review_comments WHERE thread_id = ?1 AND dispatched = 0 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], |row| {
            let disp: i64 = row.get(6)?;
            let ts: String = row.get(7)?;
            Ok(StoredReviewComment {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                file_path: row.get(2)?,
                start_line: row.get::<_, i64>(3)? as u32,
                end_line: row.get::<_, i64>(4)? as u32,
                comment: row.get(5)?,
                dispatched: disp != 0,
                created_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn mark_review_comments_dispatched(&self, thread_id: &str) -> Result<usize> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let updated = conn.execute(
            "UPDATE review_comments SET dispatched = 1 WHERE thread_id = ?1 AND dispatched = 0",
            params![thread_id],
        )?;
        Ok(updated)
    }

    pub fn delete_review_comment(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM review_comments WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn upsert_approval_request(&self, req: &StoredApprovalRequest) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO approval_requests (id, thread_id, tool_name, summary, options_json, decision_json, subagent_role, created_at, resolved_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               decision_json = excluded.decision_json,
               resolved_at = excluded.resolved_at",
            params![
                req.id,
                req.thread_id,
                req.tool_name,
                req.summary,
                serde_json::to_string(&req.options)?,
                serde_json::to_string(&req.decision)?,
                req.subagent_role,
                req.created_at.to_rfc3339(),
                req.resolved_at.map(|d| d.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn list_approval_requests(&self, thread_id: &str) -> Result<Vec<StoredApprovalRequest>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, thread_id, tool_name, summary, options_json, decision_json, subagent_role, created_at, resolved_at
             FROM approval_requests WHERE thread_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![thread_id], |row| {
            let opts_json: String = row.get(4)?;
            let dec_json: String = row.get(5)?;
            let ts: String = row.get(7)?;
            let res: Option<String> = row.get(8)?;
            Ok(StoredApprovalRequest {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                tool_name: row.get(2)?,
                summary: row.get(3)?,
                options: serde_json::from_str(&opts_json).unwrap_or_default(),
                decision: serde_json::from_str(&dec_json).unwrap_or(ApprovalDecision::Pending),
                subagent_role: row.get(6)?,
                created_at: DateTime::parse_from_rfc3339(&ts)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                resolved_at: res.and_then(|s| {
                    DateTime::parse_from_rfc3339(&s)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                }),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn resolve_approval_request(&self, request_id: &str, decision: &ApprovalDecision) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let dec_json = serde_json::to_string(decision)?;
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "UPDATE approval_requests SET decision_json = ?2, resolved_at = ?3 WHERE id = ?1",
            params![request_id, dec_json, now],
        )?;
        // Also update the matching inline ChatItemKind::ApprovalRequest if present.
        let mut stmt = conn.prepare(
            "SELECT id, kind_json FROM chat_items WHERE kind_json LIKE '%ApprovalRequest%'",
        )?;
        let matches: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .flatten()
            .collect();
        drop(stmt);
        for (item_id, kind_json) in matches {
            if let Ok(mut kind) = serde_json::from_str::<ChatItemKind>(&kind_json)
                && let ChatItemKind::ApprovalRequest {
                    request_id: ref rid,
                    decision: ref mut d,
                    ..
                } = kind
                && rid == request_id
            {
                *d = decision.clone();
                let updated = serde_json::to_string(&kind)?;
                conn.execute(
                    "UPDATE chat_items SET kind_json = ?2 WHERE id = ?1",
                    params![item_id, updated],
                )?;
            }
        }
        Ok(())
    }

    pub fn upsert_workflow_run(&self, run: &StoredWorkflowRun) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO workflow_runs (
                id, workflow_id, name, version, status_json, completed_steps_json,
                current_step_index, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                workflow_id = excluded.workflow_id,
                name = excluded.name,
                version = excluded.version,
                status_json = excluded.status_json,
                completed_steps_json = excluded.completed_steps_json,
                current_step_index = excluded.current_step_index,
                updated_at = excluded.updated_at",
            params![
                run.id,
                run.workflow_id,
                run.name,
                run.version as i64,
                run.status_json,
                run.completed_steps_json,
                run.current_step_index as i64,
                run.created_at.to_rfc3339(),
                run.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn get_workflow_run(&self, id: &str) -> Result<Option<StoredWorkflowRun>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT id, workflow_id, name, version, status_json, completed_steps_json,
                    current_step_index, created_at, updated_at
             FROM workflow_runs WHERE id = ?1",
            params![id],
            Self::row_to_workflow_run,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_workflow_runs(&self, limit: usize) -> Result<Vec<StoredWorkflowRun>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let capped = limit.min(i64::MAX as usize) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, workflow_id, name, version, status_json, completed_steps_json,
                    current_step_index, created_at, updated_at
             FROM workflow_runs
             ORDER BY updated_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![capped], Self::row_to_workflow_run)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn delete_workflow_run(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute("DELETE FROM workflow_runs WHERE id = ?1", params![id])?;
        Ok(())
    }

    fn row_to_workflow_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredWorkflowRun> {
        let version: i64 = row.get(3)?;
        let current_step_index: i64 = row.get(6)?;
        let created_str: String = row.get(7)?;
        let updated_str: String = row.get(8)?;
        Ok(StoredWorkflowRun {
            id: row.get(0)?,
            workflow_id: row.get(1)?,
            name: row.get(2)?,
            version: version.max(0) as u32,
            status_json: row.get(4)?,
            completed_steps_json: row.get(5)?,
            current_step_index: current_step_index.max(0) as usize,
            created_at: DateTime::parse_from_rfc3339(&created_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            updated_at: DateTime::parse_from_rfc3339(&updated_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
        })
    }

    /// Startup crash recovery: retires orphaned live-process rows left behind by a previous crash/exit.
    pub fn recover_orphaned_runtime_state(&self) -> Result<RecoveryReport> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let retired_subagents = conn.execute(
            "UPDATE subagents
             SET status = 'Interrupted', last_action = 'Retired on startup recovery'
             WHERE status = 'Running' AND id NOT IN ('sub-ui', 'sub-rust')",
            [],
        )?;
        let retired_swarm_workers = conn.execute(
            "UPDATE swarm_workers
             SET state = 'stopped'
             WHERE state = 'working' AND id NOT IN ('sw-glass', 'sw-net', 'sw-qa')",
            [],
        )?;
        let pending_json = serde_json::to_string(&ApprovalDecision::Pending)?;
        let deny_json = serde_json::to_string(&ApprovalDecision::Deny)?;
        let now = Utc::now().to_rfc3339();
        let settled_approvals = conn.execute(
            "UPDATE approval_requests
             SET decision_json = ?2, resolved_at = ?3
             WHERE decision_json = ?1 AND resolved_at IS NULL",
            params![pending_json, deny_json, now],
        )?;
        // Leave `WaitingForApproval` workflow runs intact (durable across restarts), while
        // transitioning in-flight `Running` runs to recoverable `Pending` without losing checkpoints.
        conn.execute(
            "UPDATE workflow_runs
             SET status_json = '\"Pending\"', updated_at = ?1
             WHERE TRIM(status_json) = '\"Running\"'",
            params![now],
        )?;
        conn.execute(
            "UPDATE workflow_runs
             SET status_json = 'Pending', updated_at = ?1
             WHERE TRIM(status_json) = 'Running'",
            params![now],
        )?;
        Ok(RecoveryReport {
            retired_subagents,
            retired_swarm_workers,
            settled_approvals,
        })
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.query_row(
            "SELECT value FROM kv_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute(
            "INSERT INTO kv_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn record_usage_delta(
        &self,
        provider: ProviderKind,
        tokens_delta: u64,
        cost_delta_usd: f64,
    ) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        let tag = provider.short_tag();
        let changed = conn.execute(
            "UPDATE usage_meters
             SET tokens_used = tokens_used + ?2,
                 cost_usd = cost_usd + ?3
             WHERE provider = ?1",
            params![tag, tokens_delta as i64, cost_delta_usd],
        )?;
        if changed == 0 {
            conn.execute(
                "INSERT INTO usage_meters (provider, label, tokens_used, tokens_limit, cost_usd, window_label)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    tag,
                    provider.display_name(),
                    tokens_delta as i64,
                    1_000_000_i64,
                    cost_delta_usd,
                    "session".to_string(),
                ],
            )?;
        }
        Ok(())
    }

    pub fn clear_demo_data(&self) -> Result<()> {
        let conn = self.conn.lock().expect("store mutex poisoned");
        conn.execute_batch(
            "
            DELETE FROM chat_items WHERE thread_id IN ('thread-glass-shell', 'thread-env-lb', 'thread-ios-audit', 'thread-sqlite');
            DELETE FROM threads WHERE id IN ('thread-glass-shell', 'thread-env-lb', 'thread-ios-audit', 'thread-sqlite');
            DELETE FROM projects WHERE id IN ('proj-athena', 'proj-pulse');
            DELETE FROM subagents WHERE id IN ('sub-ui', 'sub-rust');
            DELETE FROM swarm_workers WHERE id IN ('sw-glass', 'sw-net', 'sw-qa');
            ",
        )?;
        Ok(())
    }

    /// Seeds a rich, realistic workspace on first launch if no projects exist yet.
    pub fn seed_demo_workspace_if_empty(&self, default_repo_path: &str) -> Result<bool> {
        if !self.list_projects()?.is_empty() {
            return Ok(false);
        }

        let catalog = ModelRef::default_catalog();
        let gemini = catalog[0].clone();
        let claude = catalog[1].clone();
        let codex = catalog[3].clone();

        let proj = Project {
            id: "proj-athena".into(),
            name: "Athena ADE".into(),
            root_path: default_repo_path.to_string(),
            default_branch: "main".into(),
            pinned_env_id: Some("env-local".into()),
            created_at: Utc::now(),
        };
        self.upsert_project(&proj)?;

        let mut mobile_proj = Project::new("Pulse iOS Companion", "/tmp/pulse-ios", "main");
        mobile_proj.id = "proj-pulse".into();
        self.upsert_project(&mobile_proj)?;

        // Primary active thread
        let mut t1 = Thread::new(&proj.id, "Frosted glass shell & GPUI chrome", gemini.clone(), "env-local");
        t1.id = "thread-glass-shell".into();
        t1.worktree_branch = Some("athena/glass-shell".into());
        t1.worktree_path = Some(format!("{default_repo_path}/.athena-worktrees/glass-shell"));
        t1.context = ContextMetrics {
            system_tokens: 6_400,
            history_tokens: 42_000,
            files_tokens: 28_600,
            tools_tokens: 9_000,
            context_limit: 200_000,
        };
        self.upsert_thread(&t1)?;

        self.append_chat_item(
            &t1.id,
            ChatItemKind::UserMessage {
                text: "Let's design the frosted glass shell with an animated ASCII background, square rounded buttons, and live Cargo build cards.".into(),
            },
        )?;
        self.append_chat_item(
            &t1.id,
            ChatItemKind::AssistantMessage {
                text: "Configured `WindowBackgroundAppearance::Blurred` with a 12fps ASCII Topography layer beneath translucent obsidian panels and `8px` rounded-square rail buttons.".into(),
                model_display: claude.display_name.clone(),
                tokens: 1_240,
            },
        )?;
        self.append_chat_item(
            &t1.id,
            ChatItemKind::ModelSwitch {
                from_model: claude.display_name.clone(),
                from_provider: claude.provider,
                to_model: gemini.display_name.clone(),
                to_provider: gemini.provider,
                context_carried_pct: 43,
                note: Some("Switched for 1M context window + AGY Swarm coordination".into()),
            },
        )?;
        self.append_chat_item(
            &t1.id,
            ChatItemKind::TerminalProgress {
                progress: TerminalBuildProgress {
                    command: "cargo check --workspace".into(),
                    state: BuildState::Succeeded,
                    current_step: "Finished `dev` profile [unoptimized + debuginfo] target(s) in 4.21s".into(),
                    completed_steps: 12,
                    total_steps_est: 12,
                    warnings: 0,
                    errors: 0,
                    elapsed_ms: 4210,
                    recent_lines: vec![
                        "   Compiling athena-core v0.1.0".into(),
                        "   Compiling athena-store v0.1.0".into(),
                        "   Compiling athena-app v0.1.0".into(),
                        "    Finished `dev` profile in 4.21s".into(),
                    ],
                },
            },
        )?;

        // Second active thread needing attention
        let mut t2 = Thread::new(&proj.id, "Tailscale + SSH load balancer routing", codex.clone(), "env-local");
        t2.id = "thread-env-lb".into();
        t2.status = ThreadStatus::NeedsAttention;
        t2.follow_up_mode = FollowUpMode::Queue;
        t2.context = ContextMetrics {
            system_tokens: 4_800,
            history_tokens: 88_000,
            files_tokens: 44_000,
            tools_tokens: 12_000,
            context_limit: 200_000,
        };
        self.upsert_thread(&t2)?;
        self.append_chat_item(
            &t2.id,
            ChatItemKind::UserMessage {
                text: "Verify `LeastLoaded` routing prefers the Mac Studio M4 over Tailscale when local CPU > 80%.".into(),
            },
        )?;

        // Snoozed thread
        let mut t3 = Thread::new(&mobile_proj.id, "iPhone 18 Pro layout audit", claude.clone(), "env-local");
        t3.id = "thread-ios-audit".into();
        t3.snooze(Utc::now() + Duration::hours(3));
        self.upsert_thread(&t3)?;

        // Settled thread
        let mut t4 = Thread::new(&proj.id, "SQLite WAL persistence schema", codex, "env-local");
        t4.id = "thread-sqlite".into();
        t4.settle("All 11 tables migrated with bundled SQLite & round-trip tests passing.");
        self.upsert_thread(&t4)?;

        let local_user = default_username();
        // Linked Environments
        self.upsert_environment(&StoredEnvironment {
            id: "env-local".into(),
            name: "Local MacBook Pro".into(),
            kind: "Local".into(),
            host: "localhost".into(),
            port: 22,
            user: local_user.clone(),
            tags: vec!["macos".into(), "gpui".into(), "xcode".into(), "simctl".into()],
            online: true,
            cpu_pct: 24.0,
            mem_pct: 48.0,
            active_agents: 2,
            latency_ms: 1,
            pinned_project_id: Some(proj.id.clone()),
        })?;
        self.upsert_environment(&StoredEnvironment {
            id: "env-ts-studio".into(),
            name: "studio-m4.tailnet".into(),
            kind: "Tailscale".into(),
            host: "100.88.14.21".into(),
            port: 22,
            user: local_user,
            tags: vec!["macos".into(), "heavy-build".into(), "metal".into()],
            online: true,
            cpu_pct: 12.0,
            mem_pct: 31.0,
            active_agents: 0,
            latency_ms: 11,
            pinned_project_id: None,
        })?;
        self.upsert_environment(&StoredEnvironment {
            id: "env-ssh-gpu".into(),
            name: "dev-rig-linux".into(),
            kind: "Ssh".into(),
            host: "192.168.1.44".into(),
            port: 22,
            user: "builder".into(),
            tags: vec!["linux".into(), "docker".into(), "gpu".into()],
            online: true,
            cpu_pct: 38.0,
            mem_pct: 55.0,
            active_agents: 1,
            latency_ms: 4,
            pinned_project_id: None,
        })?;

        // Running subagents for right-side Buddy
        self.upsert_subagent(&StoredSubagent {
            id: "sub-ui".into(),
            thread_id: t1.id.clone(),
            role: "Glass UI Auditor".into(),
            model: "Gemini 4 Neon".into(),
            env_id: "env-local".into(),
            status: "Running".into(),
            progress_pct: 72,
            last_action: "Checking contrast ratios on blurred obsidian panels".into(),
            elapsed_secs: 18,
        })?;
        self.upsert_subagent(&StoredSubagent {
            id: "sub-rust".into(),
            thread_id: t1.id.clone(),
            role: "Worktree Verifier".into(),
            model: "Claude Sonnet 4.5".into(),
            env_id: "env-ts-studio".into(),
            status: "Running".into(),
            progress_pct: 45,
            last_action: "Validating clean git worktree diff stat".into(),
            elapsed_secs: 9,
        })?;

        // AGY Swarm roster
        self.upsert_swarm_worker(&StoredSwarmWorker {
            id: "sw-glass".into(),
            name: "glass-ui".into(),
            model: "Gemini 4 Neon".into(),
            workspace: "share".into(),
            state: "working".into(),
            brief: "Own GPUI frosted-glass theme, rounded-square rail, and ASCII field".into(),
            updated_at: Utc::now(),
        })?;
        self.upsert_swarm_worker(&StoredSwarmWorker {
            id: "sw-net".into(),
            name: "net-router".into(),
            model: "GPT-5 Codex".into(),
            workspace: "branch".into(),
            state: "waiting".into(),
            brief: "Own Tailscale discovery, SSH config import, and LoadBalancer scoring".into(),
            updated_at: Utc::now(),
        })?;
        self.upsert_swarm_worker(&StoredSwarmWorker {
            id: "sw-qa".into(),
            name: "qa-sentinel".into(),
            model: "Claude Sonnet 4.5".into(),
            workspace: "inherit".into(),
            state: "working".into(),
            brief: "Run `cargo test --workspace` and report regressions to board".into(),
            updated_at: Utc::now(),
        })?;

        // Teamwork Message Board
        self.append_teamwork_post(&StoredTeamworkPost {
            id: Uuid::new_v4().to_string(),
            author: "coordinator".into(),
            mentions: vec!["glass-ui".into(), "net-router".into()],
            group_tag: Some("phase-1".into()),
            body: "@glass-ui @net-router Please keep GPUI shell non-blocking while Tailscale status probes run asynchronously.".into(),
            created_at: Utc::now() - Duration::minutes(6),
        })?;
        self.append_teamwork_post(&StoredTeamworkPost {
            id: Uuid::new_v4().to_string(),
            author: "net-router".into(),
            mentions: vec!["coordinator".into()],
            group_tag: Some("phase-1".into()),
            body: "@coordinator Tailscale JSON parser and LeastLoaded balancer passed unit tests; standing by.".into(),
            created_at: Utc::now() - Duration::minutes(3),
        })?;
        self.append_teamwork_post(&StoredTeamworkPost {
            id: Uuid::new_v4().to_string(),
            author: "glass-ui".into(),
            mentions: vec!["qa-sentinel".into()],
            group_tag: Some("ui".into()),
            body: "@qa-sentinel Wired Context Circles, inline ModelSwitch dividers, and Design Mode attribute chips.".into(),
            created_at: Utc::now() - Duration::minutes(1),
        })?;

        // Automations
        self.upsert_automation(&StoredAutomation {
            id: "auto-nightly-test".into(),
            name: "Nightly Workspace Test & Clippy".into(),
            trigger_kind: "Cron".into(),
            schedule_expr: "0 2 * * *".into(),
            action_kind: "RunShellCommand".into(),
            action_payload: "cargo test --workspace".into(),
            enabled: true,
            last_run_at: Some(Utc::now() - Duration::hours(12)),
            last_status: Some("Succeeded (0 failures)".into()),
        })?;
        self.upsert_automation(&StoredAutomation {
            id: "auto-tailscale-sync".into(),
            name: "Refresh Tailscale & SSH Health".into(),
            trigger_kind: "Interval".into(),
            schedule_expr: "*/5 * * * *".into(),
            action_kind: "SyncEnvironments".into(),
            action_payload: "tailscale status --json".into(),
            enabled: true,
            last_run_at: Some(Utc::now() - Duration::minutes(4)),
            last_status: Some("3 nodes online".into()),
        })?;
        self.upsert_automation(&StoredAutomation {
            id: "auto-build-heal".into(),
            name: "On Build Fail -> Delegate Fixer".into(),
            trigger_kind: "OnBuildFail".into(),
            schedule_expr: "event:build_fail".into(),
            action_kind: "LaunchSubagent".into(),
            action_payload: "Inspect compiler diagnostic and propose minimal patch".into(),
            enabled: false,
            last_run_at: None,
            last_status: None,
        })?;

        // Usage Meters
        self.upsert_usage_meter(&UsageMeter {
            provider: ProviderKind::Agy,
            label: "Antigravity".into(),
            tokens_used: 420_000,
            tokens_limit: 1_000_000,
            cost_usd: 3.15,
            window_label: "5h window".into(),
        })?;
        self.upsert_usage_meter(&UsageMeter {
            provider: ProviderKind::ClaudeCode,
            label: "Claude Code".into(),
            tokens_used: 680_000,
            tokens_limit: 1_000_000,
            cost_usd: 5.40,
            window_label: "daily quota".into(),
        })?;
        self.upsert_usage_meter(&UsageMeter {
            provider: ProviderKind::Codex,
            label: "Codex CLI".into(),
            tokens_used: 195_000,
            tokens_limit: 1_000_000,
            cost_usd: 1.80,
            window_label: "daily quota".into(),
        })?;

        Ok(true)
    }
}

fn escape_like_pattern(query: &str) -> String {
    let mut escaped = String::with_capacity(query.len() + 2);
    escaped.push('%');
    for ch in query.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped.push('%');
    escaped
}

fn chat_item_searchable_text(kind: &ChatItemKind) -> String {
    match kind {
        ChatItemKind::UserMessage { text } => text.clone(),
        ChatItemKind::AssistantMessage {
            text,
            model_display,
            ..
        } => {
            if text.trim().is_empty() {
                model_display.clone()
            } else {
                text.clone()
            }
        }
        ChatItemKind::ModelSwitch {
            from_model,
            to_model,
            note,
            ..
        } => match note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) => format!("Switched {from_model} -> {to_model}: {n}"),
            None => format!("Switched {from_model} -> {to_model}"),
        },
        ChatItemKind::ContextHandoff { packet } => {
            let mut parts = vec![format!(
                "Handoff ({}): {}",
                packet.source_thread_title, packet.goal
            )];
            if !packet.key_decisions.is_empty() {
                parts.push(packet.key_decisions.join("; "));
            }
            if !packet.touched_files.is_empty() {
                parts.push(packet.touched_files.join(", "));
            }
            if !packet.open_next_steps.is_empty() {
                parts.push(packet.open_next_steps.join("; "));
            }
            parts.join(" | ")
        }
        ChatItemKind::TerminalProgress { progress } => {
            let mut parts = vec![progress.command.clone()];
            if !progress.current_step.trim().is_empty() {
                parts.push(progress.current_step.clone());
            }
            if !progress.recent_lines.is_empty() {
                parts.push(progress.recent_lines.join(" "));
            }
            parts.join(" — ")
        }
        ChatItemKind::SubagentEvent {
            role,
            status,
            summary,
            ..
        } => format!("{role} ({status}): {summary}"),
        ChatItemKind::DesignAnnotation {
            url,
            selector,
            attribute_name,
            attribute_value,
            note,
        } => {
            let mut parts = Vec::new();
            if !selector.trim().is_empty() {
                parts.push(selector.trim().to_string());
            }
            if !attribute_name.trim().is_empty() {
                parts.push(format!("{}={}", attribute_name.trim(), attribute_value.trim()));
            }
            if !note.trim().is_empty() {
                parts.push(note.trim().to_string());
            }
            if !url.trim().is_empty() {
                parts.push(url.trim().to_string());
            }
            parts.join(" · ")
        }
        ChatItemKind::ToolCall {
            tool_name,
            summary,
            status,
        } => format!("{tool_name} ({status}): {summary}"),
        ChatItemKind::ApprovalRequest {
            tool_name,
            summary,
            decision,
            subagent_role,
            ..
        } => match subagent_role
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            Some(role) => format!("{role} · {tool_name} ({}): {summary}", decision.label()),
            None => format!("{tool_name} ({}): {summary}", decision.label()),
        },
        ChatItemKind::Checkpoint {
            checkpoint_ref,
            turn_seq,
            files_changed,
            rolled_back,
        } => {
            let suffix = if *rolled_back { " [rolled back]" } else { "" };
            if files_changed.is_empty() {
                format!("Checkpoint #{turn_seq} ({checkpoint_ref}){suffix}")
            } else {
                format!(
                    "Checkpoint #{turn_seq} ({checkpoint_ref}): {}{suffix}",
                    files_changed.join(", ")
                )
            }
        }
        ChatItemKind::ReviewComment {
            file_path,
            start_line,
            end_line,
            comment,
        } => format!("{file_path}:{start_line}-{end_line}: {comment}"),
    }
}

fn build_clean_snippet(text: &str, query: &str, max_chars: usize) -> String {
    let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = normalized.chars().collect();
    if chars.len() <= max_chars {
        return normalized;
    }

    let query_lower = query.to_lowercase();
    let norm_lower = normalized.to_lowercase();
    let match_char_idx = norm_lower
        .find(&query_lower)
        .map(|byte_idx| norm_lower[..byte_idx].chars().count());

    let start = match match_char_idx {
        Some(idx) => {
            let lead = max_chars / 3;
            idx.saturating_sub(lead)
                .min(chars.len().saturating_sub(max_chars))
        }
        None => 0,
    };
    let end = (start + max_chars).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    let slice: String = chars[start..end].iter().collect();
    out.push_str(slice.trim());
    if end < chars.len() {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_seed_and_crud() {
        let store = AthenaStore::open_in_memory().unwrap();
        assert!(store.seed_demo_workspace_if_empty("/tmp/athena").unwrap());
        assert!(!store.seed_demo_workspace_if_empty("/tmp/athena").unwrap());

        let projects = store.list_projects().unwrap();
        assert_eq!(projects.len(), 2);

        let threads = store.list_threads(Some("proj-athena")).unwrap();
        assert_eq!(threads.len(), 3);

        let items = store.list_chat_items("thread-glass-shell").unwrap();
        assert_eq!(items.len(), 4);

        let envs = store.list_environments().unwrap();
        assert_eq!(envs.len(), 3);

        let posts = store.list_teamwork_posts().unwrap();
        assert_eq!(posts.len(), 3);

        let msg = QueuedMessage {
            id: Uuid::new_v4().to_string(),
            thread_id: "thread-glass-shell".into(),
            prompt: "Also add Cmd+J terminal shortcut".into(),
            mode: FollowUpMode::Queue,
            created_at: Utc::now(),
            dispatched: false,
        };
        store.enqueue_follow_up(&msg).unwrap();
        let pending = store.list_pending_follow_ups("thread-glass-shell").unwrap();
        assert_eq!(pending.len(), 1);
        store.mark_follow_up_dispatched(&msg.id).unwrap();
        assert!(
            store
                .list_pending_follow_ups("thread-glass-shell")
                .unwrap()
                .is_empty()
        );

        // Phase 2 store checks: kv_settings, usage delta, delete helpers
        store.set_setting("ascii_preset", "Circuit").unwrap();
        assert_eq!(store.get_setting("ascii_preset").unwrap().as_deref(), Some("Circuit"));

        store.record_usage_delta(ProviderKind::Agy, 5_000, 0.25).unwrap();
        let meters = store.list_usage_meters().unwrap();
        let agy_meter = meters.iter().find(|m| m.provider == ProviderKind::Agy).unwrap();
        assert_eq!(agy_meter.tokens_used, 425_000);

        store.delete_automation("auto-nightly-test").unwrap();
        assert_eq!(store.list_automations().unwrap().len(), 2);

        store.clear_demo_data().unwrap();
        assert!(store.list_projects().unwrap().is_empty());
    }

    #[test]
    fn checkpoints_reviews_approvals_and_crash_recovery() {
        let store = AthenaStore::open_in_memory().unwrap();
        let mut t = Thread::new(
            "p1",
            "Multi-provider test",
            ModelRef::default_catalog().remove(0),
            "env-local",
        );
        t.permission_mode = PermissionMode::Supervised;
        t.set_conversation_id_for(ProviderKind::Agy, "agy-conv-1");
        t.set_conversation_id_for(ProviderKind::ClaudeCode, "claude-conv-2");
        t.mark_provider_seen_seq(ProviderKind::Agy, 7);
        store.upsert_thread(&t).unwrap();

        let loaded = store.get_thread(&t.id).unwrap().unwrap();
        assert_eq!(loaded.permission_mode, PermissionMode::Supervised);
        assert_eq!(
            loaded.conversation_id_for(ProviderKind::ClaudeCode).as_deref(),
            Some("claude-conv-2")
        );
        assert_eq!(loaded.last_seen_seq_for(ProviderKind::Agy), 7);

        let cp = StoredCheckpoint {
            id: "cp-1".into(),
            thread_id: t.id.clone(),
            turn_seq: 1,
            git_ref: "refs/athena/checkpoints/t1/1".into(),
            cwd: "/tmp/repo".into(),
            files_changed: vec!["src/main.rs".into()],
            rolled_back: false,
            created_at: Utc::now(),
        };
        store.upsert_checkpoint(&cp).unwrap();
        assert_eq!(store.list_checkpoints(&t.id).unwrap().len(), 1);
        store.mark_checkpoint_rolled_back(&cp.git_ref).unwrap();
        assert!(store.list_checkpoints(&t.id).unwrap()[0].rolled_back);

        let rc = StoredReviewComment {
            id: "rc-1".into(),
            thread_id: t.id.clone(),
            file_path: "src/lib.rs".into(),
            start_line: 10,
            end_line: 15,
            comment: "Avoid unwrap here".into(),
            dispatched: false,
            created_at: Utc::now(),
        };
        store.save_review_comment(&rc).unwrap();
        assert_eq!(store.list_pending_review_comments(&t.id).unwrap().len(), 1);
        assert_eq!(store.mark_review_comments_dispatched(&t.id).unwrap(), 1);
        assert!(store.list_pending_review_comments(&t.id).unwrap().is_empty());

        store
            .upsert_subagent(&StoredSubagent {
                id: "live-sub-crash".into(),
                thread_id: t.id.clone(),
                role: "Auditor".into(),
                model: "Gemini".into(),
                env_id: "env-local".into(),
                status: "Running".into(),
                progress_pct: 40,
                last_action: "scanning".into(),
                elapsed_secs: 5,
            })
            .unwrap();
        store
            .upsert_approval_request(&StoredApprovalRequest {
                id: "apr-1".into(),
                thread_id: t.id.clone(),
                tool_name: "shell".into(),
                summary: "rm -rf build".into(),
                options: vec!["Allow".into(), "Deny".into()],
                decision: ApprovalDecision::Pending,
                subagent_role: None,
                created_at: Utc::now(),
                resolved_at: None,
            })
            .unwrap();
        let report = store.recover_orphaned_runtime_state().unwrap();
        assert_eq!(report.retired_subagents, 1);
        assert_eq!(report.settled_approvals, 1);
    }

    #[test]
    fn workflow_runs_crud_and_recovery() {
        let store = AthenaStore::open_in_memory().unwrap();
        let t0 = Utc::now() - Duration::minutes(10);
        let t1 = Utc::now() - Duration::minutes(5);
        let t2 = Utc::now();

        let waiting_status = r#"{"WaitingForApproval":{"step_id":"gate-1","title":"Deploy?","choices":["Approve","Reject"]}}"#.to_string();
        let checkpoints = r#"[{"step_id":"build","output":"ok","completed_at":"2026-12-01T00:00:00Z"}]"#.to_string();

        let run_waiting = StoredWorkflowRun {
            id: "wfrun-waiting".into(),
            workflow_id: "wf-deploy".into(),
            name: "Deploy Pipeline".into(),
            version: 1,
            status_json: waiting_status.clone(),
            completed_steps_json: checkpoints.clone(),
            current_step_index: 1,
            created_at: t0,
            updated_at: t1,
        };
        let run_running = StoredWorkflowRun {
            id: "wfrun-running".into(),
            workflow_id: "wf-test".into(),
            name: "Nightly CI".into(),
            version: 2,
            status_json: r#""Running""#.into(),
            completed_steps_json: checkpoints.clone(),
            current_step_index: 2,
            created_at: t0,
            updated_at: t2,
        };

        store.upsert_workflow_run(&run_waiting).unwrap();
        store.upsert_workflow_run(&run_running).unwrap();

        assert!(store.get_workflow_run("missing").unwrap().is_none());
        let fetched = store.get_workflow_run("wfrun-waiting").unwrap().unwrap();
        assert_eq!(fetched.name, "Deploy Pipeline");
        assert_eq!(fetched.version, 1);
        assert_eq!(fetched.current_step_index, 1);
        assert_eq!(fetched.status_json, waiting_status);

        // Update existing run via upsert
        let mut updated_waiting = run_waiting.clone();
        updated_waiting.version = 3;
        updated_waiting.name = "Deploy Pipeline v3".into();
        store.upsert_workflow_run(&updated_waiting).unwrap();
        assert_eq!(
            store.get_workflow_run("wfrun-waiting").unwrap().unwrap().version,
            3
        );

        // List ordered by updated_at DESC and respects limit
        let listed = store.list_workflow_runs(10).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, "wfrun-running");
        assert_eq!(listed[1].id, "wfrun-waiting");

        let limited = store.list_workflow_runs(1).unwrap();
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].id, "wfrun-running");

        // Startup recovery: WaitingForApproval stays intact; Running becomes Pending without losing checkpoints
        store.recover_orphaned_runtime_state().unwrap();

        let after_waiting = store.get_workflow_run("wfrun-waiting").unwrap().unwrap();
        assert_eq!(after_waiting.status_json, waiting_status);
        assert_eq!(after_waiting.completed_steps_json, checkpoints);
        assert_eq!(after_waiting.current_step_index, 1);

        let after_running = store.get_workflow_run("wfrun-running").unwrap().unwrap();
        assert_eq!(after_running.status_json, r#""Pending""#);
        assert_eq!(after_running.completed_steps_json, checkpoints);
        assert_eq!(after_running.current_step_index, 2);

        // Delete
        store.delete_workflow_run("wfrun-waiting").unwrap();
        assert!(store.get_workflow_run("wfrun-waiting").unwrap().is_none());
        assert_eq!(store.list_workflow_runs(10).unwrap().len(), 1);
    }

    #[test]
    fn search_transcripts_across_kinds_and_projects() {
        let store = AthenaStore::open_in_memory().unwrap();
        let model = ModelRef::default_catalog().remove(0);

        let mut t_alpha = Thread::new("proj-alpha", "Refactor auth token cache", model.clone(), "env-local");
        t_alpha.id = "thread-alpha".into();
        store.upsert_thread(&t_alpha).unwrap();

        let mut t_beta = Thread::new("proj-beta", "Mobile offline sync", model.clone(), "env-local");
        t_beta.id = "thread-beta".into();
        store.upsert_thread(&t_beta).unwrap();

        let mut t_title_only = Thread::new("proj-alpha", "Quantum ledger migration", model, "env-local");
        t_title_only.id = "thread-title-only".into();
        store.upsert_thread(&t_title_only).unwrap();

        store
            .append_chat_item(
                &t_alpha.id,
                ChatItemKind::UserMessage {
                    text: "Please inspect the quantum cache invalidation path.".into(),
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &t_alpha.id,
                ChatItemKind::AssistantMessage {
                    text: "Found a stale TTL bug in the Quantum cache loader.".into(),
                    model_display: "Gemini 4 Neon".into(),
                    tokens: 420,
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &t_alpha.id,
                ChatItemKind::ReviewComment {
                    file_path: "src/cache.rs".into(),
                    start_line: 42,
                    end_line: 48,
                    comment: "Avoid panicking when quantum key expires".into(),
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &t_alpha.id,
                ChatItemKind::ToolCall {
                    tool_name: "cargo_test".into(),
                    summary: "Ran quantum unit tests".into(),
                    status: "ok".into(),
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &t_alpha.id,
                ChatItemKind::DesignAnnotation {
                    url: "http://localhost:3000/dashboard".into(),
                    selector: ".quantum-badge".into(),
                    attribute_name: "color".into(),
                    attribute_value: "#38bdf8".into(),
                    note: "Increase contrast for dark mode".into(),
                },
            )
            .unwrap();
        store
            .append_chat_item(
                &t_beta.id,
                ChatItemKind::UserMessage {
                    text: "Sync quantum state across devices".into(),
                },
            )
            .unwrap();

        // Cross-project search (case-insensitive)
        let all_hits = store.search_transcripts("QUANTUM", None, 20).unwrap();
        // 5 items in thread-alpha + 1 item in thread-beta + 1 title-only hit for thread-title-only
        assert_eq!(all_hits.len(), 7);
        for hit in &all_hits {
            assert!(
                !hit.snippet.contains('{') && !hit.snippet.contains('}'),
                "snippet leaked raw JSON braces: {}",
                hit.snippet
            );
            assert!(
                hit.snippet.to_lowercase().contains("quantum"),
                "snippet did not contain query: {}",
                hit.snippet
            );
        }

        // Project filtering
        let beta_hits = store
            .search_transcripts("quantum", Some("proj-beta"), 20)
            .unwrap();
        assert_eq!(beta_hits.len(), 1);
        assert_eq!(beta_hits[0].thread_id, "thread-beta");
        assert_eq!(beta_hits[0].thread_title, "Mobile offline sync");

        // Verify ReviewComment snippet format
        let review_hits = store
            .search_transcripts("panicking", Some("proj-alpha"), 10)
            .unwrap();
        assert_eq!(review_hits.len(), 1);
        assert!(review_hits[0].snippet.contains("src/cache.rs:42-48"));
        assert!(review_hits[0].snippet.contains("Avoid panicking"));

        // Verify title-only thread match
        let title_hits = store
            .search_transcripts("ledger migration", Some("proj-alpha"), 10)
            .unwrap();
        assert_eq!(title_hits.len(), 1);
        assert_eq!(title_hits[0].thread_id, "thread-title-only");
        assert_eq!(title_hits[0].snippet, "Quantum ledger migration");

        // Verify JSON variant/field names do not trigger false positives
        let json_key_hits = store.search_transcripts("UserMessage", None, 10).unwrap();
        assert!(json_key_hits.is_empty());

        // Verify limit clamping (limit = 0 clamps to 1)
        let clamped = store.search_transcripts("quantum", None, 0).unwrap();
        assert_eq!(clamped.len(), 1);

        // Verify empty query returns no hits
        assert!(store.search_transcripts("   ", None, 10).unwrap().is_empty());
    }

    #[test]
    fn list_chat_items_page_pagination() {
        let store = AthenaStore::open_in_memory().unwrap();
        let model = ModelRef::default_catalog().remove(0);
        let mut t = Thread::new("proj-page", "Long thread", model, "env-local");
        t.id = "thread-page".into();
        store.upsert_thread(&t).unwrap();

        // Empty thread
        let (empty, has_more) = store.list_chat_items_page(&t.id, None, 3).unwrap();
        assert!(empty.is_empty());
        assert!(!has_more);

        for i in 1..=7 {
            store
                .append_chat_item(
                    &t.id,
                    ChatItemKind::UserMessage {
                        text: format!("Message #{i}"),
                    },
                )
                .unwrap();
        }

        // Page 1: newest 3 items in chronological order [5, 6, 7], has_more = true
        let (page1, more1) = store.list_chat_items_page(&t.id, None, 3).unwrap();
        let seqs1: Vec<i64> = page1.iter().map(|i| i.seq).collect();
        assert_eq!(seqs1, vec![5, 6, 7]);
        assert!(more1);

        // Page 2: older 3 items before seq 5 -> [2, 3, 4], has_more = true
        let (page2, more2) = store.list_chat_items_page(&t.id, Some(5), 3).unwrap();
        let seqs2: Vec<i64> = page2.iter().map(|i| i.seq).collect();
        assert_eq!(seqs2, vec![2, 3, 4]);
        assert!(more2);

        // Page 3: remaining item before seq 2 -> [1], has_more = false
        let (page3, more3) = store.list_chat_items_page(&t.id, Some(2), 3).unwrap();
        let seqs3: Vec<i64> = page3.iter().map(|i| i.seq).collect();
        assert_eq!(seqs3, vec![1]);
        assert!(!more3);

        // Before seq 1 -> empty, has_more = false
        let (page4, more4) = store.list_chat_items_page(&t.id, Some(1), 3).unwrap();
        assert!(page4.is_empty());
        assert!(!more4);

        // Exact fit -> all 7 items, has_more = false
        let (all_exact, more_exact) = store.list_chat_items_page(&t.id, None, 7).unwrap();
        assert_eq!(all_exact.len(), 7);
        assert_eq!(all_exact.first().unwrap().seq, 1);
        assert_eq!(all_exact.last().unwrap().seq, 7);
        assert!(!more_exact);
    }
}
