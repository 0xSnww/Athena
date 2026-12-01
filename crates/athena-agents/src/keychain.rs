use anyhow::{Result, bail};
use athena_core::ProviderKind;
use std::process::Command;

const SERVICE_NAME: &str = "dev.athena.ade";

/// Stores and retrieves provider API keys using macOS Keychain with env-var fallback.
pub struct SecretStore;

impl SecretStore {
    pub fn key_name(provider: ProviderKind) -> &'static str {
        match provider {
            ProviderKind::AnthropicApi => "anthropic_api_key",
            ProviderKind::OpenAiApi => "openai_api_key",
            ProviderKind::GeminiApi => "gemini_api_key",
            _ => "other_api_key",
        }
    }

    pub fn env_var_name(provider: ProviderKind) -> Option<&'static str> {
        match provider {
            ProviderKind::AnthropicApi => Some("ANTHROPIC_API_KEY"),
            ProviderKind::OpenAiApi => Some("OPENAI_API_KEY"),
            ProviderKind::GeminiApi => Some("GEMINI_API_KEY"),
            _ => None,
        }
    }

    pub fn get_api_key(provider: ProviderKind) -> Option<String> {
        if let Some(var) = Self::env_var_name(provider)
            && let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Some(v);
        }

        #[cfg(target_os = "macos")]
        {
            let account = Self::key_name(provider);
            if let Ok(out) = Command::new("security")
                .args(["find-generic-password", "-s", SERVICE_NAME, "-a", account, "-w"])
                .output()
                && out.status.success()
            {
                let secret = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !secret.is_empty() {
                    return Some(secret);
                }
            }
        }

        None
    }

    pub fn set_api_key(provider: ProviderKind, value: &str) -> Result<()> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            bail!("API key cannot be empty");
        }

        #[cfg(target_os = "macos")]
        {
            let account = Self::key_name(provider);
            let out = Command::new("security")
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    SERVICE_NAME,
                    "-a",
                    account,
                    "-w",
                    trimmed,
                ])
                .output()?;
            if !out.status.success() {
                bail!(
                    "security keychain failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            return Ok(());
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (provider, trimmed);
            bail!("Keychain storage is only implemented on macOS; use environment variables")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_var_fallback_resolves_api_key() {
        let var = SecretStore::env_var_name(ProviderKind::OpenAiApi).unwrap();
        // SAFETY: test-local env var round-trip
        unsafe {
            std::env::set_var(var, "sk-test-athena-123");
        }
        assert_eq!(
            SecretStore::get_api_key(ProviderKind::OpenAiApi).as_deref(),
            Some("sk-test-athena-123")
        );
        unsafe {
            std::env::remove_var(var);
        }
    }
}
