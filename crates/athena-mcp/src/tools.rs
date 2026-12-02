use crate::{DelegatedTaskRequest, DelegatedTaskStatus, McpServer};
use athena_agents::{CliDetector, ModelManifest};
use athena_automation::{
    WorkflowDefinition, WorkflowEngine, WorkflowRun, WorkflowRunStatus, WorkflowStep,
    WorkflowStepCheckpoint, WorkflowStepKind,
};
use athena_browser::{DeviceEmulatorManager, PreviewCommand, PreviewResponse};
use athena_core::{
    ChatItemKind, FollowUpMode, ModelRef, PermissionMode, QueuedMessage, Thread, ThreadStatus,
};
use athena_git::{ForgeManager, GitWorktreeManager};
use athena_store::{StoredSubagent, StoredTeamworkPost, StoredWorkflowRun};
use athena_swarm::{SwarmExecutionEngine, TeamworkPost};
use chrono::Utc;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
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
            "description": "Delegate a scoped subtask to a subagent, optionally executing it live in sync or async mode with isolated Git worktree support.",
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
                    },
                    "isolation": {
                        "type": "string",
                        "enum": ["inherit", "worktree"],
                        "description": "Workspace isolation strategy: 'inherit' (default) shares workspace; 'worktree' allocates an isolated Git worktree."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["async", "sync"],
                        "description": "Execution mode: 'async' (default) returns immediately with task_id; 'sync' waits for completion and returns output."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_task_status",
            "description": "Inspect live progress, status, worktree path, and output of a delegated subagent task.",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": {
                    "task_id": {
                        "type": "string",
                        "description": "Delegated subagent task ID returned by athena_delegate_task."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_task_cancel",
            "description": "Cancel a running delegated subagent task and update AthenaStore.",
            "inputSchema": {
                "type": "object",
                "required": ["task_id"],
                "properties": {
                    "task_id": {
                        "type": "string",
                        "description": "Delegated subagent task ID to cancel."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_orchestrator_capabilities",
            "description": "Discover installed local agent CLIs, available bundled models, linked environments, browser/device tool availability, and the server's max permission mode.",
            "inputSchema": {
                "type": "object",
                "properties": {},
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
            "name": "athena_preview_status",
            "description": "Inspect the embedded Athena browser preview status (URL, title, tab count, design mode, and whether the user holds Take Control).",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_preview_navigate",
            "description": "Navigate the embedded Athena browser preview to a target URL (respects user Take Control).",
            "inputSchema": {
                "type": "object",
                "required": ["url"],
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Target URL to load in the embedded browser preview."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_preview_click",
            "description": "Click a DOM element matching a CSS selector in the embedded browser preview (respects user Take Control).",
            "inputSchema": {
                "type": "object",
                "required": ["selector"],
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "CSS selector for the element to click."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_preview_type",
            "description": "Type text into an input, textarea, or contenteditable element matching a CSS selector in the embedded browser preview (respects user Take Control).",
            "inputSchema": {
                "type": "object",
                "required": ["selector", "text"],
                "properties": {
                    "selector": {
                        "type": "string",
                        "description": "CSS selector for the target input element."
                    },
                    "text": {
                        "type": "string",
                        "description": "Text value to type into the element."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_preview_eval",
            "description": "Evaluate a JavaScript expression in the embedded browser preview and return its serialized result (respects user Take Control).",
            "inputSchema": {
                "type": "object",
                "required": ["script"],
                "properties": {
                    "script": {
                        "type": "string",
                        "description": "JavaScript code or expression to evaluate."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_preview_snapshot",
            "description": "Capture a structured accessibility and interactive-element DOM snapshot of the embedded browser preview (respects user Take Control).",
            "inputSchema": {
                "type": "object",
                "properties": {},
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
        json!({
            "name": "athena_device_boot",
            "description": "Boot an iOS Simulator by UDID and wait until it is ready.",
            "inputSchema": {
                "type": "object",
                "required": ["udid"],
                "properties": {
                    "udid": {
                        "type": "string",
                        "description": "UDID of the iOS Simulator to boot (from athena_device_list)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_device_open_url",
            "description": "Open a URL inside a booted iOS Simulator.",
            "inputSchema": {
                "type": "object",
                "required": ["udid", "url"],
                "properties": {
                    "udid": {
                        "type": "string",
                        "description": "UDID of the target iOS Simulator."
                    },
                    "url": {
                        "type": "string",
                        "description": "URL or deep link to open in the simulator."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_device_screenshot",
            "description": "Capture a PNG screenshot from a booted iOS Simulator.",
            "inputSchema": {
                "type": "object",
                "required": ["udid"],
                "properties": {
                    "udid": {
                        "type": "string",
                        "description": "UDID of the target iOS Simulator."
                    },
                    "output_path": {
                        "type": "string",
                        "description": "Optional destination path for the PNG screenshot (defaults to a temporary file)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_device_appearance",
            "description": "Switch an iOS Simulator between 'dark' and 'light' appearance modes.",
            "inputSchema": {
                "type": "object",
                "required": ["udid", "appearance"],
                "properties": {
                    "udid": {
                        "type": "string",
                        "description": "UDID of the target iOS Simulator."
                    },
                    "appearance": {
                        "type": "string",
                        "enum": ["dark", "light"],
                        "description": "Target simulator UI appearance: 'dark' or 'light'."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_thread_search",
            "description": "Search across stored conversation transcripts and thread titles for matching snippets.",
            "inputSchema": {
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Case-insensitive search phrase."
                    },
                    "project_id": {
                        "type": "string",
                        "description": "Optional project ID filter."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 200,
                        "description": "Maximum number of hits to return (default 20)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_pr_list",
            "description": "List open pull/merge requests on the detected Git forge (GitHub, GitLab, Bitbucket, Forgejo).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "repo_path": {
                        "type": "string",
                        "description": "Optional path inside a Git repository (defaults to server repo_root)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 100,
                        "description": "Maximum PRs/MRs to list (default 15)."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_pr_status",
            "description": "Inspect the current branch's PR/MR status, review decision, and CI checks summary.",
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
            "name": "athena_pr_create",
            "description": "Create a pull/merge request on the detected forge using its CLI (gh, glab, tea).",
            "inputSchema": {
                "type": "object",
                "required": ["title"],
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Pull/merge request title."
                    },
                    "body": {
                        "type": "string",
                        "description": "Optional PR/MR description body."
                    },
                    "base": {
                        "type": "string",
                        "description": "Optional target base branch."
                    },
                    "draft": {
                        "type": "boolean",
                        "description": "Open as draft PR/MR (default false)."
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
            "name": "athena_workflow_list",
            "description": "List durable checkpointed workflow runs persisted in SQLite.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_workflow_start",
            "description": "Start a durable multi-stage workflow (pauses cleanly at ApprovalGate steps and persists checkpoints in SQLite).",
            "inputSchema": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Human-readable workflow name."
                    },
                    "steps": {
                        "type": "array",
                        "description": "Optional list of workflow steps ({ name, kind: 'shell'|'approval'|'agent'|'sync', command?, title?, choices?, prompt?, model? })."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_workflow_approve",
            "description": "Submit an approval choice for a durable workflow run currently in WaitingForApproval.",
            "inputSchema": {
                "type": "object",
                "required": ["run_id", "choice"],
                "properties": {
                    "run_id": {
                        "type": "string",
                        "description": "Workflow run ID."
                    },
                    "choice": {
                        "type": "string",
                        "description": "Approval choice (e.g. 'Approve' or 'Reject')."
                    }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "athena_workflow_cancel",
            "description": "Cancel a durable workflow run and persist its Cancelled status.",
            "inputSchema": {
                "type": "object",
                "required": ["run_id"],
                "properties": {
                    "run_id": {
                        "type": "string",
                        "description": "Workflow run ID to cancel."
                    }
                },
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
        "athena_thread_search" => handle_thread_search(server, args),
        "athena_delegate_task" => handle_delegate_task(server, args).await,
        "athena_task_status" => handle_task_status(server, args).await,
        "athena_task_cancel" => handle_task_cancel(server, args).await,
        "athena_orchestrator_capabilities" => handle_orchestrator_capabilities(server).await,
        "athena_worktree_list" => handle_worktree_list(server, args).await,
        "athena_worktree_create" => handle_worktree_create(server, args).await,
        "athena_pr_list" => handle_pr_list(server, args).await,
        "athena_pr_status" => handle_pr_status(server, args).await,
        "athena_pr_create" => handle_pr_create(server, args).await,
        "athena_workflow_list" => handle_workflow_list(server),
        "athena_workflow_start" => handle_workflow_start(server, args),
        "athena_workflow_approve" => handle_workflow_approve(server, args),
        "athena_workflow_cancel" => handle_workflow_cancel(server, args),
        "athena_teamwork_post" => handle_teamwork_post(server, args),
        "athena_browser_inspect" => handle_browser_inspect(server, args),
        "athena_preview_status" => handle_preview_status(server).await,
        "athena_preview_navigate" => handle_preview_navigate(server, args).await,
        "athena_preview_click" => handle_preview_click(server, args).await,
        "athena_preview_type" => handle_preview_type(server, args).await,
        "athena_preview_eval" => handle_preview_eval(server, args).await,
        "athena_preview_snapshot" => handle_preview_snapshot(server).await,
        "athena_device_list" => handle_device_list().await,
        "athena_device_boot" => handle_device_boot(args).await,
        "athena_device_open_url" => handle_device_open_url(args).await,
        "athena_device_screenshot" => handle_device_screenshot(args).await,
        "athena_device_appearance" => handle_device_appearance(args).await,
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

async fn handle_delegate_task(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let thread_id = required_str(args, "thread_id")?;
    let role = required_str(args, "role")?;
    let prompt = required_str(args, "prompt")?;
    let model_opt = optional_str(args, "model");

    let isolation_str = optional_str(args, "isolation").unwrap_or("inherit");
    let isolation_worktree = match isolation_str.to_ascii_lowercase().as_str() {
        "inherit" => false,
        "worktree" => true,
        other => {
            return Err(ToolDispatchError::ExecutionError(format!(
                "Invalid isolation '{other}'. Expected 'inherit' or 'worktree'"
            )));
        }
    };

    let mode_str = optional_str(args, "mode").unwrap_or("async");
    let wait_for_completion = match mode_str.to_ascii_lowercase().as_str() {
        "async" => false,
        "sync" => true,
        other => {
            return Err(ToolDispatchError::ExecutionError(format!(
                "Invalid mode '{other}'. Expected 'async' or 'sync'"
            )));
        }
    };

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

    let mut stored = StoredSubagent {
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

    if let Some(ref backend) = server.delegation {
        let req = DelegatedTaskRequest {
            task_id: subagent_id.clone(),
            thread_id: thread.id.clone(),
            role: role.to_string(),
            prompt: prompt.to_string(),
            model: Some(resolved_model.display_name.clone()),
            permission_mode: effective_mode,
            isolation_worktree,
            wait_for_completion,
        };
        let live_status = backend.spawn_task(req).await.map_err(|e| {
            ToolDispatchError::ExecutionError(format!("Failed to execute delegated task: {e}"))
        })?;

        stored.status = live_status.status.clone();
        stored.progress_pct = live_status.progress_pct;
        stored.last_action = live_status.last_action.clone();

        return Ok(json!({
            "task_id": live_status.task_id,
            "status": live_status.status,
            "progress_pct": live_status.progress_pct,
            "last_action": live_status.last_action,
            "output": live_status.output,
            "worktree_path": live_status.worktree_path,
            "executed": true,
            "mode": mode_str.to_ascii_lowercase(),
            "isolation": isolation_str.to_ascii_lowercase(),
            "subagent": stored,
            "chat_item_id": event_item.id,
            "chat_item_seq": event_item.seq,
            "requested_permission_mode": requested_mode.label(),
            "effective_permission_mode": effective_mode.label(),
            "clamped": clamped,
        }));
    }

    Ok(json!({
        "task_id": subagent_id,
        "status": stored.status,
        "progress_pct": stored.progress_pct,
        "last_action": stored.last_action,
        "output": Value::Null,
        "worktree_path": Value::Null,
        "executed": false,
        "mode": mode_str.to_ascii_lowercase(),
        "isolation": isolation_str.to_ascii_lowercase(),
        "subagent": stored,
        "chat_item_id": event_item.id,
        "chat_item_seq": event_item.seq,
        "requested_permission_mode": requested_mode.label(),
        "effective_permission_mode": effective_mode.label(),
        "clamped": clamped,
    }))
}

async fn handle_task_status(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let task_id = required_str(args, "task_id")?;

    if let Some(ref backend) = server.delegation
        && let Some(status) = backend.task_status(task_id.to_string()).await
    {
        return Ok(task_status_to_json(&status, "live"));
    }

    let stored = server
        .store
        .list_subagents()
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to query subagents: {e}")))?
        .into_iter()
        .find(|s| s.id == task_id)
        .ok_or_else(|| ToolDispatchError::ExecutionError(format!("Task not found: {task_id}")))?;

    let status = DelegatedTaskStatus {
        task_id: stored.id,
        role: stored.role,
        status: stored.status,
        progress_pct: stored.progress_pct,
        last_action: stored.last_action,
        output: None,
        worktree_path: None,
    };
    Ok(task_status_to_json(&status, "store"))
}

fn task_status_to_json(status: &DelegatedTaskStatus, source: &str) -> Value {
    json!({
        "task_id": status.task_id,
        "role": status.role,
        "status": status.status,
        "progress_pct": status.progress_pct,
        "last_action": status.last_action,
        "output": status.output,
        "worktree_path": status.worktree_path,
        "source": source,
    })
}

async fn handle_task_cancel(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let task_id = required_str(args, "task_id")?;

    let mut cancelled = false;
    if let Some(ref backend) = server.delegation {
        cancelled = backend
            .cancel_task(task_id.to_string())
            .await
            .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to cancel task: {e}")))?;
    }

    let stored_opt = server
        .store
        .list_subagents()
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to query subagents: {e}")))?
        .into_iter()
        .find(|s| s.id == task_id);

    if let Some(mut sub) = stored_opt {
        if cancelled || !matches!(sub.status.as_str(), "Completed" | "Failed" | "Cancelled") {
            if sub.status != "Completed" {
                sub.status = "Cancelled".into();
                sub.last_action = "Cancelled via MCP".into();
                server.store.upsert_subagent(&sub).map_err(|e| {
                    ToolDispatchError::ExecutionError(format!("Failed to update subagent: {e}"))
                })?;
                cancelled = true;
            }
        }
        return Ok(json!({
            "task_id": task_id,
            "cancelled": cancelled,
            "status": sub.status,
        }));
    }

    if cancelled {
        return Ok(json!({
            "task_id": task_id,
            "cancelled": true,
            "status": "Cancelled",
        }));
    }

    Err(ToolDispatchError::ExecutionError(format!(
        "Task not found: {task_id}"
    )))
}

async fn handle_orchestrator_capabilities(server: &McpServer) -> Result<Value, ToolDispatchError> {
    let installed_clis = tokio::task::spawn_blocking(CliDetector::detect_all)
        .await
        .map_err(|e| ToolDispatchError::ExecutionError(format!("CLI detection failed: {e}")))?;

    let manifest = ModelManifest::bundled();
    let environments = server.store.list_environments().map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to list environments: {e}"))
    })?;

    Ok(json!({
        "installed_clis": installed_clis,
        "models": manifest.models,
        "manifest_updated_at": manifest.updated_at,
        "min_cli_versions": manifest.min_cli_versions,
        "environments": environments,
        "delegation_live": server.delegation.is_some(),
        "browser_automation_available": server.preview_bridge.is_some(),
        "device_tools_available": true,
        "max_permission_mode": server.auth.max_permission_mode.label(),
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

async fn dispatch_preview_command(
    server: &McpServer,
    command: PreviewCommand,
) -> Result<Value, ToolDispatchError> {
    let Some(ref bridge) = server.preview_bridge else {
        return Err(ToolDispatchError::ExecutionError(
            "No active browser bridge is attached (headless mode). Open Athena's embedded browser preview to use browser automation tools.".into(),
        ));
    };

    match bridge
        .request_with_timeout(command, Duration::from_secs(10))
        .await
    {
        PreviewResponse::Ok(payload) => Ok(payload),
        PreviewResponse::UserHasControl(msg) => {
            let detail = if msg.trim().is_empty() {
                "User currently has manual control of the browser preview (Take Control is active)."
            } else {
                msg.trim()
            };
            Err(ToolDispatchError::ExecutionError(format!(
                "UserHasControl: {detail} Please wait until the user returns control before interacting with the preview."
            )))
        }
        PreviewResponse::Error(err) => Err(ToolDispatchError::ExecutionError(err)),
    }
}

async fn handle_preview_status(server: &McpServer) -> Result<Value, ToolDispatchError> {
    dispatch_preview_command(server, PreviewCommand::GetStatus).await
}

async fn handle_preview_navigate(
    server: &McpServer,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    let url = required_str(args, "url")?.to_string();
    dispatch_preview_command(server, PreviewCommand::Navigate { url }).await
}

async fn handle_preview_click(
    server: &McpServer,
    args: &Value,
) -> Result<Value, ToolDispatchError> {
    let selector = required_str(args, "selector")?.to_string();
    dispatch_preview_command(server, PreviewCommand::ClickSelector { selector }).await
}

async fn handle_preview_type(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let selector = required_str(args, "selector")?.to_string();
    let text = args
        .get("text")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError("Missing required string argument 'text'".into())
        })?
        .to_string();
    dispatch_preview_command(server, PreviewCommand::TypeText { selector, text }).await
}

async fn handle_preview_eval(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let script = args
        .get("script")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError("Missing required string argument 'script'".into())
        })?
        .to_string();
    dispatch_preview_command(server, PreviewCommand::EvalJs { script }).await
}

async fn handle_preview_snapshot(server: &McpServer) -> Result<Value, ToolDispatchError> {
    dispatch_preview_command(server, PreviewCommand::CaptureSnapshot).await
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

async fn handle_device_boot(args: &Value) -> Result<Value, ToolDispatchError> {
    let udid = required_str(args, "udid")?.to_string();
    let udid_for_task = udid.clone();

    let summary = tokio::task::spawn_blocking(move || {
        DeviceEmulatorManager::boot_and_wait_summary(&udid_for_task)
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("Device boot task failed: {e}")))?
    .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to boot simulator: {e}")))?;

    Ok(json!({
        "udid": udid,
        "booted": true,
        "summary": summary,
    }))
}

async fn handle_device_open_url(args: &Value) -> Result<Value, ToolDispatchError> {
    let udid = required_str(args, "udid")?.to_string();
    let url = required_str(args, "url")?.to_string();
    let udid_for_task = udid.clone();
    let url_for_task = url.clone();

    tokio::task::spawn_blocking(move || {
        DeviceEmulatorManager::open_url_in_simulator(&udid_for_task, &url_for_task)
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("Device open_url task failed: {e}")))?
    .map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to open URL in simulator: {e}"))
    })?;

    Ok(json!({
        "udid": udid,
        "url": url,
        "opened": true,
    }))
}

async fn handle_device_screenshot(args: &Value) -> Result<Value, ToolDispatchError> {
    let udid = required_str(args, "udid")?.to_string();
    let output_path = optional_str(args, "output_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("athena-device-screenshot-{}.png", Uuid::new_v4()))
        });
    let output_display = output_path.display().to_string();
    let udid_for_task = udid.clone();
    let path_for_task = output_path.clone();

    tokio::task::spawn_blocking(move || {
        if let Some(parent) = path_for_task.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        DeviceEmulatorManager::capture_simulator_screenshot(&udid_for_task, &path_for_task)
    })
    .await
    .map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Device screenshot task failed: {e}"))
    })?
    .map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to capture simulator screenshot: {e}"))
    })?;

    Ok(json!({
        "udid": udid,
        "output_path": output_display,
        "captured": true,
    }))
}

async fn handle_device_appearance(args: &Value) -> Result<Value, ToolDispatchError> {
    let udid = required_str(args, "udid")?.to_string();
    let raw_appearance = required_str(args, "appearance")?;
    let dark = match raw_appearance.to_ascii_lowercase().as_str() {
        "dark" => true,
        "light" => false,
        other => {
            return Err(ToolDispatchError::ExecutionError(format!(
                "Invalid appearance '{other}'. Expected 'dark' or 'light'"
            )));
        }
    };
    let normalized = if dark { "dark" } else { "light" };
    let udid_for_task = udid.clone();

    tokio::task::spawn_blocking(move || {
        DeviceEmulatorManager::set_ios_appearance(&udid_for_task, dark)
    })
    .await
    .map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Device appearance task failed: {e}"))
    })?
    .map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to set simulator appearance: {e}"))
    })?;

    Ok(json!({
        "udid": udid,
        "appearance": normalized,
        "updated": true,
    }))
}

fn handle_thread_search(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let query = required_str(args, "query")?;
    let project_id = optional_str(args, "project_id");
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 200))
        .unwrap_or(20);

    let hits = server
        .store
        .search_transcripts(query, project_id, limit)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Search failed: {e}")))?;

    Ok(json!({
        "query": query,
        "count": hits.len(),
        "hits": hits,
    }))
}

async fn handle_pr_list(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let repo = optional_str(args, "repo_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.repo_root.clone());
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 100))
        .unwrap_or(15);

    let (forge, prs) = tokio::task::spawn_blocking(move || {
        let forge = ForgeManager::detect_repo_forge(&repo);
        let prs = ForgeManager::list_prs(&repo, limit);
        (forge, prs)
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("PR list task failed: {e}")))?;

    let prs = prs.map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to list PRs: {e}")))?;
    Ok(json!({
        "forge": forge.label(),
        "count": prs.len(),
        "pull_requests": prs,
    }))
}

async fn handle_pr_status(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let repo = optional_str(args, "repo_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.repo_root.clone());

    let (forge, pr) = tokio::task::spawn_blocking(move || {
        let forge = ForgeManager::detect_repo_forge(&repo);
        let pr = ForgeManager::current_branch_pr_status(&repo);
        (forge, pr)
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("PR status task failed: {e}")))?;

    let pr = pr.map_err(|e| ToolDispatchError::ExecutionError(format!("PR status failed: {e}")))?;
    Ok(json!({
        "forge": forge.label(),
        "pull_request": pr,
    }))
}

async fn handle_pr_create(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let title = required_str(args, "title")?.to_string();
    let body = optional_str(args, "body")
        .unwrap_or("Created via Athena MCP.")
        .to_string();
    let base = optional_str(args, "base").map(str::to_string);
    let draft = args
        .get("draft")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let repo = optional_str(args, "repo_path")
        .map(PathBuf::from)
        .unwrap_or_else(|| server.repo_root.clone());

    let (forge, created) = tokio::task::spawn_blocking(move || {
        let forge = ForgeManager::detect_repo_forge(&repo);
        let res = ForgeManager::create_pr(&repo, &title, &body, base.as_deref(), draft);
        (forge, res)
    })
    .await
    .map_err(|e| ToolDispatchError::ExecutionError(format!("PR create task failed: {e}")))?;

    let url =
        created.map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to create PR: {e}")))?;
    Ok(json!({
        "forge": forge.label(),
        "url": url,
    }))
}

fn stored_workflow_to_json(run: &StoredWorkflowRun) -> Value {
    let status: Value = serde_json::from_str(&run.status_json)
        .unwrap_or_else(|_| Value::String(run.status_json.clone()));
    let completed_steps: Value = serde_json::from_str(&run.completed_steps_json)
        .unwrap_or_else(|_| json!([]));
    json!({
        "id": run.id,
        "workflow_id": run.workflow_id,
        "name": run.name,
        "version": run.version,
        "status": status,
        "completed_steps": completed_steps,
        "current_step_index": run.current_step_index,
        "created_at": run.created_at,
        "updated_at": run.updated_at,
    })
}

fn handle_workflow_list(server: &McpServer) -> Result<Value, ToolDispatchError> {
    let runs = server
        .store
        .list_workflow_runs(50)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to list workflows: {e}")))?;
    let items: Vec<Value> = runs.iter().map(stored_workflow_to_json).collect();
    Ok(json!({
        "count": items.len(),
        "runs": items,
    }))
}

fn handle_workflow_start(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let name = required_str(args, "name")?.to_string();
    let mut steps = Vec::new();

    if let Some(arr) = args.get("steps").and_then(|v| v.as_array()) {
        for (idx, step_val) in arr.iter().enumerate() {
            let step_id = step_val
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("step-{}", idx + 1));
            let step_name = step_val
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Workflow Step")
                .to_string();
            let kind_str = step_val
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("shell");
            let kind = match kind_str.to_ascii_lowercase().as_str() {
                "approval" | "approval_gate" => {
                    let title = step_val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&step_name)
                        .to_string();
                    let choices = step_val
                        .get("choices")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|c| c.as_str().map(str::to_string))
                                .collect::<Vec<_>>()
                        })
                        .filter(|v| !v.is_empty())
                        .unwrap_or_else(|| vec!["Approve".into(), "Reject".into()]);
                    WorkflowStepKind::ApprovalGate { title, choices }
                }
                "agent" | "agent_turn" => WorkflowStepKind::AgentTurn {
                    prompt: step_val
                        .get("prompt")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&step_name)
                        .to_string(),
                    model: step_val
                        .get("model")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                },
                "sync" | "sync_environments" => WorkflowStepKind::SyncEnvironments,
                _ => WorkflowStepKind::ShellCommand {
                    command: step_val
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("echo ok")
                        .to_string(),
                },
            };
            steps.push(WorkflowStep {
                id: step_id,
                name: step_name,
                kind,
            });
        }
    }

    if steps.is_empty() {
        steps = vec![
            WorkflowStep {
                id: "step-preflight".into(),
                name: "Preflight Check".into(),
                kind: WorkflowStepKind::ShellCommand {
                    command: "git status --short".into(),
                },
            },
            WorkflowStep {
                id: "step-approval".into(),
                name: "Approval Gate".into(),
                kind: WorkflowStepKind::ApprovalGate {
                    title: format!("Approve workflow '{name}'?"),
                    choices: vec!["Approve".into(), "Reject".into()],
                },
            },
            WorkflowStep {
                id: "step-finish".into(),
                name: "Finalize".into(),
                kind: WorkflowStepKind::SyncEnvironments,
            },
        ];
    }

    let def = WorkflowDefinition {
        id: format!("wf-{}", Uuid::new_v4()),
        name: name.clone(),
        version: 1,
        steps,
        concurrency_limit: 1,
    };
    let mut run = WorkflowEngine::start_run(&def);
    WorkflowEngine::advance_step(&def, &mut run, |step| match &step.kind {
        WorkflowStepKind::ShellCommand { command } => Ok(format!("Prepared shell step `{command}`")),
        WorkflowStepKind::AgentTurn { prompt, .. } => Ok(format!("Queued agent turn: {prompt}")),
        WorkflowStepKind::SyncEnvironments => Ok("Synchronized environments".into()),
        WorkflowStepKind::ApprovalGate { .. } => Ok("Waiting for approval".into()),
    });

    let stored = StoredWorkflowRun {
        id: run.id.clone(),
        workflow_id: run.workflow_id.clone(),
        name,
        version: run.version,
        status_json: serde_json::to_string(&run.status).unwrap_or_else(|_| "\"Pending\"".into()),
        completed_steps_json: serde_json::to_string(&run.completed_steps)
            .unwrap_or_else(|_| "[]".into()),
        current_step_index: run.current_step_index,
        created_at: run.created_at,
        updated_at: run.updated_at,
    };
    server.store.upsert_workflow_run(&stored).map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to persist workflow run: {e}"))
    })?;
    Ok(stored_workflow_to_json(&stored))
}

fn handle_workflow_approve(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let run_id = required_str(args, "run_id")?;
    let choice = required_str(args, "choice")?;

    let mut stored = server
        .store
        .get_workflow_run(run_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to query workflow: {e}")))?
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Workflow run not found: {run_id}"))
        })?;

    let status: WorkflowRunStatus =
        serde_json::from_str(&stored.status_json).unwrap_or(WorkflowRunStatus::Pending);
    let completed_steps: Vec<WorkflowStepCheckpoint> =
        serde_json::from_str(&stored.completed_steps_json).unwrap_or_default();
    let mut run = WorkflowRun {
        id: stored.id.clone(),
        workflow_id: stored.workflow_id.clone(),
        version: stored.version,
        status,
        completed_steps,
        current_step_index: stored.current_step_index,
        created_at: stored.created_at,
        updated_at: stored.updated_at,
    };

    WorkflowEngine::submit_approval(&mut run, choice)
        .map_err(ToolDispatchError::ExecutionError)?;

    if choice.eq_ignore_ascii_case("reject") || choice.eq_ignore_ascii_case("deny") {
        WorkflowEngine::cancel_run(&mut run);
    } else {
        run.status = WorkflowRunStatus::Completed;
        run.updated_at = Utc::now();
    }

    stored.status_json =
        serde_json::to_string(&run.status).unwrap_or_else(|_| "\"Completed\"".into());
    stored.completed_steps_json =
        serde_json::to_string(&run.completed_steps).unwrap_or_else(|_| "[]".into());
    stored.current_step_index = run.current_step_index;
    stored.updated_at = run.updated_at;
    server.store.upsert_workflow_run(&stored).map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to update workflow run: {e}"))
    })?;

    Ok(stored_workflow_to_json(&stored))
}

fn handle_workflow_cancel(server: &McpServer, args: &Value) -> Result<Value, ToolDispatchError> {
    let run_id = required_str(args, "run_id")?;
    let mut stored = server
        .store
        .get_workflow_run(run_id)
        .map_err(|e| ToolDispatchError::ExecutionError(format!("Failed to query workflow: {e}")))?
        .ok_or_else(|| {
            ToolDispatchError::ExecutionError(format!("Workflow run not found: {run_id}"))
        })?;

    stored.status_json =
        serde_json::to_string(&WorkflowRunStatus::Cancelled).unwrap_or_else(|_| "\"Cancelled\"".into());
    stored.updated_at = Utc::now();
    server.store.upsert_workflow_run(&stored).map_err(|e| {
        ToolDispatchError::ExecutionError(format!("Failed to cancel workflow run: {e}"))
    })?;

    Ok(stored_workflow_to_json(&stored))
}
