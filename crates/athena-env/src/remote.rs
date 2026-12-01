use crate::{Environment, EnvironmentHealth, EnvironmentKind};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

static LOCAL_SYSTEM: OnceLock<Mutex<System>> = OnceLock::new();

/// Probes real local CPU load/usage and memory utilization in-process via `sysinfo`
/// with zero subprocess forks across macOS, Linux, and Windows.
pub fn probe_local_health() -> EnvironmentHealth {
    let sys_lock = LOCAL_SYSTEM.get_or_init(|| {
        let mut sys = System::new_with_specifics(
            RefreshKind::nothing()
                .with_memory(MemoryRefreshKind::everything())
                .with_cpu(CpuRefreshKind::everything()),
        );
        sys.refresh_memory();
        sys.refresh_cpu_usage();
        Mutex::new(sys)
    });

    let (cpu_pct, mem_pct) = match sys_lock.lock() {
        Ok(mut sys) => {
            sys.refresh_memory();
            sys.refresh_cpu_usage();

            let global_cpu = sys.global_cpu_usage();
            let load_one = System::load_average().one as f32;
            let cores = sys
                .cpus()
                .len()
                .max(
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(1),
                ) as f32;

            let cpu = if global_cpu > 0.0 && global_cpu.is_finite() {
                global_cpu.clamp(1.0, 100.0)
            } else if load_one > 0.0 && load_one.is_finite() {
                ((load_one / cores) * 100.0).clamp(1.0, 100.0)
            } else {
                1.0
            };

            let total_mem = sys.total_memory();
            let used_mem = sys.used_memory();
            let mem = if total_mem > 0 {
                ((used_mem as f64 / total_mem as f64) * 100.0) as f32
            } else {
                0.0
            }
            .clamp(1.0, 100.0);

            (cpu, mem)
        }
        Err(_) => (18.0, 45.0),
    };

    EnvironmentHealth {
        online: true,
        cpu_pct,
        mem_pct,
        active_agents: 0,
        latency_ms: 1,
    }
}

fn ssh_probe_args(env: &Environment) -> Vec<String> {
    let target = if env.user.is_empty() {
        env.host.clone()
    } else {
        format!("{}@{}", env.user, env.host)
    };
    vec![
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=3".into(),
        "-p".into(),
        env.port.to_string(),
        target,
        "uptime".into(),
    ]
}

fn health_from_ssh_output(
    env: &Environment,
    output: std::io::Result<std::process::Output>,
    rtt: u32,
) -> EnvironmentHealth {
    match output {
        Ok(out) if out.status.success() => {
            let txt = String::from_utf8_lossy(&out.stdout);
            let load = parse_uptime_load_avg(&txt).unwrap_or(1.0);
            EnvironmentHealth {
                online: true,
                cpu_pct: (load * 12.5).clamp(4.0, 98.0),
                mem_pct: env.health.mem_pct.max(25.0),
                active_agents: env.health.active_agents,
                latency_ms: rtt,
            }
        }
        _ => EnvironmentHealth {
            online: false,
            cpu_pct: 0.0,
            mem_pct: 0.0,
            active_agents: 0,
            latency_ms: rtt,
        },
    }
}

/// Probes a remote SSH or Tailscale environment non-interactively (`BatchMode=yes`).
pub fn probe_remote_health(env: &Environment) -> EnvironmentHealth {
    if matches!(env.kind, EnvironmentKind::Local) {
        let mut h = probe_local_health();
        h.active_agents = env.health.active_agents;
        return h;
    }

    let start = Instant::now();
    let args = ssh_probe_args(env);
    let output = Command::new("ssh").args(&args).output();
    let rtt = start.elapsed().as_millis().max(1) as u32;
    health_from_ssh_output(env, output, rtt)
}

/// Asynchronously probes a local or remote SSH/Tailscale environment using
/// `tokio::process::Command` so probing never blocks a UI thread.
pub async fn probe_remote_health_async(env: &Environment) -> EnvironmentHealth {
    if matches!(env.kind, EnvironmentKind::Local) {
        let mut h = probe_local_health();
        h.active_agents = env.health.active_agents;
        return h;
    }

    let start = Instant::now();
    let args = ssh_probe_args(env);
    let output = tokio::process::Command::new("ssh")
        .args(&args)
        .output()
        .await;
    let rtt = start.elapsed().as_millis().max(1) as u32;
    health_from_ssh_output(env, output, rtt)
}

/// Builds `(program, args)` to execute a command locally or over SSH/Tailscale.
pub fn build_remote_exec_args(
    env: &Environment,
    remote_cwd: Option<&str>,
    command: &str,
) -> (String, Vec<String>) {
    let wrapped = match remote_cwd {
        Some(dir) if !dir.trim().is_empty() => {
            format!("cd '{}' && {}", dir.replace('\'', "'\\''"), command)
        }
        _ => command.to_string(),
    };

    match env.kind {
        EnvironmentKind::Local => ("sh".into(), vec!["-lc".into(), wrapped]),
        EnvironmentKind::Tailscale => {
            let target = format!("{}@{}", env.user, env.host);
            ("tailscale".into(), vec!["ssh".into(), target, wrapped])
        }
        EnvironmentKind::Ssh | EnvironmentKind::RemoteDaemon => {
            let target = format!("{}@{}", env.user, env.host);
            (
                "ssh".into(),
                vec![
                    "-o".into(),
                    "BatchMode=yes".into(),
                    "-p".into(),
                    env.port.to_string(),
                    target,
                    wrapped,
                ],
            )
        }
    }
}

pub fn parse_first_load_number(raw: &str) -> Option<f32> {
    for tok in raw.split(|c: char| c.is_whitespace() || c == '{' || c == '}' || c == ',') {
        if let Ok(v) = tok.parse::<f32>() {
            return Some(v);
        }
    }
    None
}

pub fn parse_uptime_load_avg(raw: &str) -> Option<f32> {
    let marker = raw
        .split("load averages:")
        .nth(1)
        .or_else(|| raw.split("load average:").nth(1))?;
    parse_first_load_number(marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_load_averages_and_builds_remote_exec() {
        assert_eq!(parse_first_load_number("{ 2.41 1.98 1.75 }"), Some(2.41));
        assert_eq!(
            parse_uptime_load_avg("14:32  up 3 days,  2 users, load averages: 1.54 1.32 1.11"),
            Some(1.54)
        );
        assert_eq!(
            parse_uptime_load_avg("14:32 up 3 days, 2 users, load average: 0.85, 0.72, 0.61"),
            Some(0.85)
        );

        let ts_env = Environment {
            id: "ts".into(),
            name: "studio".into(),
            kind: EnvironmentKind::Tailscale,
            host: "100.88.14.21".into(),
            port: 22,
            user: "seb".into(),
            tags: vec![],
            health: EnvironmentHealth {
                online: true,
                cpu_pct: 10.0,
                mem_pct: 20.0,
                active_agents: 0,
                latency_ms: 8,
            },
            pinned_project_id: None,
        };
        let (prog, args) = build_remote_exec_args(&ts_env, Some("/repo/app"), "cargo check");
        assert_eq!(prog, "tailscale");
        assert_eq!(args[0], "ssh");
        assert_eq!(args[1], "seb@100.88.14.21");
        assert!(args[2].contains("cd '/repo/app' && cargo check"));
    }

    #[test]
    fn probe_local_health_uses_sysinfo_in_process() {
        let h1 = probe_local_health();
        assert!(h1.online);
        assert_eq!(h1.latency_ms, 1);
        assert_eq!(h1.active_agents, 0);
        assert!(h1.cpu_pct.is_finite() && (1.0..=100.0).contains(&h1.cpu_pct));
        assert!(h1.mem_pct.is_finite() && (1.0..=100.0).contains(&h1.mem_pct));

        // Second probe refreshes the cached sysinfo::System cleanly without panicking.
        let h2 = probe_local_health();
        assert!(h2.online);
        assert!(h2.cpu_pct.is_finite() && (1.0..=100.0).contains(&h2.cpu_pct));
        assert!(h2.mem_pct.is_finite() && (1.0..=100.0).contains(&h2.mem_pct));
    }

    #[tokio::test]
    async fn probe_remote_health_async_handles_local_environment() {
        let local_env = Environment {
            id: "local".into(),
            name: "Local".into(),
            kind: EnvironmentKind::Local,
            host: "localhost".into(),
            port: 22,
            user: athena_core::default_username(),
            tags: vec![],
            health: EnvironmentHealth {
                online: false,
                cpu_pct: 0.0,
                mem_pct: 0.0,
                active_agents: 3,
                latency_ms: 0,
            },
            pinned_project_id: None,
        };

        let h = probe_remote_health_async(&local_env).await;
        assert!(h.online);
        assert_eq!(h.active_agents, 3);
        assert_eq!(h.latency_ms, 1);
        assert!((1.0..=100.0).contains(&h.cpu_pct));
        assert!((1.0..=100.0).contains(&h.mem_pct));
    }
}
