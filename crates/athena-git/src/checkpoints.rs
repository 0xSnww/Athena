use crate::{DiffLine, GitWorktreeManager, parse_unified_diff};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CHECKPOINT_REF_PREFIX: &str = "refs/athena/checkpoints/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointSnapshot {
    pub git_ref: String,
    pub commit_sha: String,
    pub head_sha: String,
    pub files_changed: Vec<String>,
}

/// Manages hidden Git ref checkpoints under `refs/athena/checkpoints/...`.
///
/// Captures working-tree snapshots via an isolated temporary `GIT_INDEX_FILE`
/// so the user's real `.git/index`, staged changes, branch refs, and `git status`
/// are never modified.
pub struct CheckpointManager;

struct TempIndexGuard {
    path: PathBuf,
}

impl TempIndexGuard {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("athena-git-index-{pid}-{seq}-{nanos}.idx"));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }
}

impl Drop for TempIndexGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut lock = self.path.as_os_str().to_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

impl CheckpointManager {
    /// Returns `Some(head_sha)` if `git status --porcelain` is empty and `HEAD` resolves,
    /// providing a fast path without touching any index file. Returns `None` if there are
    /// uncommitted/untracked changes or `HEAD` is unborn.
    pub fn resolve_clean_head(cwd: impl AsRef<Path>) -> Result<Option<String>> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        let status = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output()
            .context("running git status --porcelain")?;
        if !status.status.success() {
            bail!(
                "git status --porcelain failed: {}",
                String::from_utf8_lossy(&status.stderr)
            );
        }
        if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
            return Ok(None);
        }

        Ok(resolve_rev(&root, "HEAD"))
    }

    /// Captures the entire working tree (tracked + untracked, respecting `.gitignore`) into
    /// a hidden Git ref under `refs/athena/checkpoints/...` without modifying `.git/index`,
    /// `HEAD`, or `git status`.
    pub fn capture_checkpoint(
        cwd: impl AsRef<Path>,
        ref_name: &str,
        previous_ref: Option<&str>,
    ) -> Result<CheckpointSnapshot> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        let full_ref = normalize_checkpoint_ref(ref_name)?;
        let temp_index = TempIndexGuard::new();

        let head_sha = resolve_rev(&root, "HEAD");

        // Seed temporary index from HEAD if HEAD exists.
        if head_sha.is_some() {
            let out = Command::new("git")
                .args(["read-tree", "HEAD"])
                .env("GIT_INDEX_FILE", &temp_index.path)
                .current_dir(&root)
                .output()
                .context("seeding temp index from HEAD")?;
            if !out.status.success() {
                bail!(
                    "git read-tree HEAD failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }

        // Stage all working tree changes (modifications, additions, deletions) into temp index only.
        let add_out = Command::new("git")
            .args(["add", "-A"])
            .env("GIT_INDEX_FILE", &temp_index.path)
            .current_dir(&root)
            .output()
            .context("staging working tree into temp index")?;
        if !add_out.status.success() {
            bail!(
                "git add -A (temp index) failed: {}",
                String::from_utf8_lossy(&add_out.stderr)
            );
        }

        // Write tree object from temporary index.
        let tree_out = Command::new("git")
            .args(["write-tree"])
            .env("GIT_INDEX_FILE", &temp_index.path)
            .current_dir(&root)
            .output()
            .context("writing tree from temp index")?;
        if !tree_out.status.success() {
            bail!(
                "git write-tree failed: {}",
                String::from_utf8_lossy(&tree_out.stderr)
            );
        }
        let tree_sha = String::from_utf8_lossy(&tree_out.stdout).trim().to_string();

        // Determine parent commit (prefer previous checkpoint ref, else HEAD).
        let prev_resolved = previous_ref
            .map(|r| resolve_ref_arg(&root, r))
            .and_then(|r| resolve_rev(&root, &r));
        let parent_sha = prev_resolved.clone().or_else(|| head_sha.clone());

        let mut commit_cmd = Command::new("git");
        commit_cmd
            .arg("commit-tree")
            .arg(&tree_sha)
            .current_dir(&root);
        if let Some(ref parent) = parent_sha {
            commit_cmd.args(["-p", parent]);
        }
        commit_cmd.args(["-m", &format!("athena checkpoint: {full_ref}")]);

        if !has_git_config(&root, "user.name") {
            commit_cmd
                .env("GIT_AUTHOR_NAME", "Athena")
                .env("GIT_COMMITTER_NAME", "Athena");
        }
        if !has_git_config(&root, "user.email") {
            commit_cmd
                .env("GIT_AUTHOR_EMAIL", "athena@local")
                .env("GIT_COMMITTER_EMAIL", "athena@local");
        }

        let commit_out = commit_cmd.output().context("creating checkpoint commit")?;
        if !commit_out.status.success() {
            bail!(
                "git commit-tree failed: {}",
                String::from_utf8_lossy(&commit_out.stderr)
            );
        }
        let commit_sha = String::from_utf8_lossy(&commit_out.stdout)
            .trim()
            .to_string();

        // Point hidden ref at the new commit without touching branches or HEAD.
        let update_out = Command::new("git")
            .args(["update-ref", &full_ref, &commit_sha])
            .current_dir(&root)
            .output()
            .context("updating checkpoint ref")?;
        if !update_out.status.success() {
            bail!(
                "git update-ref failed: {}",
                String::from_utf8_lossy(&update_out.stderr)
            );
        }

        let files_changed = if let Some(ref base) = parent_sha {
            list_changed_files_raw(&root, base, &commit_sha)?
        } else {
            let out = Command::new("git")
                .args([
                    "diff-tree",
                    "--no-commit-id",
                    "--name-only",
                    "-r",
                    "--root",
                    &commit_sha,
                ])
                .current_dir(&root)
                .output()
                .context("listing files in root checkpoint commit")?;
            if !out.status.success() {
                bail!(
                    "git diff-tree failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            parse_name_lines(&String::from_utf8_lossy(&out.stdout))
        };

        Ok(CheckpointSnapshot {
            git_ref: full_ref,
            commit_sha,
            head_sha: head_sha.unwrap_or_default(),
            files_changed,
        })
    }

    /// Computes a parsed unified diff between two hidden checkpoint refs (or any Git revs).
    pub fn diff_checkpoints(
        cwd: impl AsRef<Path>,
        from_ref: &str,
        to_ref: &str,
        ignore_whitespace: bool,
    ) -> Result<Vec<DiffLine>> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        let from = resolve_ref_arg(&root, from_ref);
        let to = resolve_ref_arg(&root, to_ref);

        let mut args = vec!["diff", "--no-color"];
        if ignore_whitespace {
            args.push("-w");
        }
        args.push(&from);
        args.push(&to);

        let out = Command::new("git")
            .args(&args)
            .current_dir(&root)
            .output()
            .context("diffing checkpoints")?;
        if !out.status.success() {
            bail!(
                "git diff checkpoints failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(parse_unified_diff(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Lists file paths changed between two hidden checkpoint refs (or any Git revs).
    pub fn list_changed_files_between(
        cwd: impl AsRef<Path>,
        from_ref: &str,
        to_ref: &str,
    ) -> Result<Vec<String>> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        let from = resolve_ref_arg(&root, from_ref);
        let to = resolve_ref_arg(&root, to_ref);
        list_changed_files_raw(&root, &from, &to)
    }

    /// Restores the working tree to the exact file state recorded in `ref_name`,
    /// removing any untracked files/directories that did not exist in the snapshot
    /// while preserving `.gitignore`d artifacts and `.athena-worktrees`.
    pub fn restore_checkpoint(cwd: impl AsRef<Path>, ref_name: &str) -> Result<()> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        let resolved = resolve_ref_arg(&root, ref_name);
        if resolve_rev(&root, &resolved).is_none() {
            bail!("checkpoint ref '{ref_name}' does not exist");
        }

        // Load checkpoint tree into index without failing on untracked working-tree collisions.
        let read_out = Command::new("git")
            .args(["read-tree", "--reset", &resolved])
            .current_dir(&root)
            .output()
            .context("reading checkpoint tree into index")?;
        if !read_out.status.success() {
            bail!(
                "git read-tree --reset failed: {}",
                String::from_utf8_lossy(&read_out.stderr)
            );
        }

        // Remove all non-ignored files/dirs not present in the checkpoint tree.
        let clean_out = Command::new("git")
            .args(["clean", "-fd", "-e", ".athena-worktrees"])
            .current_dir(&root)
            .output()
            .context("cleaning untracked files outside checkpoint")?;
        if !clean_out.status.success() {
            bail!(
                "git clean failed: {}",
                String::from_utf8_lossy(&clean_out.stderr)
            );
        }

        // Force-materialize every file from the checkpoint tree into the working directory.
        let checkout_out = Command::new("git")
            .args(["checkout-index", "-a", "-f"])
            .current_dir(&root)
            .output()
            .context("checking out checkpoint tree")?;
        if !checkout_out.status.success() {
            bail!(
                "git checkout-index failed: {}",
                String::from_utf8_lossy(&checkout_out.stderr)
            );
        }

        // Reset index back to HEAD (leaving working tree at the restored checkpoint state)
        // so restored uncommitted files do not appear unexpectedly staged.
        if resolve_rev(&root, "HEAD").is_some() {
            let reset_out = Command::new("git")
                .args(["reset", "--mixed", "--quiet", "HEAD"])
                .current_dir(&root)
                .output()
                .context("resetting index to HEAD after checkpoint restore")?;
            if !reset_out.status.success() {
                bail!(
                    "git reset --mixed HEAD failed: {}",
                    String::from_utf8_lossy(&reset_out.stderr)
                );
            }
        }

        Ok(())
    }

    /// Deletes the given hidden checkpoint refs from the repository.
    /// Missing refs are ignored so repeated cleanup is idempotent.
    pub fn delete_checkpoint_refs(cwd: impl AsRef<Path>, refs: &[String]) -> Result<()> {
        let root = GitWorktreeManager::repo_top_level(cwd.as_ref())?;
        for raw_ref in refs {
            let full_ref = normalize_checkpoint_ref(raw_ref)?;
            let exists = Command::new("git")
                .args(["show-ref", "--verify", "--quiet", &full_ref])
                .current_dir(&root)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !exists {
                continue;
            }
            let out = Command::new("git")
                .args(["update-ref", "-d", &full_ref])
                .current_dir(&root)
                .output()
                .with_context(|| format!("deleting checkpoint ref '{full_ref}'"))?;
            if !out.status.success() {
                bail!(
                    "git update-ref -d '{full_ref}' failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
        Ok(())
    }
}

pub(crate) fn normalize_checkpoint_ref(ref_name: &str) -> Result<String> {
    let trimmed = ref_name.trim();
    if trimmed.is_empty() {
        bail!("checkpoint ref name cannot be empty");
    }
    if trimmed.starts_with("refs/") {
        Ok(trimmed.to_string())
    } else {
        let stripped = trimmed.trim_start_matches('/');
        if stripped.is_empty() {
            bail!("checkpoint ref name cannot be empty");
        }
        Ok(format!("{CHECKPOINT_REF_PREFIX}{stripped}"))
    }
}

pub(crate) fn resolve_ref_arg(repo_root: &Path, ref_name: &str) -> String {
    let trimmed = ref_name.trim();
    if resolve_rev(repo_root, trimmed).is_some() {
        return trimmed.to_string();
    }
    if !trimmed.starts_with("refs/") {
        let prefixed = format!("{CHECKPOINT_REF_PREFIX}{}", trimmed.trim_start_matches('/'));
        if resolve_rev(repo_root, &prefixed).is_some() {
            return prefixed;
        }
    }
    trimmed.to_string()
}

fn resolve_rev(repo_root: &Path, rev: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", rev])
        .current_dir(repo_root)
        .output()
        .ok()?;
    if out.status.success() {
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !sha.is_empty() {
            return Some(sha);
        }
    }
    None
}

fn has_git_config(repo_root: &Path, key: &str) -> bool {
    Command::new("git")
        .args(["config", "--get", key])
        .current_dir(repo_root)
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

fn list_changed_files_raw(repo_root: &Path, from_ref: &str, to_ref: &str) -> Result<Vec<String>> {
    let out = Command::new("git")
        .args(["diff", "--name-only", from_ref, to_ref])
        .current_dir(repo_root)
        .output()
        .context("running git diff --name-only")?;
    if !out.status.success() {
        bail!(
            "git diff --name-only failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(parse_name_lines(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_name_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect()
}
