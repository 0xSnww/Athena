pub mod balancer;
pub mod remote;
pub mod ssh;
pub mod tailscale;

pub use balancer::*;
pub use remote::*;
pub use ssh::*;
pub use tailscale::*;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvironmentKind {
    Local,
    Ssh,
    Tailscale,
    RemoteDaemon,
}

impl EnvironmentKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Ssh => "SSH",
            Self::Tailscale => "Tailscale",
            Self::RemoteDaemon => "Remote Daemon",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentHealth {
    pub online: bool,
    pub cpu_pct: f32,
    pub mem_pct: f32,
    pub active_agents: u32,
    pub latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub kind: EnvironmentKind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub tags: Vec<String>,
    pub health: EnvironmentHealth,
    pub pinned_project_id: Option<String>,
}
