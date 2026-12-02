use athena_core::{
    ApprovalDecision, ChatItem, ChatItemKind, PermissionMode, Project, Thread,
};
use athena_daemon::{
    AthenaDaemon, DaemonClient, DaemonConfig, DaemonEvent, DaemonRequest, DaemonRpcResponse,
};
use athena_store::{
    AthenaStore, StoredApprovalRequest, StoredAutomation, StoredCheckpoint, StoredSubagent,
};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn init_temp_git_repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "athena-daemon-test-{name}-{}",
        uuid::Uuid::new_v4()
    ));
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
    std::fs::write(dir.join("notes.txt"), "initial-content\n").unwrap();
    run(&["add", "notes.txt"]);
    run(&["commit", "-m", "initial commit"]);
    dir
}

async fn spawn_test_daemon(
    store: AthenaStore,
    repo_root: PathBuf,
    bearer_token: Option<String>,
    max_permission_mode: PermissionMode,
) -> athena_daemon::DaemonServerHandle {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("bind ephemeral port");
    let config = DaemonConfig {
        bind_addr: listener.local_addr().unwrap(),
        repo_root,
        bearer_token,
        max_permission_mode,
        enable_scheduler: false,
        preview_bridge: None,
        use_live_cli: false,
    };
    let daemon = AthenaDaemon::new(store, config).expect("create AthenaDaemon");
    daemon
        .start_on_listener(listener)
        .await
        .expect("start daemon on listener")
}

#[tokio::test]
async fn health_snapshot_recovery_and_bearer_auth() {
    let store = AthenaStore::open_in_memory().unwrap();
    // Seed an orphaned subagent and pending approval to verify boot recovery runs automatically.
    store
        .upsert_subagent(&StoredSubagent {
            id: "sub-orphan-1".into(),
            thread_id: "t-orphan".into(),
            role: "Crashed Runner".into(),
            model: "Gemini 4 Neon".into(),
            env_id: "env-local".into(),
            status: "Running".into(),
            progress_pct: 30,
            last_action: "running".into(),
            elapsed_secs: 5,
        })
        .unwrap();
    store
        .upsert_approval_request(&StoredApprovalRequest {
            id: "appr-orphan-1".into(),
            thread_id: "t-orphan".into(),
            tool_name: "bash".into(),
            summary: "rm -rf /tmp/x".into(),
            options: vec!["Allow".into(), "Deny".into()],
            decision: ApprovalDecision::Pending,
            subagent_role: None,
            created_at: Utc::now(),
            resolved_at: None,
        })
        .unwrap();

    let handle = spawn_test_daemon(
        store,
        std::env::temp_dir(),
        Some("top-secret-token".into()),
        PermissionMode::FullAccess,
    )
    .await;

    // Health endpoint is open even when bearer auth is configured.
    let anon = DaemonClient::new(handle.base_url(), None);
    let health = anon.health().await.expect("GET /api/health");
    assert_eq!(health.status, "ok");
    assert!(health.capabilities.mcp_enabled);
    assert!(health.capabilities.checkpoints_enabled);
    assert!(health.capabilities.acp_enabled);
    assert!(!health.capabilities.host_name.is_empty());

    // Snapshot rejects missing or wrong bearer token.
    assert!(anon.snapshot().await.is_err());
    let wrong = DaemonClient::new(handle.base_url(), Some("wrong-token".into()));
    assert!(wrong.snapshot().await.is_err());

    // Snapshot succeeds with valid token and reports boot crash recovery.
    let authed = DaemonClient::new(handle.base_url(), Some("top-secret-token".into()));
    let snap = authed.snapshot().await.expect("GET /api/snapshot");
    assert!(
        snap.recovery_report_summary.contains("1 orphaned subagent"),
        "unexpected recovery summary: {}",
        snap.recovery_report_summary
    );
    assert!(
        snap.recovery_report_summary.contains("1 pending approval"),
        "unexpected recovery summary: {}",
        snap.recovery_report_summary
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn rpc_create_send_get_items_and_ws_live_events() {
    let store = AthenaStore::open_in_memory().unwrap();
    let project = Project::new("DaemonProj", std::env::temp_dir().to_string_lossy(), "main");
    store.upsert_project(&project).unwrap();

    let token = "ws-secret-99";
    let handle = spawn_test_daemon(
        store,
        std::env::temp_dir(),
        Some(token.into()),
        PermissionMode::AutoAcceptEdits,
    )
    .await;
    let client = DaemonClient::new(handle.base_url(), Some(token.into()));

    // Connect WebSocket subscriber with Authorization header BEFORE sending turn.
    let mut ws_req = handle.ws_url().into_client_request().unwrap();
    ws_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {token}").parse().unwrap(),
    );
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(ws_req)
        .await
        .expect("connect /ws");

    // CreateThread via POST /api/rpc (permission mode clamped from FullAccess -> AutoAcceptEdits).
    let created_val = client
        .rpc(&DaemonRequest::CreateThread {
            project_id: project.id.clone(),
            title: "Headless streaming thread".into(),
            create_worktree: false,
            base_branch: None,
            permission_mode: Some(PermissionMode::FullAccess),
        })
        .await
        .expect("CreateThread RPC");
    let thread: Thread = serde_json::from_value(created_val).unwrap();
    assert_eq!(thread.title, "Headless streaming thread");
    assert_eq!(thread.permission_mode, PermissionMode::AutoAcceptEdits);

    // SendTurn via POST /api/rpc.
    let send_val = client
        .rpc(&DaemonRequest::SendTurn {
            thread_id: thread.id.clone(),
            prompt: "Summarize workspace status concisely".into(),
            permission_mode: None,
            use_live_cli: false,
        })
        .await
        .expect("SendTurn RPC");
    assert_eq!(send_val["status"], "started");

    // Receive TurnStarted -> TextDelta(s) -> TurnCompleted over /ws.
    let mut saw_started = false;
    let mut delta_count = 0usize;
    let mut completed_text = String::new();

    let collect_result = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(frame) = ws_stream.next().await {
            let msg = frame.expect("ws frame");
            let WsMessage::Text(txt) = msg else {
                continue;
            };
            let ev: DaemonEvent = serde_json::from_str(txt.as_str()).expect("parse DaemonEvent");
            match ev {
                DaemonEvent::TurnStarted { thread_id, .. } if thread_id == thread.id => {
                    saw_started = true;
                }
                DaemonEvent::TextDelta { thread_id, delta } if thread_id == thread.id => {
                    if !delta.is_empty() {
                        delta_count += 1;
                    }
                }
                DaemonEvent::TurnCompleted {
                    thread_id,
                    full_text,
                } if thread_id == thread.id => {
                    completed_text = full_text;
                    break;
                }
                _ => {}
            }
        }
    })
    .await;
    assert!(collect_result.is_ok(), "timed out waiting for WS turn events");
    assert!(saw_started, "expected TurnStarted event over /ws");
    assert!(delta_count > 0, "expected TextDelta events over /ws");
    assert!(
        completed_text.contains("Summarize workspace status concisely"),
        "unexpected completed_text: {completed_text}"
    );

    // Verify GetThreadItems persisted both UserMessage and AssistantMessage.
    let items_val = client
        .rpc(&DaemonRequest::GetThreadItems {
            thread_id: thread.id.clone(),
        })
        .await
        .expect("GetThreadItems RPC");
    let items: Vec<ChatItem> = serde_json::from_value(items_val).unwrap();
    assert!(items.len() >= 2);
    assert!(matches!(items[0].kind, ChatItemKind::UserMessage { .. }));
    assert!(
        items
            .iter()
            .any(|i| matches!(i.kind, ChatItemKind::AssistantMessage { .. })),
        "expected persisted AssistantMessage"
    );

    // Also test sending a DaemonRequest directly over the WebSocket connection.
    let ws_rpc_json = serde_json::to_string(&DaemonRequest::ListThreads {
        project_id: Some(project.id.clone()),
    })
    .unwrap();
    ws_stream
        .send(WsMessage::Text(ws_rpc_json.into()))
        .await
        .expect("send DaemonRequest over /ws");
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(WsMessage::Text(txt))) = ws_stream.next().await {
            if let Ok(resp) = serde_json::from_str::<DaemonRpcResponse>(txt.as_str()) {
                return resp;
            }
        }
        panic!("did not receive WS RPC response");
    })
    .await
    .expect("ws rpc reply timeout");
    assert!(reply.ok);
    let listed: Vec<Thread> = serde_json::from_value(reply.data.unwrap()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, thread.id);

    let _ = ws_stream.close(None).await;
    handle.shutdown().await;
}

#[tokio::test]
async fn mcp_endpoint_tools_list_thread_list_and_auth_rejection() {
    let store = AthenaStore::open_in_memory().unwrap();
    let model = athena_core::ModelRef::default_catalog().remove(0);
    let seeded = Thread::new("proj-mcp", "MCP visible thread", model, "env-local");
    store.upsert_thread(&seeded).unwrap();

    let handle = spawn_test_daemon(
        store,
        std::env::temp_dir(),
        Some("mcp-token-xyz".into()),
        PermissionMode::FullAccess,
    )
    .await;

    // Unauthorized request must be rejected with JSON-RPC error -32001.
    let unauth_client = DaemonClient::new(handle.base_url(), Some("wrong".into()));
    let unauth_resp = unauth_client
        .mcp_call(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list"
        }))
        .await
        .expect("unauth /mcp call");
    assert_eq!(unauth_resp["error"]["code"], -32001);

    // Authorized `tools/list`.
    let client = DaemonClient::new(handle.base_url(), Some("mcp-token-xyz".into()));
    let list_resp = client
        .mcp_call(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .await
        .expect("tools/list");
    let tools = list_resp["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 31);

    // Authorized `tools/call` -> `athena_thread_list`.
    let call_resp = client
        .mcp_call(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "athena_thread_list",
                "arguments": {
                    "project_id": "proj-mcp"
                }
            }
        }))
        .await
        .expect("athena_thread_list");
    assert_eq!(call_resp["result"]["isError"], false);
    let payload_text = call_resp["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(payload_text).unwrap();
    assert_eq!(payload["count"], 1);
    assert_eq!(payload["threads"][0]["id"], seeded.id);

    handle.shutdown().await;
}

#[tokio::test]
async fn checkpoints_captured_on_turn_and_rollback_restores_repo_and_scheduler_fires() {
    let repo = init_temp_git_repo("cp");
    let store = AthenaStore::open_in_memory().unwrap();
    let project = Project::new("GitRepo", repo.to_string_lossy(), "main");
    store.upsert_project(&project).unwrap();

    // Seed a due interval automation.
    store
        .upsert_automation(&StoredAutomation {
            id: "auto-interval-test".into(),
            name: "Sync Nodes".into(),
            trigger_kind: "Interval".into(),
            schedule_expr: "60".into(),
            action_kind: "SyncEnvironments".into(),
            action_payload: "".into(),
            enabled: true,
            last_run_at: None,
            last_status: None,
        })
        .unwrap();

    let handle = spawn_test_daemon(store, repo.clone(), None, PermissionMode::FullAccess).await;
    let client = DaemonClient::new(handle.base_url(), None);
    let mut ev_rx = handle.daemon.subscribe_events();

    let thread: Thread = serde_json::from_value(
        client
            .rpc(&DaemonRequest::CreateThread {
                project_id: project.id.clone(),
                title: "Checkpoint thread".into(),
                create_worktree: false,
                base_branch: None,
                permission_mode: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();

    client
        .rpc(&DaemonRequest::SendTurn {
            thread_id: thread.id.clone(),
            prompt: "Run turn in git repo".into(),
            permission_mode: None,
            use_live_cli: false,
        })
        .await
        .unwrap();

    // Wait for TurnCompleted so both pre and post checkpoints are recorded.
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Ok(ev) = ev_rx.recv().await {
            if matches!(ev, DaemonEvent::TurnCompleted { ref thread_id, .. } if thread_id == &thread.id) {
                break;
            }
        }
    })
    .await
    .expect("turn completed");

    let cps: Vec<StoredCheckpoint> = serde_json::from_value(
        client
            .rpc(&DaemonRequest::ListCheckpoints {
                thread_id: thread.id.clone(),
            })
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(cps.len() >= 2, "expected pre & post checkpoints, got {}", cps.len());

    // Mutate file on disk, then rollback to the first checkpoint.
    std::fs::write(repo.join("notes.txt"), "mutated-content\n").unwrap();
    client
        .rpc(&DaemonRequest::RollbackCheckpoint {
            thread_id: thread.id.clone(),
            git_ref: cps[0].git_ref.clone(),
        })
        .await
        .expect("rollback checkpoint");
    assert_eq!(
        std::fs::read_to_string(repo.join("notes.txt")).unwrap(),
        "initial-content\n"
    );

    // Evaluate scheduler once and confirm AutomationFired event + persistence.
    let fired = handle
        .daemon
        .evaluate_automations_once()
        .await
        .expect("evaluate automations");
    assert_eq!(fired, 1);
    let auto_ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(ev @ DaemonEvent::AutomationFired { .. }) = ev_rx.recv().await {
                return ev;
            }
        }
    })
    .await
    .expect("AutomationFired broadcast");
    match auto_ev {
        DaemonEvent::AutomationFired {
            automation_id,
            name,
            status,
        } => {
            assert_eq!(automation_id, "auto-interval-test");
            assert_eq!(name, "Sync Nodes");
            assert_eq!(status, "synced");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    handle.shutdown().await;
    let _ = std::fs::remove_dir_all(&repo);
}

#[tokio::test]
async fn concurrent_turns_steer_cancel_and_approval_resolution() {
    let store = AthenaStore::open_in_memory().unwrap();
    let project = Project::new("ConcurrentProj", std::env::temp_dir().to_string_lossy(), "main");
    store.upsert_project(&project).unwrap();

    // Seed a pending approval request to exercise ResolveApproval RPC.
    let approval_id = "appr-live-1";
    let handle = spawn_test_daemon(store.clone(), std::env::temp_dir(), None, PermissionMode::FullAccess).await;
    let client = DaemonClient::new(handle.base_url(), None);
    let mut ev_rx = handle.daemon.subscribe_events();

    let t1: Thread = serde_json::from_value(
        client
            .rpc(&DaemonRequest::CreateThread {
                project_id: project.id.clone(),
                title: "Steered concurrent thread".into(),
                create_worktree: false,
                base_branch: None,
                permission_mode: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();
    let t2: Thread = serde_json::from_value(
        client
            .rpc(&DaemonRequest::CreateThread {
                project_id: project.id.clone(),
                title: "Cancelled concurrent thread".into(),
                create_worktree: false,
                base_branch: None,
                permission_mode: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();

    store
        .upsert_approval_request(&StoredApprovalRequest {
            id: approval_id.into(),
            thread_id: t1.id.clone(),
            tool_name: "shell".into(),
            summary: "cargo test".into(),
            options: vec!["Allow once".into(), "Deny".into()],
            decision: ApprovalDecision::Pending,
            subagent_role: None,
            created_at: Utc::now(),
            resolved_at: None,
        })
        .unwrap();

    // Start two concurrent turns with enough words so mid-turn steer and cancel land cleanly.
    let long_prompt = (0..25)
        .map(|i| format!("token{i}"))
        .collect::<Vec<_>>()
        .join(" ");

    client
        .rpc(&DaemonRequest::SendTurn {
            thread_id: t1.id.clone(),
            prompt: long_prompt.clone(),
            permission_mode: None,
            use_live_cli: false,
        })
        .await
        .unwrap();
    client
        .rpc(&DaemonRequest::SendTurn {
            thread_id: t2.id.clone(),
            prompt: long_prompt,
            permission_mode: None,
            use_live_cli: false,
        })
        .await
        .unwrap();

    // Steer t1 mid-flight and cancel t2 mid-flight.
    let steer_res = client
        .rpc(&DaemonRequest::SteerTurn {
            thread_id: t1.id.clone(),
            prompt: "Focus on zero warnings".into(),
        })
        .await
        .unwrap();
    assert_eq!(steer_res["steered"], true);

    let cancel_res = client
        .rpc(&DaemonRequest::CancelTurn {
            thread_id: t2.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(cancel_res["cancelled"], true);

    // Resolve approval via RPC.
    let appr_res = client
        .rpc(&DaemonRequest::ResolveApproval {
            request_id: approval_id.into(),
            decision: ApprovalDecision::AllowOnce,
        })
        .await
        .unwrap();
    assert_eq!(appr_res["resolved"], true);
    let stored_apprs = store.list_approval_requests(&t1.id).unwrap();
    assert_eq!(stored_apprs[0].decision, ApprovalDecision::AllowOnce);

    // Wait for t1 completion (with steered text) and t2 cancellation error.
    let mut t1_completed: Option<String> = None;
    let mut t2_cancelled = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        while t1_completed.is_none() || !t2_cancelled {
            if let Ok(ev) = ev_rx.recv().await {
                match ev {
                    DaemonEvent::TurnCompleted {
                        thread_id,
                        full_text,
                    } if thread_id == t1.id => {
                        t1_completed = Some(full_text);
                    }
                    DaemonEvent::TurnError { thread_id, error } if thread_id == t2.id => {
                        assert!(error.to_lowercase().contains("cancel"));
                        t2_cancelled = true;
                    }
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("wait for concurrent steer + cancel outcomes");

    assert!(
        t1_completed
            .as_deref()
            .unwrap()
            .contains("Focus on zero warnings"),
        "expected steered text in t1 output: {t1_completed:?}"
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn mcp_delegate_task_sync_executes_live_via_local_delegation_runtime() {
    let store = AthenaStore::open_in_memory().unwrap();
    let model = athena_core::ModelRef::default_catalog().remove(0);
    let thread = Thread::new("proj-del", "Live delegation parent", model, "env-local");
    store.upsert_thread(&thread).unwrap();

    let token = "delegate-secret-1";
    let handle = spawn_test_daemon(
        store.clone(),
        std::env::temp_dir(),
        Some(token.into()),
        PermissionMode::AutoAcceptEdits,
    )
    .await;

    assert_eq!(handle.mcp_url(), format!("{}/mcp", handle.base_url()));
    assert_eq!(handle.bearer_token(), Some(token));
    assert_eq!(handle.daemon().mcp_url(), handle.mcp_url());

    let mut ev_rx = handle.daemon.subscribe_events();
    let client = DaemonClient::new(handle.base_url(), Some(token.into()));

    let resp = client
        .mcp_call(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "athena_delegate_task",
                "arguments": {
                    "thread_id": thread.id,
                    "role": "QA Verifier",
                    "prompt": "Verify live delegation over daemon MCP",
                    "mode": "sync",
                    "permission_mode": "Full access"
                }
            }
        }))
        .await
        .expect("POST /mcp athena_delegate_task");

    assert_eq!(resp["result"]["isError"], false, "unexpected error: {resp}");
    let payload_text = resp["result"]["content"][0]["text"].as_str().unwrap();
    let payload: Value = serde_json::from_str(payload_text).unwrap();
    assert_eq!(payload["executed"], true);
    assert_eq!(payload["status"], "Completed");
    assert_eq!(payload["clamped"], true);
    assert_eq!(payload["effective_permission_mode"], "Auto-accept edits");
    let output = payload["output"].as_str().expect("expected subagent output");
    assert!(
        output.contains("Verify live delegation over daemon MCP"),
        "unexpected subagent output: {output}"
    );

    let task_id = payload["task_id"].as_str().unwrap().to_string();
    let stored_subagents = handle.store().list_subagents().unwrap();
    let row = stored_subagents
        .iter()
        .find(|s| s.id == task_id)
        .expect("persisted subagent row");
    assert_eq!(row.status, "Completed");

    // Confirm SubagentUpdated broadcast was emitted.
    let mut saw_completed_subagent_ev = false;
    while let Ok(ev) = ev_rx.try_recv() {
        if matches!(
            ev,
            DaemonEvent::SubagentUpdated { ref subagent_id, ref status }
                if subagent_id == &task_id && status == "Completed"
        ) {
            saw_completed_subagent_ev = true;
            break;
        }
    }
    assert!(
        saw_completed_subagent_ev,
        "expected DaemonEvent::SubagentUpdated(Completed)"
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn preview_proxy_proxies_loopback_and_rejects_non_loopback_urls() {
    // Spawn a real local loopback HTTP server to serve as the target dev server.
    let preview_listener =
        TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .await
            .expect("bind local preview server");
    let preview_addr = preview_listener.local_addr().unwrap();
    let preview_router = axum::Router::new().route(
        "/hello",
        axum::routing::get(|| async {
            (
                axum::http::StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                "<h1>Loopback Preview OK</h1>",
            )
        }),
    );
    let preview_task = tokio::spawn(async move {
        let _ = axum::serve(preview_listener, preview_router).await;
    });

    let store = AthenaStore::open_in_memory().unwrap();
    let token = "preview-secret-77";
    let handle = spawn_test_daemon(
        store,
        std::env::temp_dir(),
        Some(token.into()),
        PermissionMode::FullAccess,
    )
    .await;

    let client = DaemonClient::new(handle.base_url(), Some(token.into()));
    let http = reqwest::Client::new();

    // 1. Proxies valid loopback URL using client.preview_proxy_url (query token auth).
    let target_url = format!("http://{preview_addr}/hello?mode=dev");
    let proxy_url = client.preview_proxy_url(&target_url);
    let ok_resp = http
        .get(&proxy_url)
        .send()
        .await
        .expect("GET /api/preview/proxy");
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);
    let ct = ok_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/html"), "unexpected content-type: {ct}");
    let body = ok_resp.text().await.unwrap();
    assert_eq!(body, "<h1>Loopback Preview OK</h1>");

    // 2. Rejects unauthorized caller with 401.
    let anon_client = DaemonClient::new(handle.base_url(), None);
    let unauth_resp = http
        .get(anon_client.preview_proxy_url(&target_url))
        .send()
        .await
        .expect("unauth preview proxy");
    assert_eq!(unauth_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 3. Rejects cloud metadata & external URLs with 400 Bad Request.
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "https://example.com/",
        "http://0.0.0.0:8080/",
    ] {
        let blocked_resp = http
            .get(client.preview_proxy_url(blocked))
            .send()
            .await
            .expect("blocked preview proxy");
        assert_eq!(
            blocked_resp.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "expected HTTP 400 for blocked preview target {blocked}"
        );
    }

    preview_task.abort();
    handle.shutdown().await;
}

#[tokio::test]
async fn daemon_client_subscribe_events_streams_live_events_over_ws() {
    let store = AthenaStore::open_in_memory().unwrap();
    let project = Project::new("WsHelperProj", std::env::temp_dir().to_string_lossy(), "main");
    store.upsert_project(&project).unwrap();

    let token = "ws-helper-secret";
    let handle = spawn_test_daemon(
        store,
        std::env::temp_dir(),
        Some(token.into()),
        PermissionMode::FullAccess,
    )
    .await;

    // Wrong token must fail WebSocket connection.
    let bad_client = DaemonClient::new(handle.base_url(), Some("wrong-token".into()));
    assert!(bad_client.subscribe_events().await.is_err());

    // Valid token connects and streams live DaemonEvents.
    let client = DaemonClient::new(handle.base_url(), Some(token.into()));
    let mut rx = client
        .subscribe_events()
        .await
        .expect("subscribe_events via DaemonClient");

    let thread: Thread = serde_json::from_value(
        client
            .rpc(&DaemonRequest::CreateThread {
                project_id: project.id.clone(),
                title: "DaemonClient WS helper thread".into(),
                create_worktree: false,
                base_branch: None,
                permission_mode: None,
            })
            .await
            .unwrap(),
    )
    .unwrap();

    client
        .rpc(&DaemonRequest::SendTurn {
            thread_id: thread.id.clone(),
            prompt: "Stream through DaemonClient helper".into(),
            permission_mode: None,
            use_live_cli: false,
        })
        .await
        .unwrap();

    let mut saw_started = false;
    let mut saw_delta = false;
    let mut completed_text = None;

    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = rx.recv().await {
            match ev {
                DaemonEvent::TurnStarted { thread_id, .. } if thread_id == thread.id => {
                    saw_started = true;
                }
                DaemonEvent::TextDelta { thread_id, delta } if thread_id == thread.id => {
                    if !delta.is_empty() {
                        saw_delta = true;
                    }
                }
                DaemonEvent::TurnCompleted {
                    thread_id,
                    full_text,
                } if thread_id == thread.id => {
                    completed_text = Some(full_text);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for DaemonClient::subscribe_events");

    assert!(saw_started, "expected TurnStarted");
    assert!(saw_delta, "expected TextDelta");
    assert!(
        completed_text
            .as_deref()
            .unwrap_or("")
            .contains("Stream through DaemonClient helper"),
        "unexpected completed_text: {completed_text:?}"
    );

    handle.shutdown().await;
}
