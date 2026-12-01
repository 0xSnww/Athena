//! Secure loopback-only preview proxy tunnel for remote Athena ADE clients.
//!
//! Allows an authenticated remote client (e.g. over Tailscale or SSH) to preview a local
//! dev server running on the daemon's loopback interface (`127.0.0.1`, `localhost`, `[::1]`)
//! without exposing raw ports and while strictly blocking SSRF to non-loopback, link-local,
//! or cloud metadata hosts.

use crate::protocol::DaemonRpcResponse;
use axum::Json;
use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use reqwest::Url;
use std::net::IpAddr;
use std::time::Duration;

/// Validates that `raw_url` is an HTTP(S) URL targeting strictly a loopback host
/// (`127.0.0.0/8`, `localhost`, or `[::1]`) with no embedded credentials.
pub fn validate_loopback_preview_url(raw_url: &str) -> Result<Url, String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("Missing preview target 'url' query parameter".into());
    }

    let parsed = Url::parse(trimmed)
        .map_err(|err| format!("Invalid preview target URL '{trimmed}': {err}"))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "Unsupported preview URL scheme '{other}'; only http/https loopback URLs are allowed"
            ));
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Preview target URL must not contain embedded user credentials".into());
    }

    let host_str = parsed
        .host_str()
        .ok_or_else(|| "Preview target URL is missing a host".to_string())?;

    let is_loopback = if host_str.eq_ignore_ascii_case("localhost") {
        true
    } else {
        let bare = host_str
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host_str);
        match bare.parse::<IpAddr>() {
            Ok(IpAddr::V4(v4)) => v4.is_loopback(),
            Ok(IpAddr::V6(v6)) => v6.is_loopback(),
            Err(_) => false,
        }
    };

    if !is_loopback {
        return Err(format!(
            "Forbidden preview target host '{host_str}': only loopback addresses (127.0.0.1, localhost, [::1]) are permitted"
        ));
    }

    Ok(parsed)
}

/// Builds a `reqwest::Client` configured safely for loopback preview proxying
/// (no automatic redirects so an upstream server cannot redirect into metadata/non-loopback IPs).
pub fn build_preview_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Percent-encodes a query parameter component using RFC 3986 unreserved characters.
pub fn percent_encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds the full daemon proxy URL for a target loopback URL (optionally appending `?token=...`).
pub fn build_preview_proxy_url(
    base_url: &str,
    target_localhost_url: &str,
    bearer_token: Option<&str>,
) -> String {
    let base = base_url.trim_end_matches('/');
    let encoded_target = percent_encode_query_component(target_localhost_url);
    match bearer_token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(token) => {
            let encoded_token = percent_encode_query_component(token);
            format!("{base}/api/preview/proxy?url={encoded_target}&token={encoded_token}")
        }
        None => format!("{base}/api/preview/proxy?url={encoded_target}"),
    }
}

/// Validates `raw_url` as strictly loopback, proxies a `GET` request via `client`, and returns
/// the upstream status, `content-type`, and body bytes.
pub async fn proxy_loopback_preview(client: &reqwest::Client, raw_url: &str) -> Response {
    let target = match validate_loopback_preview_url(raw_url) {
        Ok(url) => url,
        Err(reason) => {
            return (StatusCode::BAD_REQUEST, Json(DaemonRpcResponse::err(reason)))
                .into_response();
        }
    };

    let upstream = match client.get(target).send().await {
        Ok(resp) => resp,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(DaemonRpcResponse::err(format!(
                    "Failed to reach loopback preview target: {err}"
                ))),
            )
                .into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = upstream
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| HeaderValue::from_str(s).ok());

    let body_bytes = match upstream.bytes().await {
        Ok(bytes) => bytes,
        Err(err) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(DaemonRpcResponse::err(format!(
                    "Failed to read loopback preview response body: {err}"
                ))),
            )
                .into_response();
        }
    };

    let mut builder = Response::builder().status(status);
    if let Some(ct) = content_type {
        builder = builder.header(header::CONTENT_TYPE, ct);
    }
    builder
        .body(Body::from(body_bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_loopback_urls_and_rejects_external_or_metadata_hosts() {
        assert!(validate_loopback_preview_url("http://127.0.0.1:3000/").is_ok());
        assert!(validate_loopback_preview_url("http://127.0.0.1:5173/app?a=1&b=2").is_ok());
        assert!(validate_loopback_preview_url("http://localhost:8080/dashboard").is_ok());
        assert!(validate_loopback_preview_url("http://LOCALHOST:3000").is_ok());
        assert!(validate_loopback_preview_url("http://[::1]:4000/health").is_ok());

        for rejected in [
            "",
            "not-a-url",
            "file:///etc/passwd",
            "ftp://127.0.0.1:21/file",
            "http://169.254.169.254/latest/meta-data/",
            "https://example.com/",
            "http://0.0.0.0:3000/",
            "http://10.0.0.1:8080/",
            "http://192.168.1.10:3000/",
            "http://localhost.evil.com:3000/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://user:pass@127.0.0.1:3000/",
        ] {
            assert!(
                validate_loopback_preview_url(rejected).is_err(),
                "expected URL to be rejected: {rejected}"
            );
        }
    }

    #[test]
    fn builds_encoded_preview_proxy_urls() {
        let open = build_preview_proxy_url(
            "http://100.64.0.2:7337/",
            "http://127.0.0.1:3000/app?x=1&y=2",
            None,
        );
        assert_eq!(
            open,
            "http://100.64.0.2:7337/api/preview/proxy?url=http%3A%2F%2F127.0.0.1%3A3000%2Fapp%3Fx%3D1%26y%3D2"
        );

        let authed = build_preview_proxy_url(
            "http://100.64.0.2:7337",
            "http://localhost:5173/",
            Some("sec+ret/1"),
        );
        assert_eq!(
            authed,
            "http://100.64.0.2:7337/api/preview/proxy?url=http%3A%2F%2Flocalhost%3A5173%2F&token=sec%2Bret%2F1"
        );
    }
}
