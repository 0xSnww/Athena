use crate::{SwarmWorker, SwarmWorkspaceMode, TeamworkPost};
use athena_agents::{AgentEvent, AgentRunner};
use athena_core::ModelRef;
use athena_git::GitWorktreeManager;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum SwarmExecEvent {
    SubagentProgress {
        subagent_id: String,
        status: String,
        progress_pct: u8,
        last_action: String,
        elapsed_secs: u64,
    },
    WorkerState {
        worker_name: String,
        state: String,
        worktree_path: Option<String>,
    },
    BoardMessage(TeamworkPost),
}

/// Runs real async subagents and AGY Swarm workers (with optional isolated worktrees)
/// and wakes targeted `@mentioned` workers when new posts land on the Teamwork Board.
pub struct SwarmExecutionEngine;

impl SwarmExecutionEngine {
    pub fn resolve_model_by_name(name: &str) -> ModelRef {
        let catalog = ModelRef::default_catalog();
        catalog
            .iter()
            .find(|m| {
                m.display_name.eq_ignore_ascii_case(name)
                    || m.model_id.eq_ignore_ascii_case(name)
            })
            .cloned()
            .unwrap_or_else(|| catalog.into_iter().next().unwrap())
    }

    /// Spawns a live subagent task streaming progress back to Athena Buddy.
    pub fn spawn_subagent(
        subagent_id: String,
        role: String,
        prompt: String,
        model_name: String,
        cwd: PathBuf,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<SwarmExecEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let model = Self::resolve_model_by_name(&model_name);

        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let _ = tx.send(SwarmExecEvent::SubagentProgress {
                subagent_id: subagent_id.clone(),
                status: "Running".into(),
                progress_pct: 18,
                last_action: format!("[{role}] Starting on {}", model.display_name),
                elapsed_secs: 0,
            });

            let mut handle = AgentRunner::start_turn(model, prompt, &cwd, None, use_live_cli);
            let mut pct: u8 = 25;
            while let Some(ev) = handle.rx.recv().await {
                let elapsed = started.elapsed().as_secs();
                match ev {
                    AgentEvent::ToolCall { name, summary } => {
                        pct = (pct + 12).min(90);
                        let _ = tx.send(SwarmExecEvent::SubagentProgress {
                            subagent_id: subagent_id.clone(),
                            status: "Running".into(),
                            progress_pct: pct,
                            last_action: format!("Tool `{name}`: {summary}"),
                            elapsed_secs: elapsed,
                        });
                    }
                    AgentEvent::TextDelta(_) => {
                        if pct < 85 {
                            pct = (pct + 5).min(85);
                        }
                    }
                    AgentEvent::Completed { full_text, .. } => {
                        let first_line = full_text
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("Completed")
                            .chars()
                            .take(78)
                            .collect::<String>();
                        let _ = tx.send(SwarmExecEvent::SubagentProgress {
                            subagent_id: subagent_id.clone(),
                            status: "Completed".into(),
                            progress_pct: 100,
                            last_action: first_line,
                            elapsed_secs: elapsed,
                        });
                        break;
                    }
                    AgentEvent::Error(e) => {
                        let _ = tx.send(SwarmExecEvent::SubagentProgress {
                            subagent_id: subagent_id.clone(),
                            status: "Failed".into(),
                            progress_pct: pct,
                            last_action: e,
                            elapsed_secs: elapsed,
                        });
                        break;
                    }
                    _ => {}
                }
            }
        });

        rx
    }

    pub fn resolve_worker_workspace(
        worker_name: &str,
        mode: SwarmWorkspaceMode,
        repo_root: &Path,
    ) -> (PathBuf, Option<String>) {
        match mode {
            SwarmWorkspaceMode::Inherit => (repo_root.to_path_buf(), None),
            SwarmWorkspaceMode::Share | SwarmWorkspaceMode::Branch => {
                if GitWorktreeManager::is_git_repo(repo_root) {
                    let slug = format!("swarm-{worker_name}");
                    if let Ok(wt) = GitWorktreeManager::create_chat_worktree(repo_root, &slug, None) {
                        let path = PathBuf::from(&wt.path);
                        return (path, Some(wt.path));
                    }
                }
                (repo_root.to_path_buf(), None)
            }
        }
    }

    /// Runs a Swarm worker's brief asynchronously and posts its report to the Teamwork Board.
    pub fn spawn_swarm_worker(
        worker: SwarmWorker,
        repo_root: PathBuf,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<SwarmExecEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let model = Self::resolve_model_by_name(&worker.model);

        tokio::spawn(async move {
            let (cwd, wt_path) =
                Self::resolve_worker_workspace(&worker.name, worker.workspace, &repo_root);
            let _ = tx.send(SwarmExecEvent::WorkerState {
                worker_name: worker.name.clone(),
                state: "working".into(),
                worktree_path: wt_path,
            });

            let prompt = format!(
                "You are AGY Swarm worker `@{}` (workspace: `{}`). Assignment: {}",
                worker.name,
                worker.workspace.label(),
                worker.brief
            );
            let mut handle = AgentRunner::start_turn(model, prompt, &cwd, None, use_live_cli);
            let mut result_text = String::new();
            while let Some(ev) = handle.rx.recv().await {
                match ev {
                    AgentEvent::Completed { full_text, .. } => {
                        result_text = full_text;
                        break;
                    }
                    AgentEvent::Error(e) => {
                        result_text = format!("Worker encountered error: {e}");
                        break;
                    }
                    _ => {}
                }
            }

            let summary: String = result_text
                .lines()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(200)
                .collect();

            let _ = tx.send(SwarmExecEvent::BoardMessage(TeamworkPost::new(
                worker.name.clone(),
                Some("swarm".into()),
                format!("@coordinator Completed slice: {summary}"),
            )));
            let _ = tx.send(SwarmExecEvent::WorkerState {
                worker_name: worker.name,
                state: "waiting".into(),
                worktree_path: None,
            });
        });

        rx
    }

    /// Finds matching active workers mentioned (`@name` or `@all`) in a Teamwork Board post.
    pub fn target_workers_for_post<'a>(
        post: &TeamworkPost,
        workers: &'a [SwarmWorker],
    ) -> Vec<&'a SwarmWorker> {
        if post.mentions.iter().any(|m| m.eq_ignore_ascii_case("all")) {
            return workers
                .iter()
                .filter(|w| w.name != post.author && !matches!(w.state, crate::SwarmWorkerState::Killed))
                .collect();
        }
        workers
            .iter()
            .filter(|w| {
                w.name != post.author
                    && !matches!(w.state, crate::SwarmWorkerState::Killed)
                    && post
                        .mentions
                        .iter()
                        .any(|m| m.eq_ignore_ascii_case(&w.name))
            })
            .collect()
    }

    /// Wakes each `@mentioned` worker to respond on the Teamwork Message Board.
    pub fn dispatch_board_mentions(
        post: TeamworkPost,
        workers: Vec<SwarmWorker>,
        repo_root: PathBuf,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<SwarmExecEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        let targets: Vec<SwarmWorker> = Self::target_workers_for_post(&post, &workers)
            .into_iter()
            .cloned()
            .collect();

        tokio::spawn(async move {
            for w in targets {
                let mut child_rx = Self::spawn_swarm_worker(
                    SwarmWorker {
                        brief: format!(
                            "Respond to board post from @{}: \"{}\". Original brief: {}",
                            post.author, post.body, w.brief
                        ),
                        ..w
                    },
                    repo_root.clone(),
                    use_live_cli,
                );
                while let Some(ev) = child_rx.recv().await {
                    let _ = tx.send(ev);
                }
            }
        });

        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SwarmWorkerState;
    use chrono::Utc;

    #[test]
    fn targets_mentioned_workers_and_ignores_author() {
        let workers = vec![
            SwarmWorker {
                id: "1".into(),
                name: "glass-ui".into(),
                model: "Gemini 4 Neon".into(),
                workspace: SwarmWorkspaceMode::Inherit,
                state: SwarmWorkerState::Waiting,
                brief: "UI".into(),
                updated_at: Utc::now(),
            },
            SwarmWorker {
                id: "2".into(),
                name: "net-router".into(),
                model: "GPT-5 Codex".into(),
                workspace: SwarmWorkspaceMode::Inherit,
                state: SwarmWorkerState::Killed,
                brief: "Net".into(),
                updated_at: Utc::now(),
            },
        ];

        let post = TeamworkPost::new("seb", None, "@glass-ui @net-router check this");
        let targets = SwarmExecutionEngine::target_workers_for_post(&post, &workers);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "glass-ui");
    }
}
