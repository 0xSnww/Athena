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
        "system" | "thread.started" | "turn.started" => {}
        "rate_limit" | "rate_limit_event" | "usage_limit" | "quota_exceeded" => {
            if let Some((reset_at, message)) = classify_usage_limit(&val) {
                events.push(AgentEvent::UsageLimit { reset_at, message });
            }
        }
        "error" | "turn.failed" => {
            if let Some((reset_at, message)) = classify_usage_limit(&val) {
                events.push(AgentEvent::UsageLimit { reset_at, message });
            } else {
                let message = extract_error_message(&val)
                    .unwrap_or_else(|| format!("{} stream error", provider.display_name()));
                events.push(AgentEvent::Error(message));
            }
        }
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
            let is_error = val
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_error {
                if let Some((reset_at, message)) = classify_usage_limit(&val) {
                    events.push(AgentEvent::UsageLimit { reset_at, message });
                } else {
                    let message = extract_error_message(&val)
                        .unwrap_or_else(|| format!("{} turn failed", provider.display_name()));
                    events.push(AgentEvent::Error(message));
                }
            } else if let Some(text) = val.get("result").and_then(|v| v.as_str())
                && !text.is_empty()
            {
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
        // Codex `exec --json` events: item.completed, item.updated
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
            if let Some((reset_at, message)) = classify_usage_limit(&val) {
                events.push(AgentEvent::UsageLimit { reset_at, message });
            } else if let Some(delta) = val.get("delta").and_then(|v| v.as_str()) {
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

/// Classifies structured JSON wire events representing provider rate limits, usage caps,
/// quota exhaustion, or HTTP 429 responses into `(reset_at, message)`.
pub fn classify_usage_limit(val: &Value) -> Option<(Option<String>, String)> {
    let ev_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Claude emits informational `rate_limit_event` updates with `status: "allowed"`; ignore those.
    if ev_type == "rate_limit_event"
        && val
            .get("rate_limit_info")
            .and_then(|info| info.get("status"))
            .and_then(|s| s.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("allowed"))
    {
        return None;
    }

    let err_obj = val.get("error").unwrap_or(&Value::Null);
    let info_obj = val.get("rate_limit_info").unwrap_or(&Value::Null);

    let status_code = [
        val.get("status"),
        val.get("status_code"),
        val.get("code"),
        err_obj.get("status"),
        err_obj.get("status_code"),
        err_obj.get("code"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_u64);

    let code_str = [
        val.get("code"),
        val.get("error_code"),
        err_obj.get("code"),
        err_obj.get("type"),
        err_obj.get("status"),
        info_obj.get("status"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_str)
    .unwrap_or("")
    .to_ascii_lowercase();

    let message = extract_error_message(val).unwrap_or_default();
    let msg_lower = message.to_ascii_lowercase();

    let explicit_type = matches!(
        ev_type.as_str(),
        "rate_limit" | "rate_limit_event" | "usage_limit" | "quota_exceeded"
    );
    let is_limit = explicit_type
        || status_code == Some(429)
        || is_usage_limit_signal(&code_str)
        || is_usage_limit_signal(&msg_lower);

    if !is_limit {
        return None;
    }

    let reset_at = extract_reset_at(val)
        .or_else(|| extract_reset_at(err_obj))
        .or_else(|| extract_reset_at(info_obj))
        .or_else(|| err_obj.get("details").and_then(extract_reset_at));

    let final_msg = if message.trim().is_empty() {
        "Provider rate or usage limit reached".to_string()
    } else {
        message
    };

    Some((reset_at, final_msg))
}

/// Classifies an HTTP response status, optional `Retry-After` header, and raw response body
/// into `(reset_at, message)` when it represents a rate limit, quota exhaustion, or HTTP 429.
pub fn classify_usage_limit_text(
    status_code: Option<u16>,
    retry_after_header: Option<&str>,
    raw_body: &str,
) -> Option<(Option<String>, String)> {
    let header_reset = retry_after_header
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.chars().all(|c| c.is_ascii_digit()) {
                format!("{s}s")
            } else {
                s.to_string()
            }
        });

    if let Ok(val) = serde_json::from_str::<Value>(raw_body.trim())
        && let Some((json_reset, msg)) = classify_usage_limit(&val)
    {
        return Some((json_reset.or(header_reset), msg));
    }

    let lower = raw_body.to_ascii_lowercase();
    if status_code == Some(429) || is_usage_limit_signal(&lower) {
        let msg = if raw_body.trim().is_empty() {
            match status_code {
                Some(code) => format!("HTTP {code}: provider rate or usage limit reached"),
                None => "Provider rate or usage limit reached".to_string(),
            }
        } else {
            raw_body.trim().to_string()
        };
        return Some((header_reset, msg));
    }

    None
}

fn is_usage_limit_signal(text: &str) -> bool {
    text.contains("rate_limit_exceeded")
        || text.contains("rate_limit_error")
        || text.contains("rate_limit")
        || text.contains("rate limit")
        || text.contains("usage_limit")
        || text.contains("usage limit")
        || text.contains("quota_exceeded")
        || text.contains("quota exceeded")
        || text.contains("insufficient_quota")
        || text.contains("resource_exhausted")
        || text.contains("too_many_requests")
        || text.contains("too many requests")
        || text.contains("http 429")
        || text == "429"
        || text == "rejected"
}

fn extract_reset_at(v: &Value) -> Option<String> {
    for key in [
        "reset_at",
        "resets_at",
        "resetsAt",
        "resetAt",
        "retry_after",
        "retryAfter",
    ] {
        if let Some(raw) = v.get(key) {
            if let Some(s) = raw.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            } else if let Some(n) = raw.as_u64() {
                if key.eq_ignore_ascii_case("retry_after") || key.eq_ignore_ascii_case("retryAfter")
                {
                    return Some(format!("{n}s"));
                }
                return Some(n.to_string());
            } else if let Some(f) = raw.as_f64() {
                if key.eq_ignore_ascii_case("retry_after") || key.eq_ignore_ascii_case("retryAfter")
                {
                    return Some(format!("{}s", f.ceil() as u64));
                }
                return Some(f.to_string());
            }
        }
    }
    if let Some(ms) = v
        .get("retry_after_ms")
        .or_else(|| v.get("retryAfterMs"))
        .and_then(|v| v.as_u64())
    {
        return Some(format!("{}s", ms.div_ceil(1000)));
    }
    None
}

fn extract_error_message(val: &Value) -> Option<String> {
    val.get("error")
        .and_then(|e| {
            e.as_str()
                .or_else(|| e.get("message").and_then(|m| m.as_str()))
                .or_else(|| e.get("detail").and_then(|m| m.as_str()))
        })
        .or_else(|| {
            val.get("rate_limit_info")
                .and_then(|i| i.get("message"))
                .and_then(|m| m.as_str())
        })
        .or_else(|| val.get("message").and_then(|m| m.as_str()))
        .or_else(|| val.get("result").and_then(|m| m.as_str()))
        .or_else(|| val.get("detail").and_then(|m| m.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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

    #[test]
    fn classifies_rate_limit_and_usage_limit_events() {
        let claude_rl = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":"2026-12-01T18:00:00Z","message":"5-hour Claude usage limit reached"}}"#;
        let evs = parse_stream_json_line(ProviderKind::ClaudeCode, claude_rl);
        assert_eq!(evs.len(), 1);
        assert!(matches!(
            &evs[0],
            AgentEvent::UsageLimit {
                reset_at: Some(ts),
                message,
            } if ts == "2026-12-01T18:00:00Z" && message.contains("5-hour Claude usage limit")
        ));

        // Informational `allowed` status should not emit UsageLimit.
        let claude_ok = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":"2026-12-01T18:00:00Z"}}"#;
        assert!(parse_stream_json_line(ProviderKind::ClaudeCode, claude_ok).is_empty());

        let codex_rl = r#"{"type":"error","error":{"code":"rate_limit_exceeded","message":"Too many requests","retry_after":45}}"#;
        let codex_evs = parse_stream_json_line(ProviderKind::Codex, codex_rl);
        assert_eq!(codex_evs.len(), 1);
        assert!(matches!(
            &codex_evs[0],
            AgentEvent::UsageLimit {
                reset_at: Some(ts),
                message,
            } if ts == "45s" && message.contains("Too many requests")
        ));

        let http_429 = classify_usage_limit_text(
            Some(429),
            Some("30"),
            r#"{"error":{"type":"rate_limit_error","message":"RPM exceeded"}}"#,
        )
        .expect("expected 429 classification");
        assert_eq!(http_429.0.as_deref(), Some("30s"));
        assert_eq!(http_429.1, "RPM exceeded");
    }
}
