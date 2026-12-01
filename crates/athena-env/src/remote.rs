use crate::{Environment, EnvironmentHealth, EnvironmentKind};
use std::process::Command;
use std::time::Instant;

/// Probes real local CPU load and memory utilization on macOS/Unix.
pub fn probe_local_health() -> EnvironmentHealth {
    let cpu_pct = read_local_load_pct().unwrap_or(18.0);
    let mem_pct = read_local_mem_pct().unwrap_or(45.0);
    EnvironmentHealth {
        online: true,
        cpu_pct,
        mem_pct,
        active_agents: 0,
        latency_ms: 1,
    }
}

fn read_local_load_pct() -> Option<f32> {
    let out = Command::new("sysctl").args(["-n", "vm.loadavg"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let one_min = parse_first_load_number(&raw)?;
    let cores = std::thread::available_parallelism()
        .map(|n| n.get() as f32)
        .unwrap_or(8.0);
    Some(((one_min / cores) * 100.0).clamp(2.0, 100.0))
}

fn read_local_mem_pct() -> Option<f32> {
    let out = Command::new("vm_stat").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut active = 0_u64;
    let mut wired = 0_u64;
    let mut free = 0_u64;
    for line in text.lines() {
        if let Some(val) = line.split(':').nth(1) {
            let num = val.trim().trim_end_matches('.').parse::<u64>().unwrap_or(0);
            if line.starts_with("Pages active") {
                active = num;
            } else if line.starts_with("Pages wired down") {
                wired = num;
            } else if line.starts_with("Pages free") {
                free = num;
            }
        }
    }
    let total = active + wired + free;
    if total == 0 {
        return None;
    }
    Some((((active + wired) as f32 / total as f32) * 100.0).clamp(5.0, 99.0))
}

/// Probes a remote SSH or Tailscale environment non-interactively (`BatchMode=yes`).
pub fn probe_remote_health(env: &Environment) -> EnvironmentHealth {
    if matches!(env.kind, EnvironmentKind::Local) {
        let mut h = probe_local_health();
        h.active_agents = env.health.active_agents;
        return h;
    }

    let start = Instant::now();
    let target = if env.user.is_empty() {
        env.host.clone()
    } else {
        format!("{}@{}", env.user, env.host)
    };

    let output = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=3",
            "-p",
            &env.port.to_string(),
            &target,
            "uptime",
        ])
        .output();

    let rtt = start.elapsed().as_millis().max(1) as u32;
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

/// Builds `(program, args)` to execute a command locally or over SSH/Tailscale.
pub fn build_remote_exec_args(
    env: &Environment,
    remote_cwd: Option<&str>,
    command: &str,
) -> (String, Vec<String>) {
    let wrapped = match remote_cwd {
        Some(dir) if !dir.trim().is_empty() => format!("cd '{}' && {}", dir.replace('\'', "'\\''"), command),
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
}
