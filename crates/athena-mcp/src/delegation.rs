use anyhow::Result;
use athena_core::PermissionMode;
use athena_git::GitWorktreeManager;
use athena_store::{AthenaStore, StoredSubagent};
use athena_swarm::{
    SubagentLaunchOptions, SwarmCancelToken, SwarmExecEvent, SwarmExecutionEngine,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// Request payload dispatched to a [`DelegationBackend`] when executing `athena_delegate_task`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedTaskRequest {
    pub task_id: String,
    pub thread_id: String,
    pub role: String,
    pub prompt: String,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub isolation_worktree: bool,
    pub wait_for_completion: bool,
}

/// Live or final execution status for a delegated subagent task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedTaskStatus {
    pub task_id: String,
    pub role: String,
    pub status: String,
    pub progress_pct: u8,
    pub last_action: String,
    pub output: Option<String>,
    pub worktree_path: Option<String>,
}

/// Asynchronous execution backend powering `athena_delegate_task`, `athena_task_status`, and
/// `athena_task_cancel` without requiring the `async-trait` proc-macro dependency.
pub trait DelegationBackend: Send + Sync {
    fn spawn_task(
        &self,
        req: DelegatedTaskRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DelegatedTaskStatus>> + Send>>;

    fn task_status(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Option<DelegatedTaskStatus>> + Send>>;

    fn cancel_task(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + Send>>;
}

struct LiveDelegatedTask {
    status: DelegatedTaskStatus,
    thread_id: String,
    model_name: String,
    env_id: String,
    cancel_token: SwarmCancelToken,
    done_rx: watch::Receiver<bool>,
    terminal: bool,
}

/// Built-in local [`DelegationBackend`] backed by [`SwarmExecutionEngine::spawn_subagent_with_options`]
/// and synchronized with [`AthenaStore`].
#[derive(Clone)]
pub struct LocalDelegationRuntime {
    store: AthenaStore,
    repo_root: PathBuf,
    mcp_url: Option<String>,
    mcp_token: Option<String>,
    use_live_cli: bool,
    max_permission_ceiling: PermissionMode,
    tasks: Arc<Mutex<HashMap<String, LiveDelegatedTask>>>,
}

impl LocalDelegationRuntime {
    pub fn new(
        store: AthenaStore,
        repo_root: PathBuf,
        mcp_url: Option<String>,
        mcp_token: Option<String>,
        use_live_cli: bool,
    ) -> Self {
        Self {
            store,
            repo_root,
            mcp_url,
            mcp_token,
            use_live_cli,
            max_permission_ceiling: PermissionMode::FullAccess,
            tasks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_max_permission_ceiling(mut self, ceiling: PermissionMode) -> Self {
        self.max_permission_ceiling = ceiling;
        self
    }

    fn resolve_execution_context(&self, req: &DelegatedTaskRequest) -> (PathBuf, Option<PathBuf>, String, String) {
        let thread = self.store.get_thread(&req.thread_id).ok().flatten();
        let env_id = thread
            .as_ref()
            .map(|t| t.env_id.clone())
            .unwrap_or_else(|| "env-local".into());
        let model_name = req
            .model
            .clone()
            .or_else(|| thread.as_ref().map(|t| t.active_model.display_name.clone()))
            .unwrap_or_else(|| "Claude Sonnet 4.5".into());
        let resolved_model = SwarmExecutionEngine::resolve_model_by_name(&model_name);

        let thread_cwd = thread
            .as_ref()
            .and_then(|t| t.worktree_path.as_ref())
            .map(PathBuf::from)
            .filter(|p| p.exists());

        let project_cwd = thread.as_ref().and_then(|t| {
            self.store
                .list_projects()
                .ok()
                .and_then(|projects| {
                    projects
                        .into_iter()
                        .find(|p| p.id == t.project_id)
                        .map(|p| PathBuf::from(p.root_path))
                })
                .filter(|p| p.exists())
        });

        let cwd = thread_cwd
            .or_else(|| project_cwd.clone())
            .unwrap_or_else(|| self.repo_root.clone());

        let repo_root = if GitWorktreeManager::is_git_repo(&self.repo_root) {
            Some(self.repo_root.clone())
        } else if let Some(ref pcwd) = project_cwd
            && GitWorktreeManager::is_git_repo(pcwd)
        {
            Some(pcwd.clone())
        } else if GitWorktreeManager::is_git_repo(&cwd) {
            Some(cwd.clone())
        } else {
            None
        };

        (cwd, repo_root, resolved_model.display_name, env_id)
    }
}

fn is_terminal_status(status: &str) -> bool {
    matches!(status, "Completed" | "Failed" | "Cancelled")
}

impl DelegationBackend for LocalDelegationRuntime {
    fn spawn_task(
        &self,
        req: DelegatedTaskRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DelegatedTaskStatus>> + Send>> {
        let runtime = self.clone();
        Box::pin(async move {
            let (cwd, repo_root, model_name, env_id) = runtime.resolve_execution_context(&req);

            let effective_permission = req
                .permission_mode
                .clamp_to_ceiling(runtime.max_permission_ceiling);

            let opts = SubagentLaunchOptions {
                subagent_id: req.task_id.clone(),
                role: req.role.clone(),
                prompt: req.prompt.clone(),
                model_name: model_name.clone(),
                cwd,
                permission_mode: effective_permission,
                max_permission_ceiling: runtime.max_permission_ceiling,
                use_live_cli: runtime.use_live_cli,
                mcp_server_url: runtime.mcp_url.clone(),
                mcp_bearer_token: runtime.mcp_token.clone(),
                isolation_worktree: req.isolation_worktree,
                repo_root,
            };

            let mut handle = SwarmExecutionEngine::spawn_subagent_with_options(opts);
            let cancel_token = handle.cancel_token();
            let (done_tx, mut done_rx) = watch::channel(false);

            let initial_status = DelegatedTaskStatus {
                task_id: req.task_id.clone(),
                role: req.role.clone(),
                status: "Running".into(),
                progress_pct: 10,
                last_action: format!(
                    "[{}] Starting on {} ({})",
                    req.role,
                    model_name,
                    effective_permission.short_label()
                ),
                output: None,
                worktree_path: None,
            };

            let _ = runtime.store.upsert_subagent(&StoredSubagent {
                id: req.task_id.clone(),
                thread_id: req.thread_id.clone(),
                role: req.role.clone(),
                model: model_name.clone(),
                env_id: env_id.clone(),
                status: initial_status.status.clone(),
                progress_pct: initial_status.progress_pct,
                last_action: initial_status.last_action.clone(),
                elapsed_secs: 0,
            });

            {
                let mut map = runtime.tasks.lock().expect("delegation tasks mutex poisoned");
                map.insert(
                    req.task_id.clone(),
                    LiveDelegatedTask {
                        status: initial_status.clone(),
                        thread_id: req.thread_id.clone(),
                        model_name: model_name.clone(),
                        env_id: env_id.clone(),
                        cancel_token,
                        done_rx: done_rx.clone(),
                        terminal: false,
                    },
                );
            }

            let tasks_map = runtime.tasks.clone();
            let store = runtime.store.clone();
            let task_id = req.task_id.clone();
            let thread_id = req.thread_id.clone();
            let role = req.role.clone();
            let wait_for_completion = req.wait_for_completion;

            tokio::spawn(async move {
                let mut last_elapsed = 0u64;
                while let Some(ev) = handle.rx.recv().await {
                    match ev {
                        SwarmExecEvent::SubagentWorktree { worktree_path, .. } => {
                            let mut map = tasks_map.lock().expect("delegation tasks mutex poisoned");
                            if let Some(entry) = map.get_mut(&task_id) {
                                entry.status.worktree_path = Some(worktree_path);
                            }
                        }
                        SwarmExecEvent::SubagentOutput { full_text, .. } => {
                            let mut map = tasks_map.lock().expect("delegation tasks mutex poisoned");
                            if let Some(entry) = map.get_mut(&task_id) {
                                entry.status.output = Some(full_text);
                            }
                        }
                        SwarmExecEvent::SubagentProgress {
                            status,
                            progress_pct,
                            last_action,
                            elapsed_secs,
                            ..
                        } => {
                            last_elapsed = elapsed_secs;
                            {
                                let mut map =
                                    tasks_map.lock().expect("delegation tasks mutex poisoned");
                                if let Some(entry) = map.get_mut(&task_id) {
                                    entry.status.status = status.clone();
                                    entry.status.progress_pct = progress_pct;
                                    entry.status.last_action = last_action.clone();
                                    if is_terminal_status(&status) {
                                        entry.terminal = true;
                                    }
                                }
                            }
                            let _ = store.upsert_subagent(&StoredSubagent {
                                id: task_id.clone(),
                                thread_id: thread_id.clone(),
                                role: role.clone(),
                                model: model_name.clone(),
                                env_id: env_id.clone(),
                                status,
                                progress_pct,
                                last_action,
                                elapsed_secs,
                            });
                        }
                        _ => {}
                    }
                }

                // Ensure terminal state is recorded even if stream closed without an explicit
                // terminal progress event.
                let fallback_store_row = {
                    let mut map = tasks_map.lock().expect("delegation tasks mutex poisoned");
                    if let Some(entry) = map.get_mut(&task_id) {
                        if !entry.terminal {
                            entry.terminal = true;
                            if !is_terminal_status(&entry.status.status) {
                                entry.status.status = if entry.cancel_token.is_cancelled() {
                                    "Cancelled".into()
                                } else {
                                    "Failed".into()
                                };
                                entry.status.last_action =
                                    "Subagent stream terminated unexpectedly".into();
                            }
                            Some(StoredSubagent {
                                id: task_id.clone(),
                                thread_id: entry.thread_id.clone(),
                                role: entry.status.role.clone(),
                                model: entry.model_name.clone(),
                                env_id: entry.env_id.clone(),
                                status: entry.status.status.clone(),
                                progress_pct: entry.status.progress_pct,
                                last_action: entry.status.last_action.clone(),
                                elapsed_secs: last_elapsed,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(row) = fallback_store_row {
                    let _ = store.upsert_subagent(&row);
                }

                let _ = done_tx.send(true);
            });

            if wait_for_completion {
                while !*done_rx.borrow() {
                    if done_rx.changed().await.is_err() {
                        break;
                    }
                }
                let final_status = runtime
                    .tasks
                    .lock()
                    .expect("delegation tasks mutex poisoned")
                    .get(&req.task_id)
                    .map(|e| e.status.clone())
                    .unwrap_or(initial_status);
                Ok(final_status)
            } else {
                Ok(initial_status)
            }
        })
    }

    fn task_status(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Option<DelegatedTaskStatus>> + Send>> {
        let tasks = self.tasks.clone();
        let store = self.store.clone();
        Box::pin(async move {
            if let Some(live) = tasks
                .lock()
                .expect("delegation tasks mutex poisoned")
                .get(&task_id)
                .map(|entry| entry.status.clone())
            {
                return Some(live);
            }
            store
                .list_subagents()
                .ok()?
                .into_iter()
                .find(|s| s.id == task_id)
                .map(|s| DelegatedTaskStatus {
                    task_id: s.id,
                    role: s.role,
                    status: s.status,
                    progress_pct: s.progress_pct,
                    last_action: s.last_action,
                    output: None,
                    worktree_path: None,
                })
        })
    }

    fn cancel_task(
        &self,
        task_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + Send>> {
        let tasks = self.tasks.clone();
        let store = self.store.clone();
        Box::pin(async move {
            let live_cancel = {
                let map = tasks.lock().expect("delegation tasks mutex poisoned");
                map.get(&task_id).map(|entry| {
                    (
                        entry.terminal,
                        entry.cancel_token.clone(),
                        entry.done_rx.clone(),
                    )
                })
            };

            if let Some((already_terminal, cancel_token, mut done_rx)) = live_cancel {
                if already_terminal {
                    return Ok(false);
                }
                cancel_token.cancel();

                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    while !*done_rx.borrow() {
                        if done_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await;

                let store_row = {
                    let mut map = tasks.lock().expect("delegation tasks mutex poisoned");
                    if let Some(entry) = map.get_mut(&task_id) {
                        if entry.status.status != "Completed" {
                            entry.status.status = "Cancelled".into();
                            entry.status.last_action = "Cancelled by coordinator".into();
                        }
                        entry.terminal = true;
                        Some(StoredSubagent {
                            id: task_id.clone(),
                            thread_id: entry.thread_id.clone(),
                            role: entry.status.role.clone(),
                            model: entry.model_name.clone(),
                            env_id: entry.env_id.clone(),
                            status: entry.status.status.clone(),
                            progress_pct: entry.status.progress_pct,
                            last_action: entry.status.last_action.clone(),
                            elapsed_secs: 0,
                        })
                    } else {
                        None
                    }
                };
                if let Some(row) = store_row {
                    let _ = store.upsert_subagent(&row);
                }
                return Ok(true);
            }

            if let Some(mut stored) = store
                .list_subagents()?
                .into_iter()
                .find(|s| s.id == task_id)
                && !is_terminal_status(&stored.status)
            {
                stored.status = "Cancelled".into();
                stored.last_action = "Cancelled by coordinator".into();
                store.upsert_subagent(&stored)?;
                return Ok(true);
            }

            Ok(false)
        })
    }
}
