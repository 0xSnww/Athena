use crate::protocol::{DaemonRequest, DaemonRpcResponse, DaemonSnapshot, HealthResponse};
use anyhow::{Context, Result, bail};
use reqwest::{Client, RequestBuilder};
use serde_json::Value;

/// Typed HTTP client for communicating with a headless [`crate::AthenaDaemon`] instance.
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
}
