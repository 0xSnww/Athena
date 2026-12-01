use crate::McpServer;
use athena_browser::DeviceEmulatorManager;
use athena_core::{
    ChatItemKind, FollowUpMode, ModelRef, PermissionMode, QueuedMessage, Thread, ThreadStatus,
};
use athena_git::GitWorktreeManager;
use athena_store::{StoredSubagent, StoredTeamworkPost};
use athena_swarm::{SwarmExecutionEngine, TeamworkPost};
use chrono::Utc;
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

pub enum ToolDispatchError {
    UnknownTool(String),
    ExecutionError(String),
}

/// Returns MCP `tools/list` schema definitions for all built-in Athena ADE tools.
pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "athena_thread_list",
            "description": "List Athena ADE conversation threads, optionally filtered by project_id and/or status_filter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project_id": {
                        "type": "string",
                        "description": "Optional project ID to filter threads by."
                    },
                    "status_filter": {
                        "type": "string",
                        "description": "Optional status filter: active, attention, needs_attention, snoozed, settled, archived, or inbox."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_thread_read",
            "description": "Read a thread's metadata and paginated chat timeline items (enables agents to retrieve omitted handoff history on demand).",
            "inputSchema": {
                "type": "object",
                "required": ["thread_id"],
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "ID of the Athena thread to read."
                    },
                    "after_seq": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Only return chat items with sequence number strictly greater than after_seq (default 0)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 500,
                        "description": "Maximum number of chat items to return in this page (default 50, max 500)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_thread_launch",
            "description": "Create and persist a new Athena thread, optionally allocating an isolated Git worktree and applying a clamped permission mode.",
            "inputSchema": {
                "type": "object",
                "required": ["project_id", "title"],
                "properties": {
                    "project_id": {
                        "type": "string",
                        "description": "Owning project ID."
                    },
                    "title": {
                        "type": "string",
                        "description": "Human-readable title for the new thread."
                    },
                    "create_worktree": {
                        "type": "boolean",
                        "description": "If true, creates an isolated `.athena-worktrees/<slug>` Git worktree for the thread."
                    },
                    "base_branch": {
                        "type": "string",
                        "description": "Optional base branch/ref when creating a worktree."
                    },
                    "permission_mode": {
                        "type": "string",
                        "enum": ["Supervised", "Auto-accept edits", "Auto", "Full access"],
                        "description": "Requested permission mode, clamped to the server's max_permission_mode ceiling."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_thread_send",
            "description": "Send a follow-up prompt to an existing thread in either 'steer' (mid-turn redirect) or 'queue' (after active turn) mode.",
            "inputSchema": {
                "type": "object",
                "required": ["thread_id", "prompt"],
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Target thread ID."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Prompt text to steer or enqueue."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["steer", "queue"],
                        "description": "Follow-up delivery mode ('steer' or 'queue'). Defaults to the thread's configured follow_up_mode."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_delegate_task",
            "description": "Delegate a scoped subtask to a subagent, registering it in AthenaStore and appending an inline SubagentEvent to the thread timeline.",
            "inputSchema": {
                "type": "object",
                "required": ["thread_id", "role", "prompt"],
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Parent thread ID."
                    },
                    "role": {
                        "type": "string",
                        "description": "Short role title for the subagent (e.g. 'Security Auditor')."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Actionable instructions for the delegated subagent."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model display name or ID (defaults to the thread's active model)."
                    },
                    "permission_mode": {
                        "type": "string",
                        "enum": ["Supervised", "Auto-accept edits", "Auto", "Full access"],
                        "description": "Requested permission mode, clamped to the server's max_permission_mode ceiling."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_worktree_list",
            "description": "List Git worktrees for the active repository or an explicit repo_path.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo_path": {
                        "type": "string",
                        "description": "Optional path inside a Git repository (defaults to server repo_root)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_worktree_create",
            "description": "Create an isolated Git worktree under `.athena-worktrees/<slug>` on branch `athena/<slug>`.",
            "inputSchema": {
                "type": "object",
                "required": ["slug"],
                "properties": {
                    "slug": {
                        "type": "string",
                        "description": "Slug used for the worktree directory and branch name."
                    },
                    "base_branch": {
                        "type": "string",
                        "description": "Optional base branch or commit ref."
                    },
                    "repo_path": {
                        "type": "string",
                        "description": "Optional path inside a Git repository (defaults to server repo_root)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_teamwork_post",
            "description": "Append a message to the Teamwork Message Board, automatically extracting `@mentions`.",
            "inputSchema": {
                "type": "object",
                "required": ["author", "body"],
                "properties": {
                    "author": {
                        "type": "string",
                        "description": "Author handle (e.g. 'coordinator' or worker name)."
                    },
                    "body": {
                        "type": "string",
                        "description": "Message body; `@worker` or `@all` mentions are extracted automatically."
                    },
                    "group_tag": {
                        "type": "string",
                        "description": "Optional group or phase tag (e.g. 'phase-1')."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_browser_inspect",
            "description": "Return saved in-app browser Design Mode DOM annotations attached to a thread.",
            "inputSchema": {
                "type": "object",
                "required": ["thread_id"],
                "properties": {
                    "thread_id": {
                        "type": "string",
                        "description": "Thread ID whose Design Mode annotations should be returned."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_device_list",
            "description": "List available local iOS Simulators (`xcrun simctl`) and Android emulators (`adb`).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
    ]
}

pub async fn dispatch_tool(
    server: &McpServer,
    name: &str,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    match name {
        "athena_thread_list" => handle_thread_list(server, args),
        "athena_thread_read" => handle_thread_read(server, args),
        "athena_thread_launch" => handle_thread_launch(server, args).await,
        "athena_thread_send" => handle_thread_send(server, args),
        "athena_delegate_task" => handle_delegate_task(server, args),
        "athena_worktree_list" => handle_worktree_list(server, args).await,
        "athena_worktree_create" => handle_worktree_create(server, args).await,
        "athena_teamwork_post" => handle_teamwork_post(server, args),
        "athena_browser_inspect" => handle_browser_inspect(server, args),
        "athena_device_list" => handle_device_list().await,
        other => Err(ToolDispatchError::UnknownTool(other.to_string())),
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolDispatchError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Missing required string argument '{key}'"))
        })
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_permission_mode(raw: &str) -> Result<PermissionMode, ToolDispatchError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "supervised" => Ok(PermissionMode::Supervised),
        "auto-accept edits" | "auto_accept_edits" | "autoacceptedits" | "auto-edits"
        | "auto_edits" => Ok(PermissionMode::AutoAcceptEdits),
        "auto" => Ok(PermissionMode::Auto),
        "full access" | "full_access" | "fullaccess" => Ok(PermissionMode::FullAccess),
        _ => Err(ToolDispatchError::ExecutionError(format!(
            "Invalid permission_mode '{raw}'. Expected one of: Supervised, Auto-accept edits, Auto, Full access"
        ))),
    }
}

fn matches_status_filter(status: &ThreadStatus, filter: &str) -> bool {
    match filter.trim().to_ascii_lowercase().as_str() {
        "inbox" => status.is_inbox_visible(),
        "active" => matches!(status, ThreadStatus::Active),
        "attention" | "needs_attention" | "needs-attention" | "needsattention" => {
            matches!(status, ThreadStatus::NeedsAttention)
        }
        "snoozed" => matches!(status, ThreadStatus::Snoozed { .. }),
        "settled" => matches!(status, ThreadStatus::Settled { .. }),
        "archived" => matches!(status, ThreadStatus::Archived),
        other => status.label().eq_ignore_ascii_case(other),
    }
}

fn handle_thread_list(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let project_id = optional_str(args, "project_id");
    let status_filter = optional_str(args, "status_filter");

    let mut threads = server
        .store
        .list_threads(project_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to list threads: {e}")))?;

    if let Some(filter) = status_filter {
        threads.retain(|t| matches_status_filter(&t.status, filter));
    }

    let count = threads.len();
    Ok(json!({
        "threads": threads,
        "count": count
    }))
}

fn handle_thread_read(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let thread_id = required_str(args, "thread_id")?;
    let after_seq = args
        .get("after_seq")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .max(0);
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 500))
        .unwrap_or(50);

    let thread = server
        .store
        .get_thread(thread_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to read thread: {e}")))?
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Thread not found: {thread_id}"))
        })?;

    let all_items = server
        .store
        .list_chat_items(thread_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to read chat items: {e}")))?;
    let total_items = all_items.len();

    let filtered: Vec<_> = all_items
        .into_iter()
        .filter(|item| item.seq > after_seq)
        .collect();
    let total_after_cursor = filtered.len();
    let items: Vec<_> = filtered.into_iter().take(limit).collect();
    let returned_count = items.len();
    let has_more = total_after_cursor > returned_count;
    let next_after_seq = items.last().map(|i| i.seq);

    Ok(json!({
        "thread": {
            "id": thread.id,
            "project_id": thread.project_id,
            "title": thread.title,
            "status": thread.status,
            "worktree_path": thread.worktree_path,
            "worktree_branch": thread.worktree_branch,
            "permission_mode": thread.permission_mode.label(),
            "active_model": thread.active_model,
            "updated_at": thread.updated_at,
        },
        "items": items,
        "total_items": total_items,
        "returned_count": returned_count,
        "after_seq": after_seq,
        "has_more": has_more,
        "next_after_seq": next_after_seq,
    }))
}

async fn handle_thread_launch(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let project_id = required_str(args, "project_id")?.to_string();
    let title = required_str(args, "title")?.to_string();
    let create_worktree = args
        .get("create_worktree")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let base_branch = optional_str(args, "base_branch").map(str::to_string);

    let requested_mode = match optional_str(args, "permission_mode") {
        Some(raw) => parse_permission_mode(raw)?,
        None => server.auth.max_permission_mode,
    };
    let effective_mode = requested_mode.clamp_to_ceiling(server.auth.max_permission_mode);
    let clamped = effective_mode != requested_mode;

    let default_model = ModelRef::default_catalog()
        .into_iter()
        .next()
        .ok_or_else(|| ToolDispatchError::ExecutionError("Model catalog is empty".into()))?;
    let mut thread = Thread::new(&project_id, &title, default_model, "env-local");
    thread.permission_mode = effective_mode;

    if create_worktree {
        let project_root = server
            .store
            .list_projects()
            .ok()
            .and_then(|projects| {
                projects
                    .into_iter()
                    .find(|p| p.id == project_id)
                    .map(|p| PathBuf::from(p.root_path))
            })
            .filter(|p| p.exists() && GitWorktreeManager::is_git_repo(p))
            .unwrap_or_else(|| server.repo_root.clone());

        let slug = title.clone();
        let base = base_branch.clone();
        let wt = tokio::task::spawn_blocking(move || {
            GitWorktreeManager::create_chat_worktree(&project_root, &slug, base.as_deref())
        })
        .await
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Worktree task failed: {e}")))?
        .map_err(|e| {
            ToolDispatchError::ExecutionError(format!("Failed to create worktree: {e}"))
        })?;

        thread.worktree_path = Some(wt.path);
        thread.worktree_branch = wt.branch;
    }

    server
        .store
        .upsert_thread(&thread)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to persist thread: {e}")))?;

    Ok(json!({
        "thread": thread,
        "requested_permission_mode": requested_mode.label(),
        "effective_permission_mode": effective_mode.label(),
        "clamped": clamped,
    }))
}

fn handle_thread_send(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let thread_id = required_str(args, "thread_id")?;
    let prompt = required_str(args, "prompt")?;

    let thread = server
        .store
        .get_thread(thread_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to look up thread: {e}")))?
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Thread not found: {thread_id}"))
        })?;

    let mode = match optional_str(args, "mode") {
        Some(m) if m.eq_ignore_ascii_case("steer") => FollowUpMode::Steer,
        Some(m) if m.eq_ignore_ascii_case("queue") => FollowUpMode::Queue,
        Some(other) => {
            return Err(ToolDispatchError::ExecutionError(format!(
                "Invalid mode '{other}'. Expected 'steer' or 'queue'"
            )));
        }
        None => thread.follow_up_mode,
    };

    let queued = QueuedMessage {
        id: Uuid::new_v4().to_string(),
        thread_id: thread.id.clone(),
        prompt: prompt.to_string(),
        mode,
        created_at: Utc::now(),
        dispatched: false,
    };

    server
        .store
        .enqueue_follow_up(&queued)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to enqueue prompt: {e}")))?;

    let pending_count = server
        .store
        .list_pending_follow_ups(&thread.id)
        .map(|v| v.len())
        .unwrap_or(1);

    Ok(json!({
        "queued_message": queued,
        "mode": mode.label().to_ascii_lowercase(),
        "pending_count": pending_count,
    }))
}

fn handle_delegate_task(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let thread_id = required_str(args, "thread_id")?;
    let role = required_str(args, "role")?;
    let prompt = required_str(args, "prompt")?;
    let model_opt = optional_str(args, "model");

    let thread = server
        .store
        .get_thread(thread_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to look up thread: {e}")))?
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Thread not found: {thread_id}"))
        })?;

    let requested_mode = match optional_str(args, "permission_mode") {
        Some(raw) => parse_permission_mode(raw)?,
        None => thread.permission_mode,
    };
    let effective_mode = requested_mode.clamp_to_ceiling(server.auth.max_permission_mode);
    let clamped = effective_mode != requested_mode;

    let resolved_model = match model_opt {
        Some(m) => SwarmExecutionEngine::resolve_model_by_name(m),
        None => thread.active_model.clone(),
    };

    let subagent_id = format!("sub-{}", Uuid::new_v4());
    let prompt_preview: String = prompt.chars().take(120).collect();

    let stored = StoredSubagent {
        id: subagent_id.clone(),
        thread_id: thread.id.clone(),
        role: role.to_string(),
        model: resolved_model.display_name.clone(),
        env_id: thread.env_id.clone(),
        status: "Queued".into(),
        progress_pct: 5,
        last_action: format!(
            "Delegated [{}]: {}",
            effective_mode.short_label(),
            prompt_preview
        ),
        elapsed_secs: 0,
    };

    server.store.upsert_subagent(&stored).map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to register subagent: {e}"))
    })?;

    let event_item = server
        .store
        .append_chat_item(
            &thread.id,
            ChatItemKind::SubagentEvent {
                subagent_id: subagent_id.clone(),
                role: role.to_string(),
                status: "Spawned".into(),
                summary: format!(
                    "Delegated to {} [{}]: {}",
                    resolved_model.display_name,
                    effective_mode.short_label(),
                    prompt_preview
                ),
            },
        )
        .map_err(|e| {
            ToolDispatchError::ExecutionError(format!("Failed to record SubagentEvent: {e}"))
        })?;

    Ok(json!({
        "subagent": stored,
        "chat_item_id": event_item.id,
        "chat_item_seq": event_item.seq,
        "requested_permission_mode": requested_mode.label(),
        "effective_permission_mode": effective_mode.label(),
        "clamped": clamped,
    }))
}

async fn handle_worktree_list(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let repo_path = optional_str(args, "repo_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.repo_root.clone());
    let path_display = repo_path.display().to_string();

    let worktrees = tokio::task::spawn_blocking(move || GitWorktreeManager::list_worktrees(&repo_path))
        .await
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Worktree list task failed: {e}")))?
        .map_err(|e| {
            ToolDispatchError::ExecutionError(format!("Failed to list worktrees: {e}"))
        })?;

    let count = worktrees.len();
    Ok(json!({
        "repo_path": path_display,
        "worktrees": worktrees,
        "count": count,
    }))
}

async fn handle_worktree_create(
    server: &McpServer,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    let slug = required_str(args, "slug")?.to_string();
    let base_branch = optional_str(args, "base_branch").map(str::to_string);
    let repo_path = optional_str(args, "repo_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.repo_root.clone());

    let worktree = tokio::task::spawn_blocking(move || {
        GitWorktreeManager::create_chat_worktree(&repo_path, &slug, base_branch.as_deref())
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("Worktree create task failed: {e}")))?
    .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to create worktree: {e}")))?;

    Ok(json!({
        "worktree": worktree,
    }))
}

fn handle_teamwork_post(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let author = required_str(args, "author")?;
    let body = required_str(args, "body")?;
    let group_tag = optional_str(args, "group_tag").map(str::to_string);

    let post = TeamworkPost::new(author, group_tag, body);
    let stored = StoredTeamworkPost {
        id: post.id,
        author: post.author,
        mentions: post.mentions,
        group_tag: post.group_tag,
        body: post.body,
        created_at: post.created_at,
    };

    server.store.append_teamwork_post(&stored).map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to append teamwork post: {e}"))
    })?;

    Ok(json!({
        "post": stored,
    }))
}

fn handle_browser_inspect(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let thread_id = required_str(args, "thread_id")?;
    let annotations = server
        .store
        .list_design_annotations(thread_id)
        .map_err(|e| {
            ToolDispatchError::ExecutionError(format!("Failed to list design annotations: {e}"))
        })?;
    let count = annotations.len();

    Ok(json!({
        "thread_id": thread_id,
        "annotations": annotations,
        "count": count,
    }))
}

async fn handle_device_list() -> Result<Value, ToolDispatchError> {
    let devices = tokio::task::spawn_blocking(DeviceEmulatorManager::list_all)
        .await
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Device discovery failed: {e}")))?;
    let count = devices.len();

    Ok(json!({
        "devices": devices,
        "count": count,
    }))
}
