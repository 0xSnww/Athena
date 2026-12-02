pub mod checkpoints;
pub mod config;
pub mod forge;
pub mod guard;

pub use checkpoints::{CHECKPOINT_REF_PREFIX, CheckpointManager, CheckpointSnapshot};
pub use config::{AthenaProjectConfig, ProjectScript};
pub use forge::*;
pub use guard::{ActiveCheckoutThread, SharedCheckoutGuard};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: String,
    pub head: String,
    pub branch: Option<String>,
    pub is_bare: bool,
    pub is_detached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatusSummary {
    pub branch: String,
    pub modified_files: usize,
    pub untracked_files: usize,
    pub diff_stat: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub index_status: String,
    pub worktree_status: String,
    pub staged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    Header,
    Context,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitDiffRow {
    pub left: Option<DiffLine>,
    pub right: Option<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffSource {
    Uncommitted,
    TurnCheckpoint { from_ref: String, to_ref: String },
    BranchVsBase { base_branch: String },
    Commit { sha: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitSummary {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    pub date: String,
}

/// Manages per-chat Git worktrees (`New Worktree` on chat creation) and repository status.
pub struct GitWorktreeManager;

impl GitWorktreeManager {
    pub fn is_git_repo(path: impl AsRef<Path>) -> bool {
        Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(path.as_ref())
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn current_branch(repo_root: impl AsRef<Path>) -> Result<String> {
        let out = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(repo_root.as_ref())
            .output()
            .context("running git rev-parse")?;
        if !out.status.success() {
            bail!(
                "git rev-parse failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn list_worktrees(repo_root: impl AsRef<Path>) -> Result<Vec<WorktreeInfo>> {
        let out = Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(repo_root.as_ref())
            .output()
            .context("running git worktree list")?;
        if !out.status.success() {
            bail!(
                "git worktree list failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(parse_porcelain_worktrees(&String::from_utf8_lossy(
            &out.stdout,
        )))
    }

    /// Resolves the canonical repository/worktree top-level directory via `git rev-parse --show-toplevel`.
    pub fn repo_top_level(path: impl AsRef<Path>) -> Result<PathBuf> {
        let out = Command::new("git")
            .args(["rev-parse", "--show-toplevel"])
            .current_dir(path.as_ref())
            .output()
            .context("running git rev-parse --show-toplevel")?;
        if !out.status.success() {
            bail!(
                "git rev-parse --show-toplevel failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let top = PathBuf::from(&raw);
        Ok(top.canonicalize().unwrap_or(top))
    }

    /// Creates an isolated `.athena-worktrees/<slug>` worktree on branch `athena/<slug>`.
    /// If the target worktree directory or branch already exists, appends a numeric suffix (`-2`, `-3`, ...).
    pub fn create_chat_worktree(
        repo_root: impl AsRef<Path>,
        chat_slug: &str,
        base_branch: Option<&str>,
    ) -> Result<WorktreeInfo> {
        let root = repo_root.as_ref();
        let base_slug = sanitize_slug(chat_slug);
        let worktrees_parent = root.join(".athena-worktrees");
        std::fs::create_dir_all(&worktrees_parent)?;

        let mut suffix: usize = 1;
        let (worktree_dir, branch_name) = loop {
            let candidate_slug = if suffix == 1 {
                base_slug.clone()
            } else {
                format!("{base_slug}-{suffix}")
            };
            let candidate_dir = worktrees_parent.join(&candidate_slug);
            let candidate_branch = format!("athena/{candidate_slug}");
            if !candidate_dir.exists() && !branch_exists(root, &candidate_branch) {
                break (candidate_dir, candidate_branch);
            }
            suffix += 1;
            if suffix > 10_000 {
                bail!("could not allocate unique worktree slug for '{base_slug}'");
            }
        };

        let mut args = vec![
            "worktree".to_string(),
            "add".to_string(),
            "-b".to_string(),
            branch_name.clone(),
            worktree_dir.to_string_lossy().to_string(),
        ];
        if let Some(base) = base_branch
            && !base.trim().is_empty()
        {
            args.push(base.trim().to_string());
        }

        let out = Command::new("git")
            .args(&args)
            .current_dir(root)
            .output()
            .context("creating git chat worktree")?;

        if !out.status.success() {
            bail!(
                "git worktree add failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let canonical = worktree_dir
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&worktree_dir));
        let head = Self::current_head(&canonical).unwrap_or_default();

        Ok(WorktreeInfo {
            path: canonical.to_string_lossy().to_string(),
            head,
            branch: Some(branch_name),
            is_bare: false,
            is_detached: false,
        })
    }

    pub fn remove_worktree(repo_root: impl AsRef<Path>, worktree_path: impl AsRef<Path>) -> Result<()> {
        let out = Command::new("git")
            .args([
                "worktree",
                "remove",
                "--force",
                &worktree_path.as_ref().to_string_lossy(),
            ])
            .current_dir(repo_root.as_ref())
            .output()
            .context("removing git worktree")?;
        if !out.status.success() {
            bail!(
                "git worktree remove failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }

    pub fn diff_stat(worktree_path: impl AsRef<Path>) -> Result<String> {
        let out = Command::new("git")
            .args(["diff", "--stat"])
            .current_dir(worktree_path.as_ref())
            .output()
            .context("running git diff --stat")?;
        if !out.status.success() {
            bail!(
                "git diff --stat failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn status_summary(worktree_path: impl AsRef<Path>) -> Result<GitStatusSummary> {
        let branch = Self::current_branch(worktree_path.as_ref()).unwrap_or_else(|_| "HEAD".into());
        let out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(worktree_path.as_ref())
            .output()
            .context("running git status")?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut modified = 0;
        let mut untracked = 0;
        for line in text.lines() {
            if line.starts_with("??") {
                untracked += 1;
            } else if !line.trim().is_empty() {
                modified += 1;
            }
        }
        let diff_stat = Self::diff_stat(worktree_path.as_ref()).unwrap_or_default();
        Ok(GitStatusSummary {
            branch,
            modified_files: modified,
            untracked_files: untracked,
            diff_stat,
        })
    }

    fn current_head(repo_root: &Path) -> Result<String> {
        let out = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo_root)
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn list_changed_files(worktree_path: impl AsRef<Path>) -> Result<Vec<ChangedFile>> {
        let out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(worktree_path.as_ref())
            .output()
            .context("running git status --porcelain")?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut files = Vec::new();
        for line in text.lines() {
            if line.len() < 4 {
                continue;
            }
            let x = &line[0..1];
            let y = &line[1..2];
            let raw_path = line[3..].trim();
            let path = raw_path
                .split(" -> ")
                .last()
                .unwrap_or(raw_path)
                .to_string();
            let staged = x != " " && x != "?";
            files.push(ChangedFile {
                path,
                index_status: x.to_string(),
                worktree_status: y.to_string(),
                staged,
            });
        }
        Ok(files)
    }

    pub fn file_diff(worktree_path: impl AsRef<Path>, rel_path: &str) -> Result<Vec<DiffLine>> {
        let root = worktree_path.as_ref();
        let unstaged = Command::new("git")
            .args(["diff", "--no-color", "--", rel_path])
            .current_dir(root)
            .output()?;
        let mut combined = String::from_utf8_lossy(&unstaged.stdout).to_string();

        let staged = Command::new("git")
            .args(["diff", "--cached", "--no-color", "--", rel_path])
            .current_dir(root)
            .output()?;
        let staged_str = String::from_utf8_lossy(&staged.stdout);
        if !staged_str.trim().is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&staged_str);
        }

        if combined.trim().is_empty() {
            let full = root.join(rel_path);
            if full.is_file()
                && let Ok(content) = std::fs::read_to_string(&full)
            {
                let mut lines = vec![DiffLine {
                    kind: DiffLineKind::Header,
                    old_line: None,
                    new_line: None,
                    text: format!("+++ b/{rel_path} (untracked / clean)"),
                }];
                for (i, l) in content.lines().take(200).enumerate() {
                    lines.push(DiffLine {
                        kind: DiffLineKind::Add,
                        old_line: None,
                        new_line: Some(i as u32 + 1),
                        text: format!("+{l}"),
                    });
                }
                return Ok(lines);
            }
        }

        Ok(parse_unified_diff(&combined))
    }

    pub fn list_repo_files(worktree_path: impl AsRef<Path>, max_entries: usize) -> Vec<String> {
        let root = worktree_path.as_ref();
        let mut out = Vec::new();
        collect_files_rec(root, root, max_entries, &mut out);
        out.sort();
        out
    }

    pub fn stage_file(worktree_path: impl AsRef<Path>, rel_path: &str) -> Result<()> {
        let out = Command::new("git")
            .args(["add", "--", rel_path])
            .current_dir(worktree_path.as_ref())
            .output()?;
        if !out.status.success() {
            bail!("git add failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(())
    }

    pub fn unstage_file(worktree_path: impl AsRef<Path>, rel_path: &str) -> Result<()> {
        let out = Command::new("git")
            .args(["reset", "HEAD", "--", rel_path])
            .current_dir(worktree_path.as_ref())
            .output()?;
        if !out.status.success() {
            bail!("git reset failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        Ok(())
    }

    pub fn revert_file(worktree_path: impl AsRef<Path>, rel_path: &str) -> Result<()> {
        let out = Command::new("git")
            .args(["checkout", "--", rel_path])
            .current_dir(worktree_path.as_ref())
            .output()?;
        if !out.status.success() {
            bail!(
                "git checkout failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    }

    pub fn commit_staged_or_all(worktree_path: impl AsRef<Path>, message: &str) -> Result<String> {
        let root = worktree_path.as_ref();
        let changed = Self::list_changed_files(root)?;
        if changed.is_empty() {
            bail!("No changes to commit");
        }
        if !changed.iter().any(|c| c.staged) {
            let add_out = Command::new("git")
                .args(["add", "-A"])
                .current_dir(root)
                .output()?;
            if !add_out.status.success() {
                bail!(
                    "git add -A failed: {}",
                    String::from_utf8_lossy(&add_out.stderr)
                );
            }
        }
        let out = Command::new("git")
            .args(["commit", "-m", message.trim()])
            .current_dir(root)
            .output()?;
        if !out.status.success() {
            bail!(
                "git commit failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    pub fn create_github_pr(
        worktree_path: impl AsRef<Path>,
        title: &str,
        body: &str,
    ) -> Result<String> {
        let out = Command::new("gh")
            .args(["pr", "create", "--title", title.trim(), "--body", body.trim()])
            .current_dir(worktree_path.as_ref())
            .output()
            .context("running gh pr create")?;
        if !out.status.success() {
            bail!(
                "gh pr create failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Lists up to `limit` most recent commits from `HEAD`.
    pub fn list_recent_commits(
        cwd: impl AsRef<Path>,
        limit: usize,
    ) -> Result<Vec<CommitSummary>> {
        let root = Self::repo_top_level(cwd.as_ref())?;
        if limit == 0 || !has_head(&root) {
            return Ok(Vec::new());
        }

        let limit_str = limit.to_string();
        let out = Command::new("git")
            .args([
                "log",
                "-n",
                &limit_str,
                "--format=%H%x1f%h%x1f%s%x1f%an%x1f%aI",
            ])
            .current_dir(&root)
            .output()
            .context("running git log")?;
        if !out.status.success() {
            bail!(
                "git log failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        let mut commits = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut fields = line.split('\x1f');
            let (Some(sha), Some(short_sha), Some(subject), Some(author), Some(date)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            commits.push(CommitSummary {
                sha: sha.to_string(),
                short_sha: short_sha.to_string(),
                subject: subject.to_string(),
                author: author.to_string(),
                date: date.to_string(),
            });
        }
        Ok(commits)
    }

    /// Returns parsed diff lines for any of the four `DiffSource` modes, optionally
    /// restricted to `rel_path` and optionally ignoring whitespace changes (`-w`).
    pub fn diff_for_source(
        cwd: impl AsRef<Path>,
        source: &DiffSource,
        rel_path: Option<&str>,
        ignore_whitespace: bool,
    ) -> Result<Vec<DiffLine>> {
        let root = Self::repo_top_level(cwd.as_ref())?;
        match source {
            DiffSource::Uncommitted => {
                diff_uncommitted(&root, rel_path, ignore_whitespace)
            }
            DiffSource::TurnCheckpoint { from_ref, to_ref } => {
                let from = checkpoints::resolve_ref_arg(&root, from_ref);
                let to = checkpoints::resolve_ref_arg(&root, to_ref);
                let mut args: Vec<&str> = vec!["diff", "--no-color"];
                if ignore_whitespace {
                    args.push("-w");
                }
                args.push(&from);
                args.push(&to);
                if let Some(p) = rel_path {
                    args.push("--");
                    args.push(p);
                }
                let out = Command::new("git")
                    .args(&args)
                    .current_dir(&root)
                    .output()
                    .context("running turn checkpoint diff")?;
                if !out.status.success() {
                    bail!(
                        "git diff turn checkpoint failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(parse_unified_diff(&String::from_utf8_lossy(&out.stdout)))
            }
            DiffSource::BranchVsBase { base_branch } => {
                let range = format!("{base_branch}...HEAD");
                let mut primary: Vec<&str> = vec!["diff", "--no-color"];
                if ignore_whitespace {
                    primary.push("-w");
                }
                primary.push(&range);
                if let Some(p) = rel_path {
                    primary.push("--");
                    primary.push(p);
                }

                let mut fallback: Vec<&str> = vec!["diff", "--no-color"];
                if ignore_whitespace {
                    fallback.push("-w");
                }
                fallback.push(base_branch);
                fallback.push("HEAD");
                if let Some(p) = rel_path {
                    fallback.push("--");
                    fallback.push(p);
                }

                let raw = run_git_with_fallback(&root, &primary, &fallback, "branch-vs-base diff")?;
                Ok(parse_unified_diff(&raw))
            }
            DiffSource::Commit { sha } => {
                let mut args: Vec<&str> = vec![
                    "show",
                    "--no-color",
                    "--format=",
                    "--first-parent",
                    "-p",
                ];
                if ignore_whitespace {
                    args.push("-w");
                }
                args.push(sha);
                if let Some(p) = rel_path {
                    args.push("--");
                    args.push(p);
                }
                let out = Command::new("git")
                    .args(&args)
                    .current_dir(&root)
                    .output()
                    .context("running git show for commit diff")?;
                if !out.status.success() {
                    bail!(
                        "git show failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(parse_unified_diff(&String::from_utf8_lossy(&out.stdout)))
            }
        }
    }

    /// Lists changed files for any of the four `DiffSource` modes.
    pub fn changed_files_for_source(
        cwd: impl AsRef<Path>,
        source: &DiffSource,
    ) -> Result<Vec<ChangedFile>> {
        let root = Self::repo_top_level(cwd.as_ref())?;
        match source {
            DiffSource::Uncommitted => Self::list_changed_files(&root),
            DiffSource::TurnCheckpoint { from_ref, to_ref } => {
                let from = checkpoints::resolve_ref_arg(&root, from_ref);
                let to = checkpoints::resolve_ref_arg(&root, to_ref);
                let out = Command::new("git")
                    .args(["diff", "--name-status", &from, &to])
                    .current_dir(&root)
                    .output()
                    .context("running turn checkpoint name-status")?;
                if !out.status.success() {
                    bail!(
                        "git diff --name-status failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(parse_name_status(&String::from_utf8_lossy(&out.stdout)))
            }
            DiffSource::BranchVsBase { base_branch } => {
                let range = format!("{base_branch}...HEAD");
                let raw = run_git_with_fallback(
                    &root,
                    &["diff", "--name-status", &range],
                    &["diff", "--name-status", base_branch, "HEAD"],
                    "branch-vs-base name-status",
                )?;
                Ok(parse_name_status(&raw))
            }
            DiffSource::Commit { sha } => {
                let out = Command::new("git")
                    .args([
                        "diff-tree",
                        "--no-commit-id",
                        "--name-status",
                        "-r",
                        "--root",
                        "--first-parent",
                        sha,
                    ])
                    .current_dir(&root)
                    .output()
                    .context("running git diff-tree --name-status")?;
                if !out.status.success() {
                    bail!(
                        "git diff-tree failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
                Ok(parse_name_status(&String::from_utf8_lossy(&out.stdout)))
            }
        }
    }
}

fn branch_exists(repo_root: &Path, branch_name: &str) -> bool {
    let full_ref = format!("refs/heads/{branch_name}");
    Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &full_ref])
        .current_dir(repo_root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn has_head(repo_root: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .current_dir(repo_root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn is_untracked_file(repo_root: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard", "--", rel_path])
        .current_dir(repo_root)
        .output()
        .map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

fn synthesize_untracked_diff(repo_root: &Path, rel_path: &str) -> Vec<DiffLine> {
    let full = repo_root.join(rel_path);
    if !full.is_file() {
        return Vec::new();
    }
    let Ok(content) = std::fs::read_to_string(&full) else {
        return Vec::new();
    };
    let mut lines = vec![DiffLine {
        kind: DiffLineKind::Header,
        old_line: None,
        new_line: None,
        text: format!("+++ b/{rel_path} (untracked)"),
    }];
    for (i, line) in content.lines().take(200).enumerate() {
        lines.push(DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(i as u32 + 1),
            text: format!("+{line}"),
        });
    }
    lines
}

fn diff_uncommitted(
    repo_root: &Path,
    rel_path: Option<&str>,
    ignore_whitespace: bool,
) -> Result<Vec<DiffLine>> {
    let mut combined = String::new();
    if has_head(repo_root) {
        let mut args: Vec<&str> = vec!["diff", "--no-color"];
        if ignore_whitespace {
            args.push("-w");
        }
        args.push("HEAD");
        if let Some(p) = rel_path {
            args.push("--");
            args.push(p);
        }
        let out = Command::new("git")
            .args(&args)
            .current_dir(repo_root)
            .output()
            .context("running git diff HEAD")?;
        if !out.status.success() {
            bail!(
                "git diff HEAD failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        combined.push_str(&String::from_utf8_lossy(&out.stdout));
    } else {
        let mut unstaged_args: Vec<&str> = vec!["diff", "--no-color"];
        let mut staged_args: Vec<&str> = vec!["diff", "--cached", "--no-color"];
        if ignore_whitespace {
            unstaged_args.push("-w");
            staged_args.push("-w");
        }
        if let Some(p) = rel_path {
            unstaged_args.extend(["--", p]);
            staged_args.extend(["--", p]);
        }
        let unstaged = Command::new("git")
            .args(&unstaged_args)
            .current_dir(repo_root)
            .output()?;
        combined.push_str(&String::from_utf8_lossy(&unstaged.stdout));
        let staged = Command::new("git")
            .args(&staged_args)
            .current_dir(repo_root)
            .output()?;
        let staged_str = String::from_utf8_lossy(&staged.stdout);
        if !staged_str.trim().is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&staged_str);
        }
    }

    let mut lines = parse_unified_diff(&combined);

    if let Some(p) = rel_path {
        if lines.is_empty() && is_untracked_file(repo_root, p) {
            return Ok(synthesize_untracked_diff(repo_root, p));
        }
    } else if let Ok(out) = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard"])
        .current_dir(repo_root)
        .output()
        && out.status.success()
    {
        for rel in String::from_utf8_lossy(&out.stdout).lines() {
            let trimmed = rel.trim();
            if !trimmed.is_empty() {
                lines.extend(synthesize_untracked_diff(repo_root, trimmed));
            }
        }
    }

    Ok(lines)
}

fn run_git_with_fallback(
    repo_root: &Path,
    primary: &[&str],
    fallback: &[&str],
    label: &str,
) -> Result<String> {
    let out = Command::new("git")
        .args(primary)
        .current_dir(repo_root)
        .output()
        .with_context(|| format!("running {label}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }
    let fb = Command::new("git")
        .args(fallback)
        .current_dir(repo_root)
        .output()
        .with_context(|| format!("running fallback {label}"))?;
    if !fb.status.success() {
        bail!(
            "{label} failed: {}",
            String::from_utf8_lossy(&fb.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&fb.stdout).to_string())
}

fn parse_name_status(raw: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('\t').collect();
        if parts.len() < 2 {
            continue;
        }
        let status_char = parts[0]
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "M".to_string());
        let path = if parts.len() >= 3 {
            parts[2].to_string()
        } else {
            parts[1].to_string()
        };
        files.push(ChangedFile {
            path,
            index_status: status_char,
            worktree_status: " ".to_string(),
            staged: false,
        });
    }
    files
}

fn collect_files_rec(root: &Path, dir: &Path, max_entries: usize, out: &mut Vec<String>) {
    if out.len() >= max_entries {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= max_entries {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || name == "target" || name == "node_modules" || name == ".athena-worktrees" {
            continue;
        }
        if path.is_dir() {
            collect_files_rec(root, &path, max_entries, out);
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().to_string());
        }
    }
}

pub fn parse_unified_diff(raw: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let mut old_ln: u32 = 0;
    let mut new_ln: u32 = 0;

    for line in raw.lines() {
        if line.starts_with("@@") {
            if let Some((old_part, new_part)) = parse_hunk_header(line) {
                old_ln = old_part;
                new_ln = new_part;
            }
            lines.push(DiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: line.to_string(),
            });
        } else if line.starts_with("diff ")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
        {
            lines.push(DiffLine {
                kind: DiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: line.to_string(),
            });
        } else if line.starts_with('+') {
            lines.push(DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(new_ln),
                text: line.to_string(),
            });
            new_ln += 1;
        } else if line.starts_with('-') {
            lines.push(DiffLine {
                kind: DiffLineKind::Remove,
                old_line: Some(old_ln),
                new_line: None,
                text: line.to_string(),
            });
            old_ln += 1;
        } else {
            lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                text: line.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
        }
    }
    lines
}

/// Converts linear unified [`DiffLine`] entries into side-by-side [`SplitDiffRow`] rows.
///
/// Consecutive `Remove` and `Add` runs are paired line-by-line across the left and right
/// columns, `Context` lines populate both sides, and `Header` lines are emitted on the left
/// column with `right: None`.
pub fn build_split_diff_rows(lines: &[DiffLine]) -> Vec<SplitDiffRow> {
    let mut rows = Vec::with_capacity(lines.len());
    let mut pending_removes: Vec<DiffLine> = Vec::new();
    let mut pending_adds: Vec<DiffLine> = Vec::new();

    let flush_hunk = |rows: &mut Vec<SplitDiffRow>,
                      removes: &mut Vec<DiffLine>,
                      adds: &mut Vec<DiffLine>| {
        let count = removes.len().max(adds.len());
        if count == 0 {
            return;
        }
        let mut rem_iter = removes.drain(..);
        let mut add_iter = adds.drain(..);
        for _ in 0..count {
            rows.push(SplitDiffRow {
                left: rem_iter.next(),
                right: add_iter.next(),
            });
        }
    };

    for line in lines {
        match line.kind {
            DiffLineKind::Remove => {
                if !pending_adds.is_empty() {
                    flush_hunk(&mut rows, &mut pending_removes, &mut pending_adds);
                }
                pending_removes.push(line.clone());
            }
            DiffLineKind::Add => {
                pending_adds.push(line.clone());
            }
            DiffLineKind::Context => {
                flush_hunk(&mut rows, &mut pending_removes, &mut pending_adds);
                rows.push(SplitDiffRow {
                    left: Some(line.clone()),
                    right: Some(line.clone()),
                });
            }
            DiffLineKind::Header => {
                flush_hunk(&mut rows, &mut pending_removes, &mut pending_adds);
                rows.push(SplitDiffRow {
                    left: Some(line.clone()),
                    right: None,
                });
            }
        }
    }

    flush_hunk(&mut rows, &mut pending_removes, &mut pending_adds);
    rows
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let after = line.strip_prefix("@@ -")?;
    let (old_s, rest) = after.split_once(' ')?;
    let old_start = old_s.split(',').next()?.parse::<u32>().ok()?;
    let new_s = rest.strip_prefix('+')?.split(' ').next()?;
    let new_start = new_s.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "chat-wt".into()
    } else {
        trimmed.chars().take(36).collect()
    }
}

pub fn parse_porcelain_worktrees(raw: &str) -> Vec<WorktreeInfo> {
    let mut items = Vec::new();
    let mut current: Option<WorktreeInfo> = None;

    for line in raw.lines() {
        if line.trim().is_empty() {
            if let Some(wt) = current.take() {
                items.push(wt);
            }
            continue;
        }
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(wt) = current.take() {
                items.push(wt);
            }
            current = Some(WorktreeInfo {
                path: path.trim().to_string(),
                head: String::new(),
                branch: None,
                is_bare: false,
                is_detached: false,
            });
        } else if let Some(wt) = current.as_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                wt.head = head.trim().to_string();
            } else if let Some(branch) = line.strip_prefix("branch ") {
                wt.branch = Some(
                    branch
                        .trim()
                        .strip_prefix("refs/heads/")
                        .unwrap_or(branch.trim())
                        .to_string(),
                );
            } else if line.trim() == "bare" {
                wt.is_bare = true;
            } else if line.trim() == "detached" {
                wt.is_detached = true;
            }
        }
    }
    if let Some(wt) = current.take() {
        items.push(wt);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn porcelain_parser_handles_multiple_worktrees() {
        let sample = "\
worktree /repo/main
HEAD abc123
branch refs/heads/main

worktree /repo/.athena-worktrees/glass
HEAD def456
branch refs/heads/athena/glass
";
        let list = parse_porcelain_worktrees(sample);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert_eq!(list[1].branch.as_deref(), Some("athena/glass"));
    }

    #[test]
    fn create_list_and_remove_worktree_in_temp_repo() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("athena_git_test_{nonce}"));
        std::fs::create_dir_all(&dir).unwrap();

        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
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
        std::fs::write(dir.join("README.md"), "# temp\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        assert!(GitWorktreeManager::is_git_repo(&dir));
        let wt = GitWorktreeManager::create_chat_worktree(&dir, "Feature Glass UI", None).unwrap();
        assert_eq!(wt.branch.as_deref(), Some("athena/feature-glass-ui"));
        assert!(Path::new(&wt.path).exists());

        let all = GitWorktreeManager::list_worktrees(&dir).unwrap();
        assert_eq!(all.len(), 2);

        GitWorktreeManager::remove_worktree(&dir, &wt.path).unwrap();
        let after = GitWorktreeManager::list_worktrees(&dir).unwrap();
        assert_eq!(after.len(), 1);

        // Diff, stage, and commit check
        std::fs::write(dir.join("README.md"), "# temp\nupdated\n").unwrap();
        let changed = GitWorktreeManager::list_changed_files(&dir).unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].path, "README.md");

        let diff = GitWorktreeManager::file_diff(&dir, "README.md").unwrap();
        assert!(diff.iter().any(|l| l.kind == DiffLineKind::Add && l.text.contains("updated")));

        GitWorktreeManager::stage_file(&dir, "README.md").unwrap();
        let staged = GitWorktreeManager::list_changed_files(&dir).unwrap();
        assert!(staged[0].staged);

        GitWorktreeManager::commit_staged_or_all(&dir, "Update README").unwrap();
        assert!(GitWorktreeManager::list_changed_files(&dir).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_unified_diff_line_numbers() {
        let raw = "\
@@ -10,2 +10,3 @@
 unchanged
-old line
+new line
+extra line
";
        let lines = parse_unified_diff(raw);
        assert_eq!(lines[0].kind, DiffLineKind::Header);
        assert_eq!(lines[1].old_line, Some(10));
        assert_eq!(lines[2].kind, DiffLineKind::Remove);
        assert_eq!(lines[3].kind, DiffLineKind::Add);
        assert_eq!(lines[4].new_line, Some(12));
    }

    struct TempRepo {
        dir: PathBuf,
    }

    impl TempRepo {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "athena_git_{label}_{}_{seq}_{nonce}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let repo = Self { dir };
            repo.git(&["init", "-b", "main"]);
            repo.git(&["config", "user.email", "test@athena.local"]);
            repo.git(&["config", "user.name", "Athena Test"]);
            repo.write("README.md", "# Athena\nline one\n");
            repo.git(&["add", "."]);
            repo.git(&["commit", "-m", "initial commit"]);
            repo
        }

        fn path(&self) -> &Path {
            &self.dir
        }

        fn write(&self, rel: &str, content: &str) {
            let full = self.dir.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(full, content).unwrap();
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .args(args)
                .current_dir(&self.dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn hidden_checkpoints_preserve_index_diff_restore_and_delete() {
        let repo = TempRepo::new("checkpoints");
        repo.write(".gitignore", "target/\n");
        repo.write("src/app.rs", "fn main() {\n    println!(\"v1\");\n}\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "add app and gitignore"]);

        // Clean repo -> resolve_clean_head returns Some(HEAD)
        let head = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(
            CheckpointManager::resolve_clean_head(repo.path()).unwrap(),
            Some(head.clone())
        );

        // Create staged change, unstaged change, untracked file, and ignored artifact
        repo.write("README.md", "# Athena\nstaged line\n");
        repo.git(&["add", "README.md"]);
        repo.write("src/app.rs", "fn main() {\n    println!(\"v2\");\n}\n");
        repo.write("notes/draft.txt", "keep me in turn 0\n");
        repo.write("target/build.bin", "ignored artifact");

        // Dirty repo -> resolve_clean_head returns None
        assert_eq!(
            CheckpointManager::resolve_clean_head(repo.path()).unwrap(),
            None
        );

        let status_before = repo.git(&["status", "--porcelain"]);
        let head_before = repo.git(&["rev-parse", "HEAD"]);
        let branches_before = repo.git(&["branch", "--list"]);

        // Capture turn 0 checkpoint
        let cp0 = CheckpointManager::capture_checkpoint(
            repo.path(),
            "refs/athena/checkpoints/thread-1/turn-0",
            None,
        )
        .unwrap();
        assert_eq!(cp0.git_ref, "refs/athena/checkpoints/thread-1/turn-0");
        assert_eq!(cp0.head_sha, head);
        assert!(cp0.files_changed.contains(&"README.md".to_string()));
        assert!(cp0.files_changed.contains(&"src/app.rs".to_string()));
        assert!(cp0.files_changed.contains(&"notes/draft.txt".to_string()));
        assert!(!cp0.files_changed.iter().any(|f| f.contains("target/")));

        // Verify user's staged changes, git status, HEAD, and branches are 100% untouched!
        assert_eq!(repo.git(&["status", "--porcelain"]), status_before);
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head_before);
        assert_eq!(repo.git(&["branch", "--list"]), branches_before);

        // Simulate turn 1 edits: edit app.rs, overwrite draft.txt, delete README.md, add extra untracked file
        repo.write("src/app.rs", "fn main() {\n    println!(\"v3\");\n}\n");
        repo.write("notes/draft.txt", "mutated draft\n");
        std::fs::remove_file(repo.path().join("README.md")).unwrap();
        repo.write("ephemeral/temp.txt", "delete on rollback\n");

        let cp1 = CheckpointManager::capture_checkpoint(
            repo.path(),
            "thread-1/turn-1",
            Some(&cp0.git_ref),
        )
        .unwrap();
        assert_eq!(cp1.git_ref, "refs/athena/checkpoints/thread-1/turn-1");

        // Per-turn changed files & diff between turn-0 and turn-1
        let turn_files = CheckpointManager::list_changed_files_between(
            repo.path(),
            &cp0.git_ref,
            &cp1.git_ref,
        )
        .unwrap();
        assert!(turn_files.contains(&"src/app.rs".to_string()));
        assert!(turn_files.contains(&"README.md".to_string()));
        assert!(turn_files.contains(&"ephemeral/temp.txt".to_string()));

        let turn_diff = CheckpointManager::diff_checkpoints(
            repo.path(),
            &cp0.git_ref,
            &cp1.git_ref,
            false,
        )
        .unwrap();
        assert!(turn_diff
            .iter()
            .any(|l| l.kind == DiffLineKind::Remove && l.text.contains("v2")));
        assert!(turn_diff
            .iter()
            .any(|l| l.kind == DiffLineKind::Add && l.text.contains("v3")));

        // Verify DiffSource::TurnCheckpoint works with rel_path filter
        let app_only_diff = GitWorktreeManager::diff_for_source(
            repo.path(),
            &DiffSource::TurnCheckpoint {
                from_ref: cp0.git_ref.clone(),
                to_ref: cp1.git_ref.clone(),
            },
            Some("src/app.rs"),
            false,
        )
        .unwrap();
        assert!(app_only_diff
            .iter()
            .any(|l| l.kind == DiffLineKind::Add && l.text.contains("v3")));
        assert!(!app_only_diff
            .iter()
            .any(|l| l.text.contains("delete on rollback")));

        let source_files = GitWorktreeManager::changed_files_for_source(
            repo.path(),
            &DiffSource::TurnCheckpoint {
                from_ref: cp0.git_ref.clone(),
                to_ref: cp1.git_ref.clone(),
            },
        )
        .unwrap();
        assert!(source_files.iter().any(|f| f.path == "src/app.rs"));
        assert!(source_files.iter().any(|f| f.path == "ephemeral/temp.txt"));

        // Restore working tree back to turn 0
        CheckpointManager::restore_checkpoint(repo.path(), &cp0.git_ref).unwrap();

        assert_eq!(
            std::fs::read_to_string(repo.path().join("src/app.rs")).unwrap(),
            "fn main() {\n    println!(\"v2\");\n}\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("README.md")).unwrap(),
            "# Athena\nstaged line\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.path().join("notes/draft.txt")).unwrap(),
            "keep me in turn 0\n"
        );
        // Untracked file created after turn 0 must be removed
        assert!(!repo.path().join("ephemeral/temp.txt").exists());
        assert!(!repo.path().join("ephemeral").exists());
        // Ignored build artifact must still be preserved
        assert_eq!(
            std::fs::read_to_string(repo.path().join("target/build.bin")).unwrap(),
            "ignored artifact"
        );

        // Delete checkpoint refs (and verify idempotency)
        let refs = vec![cp0.git_ref.clone(), cp1.git_ref.clone()];
        CheckpointManager::delete_checkpoint_refs(repo.path(), &refs).unwrap();
        CheckpointManager::delete_checkpoint_refs(repo.path(), &refs).unwrap();

        let remaining = repo.git(&["for-each-ref", "refs/athena/checkpoints/"]);
        assert!(remaining.trim().is_empty());
    }

    #[test]
    fn branch_vs_base_commit_history_and_diff_sources() {
        let repo = TempRepo::new("diff_sources");
        repo.write("base.txt", "hello\n");
        repo.git(&["add", "base.txt"]);
        repo.git(&["commit", "-m", "add base file"]);

        // Create feature branch and add two commits
        repo.git(&["checkout", "-b", "feat/diffs"]);
        repo.write("feature.txt", "alpha\nbeta\n");
        repo.git(&["add", "feature.txt"]);
        repo.git(&["commit", "-m", "add feature file"]);

        repo.write("feature.txt", "alpha\n  beta  \ngamma\n");
        repo.git(&["add", "feature.txt"]);
        repo.git(&["commit", "-m", "update feature file"]);

        // Advance main independently so merge-base differs from main tip
        repo.git(&["checkout", "main"]);
        repo.write("main_only.txt", "on main\n");
        repo.git(&["add", "main_only.txt"]);
        repo.git(&["commit", "-m", "advance main"]);

        repo.git(&["checkout", "feat/diffs"]);

        // List recent commits
        let commits = GitWorktreeManager::list_recent_commits(repo.path(), 2).unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].subject, "update feature file");
        assert_eq!(commits[1].subject, "add feature file");
        assert_eq!(commits[0].author, "Athena Test");
        assert!(!commits[0].sha.is_empty());
        assert!(!commits[0].short_sha.is_empty());
        assert!(!commits[0].date.is_empty());

        // BranchVsBase should show only feature branch changes, not main_only.txt
        let branch_source = DiffSource::BranchVsBase {
            base_branch: "main".into(),
        };
        let branch_files =
            GitWorktreeManager::changed_files_for_source(repo.path(), &branch_source).unwrap();
        assert_eq!(branch_files.len(), 1);
        assert_eq!(branch_files[0].path, "feature.txt");

        let branch_diff =
            GitWorktreeManager::diff_for_source(repo.path(), &branch_source, None, false).unwrap();
        assert!(branch_diff
            .iter()
            .any(|l| l.kind == DiffLineKind::Add && l.text.contains("gamma")));
        assert!(!branch_diff
            .iter()
            .any(|l| l.text.contains("main_only.txt")));

        // Commit diff source + ignore_whitespace check
        let latest_commit = DiffSource::Commit {
            sha: commits[0].sha.clone(),
        };
        let commit_files =
            GitWorktreeManager::changed_files_for_source(repo.path(), &latest_commit).unwrap();
        assert_eq!(commit_files.len(), 1);
        assert_eq!(commit_files[0].path, "feature.txt");

        let commit_diff_ws =
            GitWorktreeManager::diff_for_source(repo.path(), &latest_commit, Some("feature.txt"), true)
                .unwrap();
        assert!(commit_diff_ws
            .iter()
            .any(|l| l.kind == DiffLineKind::Add && l.text.contains("gamma")));
        assert!(!commit_diff_ws
            .iter()
            .any(|l| l.kind == DiffLineKind::Remove && l.text.contains("beta")));

        // Uncommitted diff source (tracked edit + untracked file)
        repo.write("feature.txt", "alpha\n  beta  \ngamma\ndelta\n");
        repo.write("untracked.txt", "brand new\n");
        let uncommitted_files = GitWorktreeManager::changed_files_for_source(
            repo.path(),
            &DiffSource::Uncommitted,
        )
        .unwrap();
        assert!(uncommitted_files.iter().any(|f| f.path == "feature.txt"));
        assert!(uncommitted_files.iter().any(|f| f.path == "untracked.txt"));

        let untracked_diff = GitWorktreeManager::diff_for_source(
            repo.path(),
            &DiffSource::Uncommitted,
            Some("untracked.txt"),
            false,
        )
        .unwrap();
        assert!(untracked_diff
            .iter()
            .any(|l| l.kind == DiffLineKind::Add && l.text.contains("brand new")));
    }

    #[test]
    fn collision_safe_worktree_creation() {
        let repo = TempRepo::new("wt_collision");

        let wt1 = GitWorktreeManager::create_chat_worktree(repo.path(), "Fix Bug", None).unwrap();
        let wt2 = GitWorktreeManager::create_chat_worktree(repo.path(), "Fix Bug", None).unwrap();
        let wt3 = GitWorktreeManager::create_chat_worktree(repo.path(), "Fix Bug", None).unwrap();

        assert_eq!(wt1.branch.as_deref(), Some("athena/fix-bug"));
        assert_eq!(wt2.branch.as_deref(), Some("athena/fix-bug-2"));
        assert_eq!(wt3.branch.as_deref(), Some("athena/fix-bug-3"));
        assert_ne!(wt1.path, wt2.path);
        assert_ne!(wt2.path, wt3.path);
        assert!(Path::new(&wt1.path).exists());
        assert!(Path::new(&wt2.path).exists());
        assert!(Path::new(&wt3.path).exists());

        // Remove wt1 directory (branch `athena/fix-bug` still exists) -> next creation must skip it!
        GitWorktreeManager::remove_worktree(repo.path(), &wt1.path).unwrap();
        let wt4 = GitWorktreeManager::create_chat_worktree(repo.path(), "Fix Bug", None).unwrap();
        assert_eq!(wt4.branch.as_deref(), Some("athena/fix-bug-4"));
        assert!(Path::new(&wt4.path).exists());
    }

    #[test]
    fn shared_checkout_guard_blocks_same_checkout_and_subdir_but_allows_worktrees() {
        let repo = TempRepo::new("guard");
        let subdir = repo.path().join("crates/nested");
        std::fs::create_dir_all(&subdir).unwrap();

        let wt = GitWorktreeManager::create_chat_worktree(repo.path(), "Worker A", None).unwrap();
        let wt_path = PathBuf::from(&wt.path);
        let wt_subdir = wt_path.join("nested_wt");
        std::fs::create_dir_all(&wt_subdir).unwrap();

        let threads = vec![
            ActiveCheckoutThread {
                thread_id: "thread-main".into(),
                title: "Refactor Parser".into(),
                checkout_path: repo.path().to_path_buf(),
                is_active_run: true,
            },
            ActiveCheckoutThread {
                thread_id: "thread-idle".into(),
                title: "Idle Thread".into(),
                checkout_path: repo.path().to_path_buf(),
                is_active_run: false,
            },
            ActiveCheckoutThread {
                thread_id: "thread-wt".into(),
                title: "Worktree Task".into(),
                checkout_path: wt_path.clone(),
                is_active_run: true,
            },
        ];

        // Same repo root is blocked by active main thread (not idle thread, not worktree thread)
        let busy_root = SharedCheckoutGuard::busy_threads_in_checkout(repo.path(), &threads);
        assert_eq!(busy_root.len(), 1);
        assert_eq!(busy_root[0].thread_id, "thread-main");

        let err = SharedCheckoutGuard::assert_checkout_idle("git commit", repo.path(), &threads)
            .unwrap_err()
            .to_string();
        assert!(err.contains("Refactor Parser"));
        assert!(err.contains("git commit"));
        assert!(err.to_lowercase().contains("worktree"));

        // Subdirectory of main checkout is ALSO blocked!
        let busy_sub = SharedCheckoutGuard::busy_threads_in_checkout(&subdir, &threads);
        assert_eq!(busy_sub.len(), 1);
        assert_eq!(busy_sub[0].thread_id, "thread-main");
        assert!(SharedCheckoutGuard::assert_checkout_idle("restore", &subdir, &threads).is_err());

        // Separate worktree is NOT blocked by main checkout's active thread
        let only_main_active = vec![threads[0].clone(), threads[1].clone()];
        assert!(SharedCheckoutGuard::busy_threads_in_checkout(&wt_path, &only_main_active).is_empty());
        assert!(
            SharedCheckoutGuard::assert_checkout_idle("git commit", &wt_path, &only_main_active)
                .is_ok()
        );
        assert!(
            SharedCheckoutGuard::assert_checkout_idle("git commit", &wt_subdir, &only_main_active)
                .is_ok()
        );

        // Worktree subdir IS blocked by the thread active inside that worktree
        let busy_wt_sub = SharedCheckoutGuard::busy_threads_in_checkout(&wt_subdir, &threads);
        assert_eq!(busy_wt_sub.len(), 1);
        assert_eq!(busy_wt_sub[0].thread_id, "thread-wt");
    }

    #[test]
    fn loads_athena_json_and_t3_json_fallback() {
        let repo = TempRepo::new("config");

        // No config present -> None
        assert!(AthenaProjectConfig::load_from_repo(repo.path()).is_none());

        // Fallback to t3.json with camelCase keys
        repo.write(
            "t3.json",
            r#"{
                "defaultThreadEnvMode": "worktree",
                "scripts": [
                    {
                        "name": "Dev Server",
                        "command": "pnpm dev",
                        "icon": "play",
                        "runOnWorktreeCreate": true,
                        "async": true,
                        "stopOnSettle": false,
                        "runOnSettle": false,
                        "previewUrl": "http://localhost:3000",
                        "autoOpenPreview": true
                    }
                ]
            }"#,
        );
        let t3_cfg = AthenaProjectConfig::load_from_repo(repo.path()).unwrap();
        assert_eq!(t3_cfg.default_thread_env_mode.as_deref(), Some("worktree"));
        assert_eq!(t3_cfg.scripts.len(), 1);
        assert_eq!(t3_cfg.scripts[0].name, "Dev Server");
        assert_eq!(t3_cfg.scripts[0].command, "pnpm dev");
        assert_eq!(t3_cfg.scripts[0].icon.as_deref(), Some("play"));
        assert!(t3_cfg.scripts[0].run_on_worktree_create);
        assert!(t3_cfg.scripts[0].async_run);
        assert!(!t3_cfg.scripts[0].stop_on_settle);
        assert!(!t3_cfg.scripts[0].run_on_settle);
        assert_eq!(
            t3_cfg.scripts[0].preview_url.as_deref(),
            Some("http://localhost:3000")
        );
        assert!(t3_cfg.scripts[0].auto_open_preview);

        // athena.json takes precedence over t3.json
        repo.write(
            "athena.json",
            r#"{
                "default_thread_env_mode": "local",
                "scripts": [
                    {
                        "name": "Check",
                        "command": "cargo check",
                        "run_on_settle": true,
                        "stop_on_settle": true
                    }
                ]
            }"#,
        );
        let athena_cfg = AthenaProjectConfig::load_from_repo(repo.path()).unwrap();
        assert_eq!(athena_cfg.default_thread_env_mode.as_deref(), Some("local"));
        assert_eq!(athena_cfg.scripts.len(), 1);
        assert_eq!(athena_cfg.scripts[0].name, "Check");
        assert!(athena_cfg.scripts[0].run_on_settle);
        assert!(athena_cfg.scripts[0].stop_on_settle);
        assert!(!athena_cfg.scripts[0].run_on_worktree_create);
    }

    #[test]
    fn build_split_diff_rows_pairs_removes_and_adds_and_aligns_context_and_headers() {
        let raw = "\
diff --git a/src/lib.rs b/src/lib.rs
@@ -10,4 +10,5 @@
 unchanged before
-old one
-old two
+new one
+new two
+new three
 unchanged after
";
        let diff_lines = parse_unified_diff(raw);
        let rows = build_split_diff_rows(&diff_lines);

        // 2 header rows + 1 context + max(2 removes, 3 adds) = 3 change rows + 1 context = 7 rows
        assert_eq!(rows.len(), 7);

        // Header rows: left holds header, right is None
        assert_eq!(
            rows[0].left.as_ref().map(|l| (l.kind, l.text.as_str())),
            Some((DiffLineKind::Header, "diff --git a/src/lib.rs b/src/lib.rs"))
        );
        assert!(rows[0].right.is_none());

        assert_eq!(
            rows[1].left.as_ref().map(|l| (l.kind, l.text.as_str())),
            Some((DiffLineKind::Header, "@@ -10,4 +10,5 @@"))
        );
        assert!(rows[1].right.is_none());

        // Context row before hunk: populated on both left and right
        assert_eq!(
            rows[2].left.as_ref().map(|l| (l.kind, l.old_line, l.new_line, l.text.as_str())),
            Some((DiffLineKind::Context, Some(10), Some(10), " unchanged before"))
        );
        assert_eq!(rows[2].left, rows[2].right);

        // 2 removes paired with 3 adds
        assert_eq!(
            rows[3].left.as_ref().map(|l| (l.kind, l.old_line, l.text.as_str())),
            Some((DiffLineKind::Remove, Some(11), "-old one"))
        );
        assert_eq!(
            rows[3].right.as_ref().map(|l| (l.kind, l.new_line, l.text.as_str())),
            Some((DiffLineKind::Add, Some(11), "+new one"))
        );

        assert_eq!(
            rows[4].left.as_ref().map(|l| (l.kind, l.old_line, l.text.as_str())),
            Some((DiffLineKind::Remove, Some(12), "-old two"))
        );
        assert_eq!(
            rows[4].right.as_ref().map(|l| (l.kind, l.new_line, l.text.as_str())),
            Some((DiffLineKind::Add, Some(12), "+new two"))
        );

        // Third add has no matching remove on the left
        assert!(rows[5].left.is_none());
        assert_eq!(
            rows[5].right.as_ref().map(|l| (l.kind, l.new_line, l.text.as_str())),
            Some((DiffLineKind::Add, Some(13), "+new three"))
        );

        // Context row after hunk
        assert_eq!(
            rows[6].left.as_ref().map(|l| (l.kind, l.old_line, l.new_line, l.text.as_str())),
            Some((DiffLineKind::Context, Some(13), Some(14), " unchanged after"))
        );
        assert_eq!(rows[6].left, rows[6].right);
    }

    #[test]
    fn build_split_diff_rows_handles_pure_context_and_excess_removes() {
        let context_only = vec![
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(1),
                new_line: Some(1),
                text: " line a".into(),
            },
            DiffLine {
                kind: DiffLineKind::Context,
                old_line: Some(2),
                new_line: Some(2),
                text: " line b".into(),
            },
        ];
        let ctx_rows = build_split_diff_rows(&context_only);
        assert_eq!(ctx_rows.len(), 2);
        assert_eq!(ctx_rows[0].left, Some(context_only[0].clone()));
        assert_eq!(ctx_rows[0].right, Some(context_only[0].clone()));
        assert_eq!(ctx_rows[1].left, Some(context_only[1].clone()));
        assert_eq!(ctx_rows[1].right, Some(context_only[1].clone()));

        let excess_removes = vec![
            DiffLine {
                kind: DiffLineKind::Remove,
                old_line: Some(1),
                new_line: None,
                text: "-a".into(),
            },
            DiffLine {
                kind: DiffLineKind::Remove,
                old_line: Some(2),
                new_line: None,
                text: "-b".into(),
            },
            DiffLine {
                kind: DiffLineKind::Add,
                old_line: None,
                new_line: Some(1),
                text: "+c".into(),
            },
        ];
        let rem_rows = build_split_diff_rows(&excess_removes);
        assert_eq!(rem_rows.len(), 2);
        assert_eq!(rem_rows[0].left.as_ref().unwrap().text, "-a");
        assert_eq!(rem_rows[0].right.as_ref().unwrap().text, "+c");
        assert_eq!(rem_rows[1].left.as_ref().unwrap().text, "-b");
        assert!(rem_rows[1].right.is_none());
    }

    #[test]
    fn forge_manager_detects_repo_remote_and_reports_actionable_errors() {
        let repo = TempRepo::new("forge_detect");

        // No remote configured -> Unknown
        assert_eq!(ForgeManager::detect_repo_forge(repo.path()), ForgeKind::Unknown);
        let unknown_err = ForgeManager::create_pr(repo.path(), "Title", "Body", None, false)
            .unwrap_err()
            .to_string();
        assert!(unknown_err.contains("no remote configured"));

        // Add Bitbucket origin -> detected as Bitbucket, create_pr returns actionable error with URL
        repo.git(&["remote", "add", "origin", "git@bitbucket.org:athena/app.git"]);
        assert_eq!(ForgeManager::detect_repo_forge(repo.path()), ForgeKind::Bitbucket);
        let bb_err = ForgeManager::create_pr(repo.path(), "Title", "Body", Some("main"), true)
            .unwrap_err()
            .to_string();
        assert!(bb_err.contains("Bitbucket"));
        assert!(bb_err.contains("git@bitbucket.org:athena/app.git"));

        // Switch origin to self-hosted GitLab
        repo.git(&["remote", "set-url", "origin", "https://gitlab.example.com/team/app.git"]);
        assert_eq!(ForgeManager::detect_repo_forge(repo.path()), ForgeKind::GitLab);

        // Switch origin to Codeberg (Forgejo)
        repo.git(&["remote", "set-url", "origin", "ssh://git@codeberg.org/team/app.git"]);
        assert_eq!(ForgeManager::detect_repo_forge(repo.path()), ForgeKind::Forgejo);

        // Switch origin to GitHub
        repo.git(&["remote", "set-url", "origin", "git@github.com:team/app.git"]);
        assert_eq!(ForgeManager::detect_repo_forge(repo.path()), ForgeKind::GitHub);
    }
}
