use crate::GitWorktreeManager;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCheckoutThread {
    pub thread_id: String,
    pub title: String,
    pub checkout_path: PathBuf,
    pub is_active_run: bool,
}

/// Prevents concurrent mutating operations from colliding on the same Git checkout
/// while allowing independent threads to operate concurrently in separate worktrees.
pub struct SharedCheckoutGuard;

impl SharedCheckoutGuard {
    /// Returns all actively running threads operating inside the same canonical checkout
    /// root as `target_cwd`. Subdirectories of the same checkout match, while separate
    /// Git worktrees resolve to distinct top-level roots and do not collide.
    pub fn busy_threads_in_checkout(
        target_cwd: &Path,
        threads: &[ActiveCheckoutThread],
    ) -> Vec<ActiveCheckoutThread> {
        let target_root = resolve_checkout_root(target_cwd);
        threads
            .iter()
            .filter(|thread| {
                thread.is_active_run && resolve_checkout_root(&thread.checkout_path) == target_root
            })
            .cloned()
            .collect()
    }

    /// Verifies that no active thread is currently running in the same checkout as `target_cwd`.
    /// Returns a descriptive error naming the busy thread(s) and recommending waiting or
    /// switching to an isolated worktree.
    pub fn assert_checkout_idle(
        operation: &str,
        target_cwd: &Path,
        threads: &[ActiveCheckoutThread],
    ) -> Result<()> {
        let busy = Self::busy_threads_in_checkout(target_cwd, threads);
        if busy.is_empty() {
            return Ok(());
        }

        let names: Vec<String> = busy
            .iter()
            .map(|t| {
                let title = t.title.trim();
                if title.is_empty() {
                    t.thread_id.clone()
                } else {
                    format!("\"{title}\" ({})", t.thread_id)
                }
            })
            .collect();

        bail!(
            "Cannot {operation}: checkout is busy with active thread(s): {}. Wait for the active run to finish or use a separate git worktree.",
            names.join(", ")
        );
    }
}

fn resolve_checkout_root(path: &Path) -> PathBuf {
    if let Ok(top) = GitWorktreeManager::repo_top_level(path) {
        return top;
    }
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}
