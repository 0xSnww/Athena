use crate::AgentEvent;
use athena_core::{ModelRef, ProviderKind};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

/// Streams responses directly from Anthropic, OpenAI, Gemini, or local Ollama HTTP APIs.
pub struct DirectApiRunner;

impl DirectApiRunner {
    /// Streams a single user prompt by delegating to `stream_conversation`.
    pub async fn stream_prompt(
        model: &ModelRef,
        prompt: &str,
        api_key: Option<String>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel_rx: watch::Receiver<bool>,
    ) -> Result<String, String> {
        let messages = [("user".to_string(), prompt.to_string())];
        Self::stream_conversation(model, &messages, api_key, tx, cancel_rx).await
    }

    /// Streams a multi-turn `(role, text)` conversation directly from Anthropic, OpenAI, Gemini, or Ollama.
    pub async fn stream_conversation(
        model: &ModelRef,
        messages: &[(String, String)],
        api_key: Option<String>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<String, String> {
        let client = reqwest::Client::new();
        let (req, is_ndjson_ollama) = Self::build_request(&client, model, messages, api_key)?;

        let resp = client
            .execute(req)
            .await
            .map_err(|e| format!("HTTP send error: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("API error {status}: {body}"));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut full = String::new();

        loop {
            tokio::select! {
                _ = cancel_rx.changed() => {
                    if *cancel_rx.borrow() {
                        return Err("Turn cancelled".into());
                    }
                }
                chunk_opt = stream.next() => {
                    let Some(chunk_res) = chunk_opt else { break; };
                    let bytes = chunk_res.map_err(|e| format!("Stream read error: {e}"))?;
                    buf.push_str(&String::from_utf8_lossy(&bytes));

                    while let Some(pos) = buf.find('\n') {
                        let line = buf[..pos].trim().to_string();
                        buf.drain(..=pos);
                        if line.is_empty() {
                            continue;
                        }
                        let payload = if is_ndjson_ollama {
                            line.as_str()
                        } else if let Some(rest) = line.strip_prefix("data:") {
                            rest.trim()
                        } else {
                            continue;
                        };

                        if payload == "[DONE]" {
                            break;
                        }
                        if let Some(delta) = parse_sse_payload_text(model.provider, payload) {
                            full.push_str(&delta);
                            let _ = tx.send(AgentEvent::TextDelta(delta));
                        }
                    }
                }
            }
        }

        Ok(full)
    }

    /// Builds the HTTP request for a direct API provider without sending it.
    pub fn build_request(
        client: &reqwest::Client,
        model: &ModelRef,
        messages: &[(String, String)],
        api_key: Option<String>,
    ) -> Result<(reqwest::Request, bool), String> {
        let body = build_provider_request_body(model.provider, &model.model_id, messages)?;

        let (builder, is_ndjson_ollama) = match model.provider {
            ProviderKind::AnthropicApi => {
                let key = api_key.ok_or("Missing Anthropic API key (configure in Settings)")?;
                let req = client
                    .post("https://api.anthropic.com/v1/messages")
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01")
                    .json(&body);
                (req, false)
            }
            ProviderKind::OpenAiApi => {
                let key = api_key.ok_or("Missing OpenAI API key (configure in Settings)")?;
                let req = client
                    .post("https://api.openai.com/v1/chat/completions")
                    .bearer_auth(key)
                    .json(&body);
                (req, false)
            }
            ProviderKind::GeminiApi => {
                let key = api_key.ok_or("Missing Gemini API key (configure in Settings)")?;
                // Security: always transmit Gemini API key in the `x-goog-api-key` header, never in the URL.
                let url = gemini_stream_url(&model.model_id);
                let req = client
                    .post(url)
                    .header("x-goog-api-key", key)
                    .json(&body);
                (req, false)
            }
            ProviderKind::Ollama => {
                let req = client
                    .post("http://127.0.0.1:11434/api/chat")
                    .json(&body);
                (req, true)
            }
            _ => return Err("Unsupported direct API provider".into()),
        };

        let request = builder
            .build()
            .map_err(|e| format!("Failed to build HTTP request: {e}"))?;
        Ok((request, is_ndjson_ollama))
    }
}

/// Returns the Gemini SSE streaming endpoint URL without embedding any API key.
pub fn gemini_stream_url(model_id: &str) -> String {
    format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model_id}:streamGenerateContent?alt=sse"
    )
}

/// Serializes multi-turn `(role, text)` messages into the provider's native JSON request body.
pub fn build_provider_request_body(
    provider: ProviderKind,
    model_id: &str,
    messages: &[(String, String)],
) -> Result<Value, String> {
    if messages.is_empty() {
        return Err("Conversation messages cannot be empty".into());
    }

    match provider {
        ProviderKind::AnthropicApi => {
            let mut system_parts = Vec::new();
            let mut chat_messages = Vec::new();
            for (role, text) in messages {
                match role.trim().to_ascii_lowercase().as_str() {
                    "system" => system_parts.push(text.as_str()),
                    "assistant" | "model" => {
                        chat_messages.push(json!({ "role": "assistant", "content": text }));
                    }
                    _ => {
                        chat_messages.push(json!({ "role": "user", "content": text }));
                    }
                }
            }
            let mut payload = json!({
                "model": model_id.trim_end_matches("-api"),
                "max_tokens": 4096,
                "stream": true,
                "messages": chat_messages,
            });
            if !system_parts.is_empty()
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert(
                    "system".to_string(),
                    Value::String(system_parts.join("\n\n")),
                );
            }
            Ok(payload)
        }
        ProviderKind::OpenAiApi => {
            let formatted: Vec<Value> = messages
                .iter()
                .map(|(role, text)| {
                    let norm = match role.trim().to_ascii_lowercase().as_str() {
                        "system" => "system",
                        "assistant" | "model" => "assistant",
                        _ => "user",
                    };
                    json!({ "role": norm, "content": text })
                })
                .collect();
            Ok(json!({
                "model": model_id,
                "stream": true,
                "messages": formatted,
            }))
        }
        ProviderKind::GeminiApi => {
            let mut system_parts = Vec::new();
            let mut contents = Vec::new();
            for (role, text) in messages {
                match role.trim().to_ascii_lowercase().as_str() {
                    "system" => system_parts.push(text.as_str()),
                    "assistant" | "model" => {
                        contents.push(json!({
                            "role": "model",
                            "parts": [{ "text": text }]
                        }));
                    }
                    _ => {
                        contents.push(json!({
                            "role": "user",
                            "parts": [{ "text": text }]
                        }));
                    }
                }
            }
            let mut payload = json!({ "contents": contents });
            if !system_parts.is_empty()
                && let Some(obj) = payload.as_object_mut()
            {
                obj.insert(
                    "systemInstruction".to_string(),
                    json!({
                        "parts": [{ "text": system_parts.join("\n\n") }]
                    }),
                );
            }
            Ok(payload)
        }
        ProviderKind::Ollama => {
            let formatted: Vec<Value> = messages
                .iter()
                .map(|(role, text)| {
                    let norm = match role.trim().to_ascii_lowercase().as_str() {
                        "system" => "system",
                        "assistant" | "model" => "assistant",
                        _ => "user",
                    };
                    json!({ "role": norm, "content": text })
                })
                .collect();
            Ok(json!({
                "model": model_id,
                "stream": true,
                "messages": formatted,
            }))
        }
        _ => Err("Unsupported direct API provider".into()),
    }
}

pub fn parse_sse_payload_text(provider: ProviderKind, json_str: &str) -> Option<String> {
    let v: Value = serde_json::from_str(json_str).ok()?;
    match provider {
        ProviderKind::AnthropicApi => {
            if v.get("type").and_then(|t| t.as_str()) == Some("content_block_delta") {
                return v
                    .get("delta")
                    .and_then(|d| d.get("text"))
                    .and_then(|t| t.as_str())
                    .map(str::to_string);
            }
            None
        }
        ProviderKind::OpenAiApi => v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
            .and_then(|d| d.get("content"))
            .and_then(|t| t.as_str())
            .map(str::to_string),
        ProviderKind::GeminiApi => v
            .get("candidates")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.get(0))
            .and_then(|p| p.get("text"))
            .and_then(|t| t.as_str())
            .map(str::to_string),
        ProviderKind::Ollama => v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|t| t.as_str())
            .map(str::to_string),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sse_chunks_for_all_direct_providers() {
        let anth = r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello"}}"#;
        assert_eq!(
            parse_sse_payload_text(ProviderKind::AnthropicApi, anth).as_deref(),
            Some("Hello")
        );

        let oai = r#"{"choices":[{"delta":{"content":"World"}}]}"#;
        assert_eq!(
            parse_sse_payload_text(ProviderKind::OpenAiApi, oai).as_deref(),
            Some("World")
        );

        let gem = r#"{"candidates":[{"content":{"parts":[{"text":"Neon"}]}}]}"#;
        assert_eq!(
            parse_sse_payload_text(ProviderKind::GeminiApi, gem).as_deref(),
            Some("Neon")
        );

        let oll = r#"{"message":{"content":"Local"}}"#;
        assert_eq!(
            parse_sse_payload_text(ProviderKind::Ollama, oll).as_deref(),
            Some("Local")
        );
    }

    #[test]
    fn gemini_api_key_sent_via_header_not_url() {
        let client = reqwest::Client::new();
        let model = ModelRef::new(
            ProviderKind::GeminiApi,
            "gemini-2.5-pro",
            "Gemini 2.5 Pro (API)",
            1_000_000,
        );
        let msgs = vec![
            ("user".to_string(), "Hello Gemini".to_string()),
            ("assistant".to_string(), "Hi there".to_string()),
            ("user".to_string(), "Follow up".to_string()),
        ];

        let (req, is_ndjson) = DirectApiRunner::build_request(
            &client,
            &model,
            &msgs,
            Some("AIza-secret-test-key".to_string()),
        )
        .expect("build gemini request");

        assert!(!is_ndjson);
        let url_str = req.url().as_str();
        assert!(url_str.contains("?alt=sse"));
        assert!(!url_str.contains("key="));
        assert!(!url_str.contains("AIza-secret-test-key"));
        assert_eq!(
            req.headers()
                .get("x-goog-api-key")
                .and_then(|v| v.to_str().ok()),
            Some("AIza-secret-test-key")
        );
    }

    #[test]
    fn builds_multi_turn_bodies_for_all_direct_providers() {
        let msgs = vec![
            ("system".to_string(), "Be concise.".to_string()),
            ("user".to_string(), "First question".to_string()),
            ("assistant".to_string(), "First answer".to_string()),
            ("user".to_string(), "Second question".to_string()),
        ];

        let anth = build_provider_request_body(
            ProviderKind::AnthropicApi,
            "claude-sonnet-4-5-api",
            &msgs,
        )
        .unwrap();
        assert_eq!(anth["model"], "claude-sonnet-4-5");
        assert_eq!(anth["system"], "Be concise.");
        assert_eq!(anth["messages"].as_array().unwrap().len(), 3);

        let oai = build_provider_request_body(ProviderKind::OpenAiApi, "gpt-5", &msgs).unwrap();
        assert_eq!(oai["messages"].as_array().unwrap().len(), 4);
        assert_eq!(oai["messages"][2]["role"], "assistant");

        let gem =
            build_provider_request_body(ProviderKind::GeminiApi, "gemini-2.5-pro", &msgs).unwrap();
        assert_eq!(
            gem["systemInstruction"]["parts"][0]["text"],
            "Be concise."
        );
        assert_eq!(gem["contents"].as_array().unwrap().len(), 3);
        assert_eq!(gem["contents"][1]["role"], "model");

        let oll =
            build_provider_request_body(ProviderKind::Ollama, "qwen2.5-coder:32b", &msgs).unwrap();
        assert_eq!(oll["messages"].as_array().unwrap().len(), 4);
    }
}
