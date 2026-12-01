use crate::{Environment, EnvironmentHealth, EnvironmentKind};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostEntry {
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    pub identity_file: Option<String>,
}

/// Parses standard OpenSSH `~/.ssh/config` host blocks.
pub fn parse_ssh_config(content: &str) -> Vec<SshHostEntry> {
    let mut entries = Vec::new();
    let mut current: Option<SshHostEntry> = None;

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }

        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let rest = parts.collect::<Vec<_>>().join(" ");
        if rest.is_empty() {
            continue;
        }

        if key.eq_ignore_ascii_case("Host") {
            if let Some(entry) = current.take()
                && !entry.alias.contains('*')
                && !entry.alias.contains('?')
            {
                entries.push(entry);
            }
            let alias = rest.split_whitespace().next().unwrap_or("").to_string();
            current = Some(SshHostEntry {
                alias: alias.clone(),
                hostname: alias,
                user: None,
                port: 22,
                identity_file: None,
            });
        } else if let Some(entry) = current.as_mut() {
            match key.to_ascii_lowercase().as_str() {
                "hostname" => entry.hostname = rest,
                "user" => entry.user = Some(rest),
                "port" => {
                    if let Ok(p) = rest.parse::<u16>() {
                        entry.port = p;
                    }
                }
                "identityfile" => entry.identity_file = Some(rest),
                _ => {}
            }
        }
    }

    if let Some(entry) = current.take()
        && !entry.alias.contains('*')
        && !entry.alias.contains('?')
    {
        entries.push(entry);
    }

    entries
}

pub fn load_user_ssh_hosts() -> Vec<SshHostEntry> {
    let Some(home) = std::env::var_os("HOME") else {
        return Vec::new();
    };
    let path = Path::new(&home).join(".ssh").join("config");
    match std::fs::read_to_string(path) {
        Ok(contents) => parse_ssh_config(&contents),
        Err(_) => Vec::new(),
    }
}

pub fn format_ssh_config_entry(entry: &SshHostEntry) -> String {
    let mut out = format!("Host {}\n    HostName {}\n", entry.alias, entry.hostname);
    if let Some(user) = &entry.user {
        out.push_str(&format!("    User {user}\n"));
    }
    if entry.port != 22 {
        out.push_str(&format!("    Port {}\n", entry.port));
    }
    if let Some(id) = &entry.identity_file {
        out.push_str(&format!("    IdentityFile {id}\n"));
    }
    out
}

pub fn ssh_entry_to_environment(entry: &SshHostEntry) -> Environment {
    Environment {
        id: format!("env-ssh-{}", entry.alias),
        name: entry.alias.clone(),
        kind: EnvironmentKind::Ssh,
        host: entry.hostname.clone(),
        port: entry.port,
        user: entry.user.clone().unwrap_or_else(|| "root".into()),
        tags: vec!["ssh".into()],
        health: EnvironmentHealth {
            online: false,
            cpu_pct: 0.0,
            mem_pct: 0.0,
            active_agents: 0,
            latency_ms: 99,
        },
        pinned_project_id: None,
    }
}

/// Non-interactive connectivity probe using `BatchMode=yes`.
pub fn test_ssh_connection(host: &str, user: Option<&str>, port: u16) -> Result<bool> {
    let target = match user {
        Some(u) if !u.is_empty() => format!("{u}@{host}"),
        _ => host.to_string(),
    };
    let out = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=4",
            "-p",
            &port.to_string(),
            &target,
            "echo ok",
        ])
        .output()?;
    Ok(out.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_config_entries() {
        let cfg = "
# Global defaults
Host *
    ServerAliveInterval 60

Host studio-m4
    HostName 100.88.14.21
    User seb
    Port 2222
    IdentityFile ~/.ssh/id_ed25519

Host gpu-box
    HostName 192.168.1.50
    User builder
";
        let hosts = parse_ssh_config(cfg);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "studio-m4");
        assert_eq!(hosts[0].port, 2222);
        assert_eq!(hosts[0].user.as_deref(), Some("seb"));
        assert_eq!(hosts[1].alias, "gpu-box");
        assert_eq!(hosts[1].port, 22);

        let formatted = format_ssh_config_entry(&hosts[0]);
        assert!(formatted.contains("Host studio-m4"));
        assert!(formatted.contains("Port 2222"));
    }
}
