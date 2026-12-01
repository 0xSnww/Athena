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

    /// Creates an isolated `.athena-worktrees/<slug>` worktree on branch `athena/<slug>`.
    pub fn create_chat_worktree(
        repo_root: impl AsRef<Path>,
        chat_slug: &str,
        base_branch: Option<&str>,
    ) -> Result<WorktreeInfo> {
        let root = repo_root.as_ref();
        let slug = sanitize_slug(chat_slug);
        let worktree_dir = root.join(".athena-worktrees").join(&slug);
        if let Some(parent) = worktree_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let branch_name = format!("athena/{slug}");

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
}
