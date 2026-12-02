//! Built-in MCP JSON-RPC 2.0 server exposing Athena ADE orchestration tools to agents.

pub mod delegation;
mod tools;

pub use delegation::{
    DelegatedTaskRequest, DelegatedTaskStatus, DelegationBackend, LocalDelegationRuntime,
};

use anyhow::Result;
use athena_browser::PreviewBridge;
use athena_core::PermissionMode;
use athena_store::AthenaStore;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tools::{ToolDispatchError, dispatch_tool, tool_definitions};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
pub const MCP_SERVER_NAME: &str = "athena-mcp";
pub const MCP_SERVER_VERSION: &str = "0.1.0";

/// Security & authorization policy for an [`McpServer`] instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpAuthConfig {
    pub bearer_token: Option<String>,
    pub max_permission_mode: PermissionMode,
}

impl Default for McpAuthConfig {
    fn default() -> Self {
        Self {
            bearer_token: None,
            max_permission_mode: PermissionMode::FullAccess,
        }
    }
}

impl McpAuthConfig {
    pub fn new(bearer_token: Option<String>, max_permission_mode: PermissionMode) -> Self {
        Self {
            bearer_token,
            max_permission_mode,
        }
    }

    /// Verifies an HTTP/transport `Authorization` header against `self.bearer_token`.
    /// When `bearer_token` is `None` (or empty), all requests are accepted.
    pub fn verify_bearer(&self, auth_header: Option<&str>) -> bool {
        let Some(expected) = self.bearer_token.as_deref() else {
            return true;
        };
        if expected.is_empty() {
            return true;
        }
        let Some(header) = auth_header else {
            return false;
        };
        let trimmed = header.trim();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let (Some(scheme), Some(token)) = (parts.next(), parts.next()) else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("bearer") {
            return false;
        }
        constant_time_eq(token.trim().as_bytes(), expected.as_bytes())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// Local MCP JSON-RPC 2.0 server backed by [`AthenaStore`] and the active workspace repository.
#[derive(Clone)]
pub struct McpServer {
    pub store: AthenaStore,
    pub repo_root: PathBuf,
    pub auth: McpAuthConfig,
    pub delegation: Option<Arc<dyn DelegationBackend>>,
    pub preview_bridge: Option<PreviewBridge>,
}

impl McpServer {
    pub fn new(store: AthenaStore, repo_root: PathBuf, auth: McpAuthConfig) -> Self {
        Self {
            store,
            repo_root,
            auth,
            delegation: None,
            preview_bridge: None,
        }
    }

    /// Attaches a live [`DelegationBackend`] so `athena_delegate_task`, `athena_task_status`,
    /// and `athena_task_cancel` execute and manage real subagents.
    pub fn with_delegation(mut self, delegation: Arc<dyn DelegationBackend>) -> Self {
        self.delegation = Some(delegation);
        self
    }

    /// Attaches a live [`PreviewBridge`] enabling the `athena_preview_*` browser automation tools.
    pub fn with_preview_bridge(mut self, preview_bridge: PreviewBridge) -> Self {
        self.preview_bridge = Some(preview_bridge);
        self
    }

    /// Handles a JSON-RPC 2.0 request after verifying `Authorization` bearer credentials.
    pub async fn handle_json_rpc_authorized(
        &self,
        request: Value,
        auth_header: Option<&str>,
    ) -> Value {
        if !self.auth.verify_bearer(auth_header) {
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            return jsonrpc_error(id, -32001, "Unauthorized: invalid or missing bearer token");
        }
        self.handle_json_rpc(request).await
    }

    /// Dispatches a single MCP JSON-RPC 2.0 request (`initialize`, `ping`, `tools/list`, `tools/call`).
    pub async fn handle_json_rpc(&self, request: Value) -> Value {
        let id = request.get("id").cloned().unwrap_or(Value::Null);

        let Some(obj) = request.as_object() else {
            return jsonrpc_error(Value::Null, -32600, "Invalid Request: expected JSON object");
        };

        if let Some(version) = obj.get("jsonrpc").and_then(|v| v.as_str())
            && version != "2.0"
        {
            return jsonrpc_error(id, -32600, "Invalid Request: jsonrpc version must be '2.0'");
        }

        let Some(method) = obj.get("method").and_then(|v| v.as_str()) else {
            return jsonrpc_error(id, -32600, "Invalid Request: missing string 'method'");
        };

        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

        match method {
            "initialize" => jsonrpc_result(
                id,
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "serverInfo": {
                        "name": MCP_SERVER_NAME,
                        "version": MCP_SERVER_VERSION
                    },
                    "capabilities": {
                        "tools": {}
                    }
                }),
            ),
            "notifications/initialized" | "ping" => jsonrpc_result(id, json!({})),
            "tools/list" => jsonrpc_result(
                id,
                json!({
                    "tools": tool_definitions()
                }),
            ),
            "tools/call" => self.handle_tools_call(id, &params).await,
            other => jsonrpc_error(id, -32601, format!("Method not found: {other}")),
        }
    }

    async fn handle_tools_call(&self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
            return jsonrpc_error(id, -32602, "Invalid params: missing tool 'name'");
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return jsonrpc_error(id, -32602, "Invalid params: 'arguments' must be a JSON object");
        }

        match dispatch_tool(self, name, &arguments).await {
            Ok(payload) => {
                let text = serde_json::to_string_pretty(&payload)
                    .unwrap_or_else(|_| payload.to_string());
                jsonrpc_result(
                    id,
                    json!({
                        "content": [{
                            "type": "text",
                            "text": text
                        }],
                        "isError": false
                    }),
                )
            }
            Err(ToolDispatchError::UnknownTool(unknown)) => {
                jsonrpc_error(id, -32602, format!("Unknown tool: {unknown}"))
            }
            Err(ToolDispatchError::ExecutionError(err)) => jsonrpc_result(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": err
                    }],
                    "isError": true
                }),
            ),
        }
    }

    /// Runs the MCP server over newline-delimited JSON-RPC 2.0 on stdin/stdout (`athena mcp`).
    pub async fn serve_stdio(&self) -> Result<()> {
        let stdin = BufReader::new(tokio::io::stdin());
        let stdout = tokio::io::stdout();
        self.serve_reader_writer(stdin, stdout).await
    }

    /// Generic newline-delimited JSON-RPC 2.0 transport loop (testable with in-memory streams).
    pub async fn serve_reader_writer<R, W>(&self, reader: R, mut writer: W) -> Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut lines = reader.lines();
        while let Some(line) = lines.next_line().await? {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let response = match serde_json::from_str::<Value>(trimmed) {
                Ok(req) => {
                    let is_notification = req.as_object().is_some_and(|m| !m.contains_key("id"));
                    let resp = self.handle_json_rpc(req).await;
                    if is_notification {
                        continue;
                    }
                    resp
                }
                Err(e) => jsonrpc_error(Value::Null, -32700, format!("Parse error: {e}")),
            };

            let mut out = serde_json::to_string(&response)?;
            out.push('\n');
            writer.write_all(out.as_bytes()).await?;
            writer.flush().await?;
        }
        Ok(())
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use athena_core::{ChatItemKind, ModelRef, Project, Thread, ThreadStatus};
    use athena_store::StoredDesignAnnotation;
    use chrono::Utc;
    use std::process::Command;

    fn test_server(auth: McpAuthConfig) -> McpServer {
        let store = AthenaStore::open_in_memory().expect("open in-memory store");
        McpServer::new(store, std::env::temp_dir(), auth)
    }

    fn parse_tool_payload(resp: &Value) -> (Value, bool) {
        let result = resp.get("result").expect("expected JSON-RPC result");
        let is_error = result
            .get("isError")
            .and_then(|v| v.as_bool())
            .expect("expected isError flag");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("expected text content");
        let parsed = serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.into()));
        (parsed, is_error)
    }

    fn init_temp_git_repo(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("athena-mcp-test-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-b", "main"]);
        run(&["config", "user.email", "test@athena.local"]);
        run(&["config", "user.name", "Athena Test"]);
        std::fs::write(dir.join("README.md"), "# Athena MCP test repo\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-m", "initial commit"]);
        dir
    }

    #[tokio::test]
    async fn initialize_ping_and_tools_list_return_expected_schemas() {
        let server = test_server(McpAuthConfig::default());

        let init = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {}
            }))
            .await;
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "athena-mcp");
        assert_eq!(init["result"]["serverInfo"]["version"], "0.1.0");
        assert!(init["result"]["capabilities"]["tools"].is_object());

        let ping = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "ping"
            }))
            .await;
        assert_eq!(ping["result"], json!({}));

        let list = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list"
            }))
            .await;
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 31);

        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for expected in [
            "athena_thread_list",
            "athena_thread_read",
            "athena_thread_launch",
            "athena_thread_send",
            "athena_thread_search",
            "athena_delegate_task",
            "athena_task_status",
            "athena_task_cancel",
            "athena_orchestrator_capabilities",
            "athena_worktree_list",
            "athena_worktree_create",
            "athena_pr_list",
            "athena_pr_status",
            "athena_pr_create",
            "athena_workflow_list",
            "athena_workflow_start",
            "athena_workflow_approve",
            "athena_workflow_cancel",
            "athena_teamwork_post",
            "athena_browser_inspect",
            "athena_preview_status",
            "athena_preview_navigate",
            "athena_preview_click",
            "athena_preview_type",
            "athena_preview_eval",
            "athena_preview_snapshot",
            "athena_device_list",
            "athena_device_boot",
            "athena_device_open_url",
            "athena_device_screenshot",
            "athena_device_appearance",
        ] {
            assert!(names.contains(&expected), "missing tool schema: {expected}");
        }
    }

    #[tokio::test]
    async fn thread_search_and_durable_workflow_tools_roundtrip() {
        let server = test_server(McpAuthConfig::default());
        let model = ModelRef::default_catalog().remove(0);
        let thread = Thread::new("proj-search", "Release Checklist", model, "env-local");
        server.store.upsert_thread(&thread).unwrap();
        server
            .store
            .append_chat_item(
                &thread.id,
                ChatItemKind::UserMessage {
                    text: "Verify multi-forge split diff rendering".into(),
                },
            )
            .unwrap();

        let search_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_search",
                    "arguments": { "query": "multi-forge", "limit": 10 }
                }
            }))
            .await;
        let (search_data, is_err) = parse_tool_payload(&search_resp);
        assert!(!is_err);
        assert_eq!(search_data["count"], 1);
        assert_eq!(search_data["hits"][0]["thread_id"], thread.id);

        // Start durable workflow -> pauses at ApprovalGate
        let start_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "athena_workflow_start",
                    "arguments": { "name": "Ship v0.2" }
                }
            }))
            .await;
        let (started, is_err) = parse_tool_payload(&start_resp);
        assert!(!is_err);
        let run_id = started["id"].as_str().unwrap().to_string();
        assert!(started["status"]["WaitingForApproval"].is_object());

        // Approve workflow -> transitions to Completed
        let approve_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "athena_workflow_approve",
                    "arguments": { "run_id": run_id, "choice": "Approve" }
                }
            }))
            .await;
        let (approved, is_err) = parse_tool_payload(&approve_resp);
        assert!(!is_err);
        assert_eq!(approved["status"], "Completed");

        // List workflows -> contains our completed run
        let list_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": "athena_workflow_list",
                    "arguments": {}
                }
            }))
            .await;
        let (listed, is_err) = parse_tool_payload(&list_resp);
        assert!(!is_err);
        assert_eq!(listed["count"], 1);
    }

    #[tokio::test]
    async fn thread_read_paginates_chat_history_with_after_seq_and_limit() {
        let server = test_server(McpAuthConfig::default());
        let model = ModelRef::default_catalog().remove(0);
        let thread = Thread::new("proj-1", "Handoff history thread", model, "env-local");
        server.store.upsert_thread(&thread).unwrap();

        for i in 1..=5 {
            server
                .store
                .append_chat_item(
                    &thread.id,
                    ChatItemKind::UserMessage {
                        text: format!("message-{i}"),
                    },
                )
                .unwrap();
        }

        // First page: seq 1..=2
        let page1 = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_read",
                    "arguments": {
                        "thread_id": thread.id,
                        "after_seq": 0,
                        "limit": 2
                    }
                }
            }))
            .await;
        let (p1, err1) = parse_tool_payload(&page1);
        assert!(!err1);
        assert_eq!(p1["total_items"], 5);
        assert_eq!(p1["returned_count"], 2);
        assert_eq!(p1["has_more"], true);
        assert_eq!(p1["next_after_seq"], 2);
        assert_eq!(p1["items"][0]["seq"], 1);
        assert_eq!(p1["items"][1]["seq"], 2);

        // Second page: seq 3..=4
        let page2 = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_read",
                    "arguments": {
                        "thread_id": thread.id,
                        "after_seq": 2,
                        "limit": 2
                    }
                }
            }))
            .await;
        let (p2, err2) = parse_tool_payload(&page2);
        assert!(!err2);
        assert_eq!(p2["returned_count"], 2);
        assert_eq!(p2["has_more"], true);
        assert_eq!(p2["next_after_seq"], 4);
        assert_eq!(p2["items"][0]["seq"], 3);

        // Final page: seq 5
        let page3 = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_read",
                    "arguments": {
                        "thread_id": thread.id,
                        "after_seq": 4,
                        "limit": 5
                    }
                }
            }))
            .await;
        let (p3, err3) = parse_tool_payload(&page3);
        assert!(!err3);
        assert_eq!(p3["returned_count"], 1);
        assert_eq!(p3["has_more"], false);
        assert_eq!(p3["next_after_seq"], 5);
        assert_eq!(p3["items"][0]["seq"], 5);
    }

    #[tokio::test]
    async fn thread_launch_enforces_permission_ceiling_and_filters_thread_list() {
        let server = test_server(McpAuthConfig::new(None, PermissionMode::Supervised));

        let resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 20,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_launch",
                    "arguments": {
                        "project_id": "proj-alpha",
                        "title": "Audit security posture",
                        "permission_mode": "Full access"
                    }
                }
            }))
            .await;
        let (payload, is_error) = parse_tool_payload(&resp);
        assert!(!is_error);
        assert_eq!(payload["clamped"], true);
        assert_eq!(payload["requested_permission_mode"], "Full access");
        assert_eq!(payload["effective_permission_mode"], "Supervised");

        let thread_id = payload["thread"]["id"].as_str().unwrap().to_string();
        let persisted = server.store.get_thread(&thread_id).unwrap().unwrap();
        assert_eq!(persisted.permission_mode, PermissionMode::Supervised);

        // Add an archived thread in another project and verify filtering.
        let mut archived = Thread::new(
            "proj-beta",
            "Old archived thread",
            ModelRef::default_catalog().remove(0),
            "env-local",
        );
        archived.status = ThreadStatus::Archived;
        server.store.upsert_thread(&archived).unwrap();

        let list_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_list",
                    "arguments": {
                        "project_id": "proj-alpha",
                        "status_filter": "active"
                    }
                }
            }))
            .await;
        let (list_payload, list_err) = parse_tool_payload(&list_resp);
        assert!(!list_err);
        assert_eq!(list_payload["count"], 1);
        assert_eq!(list_payload["threads"][0]["id"], thread_id);
    }

    #[tokio::test]
    async fn thread_send_and_delegate_task_persist_store_rows_and_inline_events() {
        let server = test_server(McpAuthConfig::new(None, PermissionMode::AutoAcceptEdits));
        let thread = Thread::new(
            "proj-1",
            "Delegation target thread",
            ModelRef::default_catalog().remove(0),
            "env-local",
        );
        server.store.upsert_thread(&thread).unwrap();

        // Send a steering follow-up
        let send_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_send",
                    "arguments": {
                        "thread_id": thread.id,
                        "prompt": "Prioritize fixing warnings first",
                        "mode": "steer"
                    }
                }
            }))
            .await;
        let (send_payload, send_err) = parse_tool_payload(&send_resp);
        assert!(!send_err);
        assert_eq!(send_payload["mode"], "steer");
        assert_eq!(send_payload["pending_count"], 1);
        assert_eq!(
            server.store.list_pending_follow_ups(&thread.id).unwrap().len(),
            1
        );

        // Delegate a subagent with FullAccess -> clamped to AutoAcceptEdits
        let del_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {
                    "name": "athena_delegate_task",
                    "arguments": {
                        "thread_id": thread.id,
                        "role": "Clippy Auditor",
                        "prompt": "Audit compiler warnings across workspace",
                        "model": "Claude Sonnet 4.5",
                        "permission_mode": "Full access"
                    }
                }
            }))
            .await;
        let (del_payload, del_err) = parse_tool_payload(&del_resp);
        assert!(!del_err);
        assert_eq!(del_payload["clamped"], true);
        assert_eq!(del_payload["effective_permission_mode"], "Auto-accept edits");

        let subagents = server.store.list_subagents().unwrap();
        assert_eq!(subagents.len(), 1);
        assert_eq!(subagents[0].role, "Clippy Auditor");
        assert_eq!(subagents[0].model, "Claude Sonnet 4.5");

        let items = server.store.list_chat_items(&thread.id).unwrap();
        assert_eq!(items.len(), 1);
        match &items[0].kind {
            ChatItemKind::SubagentEvent { role, status, .. } => {
                assert_eq!(role, "Clippy Auditor");
                assert_eq!(status, "Spawned");
            }
            other => panic!("expected SubagentEvent, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn teamwork_post_extracts_mentions_and_browser_inspect_returns_annotations() {
        let server = test_server(McpAuthConfig::default());

        let post_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 40,
                "method": "tools/call",
                "params": {
                    "name": "athena_teamwork_post",
                    "arguments": {
                        "author": "coordinator",
                        "group_tag": "phase-2",
                        "body": "@glass-ui @qa-sentinel Please review @glass-ui layout!"
                    }
                }
            }))
            .await;
        let (post_payload, post_err) = parse_tool_payload(&post_resp);
        assert!(!post_err);
        assert_eq!(post_payload["post"]["mentions"], json!(["glass-ui", "qa-sentinel"]));
        let stored_posts = server.store.list_teamwork_posts().unwrap();
        assert_eq!(stored_posts.len(), 1);
        assert_eq!(stored_posts[0].mentions, vec!["glass-ui", "qa-sentinel"]);

        server
            .store
            .save_design_annotation(&StoredDesignAnnotation {
                id: "ann-1".into(),
                thread_id: "thread-ui".into(),
                url: "http://localhost:3000".into(),
                selector: "button.primary".into(),
                attribute_name: "border-radius".into(),
                attribute_value: "8px".into(),
                note: "Increase contrast slightly".into(),
                created_at: Utc::now(),
            })
            .unwrap();

        let inspect_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 41,
                "method": "tools/call",
                "params": {
                    "name": "athena_browser_inspect",
                    "arguments": {
                        "thread_id": "thread-ui"
                    }
                }
            }))
            .await;
        let (inspect_payload, inspect_err) = parse_tool_payload(&inspect_resp);
        assert!(!inspect_err);
        assert_eq!(inspect_payload["count"], 1);
        assert_eq!(inspect_payload["annotations"][0]["selector"], "button.primary");
    }

    #[tokio::test]
    async fn worktree_create_and_list_operate_on_git_repo() {
        let repo = init_temp_git_repo("wt");
        let store = AthenaStore::open_in_memory().unwrap();
        let proj = Project::new("TempRepo", repo.to_string_lossy().to_string(), "main");
        store.upsert_project(&proj).unwrap();

        let server = McpServer::new(store, repo.clone(), McpAuthConfig::default());

        let create_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 50,
                "method": "tools/call",
                "params": {
                    "name": "athena_worktree_create",
                    "arguments": {
                        "slug": "mcp-feature",
                        "base_branch": "main"
                    }
                }
            }))
            .await;
        let (created, create_err) = parse_tool_payload(&create_resp);
        assert!(!create_err, "worktree create failed: {created}");
        assert_eq!(created["worktree"]["branch"], "athena/mcp-feature");

        let list_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 51,
                "method": "tools/call",
                "params": {
                    "name": "athena_worktree_list",
                    "arguments": {}
                }
            }))
            .await;
        let (listed, list_err) = parse_tool_payload(&list_resp);
        assert!(!list_err);
        assert!(listed["count"].as_u64().unwrap() >= 2);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn bearer_token_auth_verification_and_stdio_framing() {
        let auth = McpAuthConfig::new(Some("secret-token-42".into()), PermissionMode::Auto);
        assert!(auth.verify_bearer(Some("Bearer secret-token-42")));
        assert!(auth.verify_bearer(Some("bearer secret-token-42")));
        assert!(!auth.verify_bearer(Some("Bearer wrong-token")));
        assert!(!auth.verify_bearer(Some("Basic secret-token-42")));
        assert!(!auth.verify_bearer(None));

        let open_auth = McpAuthConfig::new(None, PermissionMode::FullAccess);
        assert!(open_auth.verify_bearer(None));

        let server = test_server(auth);
        let unauth = server
            .handle_json_rpc_authorized(
                json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
                Some("Bearer wrong"),
            )
            .await;
        assert_eq!(unauth["error"]["code"], -32001);

        let ok = server
            .handle_json_rpc_authorized(
                json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
                Some("Bearer secret-token-42"),
            )
            .await;
        assert_eq!(ok["result"], json!({}));

        // Verify stdio newline-delimited framing (including notification suppression and parse error).
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{not valid json}\n"
        );
        let mut out_buf: Vec<u8> = Vec::new();
        server
            .serve_reader_writer(BufReader::new(input.as_bytes()), &mut out_buf)
            .await
            .unwrap();
        let output = String::from_utf8(out_buf).unwrap();
        let lines: Vec<&str> = output.lines().collect();
        assert_eq!(lines.len(), 2, "notification must not emit a response line");

        let resp1: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(resp1["id"], 1);
        assert_eq!(resp1["result"], json!({}));

        let resp2: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(resp2["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn handles_unknown_method_unknown_tool_missing_thread_and_device_list() {
        let repo = init_temp_git_repo("launch-wt");
        let store = AthenaStore::open_in_memory().unwrap();
        let proj = Project::new("LaunchRepo", repo.to_string_lossy().to_string(), "main");
        store.upsert_project(&proj).unwrap();
        let server = McpServer::new(store, repo.clone(), McpAuthConfig::default());

        let unknown_method = server
            .handle_json_rpc(json!({"jsonrpc": "2.0", "id": 1, "method": "nope/method"}))
            .await;
        assert_eq!(unknown_method["error"]["code"], -32601);

        let unknown_tool = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "athena_nonexistent", "arguments": {} }
            }))
            .await;
        assert_eq!(unknown_tool["error"]["code"], -32602);

        let missing_thread = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_read",
                    "arguments": { "thread_id": "does-not-exist" }
                }
            }))
            .await;
        let (_, is_err) = parse_tool_payload(&missing_thread);
        assert!(is_err);

        let launched = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_launch",
                    "arguments": {
                        "project_id": proj.id,
                        "title": "Isolated branch test",
                        "create_worktree": true,
                        "base_branch": "main"
                    }
                }
            }))
            .await;
        let (launched_payload, launch_err) = parse_tool_payload(&launched);
        assert!(!launch_err, "launch with worktree failed: {launched_payload}");
        assert!(launched_payload["thread"]["worktree_path"].is_string());
        assert_eq!(
            launched_payload["thread"]["worktree_branch"],
            "athena/isolated-branch-test"
        );

        let devices_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "athena_device_list", "arguments": {} }
            }))
            .await;
        let (devices_payload, dev_err) = parse_tool_payload(&devices_resp);
        assert!(!dev_err);
        assert!(devices_payload["devices"].is_array());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn live_delegation_runtime_executes_sync_and_cancels_async_tasks() {
        let repo = init_temp_git_repo("live-delegation");
        let store = AthenaStore::open_in_memory().unwrap();
        let proj = Project::new("DelegationRepo", repo.to_string_lossy().to_string(), "main");
        store.upsert_project(&proj).unwrap();

        let thread = Thread::new(
            &proj.id,
            "Orchestrator parent thread",
            ModelRef::default_catalog().remove(0),
            "env-local",
        );
        store.upsert_thread(&thread).unwrap();

        let runtime = Arc::new(
            LocalDelegationRuntime::new(
                store.clone(),
                repo.clone(),
                Some("http://127.0.0.1:4190/mcp".into()),
                Some("tok-live".into()),
                false,
            )
            .with_max_permission_ceiling(PermissionMode::Auto),
        );

        let server = McpServer::new(
            store.clone(),
            repo.clone(),
            McpAuthConfig::new(None, PermissionMode::Auto),
        )
        .with_delegation(runtime);

        // 1. Synchronous delegation with worktree isolation waits for completion & returns output.
        let sync_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "tools/call",
                "params": {
                    "name": "athena_delegate_task",
                    "arguments": {
                        "thread_id": thread.id,
                        "role": "Sync Verifier",
                        "prompt": "Check cargo build health",
                        "model": "Claude Sonnet 4.5",
                        "isolation": "worktree",
                        "mode": "sync"
                    }
                }
            }))
            .await;
        let (sync_payload, sync_err) = parse_tool_payload(&sync_resp);
        assert!(!sync_err, "sync delegate failed: {sync_payload}");
        assert_eq!(sync_payload["executed"], true);
        assert_eq!(sync_payload["mode"], "sync");
        assert_eq!(sync_payload["isolation"], "worktree");
        assert_eq!(sync_payload["status"], "Completed");
        assert_eq!(sync_payload["progress_pct"], 100);
        let sync_output = sync_payload["output"]
            .as_str()
            .expect("sync delegation should return full output");
        assert!(sync_output.contains("Check cargo build health"));
        let sync_wt = sync_payload["worktree_path"]
            .as_str()
            .expect("worktree isolation should create a worktree");
        assert!(sync_wt.contains(".athena-worktrees"));
        assert!(std::path::Path::new(sync_wt).exists());

        let sync_task_id = sync_payload["task_id"].as_str().unwrap().to_string();
        let stored_sync = store
            .list_subagents()
            .unwrap()
            .into_iter()
            .find(|s| s.id == sync_task_id)
            .expect("sync subagent persisted in store");
        assert_eq!(stored_sync.status, "Completed");
        assert_eq!(stored_sync.progress_pct, 100);

        // 2. Asynchronous delegation returns immediately, reports status, and cancels cleanly.
        let long_prompt = "inspect ".repeat(80);
        let async_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 101,
                "method": "tools/call",
                "params": {
                    "name": "athena_delegate_task",
                    "arguments": {
                        "thread_id": thread.id,
                        "role": "Async Scanner",
                        "prompt": long_prompt,
                        "model": "Claude Sonnet 4.5",
                        "isolation": "inherit",
                        "mode": "async"
                    }
                }
            }))
            .await;
        let (async_payload, async_err) = parse_tool_payload(&async_resp);
        assert!(!async_err, "async delegate failed: {async_payload}");
        assert_eq!(async_payload["executed"], true);
        assert_eq!(async_payload["mode"], "async");
        assert_eq!(async_payload["status"], "Running");

        let async_task_id = async_payload["task_id"].as_str().unwrap().to_string();

        let status_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 102,
                "method": "tools/call",
                "params": {
                    "name": "athena_task_status",
                    "arguments": { "task_id": async_task_id }
                }
            }))
            .await;
        let (status_payload, status_err) = parse_tool_payload(&status_resp);
        assert!(!status_err);
        assert_eq!(status_payload["task_id"], async_task_id);
        assert_eq!(status_payload["source"], "live");
        assert_eq!(status_payload["status"], "Running");

        let cancel_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 103,
                "method": "tools/call",
                "params": {
                    "name": "athena_task_cancel",
                    "arguments": { "task_id": async_task_id }
                }
            }))
            .await;
        let (cancel_payload, cancel_err) = parse_tool_payload(&cancel_resp);
        assert!(!cancel_err, "task cancel failed: {cancel_payload}");
        assert_eq!(cancel_payload["cancelled"], true);
        assert_eq!(cancel_payload["status"], "Cancelled");

        let post_cancel_status = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 104,
                "method": "tools/call",
                "params": {
                    "name": "athena_task_status",
                    "arguments": { "task_id": async_task_id }
                }
            }))
            .await;
        let (post_payload, post_err) = parse_tool_payload(&post_cancel_status);
        assert!(!post_err);
        assert_eq!(post_payload["status"], "Cancelled");

        let stored_async = store
            .list_subagents()
            .unwrap()
            .into_iter()
            .find(|s| s.id == async_task_id)
            .expect("async subagent persisted in store");
        assert_eq!(stored_async.status, "Cancelled");

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[tokio::test]
    async fn orchestrator_capabilities_returns_clis_models_environments_and_flags() {
        let store = AthenaStore::open_in_memory().unwrap();
        store
            .upsert_environment(&athena_store::StoredEnvironment {
                id: "env-gpu-1".into(),
                name: "GPU Build Box".into(),
                kind: "ssh".into(),
                host: "gpu.internal".into(),
                port: 22,
                user: "builder".into(),
                tags: vec!["linux".into(), "cuda".into()],
                online: true,
                cpu_pct: 22.0,
                mem_pct: 48.0,
                active_agents: 1,
                latency_ms: 14,
                pinned_project_id: None,
            })
            .unwrap();

        let headless_server = McpServer::new(
            store.clone(),
            std::env::temp_dir(),
            McpAuthConfig::new(None, PermissionMode::AutoAcceptEdits),
        );

        let resp = headless_server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 200,
                "method": "tools/call",
                "params": {
                    "name": "athena_orchestrator_capabilities",
                    "arguments": {}
                }
            }))
            .await;
        let (payload, is_err) = parse_tool_payload(&resp);
        assert!(!is_err, "capabilities call failed: {payload}");
        assert!(payload["installed_clis"].as_array().unwrap().len() >= 3);
        assert!(payload["models"].as_array().unwrap().len() >= 7);
        assert_eq!(payload["environments"].as_array().unwrap().len(), 1);
        assert_eq!(payload["environments"][0]["id"], "env-gpu-1");
        assert_eq!(payload["browser_automation_available"], false);
        assert_eq!(payload["device_tools_available"], true);
        assert_eq!(payload["max_permission_mode"], "Auto-accept edits");

        let bridge_server = headless_server.with_preview_bridge(PreviewBridge::new());
        let resp2 = bridge_server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 201,
                "method": "tools/call",
                "params": {
                    "name": "athena_orchestrator_capabilities",
                    "arguments": {}
                }
            }))
            .await;
        let (payload2, is_err2) = parse_tool_payload(&resp2);
        assert!(!is_err2);
        assert_eq!(payload2["browser_automation_available"], true);
    }

    #[tokio::test]
    async fn preview_tools_drive_bridge_and_enforce_user_take_control() {
        use athena_browser::{BrowserState, PreviewCommand, PreviewStatusSnapshot};
        use std::time::Duration;

        // 1. Headless server without a PreviewBridge returns a clear headless error.
        let headless = test_server(McpAuthConfig::default());
        let headless_resp = headless
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 300,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_status",
                    "arguments": {}
                }
            }))
            .await;
        let (headless_payload, headless_err) = parse_tool_payload(&headless_resp);
        assert!(headless_err);
        assert!(
            headless_payload
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("no active browser bridge")
        );

        // 2. Live PreviewBridge round-trips status, navigate, and click, then rejects on Take Control.
        let bridge = PreviewBridge::new();
        let worker_bridge = bridge.clone();
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_stop = stop_flag.clone();

        let ui_loop = tokio::spawn(async move {
            let mut state = BrowserState::default();
            state.url = "http://localhost:3000".into();
            state.title = "Athena Preview".into();

            while !worker_stop.load(std::sync::atomic::Ordering::SeqCst) {
                for req in worker_bridge.try_drain() {
                    state.user_override_control = worker_bridge.user_override_control();
                    match &req.command {
                        PreviewCommand::GetStatus => {
                            let snap = PreviewStatusSnapshot::from_browser_state(&state);
                            req.respond_ok(serde_json::to_value(snap).unwrap());
                        }
                        PreviewCommand::Navigate { url } => {
                            let target = url.clone();
                            state.url = target.clone();
                            req.respond_ok(json!({ "navigated": true, "url": target }));
                        }
                        PreviewCommand::ClickSelector { selector } => {
                            let sel = selector.clone();
                            req.respond_ok(json!({ "clicked": true, "selector": sel }));
                        }
                        PreviewCommand::TypeText { selector, text } => {
                            let sel = selector.clone();
                            let len = text.len();
                            req.respond_ok(json!({
                                "typed": true,
                                "selector": sel,
                                "length": len
                            }));
                        }
                        PreviewCommand::EvalJs { script } => {
                            let res = script.clone();
                            req.respond_ok(json!({ "result": res }));
                        }
                        PreviewCommand::CaptureSnapshot => {
                            req.respond_ok(json!({
                                "title": state.title,
                                "url": state.url,
                                "elements": []
                            }));
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });

        let server = test_server(McpAuthConfig::default()).with_preview_bridge(bridge.clone());

        let status_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 301,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_status",
                    "arguments": {}
                }
            }))
            .await;
        let (status_payload, status_err) = parse_tool_payload(&status_resp);
        assert!(!status_err, "preview status failed: {status_payload}");
        assert_eq!(status_payload["active_url"], "http://localhost:3000");
        assert_eq!(status_payload["user_override_control"], false);

        let nav_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 302,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_navigate",
                    "arguments": { "url": "http://localhost:3000/dashboard" }
                }
            }))
            .await;
        let (nav_payload, nav_err) = parse_tool_payload(&nav_resp);
        assert!(!nav_err, "preview navigate failed: {nav_payload}");
        assert_eq!(nav_payload["navigated"], true);
        assert_eq!(nav_payload["url"], "http://localhost:3000/dashboard");

        let click_resp = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 303,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_click",
                    "arguments": { "selector": "button#deploy" }
                }
            }))
            .await;
        let (click_payload, click_err) = parse_tool_payload(&click_resp);
        assert!(!click_err, "preview click failed: {click_payload}");
        assert_eq!(click_payload["clicked"], true);
        assert_eq!(click_payload["selector"], "button#deploy");

        // User activates Take Control -> mutating actions are politely rejected with UserHasControl.
        bridge.set_user_override_control(true);

        let blocked_click = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 304,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_click",
                    "arguments": { "selector": "button#deploy" }
                }
            }))
            .await;
        let (blocked_payload, blocked_err) = parse_tool_payload(&blocked_click);
        assert!(blocked_err);
        let blocked_msg = blocked_payload.as_str().unwrap();
        assert!(
            blocked_msg.contains("UserHasControl"),
            "expected UserHasControl message, got: {blocked_msg}"
        );

        let blocked_nav = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 305,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_navigate",
                    "arguments": { "url": "http://localhost:3000/other" }
                }
            }))
            .await;
        let (blocked_nav_payload, blocked_nav_err) = parse_tool_payload(&blocked_nav);
        assert!(blocked_nav_err);
        assert!(
            blocked_nav_payload
                .as_str()
                .unwrap()
                .contains("UserHasControl")
        );

        // Read-only athena_preview_status still succeeds while Take Control is active.
        let status_while_locked = server
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 306,
                "method": "tools/call",
                "params": {
                    "name": "athena_preview_status",
                    "arguments": {}
                }
            }))
            .await;
        let (locked_payload, locked_err) = parse_tool_payload(&status_while_locked);
        assert!(!locked_err);
        assert_eq!(locked_payload["user_override_control"], true);
        assert_eq!(locked_payload["active_url"], "http://localhost:3000/dashboard");

        stop_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = ui_loop.await;
    }
}
