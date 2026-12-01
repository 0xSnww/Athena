use crate::{Environment, EnvironmentHealth, EnvironmentKind};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailscaleNode {
    pub id: String,
    pub hostname: String,
    pub dns_name: String,
    pub os: String,
    pub ips: Vec<String>,
    pub online: bool,
    pub is_self: bool,
}

/// Discovers local tailnet peers using `tailscale status --json`.
pub fn discover_tailscale_nodes() -> Result<Vec<TailscaleNode>> {
    let out = Command::new("tailscale")
        .args(["status", "--json"])
        .output()?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    let json = String::from_utf8_lossy(&out.stdout);
    parse_tailscale_status_json(&json)
}

pub fn parse_tailscale_status_json(raw: &str) -> Result<Vec<TailscaleNode>> {
    let val: Value = serde_json::from_str(raw)?;
    let mut nodes = Vec::new();

    if let Some(self_obj) = val.get("Self")
        && let Some(node) = parse_peer_value(self_obj, true)
    {
        nodes.push(node);
    }

    if let Some(peers) = val.get("Peer").and_then(|p| p.as_object()) {
        for (_k, peer_val) in peers {
            if let Some(node) = parse_peer_value(peer_val, false) {
                nodes.push(node);
            }
        }
    }

    Ok(nodes)
}

fn parse_peer_value(v: &Value, is_self: bool) -> Option<TailscaleNode> {
    let hostname = v.get("HostName")?.as_str()?.to_string();
    let dns_name = v
        .get("DNSName")
        .and_then(|x| x.as_str())
        .unwrap_or(&hostname)
        .trim_end_matches('.')
        .to_string();
    let os = v
        .get("OS")
        .and_then(|x| x.as_str())
        .unwrap_or("unknown")
        .to_string();
    let ips = v
        .get("TailscaleIPs")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|ip| ip.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let online = v.get("Online").and_then(|x| x.as_bool()).unwrap_or(is_self);
    let id = v
        .get("ID")
        .and_then(|x| x.as_str())
        .unwrap_or(&hostname)
        .to_string();

    Some(TailscaleNode {
        id,
        hostname,
        dns_name,
        os,
        ips,
        online,
        is_self,
    })
}

pub fn tailscale_ssh_command(node: &TailscaleNode, user: &str) -> String {
    let target = node.ips.first().unwrap_or(&node.dns_name);
    format!("tailscale ssh {user}@{target}")
}

pub fn tailscale_node_to_environment(node: &TailscaleNode, user: &str) -> Environment {
    let host = node
        .ips
        .first()
        .cloned()
        .unwrap_or_else(|| node.dns_name.clone());
    Environment {
        id: format!("env-ts-{}", node.hostname),
        name: node.dns_name.clone(),
        kind: if node.is_self {
            EnvironmentKind::Local
        } else {
            EnvironmentKind::Tailscale
        },
        host,
        port: 22,
        user: user.to_string(),
        tags: vec!["tailscale".into(), node.os.to_ascii_lowercase()],
        health: EnvironmentHealth {
            online: node.online,
            cpu_pct: 18.0,
            mem_pct: 36.0,
            active_agents: 0,
            latency_ms: if node.is_self { 1 } else { 14 },
        },
        pinned_project_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tailscale_status_json_payload() {
        let sample = r#"{
            "Self": {
                "ID": "self-1",
                "HostName": "macbook-pro",
                "DNSName": "macbook-pro.tail123.ts.net.",
                "OS": "macOS",
                "TailscaleIPs": ["100.64.0.1"],
                "Online": true
            },
            "Peer": {
                "nodekey:abc": {
                    "ID": "peer-1",
                    "HostName": "studio-m4",
                    "DNSName": "studio-m4.tail123.ts.net.",
                    "OS": "macOS",
                    "TailscaleIPs": ["100.64.0.2"],
                    "Online": true
                },
                "nodekey:def": {
                    "ID": "peer-2",
                    "HostName": "linux-builder",
                    "DNSName": "linux-builder.tail123.ts.net.",
                    "OS": "linux",
                    "TailscaleIPs": ["100.64.0.9"],
                    "Online": false
                }
            }
        }"#;
        let nodes = parse_tailscale_status_json(sample).unwrap();
        assert_eq!(nodes.len(), 3);
        assert!(nodes.iter().any(|n| n.is_self && n.hostname == "macbook-pro"));
        assert!(
            nodes
                .iter()
                .any(|n| n.hostname == "studio-m4" && n.dns_name == "studio-m4.tail123.ts.net" && n.online)
        );
    }
}
