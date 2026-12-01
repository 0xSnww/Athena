use crate::{AgentEvent, parse_stream_json_line};
use athena_core::ProviderKind;

/// Recorded-format Claude Code `stream-json` multi-line wire transcript exercising:
/// init -> thinking -> tool_use -> control_request approval -> rate_limit_event -> text -> result.
pub const CLAUDE_STREAM_JSON_FIXTURE: &str = "\
{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"claude-sess-701\",\"model\":\"claude-sonnet-4-5\",\"tools\":[\"Read\",\"Edit\",\"Bash\"]}\n\
{\"type\":\"assistant\",\"session_id\":\"claude-sess-701\",\"message\":{\"content\":[{\"type\":\"thinking\",\"thinking\":\"Inspecting Cargo.toml before running checks.\"},{\"type\":\"tool_use\",\"name\":\"Read\",\"input\":{\"file_path\":\"crates/athena-agents/Cargo.toml\"}}]}}\n\
{\"type\":\"control_request\",\"request_id\":\"req-bash-42\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Bash\",\"input\":{\"command\":\"cargo test -p athena-agents\"}}}\n\
{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"rejected\",\"resetsAt\":\"2026-12-01T19:30:00Z\",\"message\":\"Claude rate limit exceeded; retry after reset\"}}\n\
{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"All checks \"}]}}\n\
{\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"passed cleanly.\"}}\n\
{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"claude-sess-701\",\"total_cost_usd\":0.0185,\"usage\":{\"input_tokens\":2400,\"output_tokens\":610}}\n";

/// Recorded-format Codex `exec --json` multi-line wire transcript exercising:
/// thread.started -> turn.started -> item.updated command_execution -> item.completed agent_message -> turn.completed usage -> rate_limit_exceeded error.
pub const CODEX_EXEC_JSON_FIXTURE: &str = "\
{\"type\":\"thread.started\",\"thread_id\":\"codex-thr-88\"}\n\
{\"type\":\"turn.started\"}\n\
{\"type\":\"item.updated\",\"item\":{\"id\":\"cmd-1\",\"type\":\"command_execution\",\"command\":\"cargo check --workspace\",\"status\":\"in_progress\"}}\n\
{\"type\":\"item.completed\",\"item\":{\"id\":\"msg-1\",\"type\":\"agent_message\",\"text\":\"Workspace compiles with zero warnings.\"}}\n\
{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1850,\"output_tokens\":420}}\n\
{\"type\":\"error\",\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"Codex quota exhausted\",\"retry_after\":60}}\n";

/// Recorded-format Codex `app-server` JSON-RPC 2.0 server notification/request frames.
pub const CODEX_APP_SERVER_FIXTURE: &str = "\
{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"Running \"}}\n\
{\"jsonrpc\":\"2.0\",\"id\":55,\"method\":\"item/commandExecution/requestApproval\",\"params\":{\"command\":\"cargo test -p athena-agents\"}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"item/agentMessage/delta\",\"params\":{\"delta\":\"verified suite.\"}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"turn/completed\",\"params\":{\"usage\":{\"inputTokens\":900,\"outputTokens\":210}}}\n";

/// Recorded-format Antigravity / ACP JSON-RPC 2.0 `session/update` & `session/request_permission` frames.
pub const ACP_SESSION_FIXTURE: &str = "\
{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-replay-1\",\"update\":{\"sessionUpdate\":\"agent_thought_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Auditing MCP injection...\"}}}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-replay-1\",\"update\":{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"tc-acp-5\",\"title\":\"athena_orchestrator_capabilities\",\"rawInput\":{}}}}\n\
{\"jsonrpc\":\"2.0\",\"id\":91,\"method\":\"session/request_permission\",\"params\":{\"sessionId\":\"acp-replay-1\",\"toolCall\":{\"toolCallId\":\"tc-acp-5\",\"title\":\"run_tests\",\"kind\":\"execute\",\"rawInput\":{\"cmd\":\"cargo test\"}},\"options\":[{\"optionId\":\"allow_once\",\"name\":\"Allow once\",\"kind\":\"allow_once\"},{\"optionId\":\"reject_once\",\"name\":\"Deny\",\"kind\":\"reject_once\"}]}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-replay-1\",\"update\":{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"tc-acp-5\",\"title\":\"run_tests\",\"status\":\"completed\",\"rawOutput\":\"0 warnings\"}}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-replay-1\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Replay \"}}}}\n\
{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"acp-replay-1\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"verified.\"}}}}\n";

/// Replays a multi-line NDJSON transcript through `parse_stream_json_line`.
pub fn replay_ndjson_transcript(provider: ProviderKind, transcript: &str) -> Vec<AgentEvent> {
    transcript
        .lines()
        .flat_map(|line| parse_stream_json_line(provider, line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MAX_INSTRUCTION_SECTION_BYTES, OrchestrationInstructionContext,
        build_claude_args_with_options, build_codex_exec_args_with_options,
        build_orchestration_sections, build_system_prompt, run_acp_exchange_configured,
        run_codex_app_server_stream, write_claude_mcp_config,
    };
    use athena_core::{ApprovalDecision, ModelRef, PermissionMode};
    use serde_json::{Value, json};
    use std::path::Path;
    use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, duplex};
    use tokio::sync::{mpsc, watch};

    async fn send_frame<W: AsyncWrite + Unpin>(w: &mut W, val: &Value) {
        let line = format!("{}\n", serde_json::to_string(val).unwrap());
        w.write_all(line.as_bytes()).await.unwrap();
        w.flush().await.unwrap();
    }

    fn sample_instruction_ctx() -> OrchestrationInstructionContext {
        OrchestrationInstructionContext {
            harness: "agy".into(),
            model_id: "gemini-4-neon".into(),
            model_name: "Gemini 4 Neon".into(),
            thread_id: Some("thr-replay-1".into()),
            worktree_branch: Some("feat/replay".into()),
            permission_mode: PermissionMode::Supervised,
            has_athena_mcp: true,
            has_browser_tools: true,
            has_device_tools: false,
            is_delegated_child: false,
            native_subagents: true,
            mcp_cli_fallback: Some("athena mcp-call".into()),
        }
    }

    #[test]
    fn replay_claude_stream_json_fixture_verifies_events_usage_limit_and_mcp_config() {
        let events = replay_ndjson_transcript(ProviderKind::ClaudeCode, CLAUDE_STREAM_JSON_FIXTURE);

        // Verify exact ordered sequence of parsed wire events.
        assert_eq!(events.len(), 10);
        assert!(matches!(&events[0], AgentEvent::ConversationId(id) if id == "claude-sess-701"));
        assert!(matches!(&events[1], AgentEvent::ConversationId(id) if id == "claude-sess-701"));
        assert!(matches!(&events[2], AgentEvent::ThinkingDelta(t) if t.contains("Cargo.toml")));
        assert!(matches!(&events[3], AgentEvent::ToolCall { name, summary } if name == "Read" && summary.contains("Cargo.toml")));
        assert!(matches!(
            &events[4],
            AgentEvent::ApprovalRequested {
                request_id,
                tool_name,
                summary,
                ..
            } if request_id == "req-bash-42" && tool_name == "Bash" && summary.contains("cargo test")
        ));
        assert!(matches!(
            &events[5],
            AgentEvent::UsageLimit {
                reset_at: Some(ts),
                message,
            } if ts == "2026-12-01T19:30:00Z" && message.contains("Claude rate limit")
        ));
        assert!(matches!(&events[6], AgentEvent::TextDelta(t) if t == "All checks "));
        assert!(matches!(&events[7], AgentEvent::TextDelta(t) if t == "passed cleanly."));
        assert!(matches!(&events[8], AgentEvent::ConversationId(id) if id == "claude-sess-701"));
        assert!(matches!(
            &events[9],
            AgentEvent::Usage {
                input_tokens: 2400,
                output_tokens: 610,
                cost_usd,
            } if (*cost_usd - 0.0185).abs() < 1e-9
        ));

        // Verify Claude CLI MCP config injection + --append-system-prompt + RAII cleanup.
        let ctx = sample_instruction_ctx();
        let sys = build_system_prompt(&ctx).expect("system prompt");
        let guard = write_claude_mcp_config("http://127.0.0.1:4120/mcp", Some("tok-claude-77"))
            .expect("mcp config");
        let cfg_path = guard.path().to_path_buf();
        let args = build_claude_args_with_options(
            "claude-sonnet-4-5",
            Some("claude-sess-701"),
            PermissionMode::AutoAcceptEdits,
            Some(&sys),
            Some(&cfg_path),
        );
        assert!(args.windows(2).any(|w| w == ["--append-system-prompt", sys.as_str()]));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "--mcp-config" && w[1] == cfg_path.display().to_string()));
        let cfg_json: Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(
            cfg_json["mcpServers"]["athena"]["headers"]["Authorization"],
            "Bearer tok-claude-77"
        );
        drop(guard);
        assert!(!cfg_path.exists());
    }

    #[test]
    fn replay_codex_exec_json_fixture_verifies_events_usage_limit_and_mcp_flags() {
        let events = replay_ndjson_transcript(ProviderKind::Codex, CODEX_EXEC_JSON_FIXTURE);

        assert_eq!(events.len(), 5);
        assert!(matches!(&events[0], AgentEvent::ConversationId(id) if id == "codex-thr-88"));
        assert!(matches!(
            &events[1],
            AgentEvent::ToolCall { name, summary }
                if name == "codex:command_execution" && summary == "cargo check --workspace"
        ));
        assert!(matches!(
            &events[2],
            AgentEvent::TextDelta(t) if t == "Workspace compiles with zero warnings."
        ));
        assert!(matches!(
            &events[3],
            AgentEvent::Usage {
                input_tokens: 1850,
                output_tokens: 420,
                ..
            }
        ));
        assert!(matches!(
            &events[4],
            AgentEvent::UsageLimit {
                reset_at: Some(ts),
                message,
            } if ts == "60s" && message == "Codex quota exhausted"
        ));

        let args = build_codex_exec_args_with_options(
            "Verify workspace",
            PermissionMode::Auto,
            Some("http://127.0.0.1:4120/mcp"),
            Some("tok-codex-1"),
            Some("Follow Athena instructions"),
        );
        assert!(args.iter().any(|a| a == r#"mcp_servers.athena.url="http://127.0.0.1:4120/mcp""#));
        assert!(args.iter().any(|a| a.contains("mcp_servers.athena.http_headers.Authorization")));
        assert!(args.iter().any(|a| a.starts_with("developer_instructions=")));
    }

    #[tokio::test]
    async fn replay_codex_app_server_fixture_verifies_additional_context_approvals_usage_and_rate_limit() {
        let (client_read, mut server_write) = duplex(64 * 1024);
        let (server_read, client_write) = duplex(64 * 1024);

        let model = ModelRef::new(ProviderKind::Codex, "gpt-5-codex", "GPT-5 Codex", 256_000);
        let ctx = sample_instruction_ctx();
        let sections = build_orchestration_sections(&ctx);

        let server = tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();

            let init: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(init["method"], "initialize");
            send_frame(
                &mut server_write,
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "ok": true } }),
            )
            .await;

            let thr: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(thr["method"], "thread/start");
            send_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": thr["id"],
                    "result": { "thread": { "id": "codex-app-thr-9" } }
                }),
            )
            .await;

            let turn_start: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(turn_start["method"], "turn/start");
            assert_eq!(turn_start["params"]["threadId"], "codex-app-thr-9");
            let additional = turn_start["params"]["additionalContext"]
                .as_object()
                .expect("expected additionalContext map on Codex turn/start");
            assert!(!additional.is_empty());
            for val in additional.values() {
                let s = val.as_str().unwrap();
                assert!(s.len() < MAX_INSTRUCTION_SECTION_BYTES);
            }

            // Replay recorded server frames (delta -> approval request -> delta -> turn/completed).
            let mut frame_iter = CODEX_APP_SERVER_FIXTURE.lines();
            let f1: Value = serde_json::from_str(frame_iter.next().unwrap()).unwrap();
            send_frame(&mut server_write, &f1).await;

            let f2: Value = serde_json::from_str(frame_iter.next().unwrap()).unwrap();
            send_frame(&mut server_write, &f2).await;

            // Expect approval JSON-RPC response for id 55.
            let approval_resp: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(approval_resp["id"], 55);
            assert_eq!(approval_resp["result"]["decision"], "accept");

            for rest in frame_iter {
                let frame: Value = serde_json::from_str(rest).unwrap();
                send_frame(&mut server_write, &frame).await;
            }
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_steer_tx, mut steer_rx) = mpsc::unbounded_channel::<String>();
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let (approval_tx, mut approval_rx) =
            mpsc::unbounded_channel::<(String, ApprovalDecision)>();

        let client_task = tokio::spawn(async move {
            run_codex_app_server_stream(
                client_read,
                client_write,
                &model,
                "Run replay checks",
                Path::new("/tmp/workspace"),
                None,
                PermissionMode::Supervised,
                &sections,
                &tx,
                &mut steer_rx,
                &mut cancel_rx,
                &mut approval_rx,
            )
            .await
        });

        let mut saw_tid = false;
        let mut saw_approval = false;
        let mut saw_usage = false;
        let mut text = String::new();

        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::ConversationId(id) if id == "codex-app-thr-9" => saw_tid = true,
                AgentEvent::ApprovalRequested {
                    request_id,
                    summary,
                    ..
                } => {
                    assert_eq!(request_id, "codex-approval-55");
                    assert_eq!(summary, "cargo test -p athena-agents");
                    saw_approval = true;
                    approval_tx
                        .send((request_id, ApprovalDecision::AllowOnce))
                        .unwrap();
                }
                AgentEvent::TextDelta(t) => text.push_str(&t),
                AgentEvent::Usage {
                    input_tokens: 900,
                    output_tokens: 210,
                    ..
                } => saw_usage = true,
                _ => {}
            }
        }

        let collected = client_task.await.unwrap().unwrap();
        server.await.unwrap();
        assert_eq!(collected, "Running verified suite.");
        assert_eq!(text, "Running verified suite.");
        assert!(saw_tid);
        assert!(saw_approval);
        assert!(saw_usage);

        // Also verify Codex app-server rate-limit classification + early-stop gating.
        let (rl_read, mut rl_server_write) = duplex(16 * 1024);
        let (rl_server_read, rl_write) = duplex(16 * 1024);
        let rl_server = tokio::spawn(async move {
            let mut lines = BufReader::new(rl_server_read).lines();
            let init: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            send_frame(
                &mut rl_server_write,
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": {} }),
            )
            .await;
            let thr: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            send_frame(
                &mut rl_server_write,
                &json!({ "jsonrpc": "2.0", "id": thr["id"], "result": { "threadId": "thr-rl" } }),
            )
            .await;
            let _turn: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            send_frame(
                &mut rl_server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "turn/failed",
                    "params": {
                        "error": {
                            "code": "rate_limit_exceeded",
                            "message": "Codex usage cap reached",
                            "resetsAt": "2026-12-01T20:00:00Z"
                        }
                    }
                }),
            )
            .await;
        });

        let (rl_tx, mut rl_rx) = mpsc::unbounded_channel();
        let (_stx, mut srx) = mpsc::unbounded_channel();
        let (_ctx, mut crx) = watch::channel(false);
        let (_atx, mut arx) = mpsc::unbounded_channel();
        let model2 = ModelRef::new(ProviderKind::Codex, "gpt-5-codex", "GPT-5 Codex", 256_000);
        let rl_res = run_codex_app_server_stream(
            rl_read,
            rl_write,
            &model2,
            "Prompt",
            Path::new("."),
            None,
            PermissionMode::FullAccess,
            &[],
            &rl_tx,
            &mut srx,
            &mut crx,
            &mut arx,
        )
        .await;
        rl_server.await.unwrap();
        assert!(rl_res.is_err());
        drop(rl_tx);

        let mut saw_usage_limit = false;
        while let Some(ev) = rl_rx.recv().await {
            if let AgentEvent::UsageLimit { reset_at, message } = ev {
                assert_eq!(reset_at.as_deref(), Some("2026-12-01T20:00:00Z"));
                assert_eq!(message, "Codex usage cap reached");
                saw_usage_limit = true;
            }
        }
        assert!(saw_usage_limit);
    }

    #[tokio::test]
    async fn replay_acp_jsonrpc_fixture_verifies_mcp_injection_instructions_approvals_and_early_cancel() {
        let (client_read, mut server_write) = duplex(64 * 1024);
        let (server_read, client_write) = duplex(64 * 1024);
        let ctx = sample_instruction_ctx();

        let server = tokio::spawn(async move {
            let mut lines = BufReader::new(server_read).lines();

            // 1. initialize
            let init: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(init["method"], "initialize");
            send_frame(
                &mut server_write,
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "protocolVersion": 1 } }),
            )
            .await;

            // 2. session/new with mcpServers & bearer token
            let sess: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(sess["method"], "session/new");
            let mcp = sess["params"]["mcpServers"].as_array().unwrap();
            assert_eq!(mcp.len(), 1);
            assert_eq!(mcp[0]["name"], "athena");
            assert_eq!(mcp[0]["url"], "http://127.0.0.1:4120/mcp");
            assert_eq!(mcp[0]["headers"][0]["name"], "Authorization");
            assert_eq!(mcp[0]["headers"][0]["value"], "Bearer acp-token-99");
            send_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": sess["id"],
                    "result": { "sessionId": "acp-replay-1" }
                }),
            )
            .await;

            // 3. session/prompt wrapped with <athena_instructions>
            let prompt_req: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(prompt_req["method"], "session/prompt");
            let prompt_text = prompt_req["params"]["prompt"][0]["text"].as_str().unwrap();
            assert!(prompt_text.contains("<athena_instructions>"));
            assert!(prompt_text.contains("athena_delegate_task"));
            assert!(prompt_text.contains("<user_request>\nRun the replay suite\n</user_request>"));
            let prompt_id = prompt_req["id"].clone();

            // 4. Replay recorded ACP fixture frames
            let mut frames = ACP_SESSION_FIXTURE.lines();
            for _ in 0..3 {
                let f: Value = serde_json::from_str(frames.next().unwrap()).unwrap();
                send_frame(&mut server_write, &f).await;
            }

            // Wait for client's approval decision to rpc id 91.
            let perm_resp: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(perm_resp["id"], 91);
            assert_eq!(perm_resp["result"]["outcome"]["optionId"], "allow_once");

            for rest in frames {
                let f: Value = serde_json::from_str(rest).unwrap();
                send_frame(&mut server_write, &f).await;
            }

            send_frame(
                &mut server_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": prompt_id,
                    "result": {
                        "stopReason": "end_turn",
                        "usage": { "inputTokens": 512, "outputTokens": 128, "costUsd": 0.004 }
                    }
                }),
            )
            .await;
        });

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_stx, mut srx) = mpsc::unbounded_channel::<String>();
        let (_ctx, mut crx) = watch::channel(false);
        let (approval_tx, mut arx) = mpsc::unbounded_channel::<(String, ApprovalDecision)>();

        let client_task = tokio::spawn(async move {
            run_acp_exchange_configured(
                client_read,
                client_write,
                Path::new("/tmp/workspace"),
                Some("gemini-4-neon"),
                None,
                PermissionMode::Supervised,
                Some("http://127.0.0.1:4120/mcp"),
                Some("acp-token-99"),
                Some(&ctx),
                "Run the replay suite",
                &tx,
                &mut srx,
                &mut crx,
                &mut arx,
            )
            .await
        });

        let mut saw_thought = false;
        let mut saw_tool = false;
        let mut saw_approval = false;
        let mut saw_usage = false;
        let mut out_text = String::new();

        while let Some(ev) = rx.recv().await {
            match ev {
                AgentEvent::ThinkingDelta(t) if t.contains("MCP injection") => saw_thought = true,
                AgentEvent::ToolCall { name, .. } if name == "athena_orchestrator_capabilities" => {
                    saw_tool = true
                }
                AgentEvent::ApprovalRequested {
                    request_id,
                    tool_name,
                    ..
                } => {
                    assert_eq!(request_id, "tc-acp-5");
                    assert_eq!(tool_name, "run_tests");
                    saw_approval = true;
                    approval_tx
                        .send((request_id, ApprovalDecision::AllowOnce))
                        .unwrap();
                }
                AgentEvent::TextDelta(t) => out_text.push_str(&t),
                AgentEvent::Usage {
                    input_tokens: 512,
                    output_tokens: 128,
                    ..
                } => saw_usage = true,
                _ => {}
            }
        }

        let collected = client_task.await.unwrap().unwrap();
        server.await.unwrap();
        assert_eq!(collected, "Replay verified.");
        assert_eq!(out_text, "Replay verified.");
        assert!(saw_thought);
        assert!(saw_tool);
        assert!(saw_approval);
        assert!(saw_usage);

        // Verify slash command stays unwrapped in ACP session/prompt.
        let (sc_read, mut sc_sw) = duplex(16 * 1024);
        let (sc_sr, sc_write) = duplex(16 * 1024);
        let ctx_slash = sample_instruction_ctx();
        let sc_server = tokio::spawn(async move {
            let mut lines = BufReader::new(sc_sr).lines();
            let init: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            send_frame(
                &mut sc_sw,
                &json!({ "jsonrpc": "2.0", "id": init["id"], "result": { "protocolVersion": 1 } }),
            )
            .await;
            let sess: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            send_frame(
                &mut sc_sw,
                &json!({ "jsonrpc": "2.0", "id": sess["id"], "result": { "sessionId": "acp-slash" } }),
            )
            .await;
            let prompt_req: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(prompt_req["params"]["prompt"][0]["text"], "/compact");
            send_frame(
                &mut sc_sw,
                &json!({ "jsonrpc": "2.0", "id": prompt_req["id"], "result": { "stopReason": "end_turn" } }),
            )
            .await;
        });

        let (tx2, _rx2) = mpsc::unbounded_channel();
        let (_stx2, mut srx2) = mpsc::unbounded_channel();
        let (_ctx2, mut crx2) = watch::channel(false);
        let (_atx2, mut arx2) = mpsc::unbounded_channel();
        run_acp_exchange_configured(
            sc_read,
            sc_write,
            Path::new("."),
            None,
            None,
            PermissionMode::FullAccess,
            None,
            None,
            Some(&ctx_slash),
            "/compact",
            &tx2,
            &mut srx2,
            &mut crx2,
            &mut arx2,
        )
        .await
        .unwrap();
        sc_server.await.unwrap();

        // Verify early-stop gating: cancel during `initialize` before turn start aborts immediately.
        let (ec_read, _ec_sw) = duplex(8 * 1024);
        let (_ec_sr, ec_write) = duplex(8 * 1024);
        let (tx3, _rx3) = mpsc::unbounded_channel();
        let (_stx3, mut srx3) = mpsc::unbounded_channel();
        let (cancel_tx3, mut crx3) = watch::channel(false);
        let (_atx3, mut arx3) = mpsc::unbounded_channel();

        let trigger = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            let _ = cancel_tx3.send(true);
        });
        let early_res = run_acp_exchange_configured(
            ec_read,
            ec_write,
            Path::new("."),
            None,
            None,
            PermissionMode::FullAccess,
            None,
            None,
            None,
            "Never starts",
            &tx3,
            &mut srx3,
            &mut crx3,
            &mut arx3,
        )
        .await;
        trigger.await.unwrap();
        assert!(early_res.is_err());
        assert!(early_res.unwrap_err().contains("cancelled"));
    }
}
