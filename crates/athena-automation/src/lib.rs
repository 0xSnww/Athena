pub mod workflow;
pub use workflow::*;

use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TriggerKind {
    Cron(String),
    IntervalSecs(u64),
    OnGitEvent(String),
    OnBuildFail,
    Manual,
}

impl TriggerKind {
    pub fn from_parts(kind: &str, expr: &str) -> Self {
        let expr = expr.trim();
        match kind.trim().to_ascii_lowercase().as_str() {
            "cron" => Self::Cron(expr.to_string()),
            "interval" | "intervalsecs" | "interval_secs" => {
                if let Ok(secs) = expr.parse::<u64>() {
                    Self::IntervalSecs(secs)
                } else if let Some(secs) = expr
                    .strip_suffix('s')
                    .and_then(|s| s.trim().parse::<u64>().ok())
                {
                    Self::IntervalSecs(secs)
                } else if CronSchedule::parse(expr).is_ok() {
                    Self::Cron(expr.to_string())
                } else {
                    Self::IntervalSecs(60)
                }
            }
            "ongitevent" | "on_git_event" | "gitevent" | "git_event" => {
                Self::OnGitEvent(expr.to_string())
            }
            "onbuildfail" | "on_build_fail" | "buildfail" | "build_fail" => Self::OnBuildFail,
            _ => Self::Manual,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutomationAction {
    RunAgentPrompt { prompt: String },
    AgentPrompt { prompt: String },
    RunShellCommand { command: String },
    LaunchSwarm { brief: String },
    LaunchSubagent { brief: String },
    SyncEnvironments,
}

impl AutomationAction {
    pub fn from_parts(kind: &str, payload: &str) -> Self {
        match kind.trim().to_ascii_lowercase().as_str() {
            "runshellcommand" | "run_shell_command" | "shell" | "shellcommand"
            | "shell_command" => Self::RunShellCommand {
                command: payload.to_string(),
            },
            "syncenvironments" | "sync_environments" | "sync" => Self::SyncEnvironments,
            "launchsubagent" | "launch_subagent" | "subagent" => Self::LaunchSubagent {
                brief: payload.to_string(),
            },
            "launchswarm" | "launch_swarm" | "swarm" => Self::LaunchSwarm {
                brief: payload.to_string(),
            },
            "runagentprompt" | "run_agent_prompt" => Self::RunAgentPrompt {
                prompt: payload.to_string(),
            },
            "agentprompt" | "agent_prompt" | "prompt" => Self::AgentPrompt {
                prompt: payload.to_string(),
            },
            _ => Self::AgentPrompt {
                prompt: payload.to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRule {
    pub id: String,
    pub name: String,
    pub trigger: TriggerKind,
    pub action: AutomationAction,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

/// 5-field standard cron expression (`minute hour dom month dow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CronField {
    Any,
    Step(u32),
    Values(Vec<u32>),
}

impl CronField {
    fn parse(spec: &str, min: u32, max: u32) -> Result<Self> {
        let s = spec.trim();
        if s == "*" {
            return Ok(Self::Any);
        }
        if let Some(step_str) = s.strip_prefix("*/") {
            let step: u32 = step_str.parse()?;
            if step == 0 {
                bail!("cron step cannot be 0");
            }
            return Ok(Self::Step(step));
        }
        let mut vals = Vec::new();
        for part in s.split(',') {
            if let Some((a, b)) = part.split_once('-') {
                let start: u32 = a.parse()?;
                let end: u32 = b.parse()?;
                if start < min || end > max || start > end {
                    bail!("cron range out of bounds: {part}");
                }
                for v in start..=end {
                    vals.push(v);
                }
            } else {
                let v: u32 = part.parse()?;
                if v < min || v > max {
                    bail!("cron value out of bounds: {part}");
                }
                vals.push(v);
            }
        }
        Ok(Self::Values(vals))
    }

    fn matches(&self, val: u32) -> bool {
        match self {
            Self::Any => true,
            Self::Step(step) => val.is_multiple_of(*step),
            Self::Values(vals) => vals.contains(&val),
        }
    }
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            bail!("expected 5 cron fields, got {}", parts.len());
        }
        Ok(Self {
            minute: CronField::parse(parts[0], 0, 59)?,
            hour: CronField::parse(parts[1], 0, 23)?,
            dom: CronField::parse(parts[2], 1, 31)?,
            month: CronField::parse(parts[3], 1, 12)?,
            dow: CronField::parse(parts[4], 0, 6)?,
        })
    }

    pub fn matches(&self, dt: DateTime<Utc>) -> bool {
        self.minute.matches(dt.minute())
            && self.hour.matches(dt.hour())
            && self.dom.matches(dt.day())
            && self.month.matches(dt.month())
            && self.dow.matches(dt.weekday().num_days_from_sunday())
    }
}

pub struct AutomationScheduler;

impl AutomationScheduler {
    pub fn is_due(rule: &AutomationRule, now: DateTime<Utc>) -> bool {
        if !rule.enabled {
            return false;
        }
        match &rule.trigger {
            TriggerKind::Cron(expr) => CronSchedule::parse(expr)
                .map(|c| c.matches(now))
                .unwrap_or(false),
            TriggerKind::IntervalSecs(secs) => match rule.last_run_at {
                None => true,
                Some(last) => (now - last).num_seconds() >= *secs as i64,
            },
            TriggerKind::OnGitEvent(_) | TriggerKind::OnBuildFail | TriggerKind::Manual => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn cron_parse_and_match() {
        let sched = CronSchedule::parse("*/5 2 * * 1-5").unwrap();
        // 2026-12-01 is Tuesday (dow = 2)
        let matching = Utc.with_ymd_and_hms(2026, 12, 1, 2, 15, 0).unwrap();
        let non_matching_hour = Utc.with_ymd_and_hms(2026, 12, 1, 3, 15, 0).unwrap();
        assert!(sched.matches(matching));
        assert!(!sched.matches(non_matching_hour));
    }

    #[test]
    fn interval_rule_due_check() {
        let rule = AutomationRule {
            id: "r1".into(),
            name: "Sync".into(),
            trigger: TriggerKind::IntervalSecs(300),
            action: AutomationAction::SyncEnvironments,
            enabled: true,
            last_run_at: Some(Utc::now() - chrono::Duration::seconds(400)),
        };
        assert!(AutomationScheduler::is_due(&rule, Utc::now()));
    }

    #[test]
    fn trigger_kind_from_parts_parses_all_variants() {
        assert_eq!(
            TriggerKind::from_parts("Cron", "0 2 * * *"),
            TriggerKind::Cron("0 2 * * *".into())
        );
        assert_eq!(
            TriggerKind::from_parts("Interval", "300"),
            TriggerKind::IntervalSecs(300)
        );
        assert_eq!(
            TriggerKind::from_parts("Interval", "45s"),
            TriggerKind::IntervalSecs(45)
        );
        assert_eq!(
            TriggerKind::from_parts("Interval", "*/5 * * * *"),
            TriggerKind::Cron("*/5 * * * *".into())
        );
        assert_eq!(
            TriggerKind::from_parts("OnGitEvent", "push:main"),
            TriggerKind::OnGitEvent("push:main".into())
        );
        assert_eq!(
            TriggerKind::from_parts("OnBuildFail", "event:build_fail"),
            TriggerKind::OnBuildFail
        );
        assert_eq!(TriggerKind::from_parts("Manual", ""), TriggerKind::Manual);
    }

    #[test]
    fn automation_action_from_parts_parses_all_variants() {
        assert_eq!(
            AutomationAction::from_parts("RunShellCommand", "cargo test --workspace"),
            AutomationAction::RunShellCommand {
                command: "cargo test --workspace".into()
            }
        );
        assert_eq!(
            AutomationAction::from_parts("SyncEnvironments", "tailscale status --json"),
            AutomationAction::SyncEnvironments
        );
        assert_eq!(
            AutomationAction::from_parts("LaunchSubagent", "Inspect compiler diagnostic"),
            AutomationAction::LaunchSubagent {
                brief: "Inspect compiler diagnostic".into()
            }
        );
        assert_eq!(
            AutomationAction::from_parts("LaunchSwarm", "Migrate UI views"),
            AutomationAction::LaunchSwarm {
                brief: "Migrate UI views".into()
            }
        );
        assert_eq!(
            AutomationAction::from_parts("AgentPrompt", "Summarize daily PRs"),
            AutomationAction::AgentPrompt {
                prompt: "Summarize daily PRs".into()
            }
        );
        assert_eq!(
            AutomationAction::from_parts("RunAgentPrompt", "Check regressions"),
            AutomationAction::RunAgentPrompt {
                prompt: "Check regressions".into()
            }
        );
    }
}
