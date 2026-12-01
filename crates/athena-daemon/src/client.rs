use crate::preview_tunnel::build_preview_proxy_url;
use crate::protocol::{
    DaemonEvent, DaemonRequest, DaemonRpcResponse, DaemonSnapshot, HealthResponse,
};
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use reqwest::{Client, RequestBuilder};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Typed HTTP + WebSocket client for communicating with a headless [`crate::AthenaDaemon`] instance.
#[derive(Debug, Clone)]
pub struct DaemonClient {
    pub base_url: String,
    pub bearer_token: Option<String>,
    pub http: Client,
}

impl DaemonClient {
    pub fn new(base_url: impl Into<String>, bearer_token: Option<String>) -> Self {
        let trimmed = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url: trimmed,
            bearer_token,
            http: Client::new(),
        }
    }

    pub fn with_http_client(
        base_url: impl Into<String>,
        bearer_token: Option<String>,
        http: Client,
    ) -> Self {
        let trimmed = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url: trimmed,
            bearer_token,
            http,
        }
    }

    /// Returns the WebSocket `/ws` endpoint URL derived from `self.base_url`.
    pub fn ws_url(&self) -> String {
        let ws_base = if let Some(rest) = self.base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if self.base_url.starts_with("ws://") || self.base_url.starts_with("wss://") {
            self.base_url.clone()
        } else {
            format!("ws://{}", self.base_url)
        };
        format!("{ws_base}/ws")
    }

    /// Builds a daemon loopback preview proxy URL (`GET /api/preview/proxy?url=...`) for safely
    /// previewing a target `localhost` dev server from a local or remote client.
    pub fn preview_proxy_url(&self, target_localhost_url: &str) -> String {
        build_preview_proxy_url(
            &self.base_url,
            target_localhost_url,
            self.bearer_token.as_deref(),
        )
    }

    fn apply_auth(&self, builder: RequestBuilder) -> RequestBuilder {
        if let Some(ref token) = self.bearer_token
            && !token.is_empty()
        {
            builder.bearer_auth(token)
        } else {
            builder
        }
    }

    /// Queries `GET /api/health` and returns daemon status and capabilities.
    pub async fn health(&self) -> Result<HealthResponse> {
        let url = format!("{}/api/health", self.base_url);
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET /api/health failed ({status}): {body}");
        }
        resp.json::<HealthResponse>()
            .await
            .context("decoding /api/health response")
    }

    /// Queries `GET /api/snapshot` (bearer-protected when token configured).
    pub async fn snapshot(&self) -> Result<DaemonSnapshot> {
        let url = format!("{}/api/snapshot", self.base_url);
        let resp = self
            .apply_auth(self.http.get(&url))
            .send()
            .await
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("GET /api/snapshot failed ({status}): {body}");
        }
        resp.json::<DaemonSnapshot>()
            .await
            .context("decoding /api/snapshot response")
    }

    /// Sends a typed [`DaemonRequest`] to `POST /api/rpc` and unwraps the `data` payload.
    pub async fn rpc(&self, req: &DaemonRequest) -> Result<Value> {
        let url = format!("{}/api/rpc", self.base_url);
        let resp = self
            .apply_auth(self.http.post(&url).json(req))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let status = resp.status();
        let body = resp
            .json::<DaemonRpcResponse>()
            .await
            .with_context(|| format!("decoding /api/rpc response (HTTP {status})"))?;
        if !status.is_success() || !body.ok {
            let msg = body
                .error
                .unwrap_or_else(|| format!("RPC request failed with HTTP {status}"));
            bail!("{msg}");
        }
        Ok(body.data.unwrap_or(Value::Null))
    }

    /// Dispatches a raw JSON-RPC 2.0 MCP payload to `POST /mcp` and returns the JSON-RPC response.
    pub async fn mcp_call(&self, request: Value) -> Result<Value> {
        let url = format!("{}/mcp", self.base_url);
        let resp = self
            .apply_auth(self.http.post(&url).json(&request))
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        resp.json::<Value>()
            .await
            .context("decoding /mcp JSON-RPC response")
    }

    /// Connects to `/ws` over WebSocket (passing `Authorization: Bearer ...` when configured)
    /// and streams incoming [`DaemonEvent`]s over an unbounded channel.
    pub async fn subscribe_events(&self) -> Result<mpsc::UnboundedReceiver<DaemonEvent>> {
        let url = self.ws_url();
        let mut req = url
            .as_str()
            .into_client_request()
            .with_context(|| format!("building WebSocket request for {url}"))?;

        if let Some(ref token) = self.bearer_token
            && !token.is_empty()
        {
            let header_val = format!("Bearer {token}")
                .parse()
                .context("encoding Authorization bearer header for WebSocket")?;
            req.headers_mut().insert("Authorization", header_val);
        }

        let (ws_stream, _) = tokio_tungstenite::connect_async(req)
            .await
            .with_context(|| format!("connecting WebSocket subscriber to {url}"))?;

        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (mut ws_tx, mut ws_rx) = ws_stream.split();
            while let Some(frame) = ws_rx.next().await {
                match frame {
                    Ok(WsMessage::Text(txt)) => {
                        if let Ok(event) = serde_json::from_str::<DaemonEvent>(txt.as_str())
                            && tx.send(event).is_err()
                        {
                            break;
                        }
                    }
                    Ok(WsMessage::Ping(payload)) => {
                        if ws_tx.send(WsMessage::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Ok(WsMessage::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        Ok(rx)
    }
}
