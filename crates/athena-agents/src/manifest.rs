use crate::DetectedCli;
use athena_core::{ModelRef, ProviderKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
}
