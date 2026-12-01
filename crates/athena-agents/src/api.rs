use crate::AgentEvent;
use athena_core::{ModelRef, ProviderKind};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};

/// Streams responses directly from Anthropic, OpenAI, Gemini, or local Ollama HTTP APIs.
pub struct DirectApiRunner;

impl DirectApiRunner {
    pub async fn stream_prompt(
        model: &ModelRef,
        prompt: &str,
        api_key: Option<String>,
        tx: &mpsc::UnboundedSender<AgentEvent>,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<String, String> {
        let client = reqwest::Client::new();

        let (req, is_ndjson_ollama) = match model.provider {
            ProviderKind::AnthropicApi => {
                let key = api_key.ok_or("Missing Anthropic API key (configure in Settings)")?;
                let req = client
                    .post("https://api.anthropic.com/v1/messages")
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01")
                    .json(&json!({
                        "model": model.model_id.trim_end_matches("-api"),
                        "max_tokens": 2048,
                        "stream": true,
                        "messages": [{ "role": "user", "content": prompt }]
                    }));
                (req, false)
            }
            ProviderKind::OpenAiApi => {
                let key = api_key.ok_or("Missing OpenAI API key (configure in Settings)")?;
                let req = client
                    .post("https://api.openai.com/v1/chat/completions")
                    .bearer_auth(key)
                    .json(&json!({
                        "model": model.model_id,
                        "stream": true,
                        "messages": [{ "role": "user", "content": prompt }]
                    }));
                (req, false)
            }
            ProviderKind::GeminiApi => {
                let key = api_key.ok_or("Missing Gemini API key (configure in Settings)")?;
                let url = format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{}:streamGenerateContent?alt=sse&key={}",
                    model.model_id, key
                );
                let req = client.post(url).json(&json!({
                    "contents": [{ "parts": [{ "text": prompt }] }]
                }));
                (req, false)
            }
            ProviderKind::Ollama => {
                let req = client.post("http://127.0.0.1:11434/api/chat").json(&json!({
                    "model": model.model_id,
                    "stream": true,
                    "messages": [{ "role": "user", "content": prompt }]
                }));
                (req, true)
            }
            _ => return Err("Unsupported direct API provider".into()),
        };

        let resp = req.send().await.map_err(|e| format!("HTTP send error: {e}"))?;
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
}
