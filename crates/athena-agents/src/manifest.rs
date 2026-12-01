use crate::DetectedCli;
use athena_core::{ModelRef, ProviderKind};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

/// Bundled model catalog and minimum supported local CLI versions.
pub const BUNDLED_MANIFEST_JSON: &str = r#"{
  "updated_at": "2026-04-01T00:00:00Z",
  "min_cli_versions": {
    "agy": "0.2.0",
    "claude": "1.0.0",
    "codex": "0.10.0"
  },
  "models": [
    {
      "provider": "Agy",
      "model_id": "gemini-4-neon",
      "display_name": "Gemini 4 Neon",
      "context_limit": 1000000
    },
    {
      "provider": "ClaudeCode",
      "model_id": "claude-sonnet-4-5",
      "display_name": "Claude Sonnet 4.5",
      "context_limit": 200000
    },
    {
      "provider": "ClaudeCode",
      "model_id": "claude-opus-4-5",
      "display_name": "Claude Opus 4.5",
      "context_limit": 200000
    },
    {
      "provider": "Codex",
      "model_id": "gpt-5-codex",
      "display_name": "GPT-5 Codex",
      "context_limit": 256000
    },
    {
      "provider": "AnthropicApi",
      "model_id": "claude-sonnet-4-5-api",
      "display_name": "Claude Sonnet (API)",
      "context_limit": 200000
    },
    {
      "provider": "OpenAiApi",
      "model_id": "gpt-5",
      "display_name": "GPT-5 (API)",
      "context_limit": 256000
    },
    {
      "provider": "GeminiApi",
      "model_id": "gemini-2.5-pro",
      "display_name": "Gemini 2.5 Pro (API)",
      "context_limit": 1000000
    },
    {
      "provider": "Ollama",
      "model_id": "qwen2.5-coder:32b",
      "display_name": "Qwen 2.5 Coder 32B",
      "context_limit": 64000
    }
  ]
}"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelManifest {
    pub updated_at: String,
    pub models: Vec<ModelRef>,
    pub min_cli_versions: BTreeMap<String, String>,
}

impl ModelManifest {
    /// Parses and returns the compile-time bundled model manifest.
    pub fn bundled() -> Self {
        serde_json::from_str(BUNDLED_MANIFEST_JSON)
            .expect("BUNDLED_MANIFEST_JSON must be valid ModelManifest JSON")
    }

    pub fn from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    /// Merges a remote manifest with the compile-time bundled manifest, preferring whichever
    /// carries the newer `updated_at` timestamp (ignoring empty remote model catalogs).
    pub fn merge_remote(bundled: Self, remote: Self) -> Self {
        if remote.models.is_empty() {
            return bundled;
        }
        if is_newer_timestamp(&remote.updated_at, &bundled.updated_at) {
            let mut min_cli_versions = bundled.min_cli_versions;
            for (k, v) in remote.min_cli_versions {
                min_cli_versions.insert(k, v);
            }
            Self {
                updated_at: remote.updated_at,
                models: remote.models,
                min_cli_versions,
            }
        } else {
            bundled
        }
    }

    /// Fetches a remote model manifest with a 3-second timeout and merges it with
    /// `ModelManifest::bundled()`, falling back cleanly to the bundled catalog on any error.
    pub async fn fetch_or_bundled(url: &str) -> Self {
        let bundled = Self::bundled();
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return bundled;
        }
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
        else {
            return bundled;
        };
        let Ok(resp) = client.get(trimmed).send().await else {
            return bundled;
        };
        if !resp.status().is_success() {
            return bundled;
        }
        let Ok(body) = resp.text().await else {
            return bundled;
        };
        match Self::from_json(&body) {
            Ok(remote) => Self::merge_remote(bundled, remote),
            Err(_) => bundled,
        }
    }

    pub fn models_for_provider(&self, provider: ProviderKind) -> Vec<ModelRef> {
        self.models
            .iter()
            .filter(|m| m.provider == provider)
            .cloned()
            .collect()
    }

    /// Checks whether a detected local CLI satisfies `min_cli_versions`.
    /// Returns `Some(warning_message)` when installed and below the minimum supported version,
    /// or `None` when compatible, not installed, or no minimum is declared.
    pub fn check_cli_compatibility(&self, cli: &DetectedCli) -> Option<String> {
        if !cli.installed {
            return None;
        }
        let min_str = self
            .min_cli_versions
            .get(&cli.binary)
            .or_else(|| self.min_cli_versions.get(cli.provider.short_tag()))?;
        let min_ver = parse_semver_tuple(min_str)?;
        let detected_raw = cli.version.as_deref()?;
        let detected_ver = parse_semver_tuple(detected_raw)?;

        if detected_ver < min_ver {
            Some(format!(
                "{} CLI `{}` version {}.{}.{} is below minimum supported version {} — please upgrade.",
                cli.provider.display_name(),
                cli.binary,
                detected_ver.0,
                detected_ver.1,
                detected_ver.2,
                min_str
            ))
        } else {
            None
        }
    }
}

/// Compares two manifest `updated_at` strings (RFC3339 preferred, lexicographical fallback).
fn is_newer_timestamp(candidate: &str, baseline: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(candidate.trim()),
        DateTime::parse_from_rfc3339(baseline.trim()),
    ) {
        (Ok(cand), Ok(base)) => cand > base,
        _ => candidate.trim() > baseline.trim(),
    }
}

/// Extracts the first `major.minor[.patch]` numeric version tuple from a CLI `--version` string.
fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    for token in raw.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',') {
        let trimmed = token.trim_start_matches('v').trim_start_matches('V');
        let core = trimmed.split(['-', '+']).next().unwrap_or("");
        let mut parts = core.split('.');
        let major = parts.next().and_then(|p| p.parse::<u64>().ok());
        let minor = parts.next().and_then(|p| p.parse::<u64>().ok());
        let patch = parts.next().and_then(|p| p.parse::<u64>().ok()).unwrap_or(0);
        if let (Some(maj), Some(min)) = (major, minor) {
            return Some((maj, min, patch));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_manifest_parses_with_models_and_min_versions() {
        let manifest = ModelManifest::bundled();
        assert!(!manifest.updated_at.is_empty());
        assert!(manifest.models.len() >= 7);
        assert!(manifest.min_cli_versions.contains_key("agy"));
        assert!(manifest.min_cli_versions.contains_key("claude"));
        assert!(manifest.min_cli_versions.contains_key("codex"));
    }

    #[test]
    fn checks_cli_compatibility_against_min_versions() {
        let manifest = ModelManifest::bundled();

        let old_claude = DetectedCli {
            provider: ProviderKind::ClaudeCode,
            binary: "claude".into(),
            installed: true,
            version: Some("claude 0.9.4 (Claude Code)".into()),
        };
        let warn = manifest
            .check_cli_compatibility(&old_claude)
            .expect("expected warning for old claude");
        assert!(warn.contains("0.9.4"));
        assert!(warn.contains("1.0.0"));

        let ok_claude = DetectedCli {
            provider: ProviderKind::ClaudeCode,
            binary: "claude".into(),
            installed: true,
            version: Some("1.2.15 (Claude Code)".into()),
        };
        assert!(manifest.check_cli_compatibility(&ok_claude).is_none());

        let missing = DetectedCli {
            provider: ProviderKind::Codex,
            binary: "codex".into(),
            installed: false,
            version: None,
        };
        assert!(manifest.check_cli_compatibility(&missing).is_none());
    }

    #[test]
    fn merge_remote_prefers_newer_timestamp_and_falls_back_on_stale_or_empty() {
        let bundled = ModelManifest::bundled();

        let mut newer_mins = BTreeMap::new();
        newer_mins.insert("claude".to_string(), "1.5.0".to_string());
        let newer = ModelManifest {
            updated_at: "2026-12-01T00:00:00Z".into(),
            models: vec![ModelRef::new(
                ProviderKind::ClaudeCode,
                "claude-opus-4-6",
                "Claude Opus 4.6",
                500_000,
            )],
            min_cli_versions: newer_mins,
        };
        let merged = ModelManifest::merge_remote(bundled.clone(), newer);
        assert_eq!(merged.updated_at, "2026-12-01T00:00:00Z");
        assert_eq!(merged.models.len(), 1);
        assert_eq!(merged.models[0].model_id, "claude-opus-4-6");
        assert_eq!(
            merged.min_cli_versions.get("claude").map(String::as_str),
            Some("1.5.0")
        );
        // Bundled fallback min versions remain preserved when omitted by remote.
        assert_eq!(
            merged.min_cli_versions.get("agy").map(String::as_str),
            Some("0.2.0")
        );

        let older = ModelManifest {
            updated_at: "2025-01-01T00:00:00Z".into(),
            models: vec![ModelRef::new(
                ProviderKind::Codex,
                "old-model",
                "Old",
                32_000,
            )],
            min_cli_versions: BTreeMap::new(),
        };
        let kept = ModelManifest::merge_remote(bundled.clone(), older);
        assert_eq!(kept, bundled);

        let empty_newer = ModelManifest {
            updated_at: "2027-01-01T00:00:00Z".into(),
            models: Vec::new(),
            min_cli_versions: BTreeMap::new(),
        };
        let kept_empty = ModelManifest::merge_remote(bundled.clone(), empty_newer);
        assert_eq!(kept_empty, bundled);
    }

    #[tokio::test]
    async fn fetch_or_bundled_serves_remote_and_falls_back_cleanly() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 1. Unreachable / invalid URL falls back cleanly to bundled.
        let fallback = ModelManifest::fetch_or_bundled("http://127.0.0.1:1/manifest.json").await;
        assert_eq!(fallback, ModelManifest::bundled());

        // 2. Local HTTP server returning a newer manifest merges cleanly.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let remote_body = serde_json::to_string(&ModelManifest {
            updated_at: "2026-12-15T12:00:00Z".into(),
            models: vec![ModelRef::new(
                ProviderKind::Agy,
                "gemini-4-ultra",
                "Gemini 4 Ultra",
                2_000_000,
            )],
            min_cli_versions: BTreeMap::new(),
        })
        .unwrap();

        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    remote_body.len(),
                    remote_body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let fetched =
            ModelManifest::fetch_or_bundled(&format!("http://{addr}/manifest.json")).await;
        server.await.unwrap();
        assert_eq!(fetched.updated_at, "2026-12-15T12:00:00Z");
        assert_eq!(fetched.models[0].model_id, "gemini-4-ultra");
    }
}
