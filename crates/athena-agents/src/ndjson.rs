use crate::AgentEvent;
use athena_core::ProviderKind;
use serde_json::Value;

/// Parses one NDJSON line emitted by `agy --output-format stream-json`,
/// `claude --print --input-format stream-json --output-format stream-json --verbose`,
/// or `codex exec --json`.
/// Gracefully falls back to plain `TextDelta` if a line is non-JSON stdout.
pub fn parse_stream_json_line(provider: ProviderKind, raw_line: &str) -> Vec<AgentEvent> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return vec![AgentEvent::TextDelta(format!("{raw_line}\n"))];
    };

    let mut events = Vec::new();

    if let Some(sid) = val
        .get("session_id")
        .or_else(|| val.get("conversation_id"))
        .or_else(|| val.get("thread_id"))
        .and_then(|v| v.as_str())
    {
        events.push(AgentEvent::ConversationId(sid.to_string()));
    }

    let ev_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match ev_type {
        // Claude / Agy stream-json assistant turn or delta
        "assistant" => {
            if let Some(content) = val
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array())
            {
                for block in content {
                    let btype = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    match btype {
                        "text" => {
                            if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                                events.push(AgentEvent::TextDelta(t.to_string()));
                            }
                        }
                        "thinking" => {
                            if let Some(t) = block.get("thinking").and_then(|v| v.as_str()) {
                                events.push(AgentEvent::ThinkingDelta(t.to_string()));
                            }
                        }
                        "tool_use" => {
                            let name = block
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool")
                                .to_string();
                            let summary = block
                                .get("input")
                                .map(summarize_json)
                                .unwrap_or_default();
                            events.push(AgentEvent::ToolCall { name, summary });
                        }
                        _ => {}
                    }
                }
            } else if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
                events.push(AgentEvent::TextDelta(text.to_string()));
            }
        }
        "content_block_delta" => {
            if let Some(delta) = val.get("delta") {
                if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                    events.push(AgentEvent::TextDelta(text.to_string()));
                } else if let Some(th) = delta.get("thinking").and_then(|v| v.as_str()) {
                    events.push(AgentEvent::ThinkingDelta(th.to_string()));
                }
            }
        }
        "tool_use" | "tool_call" => {
            let name = val
                .get("name")
                .or_else(|| val.get("tool_name"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let summary = val
                .get("input")
                .or_else(|| val.get("arguments"))
                .map(summarize_json)
                .unwrap_or_default();
            events.push(AgentEvent::ToolCall { name, summary });
        }
        "control_request" | "permission_request" | "approval_request" => {
            let request = val.get("request").unwrap_or(&val);
            let request_id = val
                .get("request_id")
                .or_else(|| request.get("request_id"))
                .or_else(|| val.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("perm-req")
                .to_string();
            let tool_name = request
                .get("tool_name")
                .or_else(|| request.get("tool"))
                .or_else(|| request.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let summary = request
                .get("input")
                .or_else(|| request.get("command"))
                .map(summarize_json)
                .or_else(|| {
                    request
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| tool_name.clone());
            let options = request
                .get("options")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| {
                            o.as_str()
                                .or_else(|| o.get("label").and_then(|l| l.as_str()))
                                .or_else(|| o.get("name").and_then(|l| l.as_str()))
                                .map(str::to_string)
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| {
                    vec![
                        "Allow once".to_string(),
                        "Allow for session".to_string(),
                        "Deny".to_string(),
                    ]
                });
            events.push(AgentEvent::ApprovalRequested {
                request_id,
                tool_name,
                summary,
                options,
            });
        }
        "result" => {
            if let Some(text) = val.get("result").and_then(|v| v.as_str()) {
                events.push(AgentEvent::TextDelta(text.to_string()));
            }
            if let Some(usage) = val.get("usage") {
                let input = usage
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let output = usage
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let cost = val
                    .get("total_cost_usd")
                    .and_then(|v| v.as_f64())
                    .unwrap_or_else(|| (input as f64 * 0.000003) + (output as f64 * 0.000015));
                events.push(AgentEvent::Usage {
                    input_tokens: input,
                    output_tokens: output,
                    cost_usd: cost,
                });
            }
        }
        // Codex `exec --json` events: item.completed, turn.completed
        "item.completed" | "item.updated" => {
            if let Some(item) = val.get("item") {
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if item_type == "agent_message" || item_type == "message" {
                    if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                        events.push(AgentEvent::TextDelta(t.to_string()));
                    }
                } else if item_type == "command_execution" || item_type == "mcp_tool_call" {
                    let cmd = item
                        .get("command")
                        .or_else(|| item.get("tool"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("exec");
                    events.push(AgentEvent::ToolCall {
                        name: format!("{}:{}", provider.short_tag(), item_type),
                        summary: cmd.to_string(),
                    });
                }
            }
        }
        "turn.completed" => {
            if let Some(usage) = val.get("usage") {
                let input = usage
                    .get("input_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let output = usage
                    .get("output_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                events.push(AgentEvent::Usage {
                    input_tokens: input,
                    output_tokens: output,
                    cost_usd: (input as f64 * 0.000002) + (output as f64 * 0.000010),
                });
            }
        }
        _ => {
            if let Some(delta) = val.get("delta").and_then(|v| v.as_str()) {
                events.push(AgentEvent::TextDelta(delta.to_string()));
            } else if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
                events.push(AgentEvent::TextDelta(text.to_string()));
            } else if let Some(msg) = val.get("content").and_then(|v| v.as_str()) {
                events.push(AgentEvent::TextDelta(msg.to_string()));
            }
        }
    }

    events
}

fn summarize_json(v: &Value) -> String {
    let raw = v.to_string();
    if raw.chars().count() > 90 {
        let clipped: String = raw.chars().take(87).collect();
        format!("{clipped}...")
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_and_claude_stream_json_events() {
        let line1 = r#"{"type":"assistant","session_id":"conv-42","message":{"content":[{"type":"tool_use","name":"read_file","input":{"path":"src/main.rs"}},{"type":"text","text":"Checked main.rs"}]}}"#;
        let evs = parse_stream_json_line(ProviderKind::Agy, line1);
        assert!(matches!(&evs[0], AgentEvent::ConversationId(id) if id == "conv-42"));
        assert!(matches!(&evs[1], AgentEvent::ToolCall { name, .. } if name == "read_file"));
        assert!(matches!(&evs[2], AgentEvent::TextDelta(t) if t == "Checked main.rs"));

        let res_line = r#"{"type":"result","total_cost_usd":0.012,"usage":{"input_tokens":1200,"output_tokens":340}}"#;
        let res_evs = parse_stream_json_line(ProviderKind::ClaudeCode, res_line);
        assert!(matches!(
            &res_evs[0],
            AgentEvent::Usage {
                input_tokens: 1200,
                output_tokens: 340,
                ..
            }
        ));
    }

    #[test]
    fn parses_codex_json_lines() {
        let codex = r#"{"type":"item.completed","item":{"type":"command_execution","command":"cargo test"}}"#;
        let evs = parse_stream_json_line(ProviderKind::Codex, codex);
        assert!(matches!(
            &evs[0],
            AgentEvent::ToolCall { summary, .. } if summary == "cargo test"
        ));
    }

    #[test]
    fn parses_control_permission_requests() {
        let perm = r#"{"type":"control_request","request_id":"req-9","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf build"}}}"#;
        let evs = parse_stream_json_line(ProviderKind::ClaudeCode, perm);
        assert!(matches!(
            &evs[0],
            AgentEvent::ApprovalRequested {
                request_id,
                tool_name,
                ..
            } if request_id == "req-9" && tool_name == "Bash"
        ));
    }
}
