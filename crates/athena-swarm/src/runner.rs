use crate::{SwarmWorker, SwarmWorkspaceMode, TeamworkPost};
use athena_agents::{
    AgentEvent, AgentRunner, OrchestrationInstructionContext, TurnExtras, TurnRequest,
    build_orchestration_sections, build_system_prompt,
};
use athena_core::{ModelRef, PermissionMode};
use athena_git::GitWorktreeManager;
use std::path::{Path, PathBuf};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone)]
pub enum SwarmExecEvent {
    SubagentProgress {
        subagent_id: String,
        status: String,
        progress_pct: u8,
        last_action: String,
        elapsed_secs: u64,
    },
    SubagentWorktree {
        subagent_id: String,
        worktree_path: String,
        worktree_branch: Option<String>,
    },
    SubagentOutput {
        subagent_id: String,
        full_text: String,
    },
    WorkerState {
        worker_name: String,
        state: String,
        worktree_path: Option<String>,
    },
    BoardMessage(TeamworkPost),
}

/// Cloneable cancellation token bound to a running [`SwarmRunHandle`].
#[derive(Clone)]
pub struct SwarmCancelToken {
    cancel_tx: watch::Sender<bool>,
}

impl SwarmCancelToken {
    /// Signals cancellation to abort the underlying agent turn(s) and child process(es).
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancel_tx.borrow()
    }
}

/// Live handle to a running subagent, Swarm worker, or parallel `@mention` broadcast wave.
/// Calling [`SwarmRunHandle::cancel`] aborts the active `AgentTurnHandle` (killing any running
/// CLI subprocess) and terminates the event stream promptly.
pub struct SwarmRunHandle {
    pub rx: mpsc::UnboundedReceiver<SwarmExecEvent>,
    cancel_tx: watch::Sender<bool>,
}

impl SwarmRunHandle {
    /// Signals cancellation to abort the underlying agent turn(s) and child process(es).
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    /// Returns a cloneable cancellation token for cancelling this run independently of `rx`.
    pub fn cancel_token(&self) -> SwarmCancelToken {
        SwarmCancelToken {
            cancel_tx: self.cancel_tx.clone(),
        }
    }
}

/// Full launch configuration for [`SwarmExecutionEngine::spawn_subagent_with_options`].
#[derive(Debug, Clone)]
pub struct SubagentLaunchOptions {
    pub subagent_id: String,
    pub role: String,
    pub prompt: String,
    pub model_name: String,
    pub cwd: PathBuf,
    pub permission_mode: PermissionMode,
    pub max_permission_ceiling: PermissionMode,
    pub use_live_cli: bool,
    pub mcp_server_url: Option<String>,
    pub mcp_bearer_token: Option<String>,
    pub isolation_worktree: bool,
    pub repo_root: Option<PathBuf>,
}

/// Resolves only when `cancel_rx` observes `true`. If the sender is dropped without cancelling
/// (for example when a caller unwraps `.rx` via a backwards-compatible helper), this future stays
/// pending forever so the task runs normally to completion.
async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    while cancel_rx.changed().await.is_ok() {
        if *cancel_rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// Runs real async subagents and AGY Swarm workers (with optional isolated worktrees)
/// and wakes targeted `@mentioned` workers concurrently when new posts land on the Teamwork Board.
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

    /// Builds delegated-child [`TurnExtras`] with `is_delegated_child: true` so the subagent
    /// receives child-scoped orchestration instructions and does not recursively spawn subagents.
    pub fn build_subagent_turn_extras(
        model: &ModelRef,
        clamped_permission: PermissionMode,
        mcp_server_url: Option<&str>,
        mcp_bearer_token: Option<String>,
        worktree_branch: Option<String>,
    ) -> TurnExtras {
        let mut instruction_context =
            OrchestrationInstructionContext::for_model(model, clamped_permission);
        instruction_context.worktree_branch = worktree_branch;
        instruction_context.has_athena_mcp = mcp_server_url
            .map(str::trim)
            .is_some_and(|url| !url.is_empty());
        instruction_context.is_delegated_child = true;

        let instruction_sections = build_orchestration_sections(&instruction_context);
        let system_instructions = build_system_prompt(&instruction_context);

        TurnExtras {
            mcp_bearer_token,
            system_instructions,
            instruction_sections,
            instruction_context: Some(instruction_context),
            is_delegated_child: true,
            provider_instance: None,
        }
    }

    /// Spawns a live subagent with full launch options including optional collision-safe Git
    /// worktree isolation, MCP server auth, delegated-child orchestration instructions, and
    /// real process cancellation.
    pub fn spawn_subagent_with_options(opts: SubagentLaunchOptions) -> SwarmRunHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let model = Self::resolve_model_by_name(&opts.model_name);
        let clamped_permission = opts
            .permission_mode
            .clamp_to_ceiling(opts.max_permission_ceiling);

        tokio::spawn(async move {
            let started = std::time::Instant::now();
            let subagent_id = opts.subagent_id;
            let role = opts.role;

            if *cancel_rx.borrow() {
                let _ = tx.send(SwarmExecEvent::SubagentProgress {
                    subagent_id,
                    status: "Cancelled".into(),
                    progress_pct: 0,
                    last_action: "Cancelled before start".into(),
                    elapsed_secs: 0,
                });
                return;
            }

            let _ = tx.send(SwarmExecEvent::SubagentProgress {
                subagent_id: subagent_id.clone(),
                status: "Running".into(),
                progress_pct: 18,
                last_action: format!(
                    "[{role}] Starting on {} ({})",
                    model.display_name,
                    clamped_permission.short_label()
                ),
                elapsed_secs: 0,
            });

            let mut effective_cwd = opts.cwd;
            let mut worktree_branch: Option<String> = None;

            if opts.isolation_worktree
                && let Some(repo_root) = opts.repo_root
            {
                let slug = format!("subagent-{role}-{subagent_id}");
                let wt_result = tokio::task::spawn_blocking(move || {
                    if GitWorktreeManager::is_git_repo(&repo_root) {
                        GitWorktreeManager::create_chat_worktree(&repo_root, &slug, None).ok()
                    } else {
                        None
                    }
                })
                .await
                .ok()
                .flatten();

                if let Some(wt) = wt_result {
                    effective_cwd = PathBuf::from(&wt.path);
                    worktree_branch = wt.branch.clone();
                    let _ = tx.send(SwarmExecEvent::SubagentWorktree {
                        subagent_id: subagent_id.clone(),
                        worktree_path: wt.path,
                        worktree_branch: wt.branch,
                    });
                }
            }

            if *cancel_rx.borrow() {
                let _ = tx.send(SwarmExecEvent::SubagentProgress {
                    subagent_id,
                    status: "Cancelled".into(),
                    progress_pct: 18,
                    last_action: "Cancelled by coordinator".into(),
                    elapsed_secs: started.elapsed().as_secs(),
                });
                return;
            }

            let extras = Self::build_subagent_turn_extras(
                &model,
                clamped_permission,
                opts.mcp_server_url.as_deref(),
                opts.mcp_bearer_token,
                worktree_branch,
            );

            let mut handle = AgentRunner::start_turn_configured(
                TurnRequest {
                    model,
                    prompt: opts.prompt,
                    cwd: effective_cwd,
                    conversation_id: None,
                    permission_mode: clamped_permission,
                    history_prefix: None,
                    conversation_messages: Vec::new(),
                    use_live_cli: opts.use_live_cli,
                    mcp_server_url: opts.mcp_server_url,
                },
                extras,
            );
            let mut pct: u8 = 25;

            loop {
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        handle.cancel();
                        let _ = tx.send(SwarmExecEvent::SubagentProgress {
                            subagent_id: subagent_id.clone(),
                            status: "Cancelled".into(),
                            progress_pct: pct,
                            last_action: "Cancelled by coordinator".into(),
                            elapsed_secs: started.elapsed().as_secs(),
                        });
                        break;
                    }
                    maybe_ev = handle.rx.recv() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
                        let elapsed = started.elapsed().as_secs();
                        match ev {
                            AgentEvent::PermissionModeApplied(applied) => {
                                let _ = tx.send(SwarmExecEvent::SubagentProgress {
                                    subagent_id: subagent_id.clone(),
                                    status: "Running".into(),
                                    progress_pct: pct,
                                    last_action: format!("Permission mode: {}", applied.label()),
                                    elapsed_secs: elapsed,
                                });
                            }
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
                                let _ = tx.send(SwarmExecEvent::SubagentOutput {
                                    subagent_id: subagent_id.clone(),
                                    full_text,
                                });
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
                }
            }
        });

        SwarmRunHandle { rx, cancel_tx }
    }

    /// Spawns a live subagent task with explicit permission clamping and real process cancellation.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_subagent_controlled(
        subagent_id: String,
        role: String,
        prompt: String,
        model_name: String,
        cwd: PathBuf,
        permission_mode: PermissionMode,
        max_permission_ceiling: PermissionMode,
        use_live_cli: bool,
    ) -> SwarmRunHandle {
        Self::spawn_subagent_with_options(SubagentLaunchOptions {
            subagent_id,
            role,
            prompt,
            model_name,
            cwd,
            permission_mode,
            max_permission_ceiling,
            use_live_cli,
            mcp_server_url: None,
            mcp_bearer_token: None,
            isolation_worktree: false,
            repo_root: None,
        })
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
        Self::spawn_subagent_controlled(
            subagent_id,
            role,
            prompt,
            model_name,
            cwd,
            PermissionMode::FullAccess,
            PermissionMode::FullAccess,
            use_live_cli,
        )
        .rx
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
                    if let Ok(wt) = GitWorktreeManager::create_chat_worktree(repo_root, &slug, None)
                    {
                        let path = PathBuf::from(&wt.path);
                        return (path, Some(wt.path));
                    }
                }
                (repo_root.to_path_buf(), None)
            }
        }
    }

    /// Runs a Swarm worker's brief asynchronously with permission control and real cancellation.
    pub fn spawn_swarm_worker_controlled(
        worker: SwarmWorker,
        repo_root: PathBuf,
        permission_mode: PermissionMode,
        use_live_cli: bool,
    ) -> SwarmRunHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let model = Self::resolve_model_by_name(&worker.model);

        tokio::spawn(async move {
            if *cancel_rx.borrow() {
                let _ = tx.send(SwarmExecEvent::WorkerState {
                    worker_name: worker.name,
                    state: "stopped".into(),
                    worktree_path: None,
                });
                return;
            }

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
            let mut handle = AgentRunner::start_turn_with_request(TurnRequest {
                model,
                prompt,
                cwd,
                conversation_id: None,
                permission_mode,
                history_prefix: None,
                conversation_messages: Vec::new(),
                use_live_cli,
                mcp_server_url: None,
            });
            let mut result_text = String::new();

            loop {
                tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        handle.cancel();
                        let _ = tx.send(SwarmExecEvent::WorkerState {
                            worker_name: worker.name,
                            state: "stopped".into(),
                            worktree_path: None,
                        });
                        return;
                    }
                    maybe_ev = handle.rx.recv() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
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

        SwarmRunHandle { rx, cancel_tx }
    }

    /// Runs a Swarm worker's brief asynchronously and posts its report to the Teamwork Board.
    pub fn spawn_swarm_worker(
        worker: SwarmWorker,
        repo_root: PathBuf,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<SwarmExecEvent> {
        Self::spawn_swarm_worker_controlled(
            worker,
            repo_root,
            PermissionMode::FullAccess,
            use_live_cli,
        )
        .rx
    }

    /// Finds matching active workers mentioned (`@name` or `@all`) in a Teamwork Board post.
    pub fn target_workers_for_post<'a>(
        post: &TeamworkPost,
        workers: &'a [SwarmWorker],
    ) -> Vec<&'a SwarmWorker> {
        if post.mentions.iter().any(|m| m.eq_ignore_ascii_case("all")) {
            return workers
                .iter()
                .filter(|w| {
                    w.name != post.author && !matches!(w.state, crate::SwarmWorkerState::Killed)
                })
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

    /// Wakes all `@mentioned` workers **concurrently** with a single cancellable wave handle.
    pub fn dispatch_board_mentions_controlled(
        post: TeamworkPost,
        workers: Vec<SwarmWorker>,
        repo_root: PathBuf,
        permission_mode: PermissionMode,
        use_live_cli: bool,
    ) -> SwarmRunHandle {
        let (tx, rx) = mpsc::unbounded_channel();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let targets: Vec<SwarmWorker> = Self::target_workers_for_post(&post, &workers)
            .into_iter()
            .cloned()
            .collect();

        tokio::spawn(async move {
            if *cancel_rx.borrow() || targets.is_empty() {
                return;
            }

            let mut child_cancels = Vec::with_capacity(targets.len());
            let mut join_handles = Vec::with_capacity(targets.len());

            for w in targets {
                let mut child = Self::spawn_swarm_worker_controlled(
                    SwarmWorker {
                        brief: format!(
                            "Respond to board post from @{}: \"{}\". Original brief: {}",
                            post.author, post.body, w.brief
                        ),
                        ..w
                    },
                    repo_root.clone(),
                    permission_mode,
                    use_live_cli,
                );
                child_cancels.push(child.cancel_tx.clone());
                let tx_clone = tx.clone();
                join_handles.push(tokio::spawn(async move {
                    while let Some(ev) = child.rx.recv().await {
                        if tx_clone.send(ev).is_err() {
                            break;
                        }
                    }
                }));
            }
            drop(tx);

            let cancel_watcher = tokio::spawn(async move {
                wait_cancelled(&mut cancel_rx).await;
                for c in &child_cancels {
                    let _ = c.send(true);
                }
            });

            for jh in join_handles {
                let _ = jh.await;
            }
            cancel_watcher.abort();
        });

        SwarmRunHandle { rx, cancel_tx }
    }

    /// Wakes each `@mentioned` worker concurrently to respond on the Teamwork Message Board.
    pub fn dispatch_board_mentions(
        post: TeamworkPost,
        workers: Vec<SwarmWorker>,
        repo_root: PathBuf,
        use_live_cli: bool,
    ) -> mpsc::UnboundedReceiver<SwarmExecEvent> {
        Self::dispatch_board_mentions_controlled(
            post,
            workers,
            repo_root,
            PermissionMode::FullAccess,
            use_live_cli,
        )
        .rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SwarmWorkerState;
    use chrono::Utc;
    use std::collections::HashSet;
    use std::time::Duration;

    fn make_worker(id: &str, name: &str, state: SwarmWorkerState) -> SwarmWorker {
        SwarmWorker {
            id: id.into(),
            name: name.into(),
            model: "Gemini 4 Neon".into(),
            workspace: SwarmWorkspaceMode::Inherit,
            state,
            brief: format!("Own {name} subsystem"),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn targets_mentioned_workers_and_ignores_author() {
        let workers = vec![
            make_worker("1", "glass-ui", SwarmWorkerState::Waiting),
            make_worker("2", "net-router", SwarmWorkerState::Killed),
        ];

        let post = TeamworkPost::new("seb", None, "@glass-ui @net-router check this");
        let targets = SwarmExecutionEngine::target_workers_for_post(&post, &workers);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "glass-ui");
    }

    #[tokio::test]
    async fn cancelling_running_subagent_terminates_promptly_with_cancelled_status() {
        let long_prompt = "verify ".repeat(80);
        let mut handle = SwarmExecutionEngine::spawn_subagent_controlled(
            "sub-cancel-1".into(),
            "Cancel Auditor".into(),
            long_prompt,
            "Claude Sonnet 4.5".into(),
            std::env::temp_dir(),
            PermissionMode::Auto,
            PermissionMode::FullAccess,
            false,
        );

        // Wait for the initial Running event, then cancel immediately.
        let first = tokio::time::timeout(Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for first event")
            .expect("expected initial progress event");
        match first {
            SwarmExecEvent::SubagentProgress { status, .. } => assert_eq!(status, "Running"),
            other => panic!("unexpected initial event: {other:?}"),
        }

        let cancel_started = std::time::Instant::now();
        handle.cancel();

        let mut saw_cancelled = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), handle.rx.recv()).await
        {
            if let SwarmExecEvent::SubagentProgress { status, .. } = ev
                && status == "Cancelled"
            {
                saw_cancelled = true;
            }
        }

        assert!(saw_cancelled, "expected Cancelled subagent progress event");
        assert!(
            cancel_started.elapsed() < Duration::from_secs(1),
            "cancellation should terminate stream promptly (elapsed: {:?})",
            cancel_started.elapsed()
        );
    }

    #[tokio::test]
    async fn subagent_clamps_full_access_to_supervised_ceiling() {
        let mut handle = SwarmExecutionEngine::spawn_subagent_controlled(
            "sub-clamp-1".into(),
            "Restricted Auditor".into(),
            "Check permission clamping".into(),
            "Claude Sonnet 4.5".into(),
            std::env::temp_dir(),
            PermissionMode::FullAccess,
            PermissionMode::Supervised,
            false,
        );

        let mut actions = Vec::new();
        let mut completed = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), handle.rx.recv()).await
        {
            if let SwarmExecEvent::SubagentProgress {
                status,
                last_action,
                ..
            } = ev
            {
                actions.push(last_action);
                if status == "Completed" {
                    completed = true;
                }
            }
        }

        assert!(completed, "clamped subagent should run to completion");
        assert!(
            actions
                .iter()
                .any(|a| a.contains("Permission mode: Supervised")),
            "expected Supervised permission mode applied after clamping, got: {actions:?}"
        );
        assert!(
            !actions.iter().any(|a| a.contains("Full access")),
            "Full access should never leak past Supervised ceiling: {actions:?}"
        );
    }

    #[tokio::test]
    async fn parallel_mention_dispatch_wakes_multiple_workers_concurrently() {
        let workers = vec![
            make_worker("w1", "alpha", SwarmWorkerState::Waiting),
            make_worker("w2", "beta", SwarmWorkerState::Waiting),
            make_worker("w3", "gamma", SwarmWorkerState::Waiting),
        ];
        let post = TeamworkPost::new(
            "coordinator",
            Some("wave-1".into()),
            "@alpha @beta @gamma Run parallel verification wave across all crates now",
        );

        let mut rx = SwarmExecutionEngine::dispatch_board_mentions(
            post,
            workers,
            std::env::temp_dir(),
            false,
        );

        let mut working_before_first_completion = HashSet::new();
        let mut first_completion_seen = false;
        let mut board_authors = HashSet::new();
        let mut waiting_workers = HashSet::new();

        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                SwarmExecEvent::WorkerState {
                    worker_name,
                    state,
                    ..
                } => {
                    if state == "working" && !first_completion_seen {
                        working_before_first_completion.insert(worker_name);
                    } else if state == "waiting" {
                        first_completion_seen = true;
                        waiting_workers.insert(worker_name);
                    }
                }
                SwarmExecEvent::BoardMessage(msg) => {
                    first_completion_seen = true;
                    board_authors.insert(msg.author);
                }
                _ => {}
            }
        }

        assert_eq!(
            working_before_first_completion.len(),
            3,
            "all 3 mentioned workers should enter working state concurrently before first completion; saw {working_before_first_completion:?}"
        );
        assert_eq!(board_authors.len(), 3, "all 3 workers should post reports");
        assert_eq!(waiting_workers.len(), 3, "all 3 workers should return to waiting");
    }

    #[tokio::test]
    async fn controlled_mention_wave_can_be_cancelled_cleanly() {
        let workers = vec![
            make_worker("w1", "alpha", SwarmWorkerState::Waiting),
            make_worker("w2", "beta", SwarmWorkerState::Waiting),
        ];
        let post = TeamworkPost::new(
            "coordinator",
            None,
            format!("@alpha @beta {}", "analyze ".repeat(60)),
        );

        let mut handle = SwarmExecutionEngine::dispatch_board_mentions_controlled(
            post,
            workers,
            std::env::temp_dir(),
            PermissionMode::Supervised,
            false,
        );

        // Wait until at least one worker enters working state, then cancel the wave.
        let _ = tokio::time::timeout(Duration::from_secs(2), handle.rx.recv())
            .await
            .expect("timed out waiting for worker event");
        handle.cancel();

        let mut stopped = HashSet::new();
        let mut board_posts = 0usize;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), handle.rx.recv()).await
        {
            match ev {
                SwarmExecEvent::WorkerState {
                    worker_name,
                    state,
                    ..
                } if state == "stopped" => {
                    stopped.insert(worker_name);
                }
                SwarmExecEvent::BoardMessage(_) => board_posts += 1,
                _ => {}
            }
        }

        assert_eq!(stopped.len(), 2, "both workers should stop on wave cancel");
        assert_eq!(board_posts, 0, "cancelled wave should not emit completion board posts");
    }

    #[test]
    fn subagent_turn_extras_mark_delegated_child_and_forward_bearer_token() {
        let model = SwarmExecutionEngine::resolve_model_by_name("Claude Sonnet 4.5");
        let extras = SwarmExecutionEngine::build_subagent_turn_extras(
            &model,
            PermissionMode::AutoAcceptEdits,
            Some("http://127.0.0.1:4190/mcp"),
            Some("tok-secret".into()),
            Some("athena/subagent-test".into()),
        );
        assert!(extras.is_delegated_child);
        assert_eq!(extras.mcp_bearer_token.as_deref(), Some("tok-secret"));
        let ctx = extras
            .instruction_context
            .as_ref()
            .expect("expected instruction context");
        assert!(ctx.is_delegated_child);
        assert!(ctx.has_athena_mcp);
        assert_eq!(ctx.worktree_branch.as_deref(), Some("athena/subagent-test"));
        assert!(!extras.instruction_sections.is_empty());
        let sys = extras
            .system_instructions
            .as_deref()
            .expect("expected system instructions");
        assert!(sys.contains("delegated subagent"));
        assert!(sys.contains("do not spawn further subagents"));
    }

    #[tokio::test]
    async fn spawn_subagent_with_options_creates_isolated_worktree_and_emits_output() {
        let repo = std::env::temp_dir().join(format!(
            "athena-swarm-wt-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&repo).unwrap();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "test@athena.local"]);
        run_git(&["config", "user.name", "Athena Test"]);
        std::fs::write(repo.join("README.md"), "# Swarm test\n").unwrap();
        run_git(&["add", "README.md"]);
        run_git(&["commit", "-m", "init"]);

        let mut handle = SwarmExecutionEngine::spawn_subagent_with_options(SubagentLaunchOptions {
            subagent_id: "sub-iso-1".into(),
            role: "Isolated Auditor".into(),
            prompt: "Verify isolated worktree execution".into(),
            model_name: "Claude Sonnet 4.5".into(),
            cwd: repo.clone(),
            permission_mode: PermissionMode::FullAccess,
            max_permission_ceiling: PermissionMode::Auto,
            use_live_cli: false,
            mcp_server_url: Some("http://127.0.0.1:4190/mcp".into()),
            mcp_bearer_token: Some("bearer-123".into()),
            isolation_worktree: true,
            repo_root: Some(repo.clone()),
        });

        let mut worktree_path: Option<String> = None;
        let mut full_output: Option<String> = None;
        let mut completed = false;

        while let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_secs(5), handle.rx.recv()).await
        {
            match ev {
                SwarmExecEvent::SubagentWorktree {
                    worktree_path: wt, ..
                } => {
                    worktree_path = Some(wt);
                }
                SwarmExecEvent::SubagentOutput { full_text, .. } => {
                    full_output = Some(full_text);
                }
                SwarmExecEvent::SubagentProgress { status, .. } if status == "Completed" => {
                    completed = true;
                }
                _ => {}
            }
        }

        assert!(completed, "isolated subagent should complete");
        let wt = worktree_path.expect("expected isolated worktree to be created");
        assert!(
            wt.contains(".athena-worktrees"),
            "expected worktree under .athena-worktrees, got {wt}"
        );
        assert!(std::path::Path::new(&wt).exists());
        let output = full_output.expect("expected full output event");
        assert!(
            output.contains(&wt),
            "fallback output should reflect isolated worktree cwd ({wt}), got: {output}"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
