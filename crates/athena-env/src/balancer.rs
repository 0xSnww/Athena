use crate::Environment;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LoadBalancePolicy {
    #[default]
    LeastLoaded,
    LowestLatency,
    PinnedProject,
    CapabilityMatch,
}

impl LoadBalancePolicy {
    pub fn label(&self) -> &'static str {
        match self {
            Self::LeastLoaded => "Least Loaded",
            Self::LowestLatency => "Lowest Latency",
            Self::PinnedProject => "Pinned Project",
            Self::CapabilityMatch => "Capability Match",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::LeastLoaded => Self::LowestLatency,
            Self::LowestLatency => Self::PinnedProject,
            Self::PinnedProject => Self::CapabilityMatch,
            Self::CapabilityMatch => Self::LeastLoaded,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskRequirements {
    pub project_id: Option<String>,
    pub required_tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RoutingDecision {
    pub environment: Environment,
    pub score: f32,
    pub rationale: String,
}

/// Scores linked environments (Local, SSH, Tailscale) to route agent tasks and builds.
pub struct LoadBalancer;

impl LoadBalancer {
    pub fn select_environment(
        envs: &[Environment],
        policy: LoadBalancePolicy,
        reqs: &TaskRequirements,
    ) -> Option<RoutingDecision> {
        let online: Vec<&Environment> = envs.iter().filter(|e| e.health.online).collect();
        if online.is_empty() {
            return None;
        }

        let mut best: Option<RoutingDecision> = None;

        for env in online {
            let mut score = match policy {
                LoadBalancePolicy::LeastLoaded => {
                    let load = env.health.cpu_pct * 0.55
                        + env.health.mem_pct * 0.25
                        + (env.health.active_agents as f32) * 14.0
                        + (env.health.latency_ms as f32) * 0.15;
                    100.0 - load
                }
                LoadBalancePolicy::LowestLatency => {
                    1000.0 - (env.health.latency_ms as f32) - (env.health.active_agents as f32) * 4.0
                }
                LoadBalancePolicy::PinnedProject => {
                    let pin_bonus = if reqs.project_id.is_some()
                        && env.pinned_project_id == reqs.project_id
                    {
                        500.0
                    } else {
                        0.0
                    };
                    pin_bonus + (100.0 - env.health.cpu_pct * 0.5)
                }
                LoadBalancePolicy::CapabilityMatch => {
                    let matched = reqs
                        .required_tags
                        .iter()
                        .filter(|t| env.tags.iter().any(|et| et.eq_ignore_ascii_case(t)))
                        .count() as f32;
                    matched * 200.0 + (100.0 - env.health.cpu_pct * 0.4 - env.health.active_agents as f32 * 8.0)
                }
            };

            if !reqs.required_tags.is_empty() {
                let all_match = reqs
                    .required_tags
                    .iter()
                    .all(|t| env.tags.iter().any(|et| et.eq_ignore_ascii_case(t)));
                if !all_match {
                    score -= 120.0;
                }
            }

            let rationale = format!(
                "{} selected {} ({}) — CPU {:.0}%, {} agents, {}ms RTT",
                policy.label(),
                env.name,
                env.kind.label(),
                env.health.cpu_pct,
                env.health.active_agents,
                env.health.latency_ms
            );

            if best.as_ref().is_none_or(|b| score > b.score) {
                best = Some(RoutingDecision {
                    environment: env.clone(),
                    score,
                    rationale,
                });
            }
        }

        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EnvironmentHealth, EnvironmentKind};

    fn sample_envs() -> Vec<Environment> {
        vec![
            Environment {
                id: "local".into(),
                name: "Local MacBook".into(),
                kind: EnvironmentKind::Local,
                host: "localhost".into(),
                port: 22,
                user: "seb".into(),
                tags: vec!["macos".into(), "xcode".into()],
                health: EnvironmentHealth {
                    online: true,
                    cpu_pct: 78.0,
                    mem_pct: 70.0,
                    active_agents: 3,
                    latency_ms: 1,
                },
                pinned_project_id: Some("proj-1".into()),
            },
            Environment {
                id: "studio".into(),
                name: "studio-m4.tailnet".into(),
                kind: EnvironmentKind::Tailscale,
                host: "100.88.14.21".into(),
                port: 22,
                user: "seb".into(),
                tags: vec!["macos".into(), "heavy-build".into()],
                health: EnvironmentHealth {
                    online: true,
                    cpu_pct: 12.0,
                    mem_pct: 30.0,
                    active_agents: 0,
                    latency_ms: 11,
                },
                pinned_project_id: None,
            },
            Environment {
                id: "gpu".into(),
                name: "gpu-linux".into(),
                kind: EnvironmentKind::Ssh,
                host: "192.168.1.44".into(),
                port: 22,
                user: "builder".into(),
                tags: vec!["linux".into(), "gpu".into()],
                health: EnvironmentHealth {
                    online: true,
                    cpu_pct: 22.0,
                    mem_pct: 40.0,
                    active_agents: 1,
                    latency_ms: 5,
                },
                pinned_project_id: None,
            },
        ]
    }

    #[test]
    fn load_balancer_respects_policies() {
        let envs = sample_envs();

        let least =
            LoadBalancer::select_environment(&envs, LoadBalancePolicy::LeastLoaded, &TaskRequirements::default())
                .unwrap();
        assert_eq!(least.environment.id, "studio");

        let lowest =
            LoadBalancer::select_environment(&envs, LoadBalancePolicy::LowestLatency, &TaskRequirements::default())
                .unwrap();
        assert_eq!(lowest.environment.id, "gpu");

        let pinned = LoadBalancer::select_environment(
            &envs,
            LoadBalancePolicy::PinnedProject,
            &TaskRequirements {
                project_id: Some("proj-1".into()),
                required_tags: vec![],
            },
        )
        .unwrap();
        assert_eq!(pinned.environment.id, "local");

        let cap = LoadBalancer::select_environment(
            &envs,
            LoadBalancePolicy::CapabilityMatch,
            &TaskRequirements {
                project_id: None,
                required_tags: vec!["gpu".into()],
            },
        )
        .unwrap();
        assert_eq!(cap.environment.id, "gpu");
    }
}
