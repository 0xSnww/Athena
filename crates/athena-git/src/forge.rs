use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForgeKind {
    GitHub,
    GitLab,
    Bitbucket,
    Forgejo,
    Unknown,
}

impl ForgeKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::Bitbucket => "Bitbucket",
            Self::Forgejo => "Forgejo",
            Self::Unknown => "Unknown",
        }
    }

    pub fn cli_binary(&self) -> Option<&'static str> {
        match self {
            Self::GitHub => Some("gh"),
            Self::GitLab => Some("glab"),
            Self::Forgejo => Some("tea"),
            Self::Bitbucket | Self::Unknown => None,
        }
    }
}

impl fmt::Display for ForgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestInfo {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
    pub head_branch: String,
    pub base_branch: String,
    pub checks_summary: String,
    pub review_decision: Option<String>,
    pub forge: ForgeKind,
}

/// Detects the hosting forge from a Git remote URL (SSH, SCP-style, or HTTP/HTTPS).
pub fn detect_forge_from_url(remote_url: &str) -> ForgeKind {
    let Some(host) = extract_remote_host(remote_url) else {
        return ForgeKind::Unknown;
    };

    if host == "github.com" || host.ends_with(".github.com") || host.contains("github") {
        ForgeKind::GitHub
    } else if host == "gitlab.com" || host.ends_with(".gitlab.com") || host.contains("gitlab") {
        ForgeKind::GitLab
    } else if host == "bitbucket.org"
        || host.ends_with(".bitbucket.org")
        || host.contains("bitbucket")
    {
        ForgeKind::Bitbucket
    } else if host == "codeberg.org"
        || host.ends_with(".codeberg.org")
        || host.contains("forgejo")
        || host.contains("gitea")
    {
        ForgeKind::Forgejo
    } else {
        ForgeKind::Unknown
    }
}

fn extract_remote_host(remote_url: &str) -> Option<String> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Standard URL with scheme (https://, http://, ssh://, git://, etc.)
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, right)| right)
            .unwrap_or(authority);
        let host = strip_port_and_brackets(host_port);
        if host.is_empty() {
            return None;
        }
        return Some(host.to_ascii_lowercase());
    }

    // SCP-like SSH syntax: [user@]host:path (e.g. git@github.com:org/repo.git)
    if let Some((left, _path)) = trimmed.split_once(':') {
        // Reject local paths and Windows drive letters like C:\repo or C:/repo
        if left.len() <= 1 || left.contains('/') || left.contains('\\') {
            return None;
        }
        let host_part = left
            .rsplit_once('@')
            .map(|(_, right)| right)
            .unwrap_or(left);
        let host = strip_port_and_brackets(host_part);
        if host.is_empty() {
            return None;
        }
        return Some(host.to_ascii_lowercase());
    }

    None
}

fn strip_port_and_brackets(host_port: &str) -> &str {
    if let Some(after_open) = host_port.strip_prefix('[') {
        after_open.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    }
}

/// Multi-forge source control manager for PR/MR creation, listing, and status inspection.
pub struct ForgeManager;

impl ForgeManager {
    /// Detects the forge for the Git repository at `repo_path` by inspecting `origin`
    /// (falling back to the first configured remote if `origin` does not exist).
    pub fn detect_repo_forge(repo_path: &Path) -> ForgeKind {
        Self::resolve_remote_url(repo_path)
            .map(|url| detect_forge_from_url(&url))
            .unwrap_or(ForgeKind::Unknown)
    }

    /// Creates a pull/merge request on the detected forge using its native CLI (`gh`, `glab`, `tea`).
    pub fn create_pr(
        cwd: &Path,
        title: &str,
        body: &str,
        base: Option<&str>,
        draft: bool,
    ) -> Result<String> {
        let remote_url = Self::resolve_remote_url(cwd);
        let forge = remote_url
            .as_deref()
            .map(detect_forge_from_url)
            .unwrap_or(ForgeKind::Unknown);

        let trimmed_title = title.trim();
        let trimmed_body = body.trim();
        let trimmed_base = base.map(str::trim).filter(|s| !s.is_empty());

        match forge {
            ForgeKind::GitHub => {
                let mut args = vec![
                    "pr",
                    "create",
                    "--title",
                    trimmed_title,
                    "--body",
                    trimmed_body,
                ];
                if let Some(b) = trimmed_base {
                    args.push("--base");
                    args.push(b);
                }
                if draft {
                    args.push("--draft");
                }
                run_cli(cwd, "gh", &args, "gh pr create")
            }
            ForgeKind::GitLab => {
                let mut args = vec![
                    "mr",
                    "create",
                    "--title",
                    trimmed_title,
                    "--description",
                    trimmed_body,
                    "--yes",
                ];
                if let Some(b) = trimmed_base {
                    args.push("--target-branch");
                    args.push(b);
                }
                if draft {
                    args.push("--draft");
                }
                run_cli(cwd, "glab", &args, "glab mr create")
            }
            ForgeKind::Forgejo => {
                let effective_title = if draft
                    && !trimmed_title.starts_with("WIP:")
                    && !trimmed_title.starts_with("Draft:")
                {
                    format!("WIP: {trimmed_title}")
                } else {
                    trimmed_title.to_string()
                };
                let mut args = vec![
                    "pulls",
                    "create",
                    "--title",
                    effective_title.as_str(),
                    "--description",
                    trimmed_body,
                ];
                if let Some(b) = trimmed_base {
                    args.push("--base");
                    args.push(b);
                }
                run_cli(cwd, "tea", &args, "tea pulls create")
            }
            ForgeKind::Bitbucket => {
                let remote_desc = remote_url.as_deref().unwrap_or("<no remote configured>");
                bail!(
                    "Bitbucket does not have a supported PR creation CLI (remote: {remote_desc}). Push your branch with `git push` and open the pull request in the Bitbucket web UI."
                );
            }
            ForgeKind::Unknown => {
                let remote_desc = remote_url.as_deref().unwrap_or("<no remote configured>");
                bail!(
                    "Cannot create pull request for unsupported or unknown forge (remote: {remote_desc}). Supported forges are GitHub (`gh`), GitLab (`glab`), and Forgejo/Codeberg (`tea`)."
                );
            }
        }
    }

    /// Lists open pull/merge requests for the repository at `cwd`.
    pub fn list_prs(cwd: &Path, limit: usize) -> Result<Vec<PullRequestInfo>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let remote_url = Self::resolve_remote_url(cwd);
        let forge = remote_url
            .as_deref()
            .map(detect_forge_from_url)
            .unwrap_or(ForgeKind::Unknown);
        let limit_str = limit.to_string();

        match forge {
            ForgeKind::GitHub => {
                let raw = run_cli(
                    cwd,
                    "gh",
                    &[
                        "pr",
                        "list",
                        "--json",
                        "number,title,state,url,headRefName,baseRefName,reviewDecision",
                        "--limit",
                        &limit_str,
                    ],
                    "gh pr list",
                )?;
                parse_gh_pr_list_json(&raw)
            }
            ForgeKind::GitLab => {
                let raw = run_cli(
                    cwd,
                    "glab",
                    &["mr", "list", "--output", "json", "--per-page", &limit_str],
                    "glab mr list",
                )?;
                parse_glab_mr_list_json(&raw)
            }
            ForgeKind::Forgejo => {
                let raw = run_cli(
                    cwd,
                    "tea",
                    &["pulls", "list", "--output", "json", "--limit", &limit_str],
                    "tea pulls list",
                )?;
                parse_tea_pulls_list_json(&raw)
            }
            ForgeKind::Bitbucket | ForgeKind::Unknown => {
                let remote_desc = remote_url.as_deref().unwrap_or("<no remote configured>");
                bail!(
                    "Listing pull requests is not supported for {} (remote: {remote_desc}).",
                    forge.label()
                );
            }
        }
    }

    /// Inspects the pull/merge request associated with the current checked-out branch,
    /// including a summarized status of CI checks when available.
    pub fn current_branch_pr_status(cwd: &Path) -> Result<Option<PullRequestInfo>> {
        let remote_url = Self::resolve_remote_url(cwd);
        let forge = remote_url
            .as_deref()
            .map(detect_forge_from_url)
            .unwrap_or(ForgeKind::Unknown);

        match forge {
            ForgeKind::GitHub => {
                let out = Command::new("gh")
                    .args([
                        "pr",
                        "view",
                        "--json",
                        "number,title,state,url,headRefName,baseRefName,reviewDecision,statusCheckRollup",
                    ])
                    .current_dir(cwd)
                    .output()
                    .context("running gh pr view")?;

                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if is_missing_pr_error(&stderr) {
                        return Ok(None);
                    }
                    bail!("gh pr view failed: {}", stderr.trim());
                }

                let stdout = String::from_utf8_lossy(&out.stdout);
                let pr = parse_gh_pr_view_json(&stdout)?;
                Ok(Some(pr))
            }
            ForgeKind::GitLab => {
                let out = Command::new("glab")
                    .args(["mr", "view", "--output", "json"])
                    .current_dir(cwd)
                    .output()
                    .context("running glab mr view")?;

                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if is_missing_pr_error(&stderr) {
                        return Ok(None);
                    }
                    bail!("glab mr view failed: {}", stderr.trim());
                }

                let stdout = String::from_utf8_lossy(&out.stdout);
                let pr = parse_glab_mr_view_json(&stdout)?;
                Ok(Some(pr))
            }
            ForgeKind::Forgejo | ForgeKind::Bitbucket | ForgeKind::Unknown => {
                let remote_desc = remote_url.as_deref().unwrap_or("<no remote configured>");
                bail!(
                    "Current-branch PR status inspection is not supported for {} (remote: {remote_desc}).",
                    forge.label()
                );
            }
        }
    }

    fn resolve_remote_url(repo_path: &Path) -> Option<String> {
        if let Some(url) = git_remote_url(repo_path, "origin") {
            return Some(url);
        }
        let out = Command::new("git")
            .args(["remote"])
            .current_dir(repo_path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let first_remote = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())?
            .to_string();
        git_remote_url(repo_path, &first_remote)
    }
}

fn git_remote_url(repo_path: &Path, remote_name: &str) -> Option<String> {
    let out = Command::new("git")
        .args(["remote", "get-url", remote_name])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if url.is_empty() { None } else { Some(url) }
}

fn run_cli(cwd: &Path, binary: &str, args: &[&str], label: &str) -> Result<String> {
    let out = Command::new(binary)
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("running {label}"))?;
    if !out.status.success() {
        bail!(
            "{label} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn is_missing_pr_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("no pull requests found")
        || lower.contains("no open merge request")
        || lower.contains("no merge request")
        || lower.contains("could not find a pull request")
        || lower.contains("not found for branch")
}

#[derive(Debug, Deserialize)]
struct GhPrJson {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "headRefName")]
    head_ref_name: String,
    #[serde(default, rename = "baseRefName")]
    base_ref_name: String,
    #[serde(default, rename = "reviewDecision")]
    review_decision: Option<String>,
    #[serde(default, rename = "statusCheckRollup")]
    status_check_rollup: Option<Value>,
}

impl GhPrJson {
    fn into_pull_request_info(self) -> PullRequestInfo {
        let checks_summary = summarize_gh_status_check_rollup(self.status_check_rollup.as_ref());
        PullRequestInfo {
            number: self.number,
            title: self.title,
            state: self.state,
            url: self.url,
            head_branch: self.head_ref_name,
            base_branch: self.base_ref_name,
            checks_summary,
            review_decision: normalize_optional_str(self.review_decision),
            forge: ForgeKind::GitHub,
        }
    }
}

/// Parses JSON output from `gh pr list --json number,title,state,url,headRefName,baseRefName,reviewDecision`.
pub fn parse_gh_pr_list_json(raw: &str) -> Result<Vec<PullRequestInfo>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<GhPrJson> =
        serde_json::from_str(trimmed).context("parsing gh pr list JSON output")?;
    Ok(items
        .into_iter()
        .map(GhPrJson::into_pull_request_info)
        .collect())
}

/// Parses JSON output from `gh pr view --json number,title,state,url,headRefName,baseRefName,reviewDecision,statusCheckRollup`.
pub fn parse_gh_pr_view_json(raw: &str) -> Result<PullRequestInfo> {
    let item: GhPrJson =
        serde_json::from_str(raw.trim()).context("parsing gh pr view JSON output")?;
    Ok(item.into_pull_request_info())
}

fn summarize_gh_status_check_rollup(rollup: Option<&Value>) -> String {
    let Some(value) = rollup else {
        return "no checks".to_string();
    };

    let entries: &[Value] = if let Some(arr) = value.as_array() {
        arr.as_slice()
    } else if let Some(arr) = value.get("contexts").and_then(Value::as_array) {
        arr.as_slice()
    } else if let Some(arr) = value
        .get("contexts")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
    {
        arr.as_slice()
    } else {
        return "no checks".to_string();
    };

    let mut passed: usize = 0;
    let mut failed: usize = 0;
    let mut pending: usize = 0;

    for entry in entries {
        match classify_gh_check(entry) {
            CheckOutcome::Pass => passed += 1,
            CheckOutcome::Fail => failed += 1,
            CheckOutcome::Pending => pending += 1,
        }
    }

    format_check_counts(passed, failed, pending)
}

enum CheckOutcome {
    Pass,
    Fail,
    Pending,
}

fn classify_gh_check(entry: &Value) -> CheckOutcome {
    let conclusion = entry
        .get("conclusion")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let status = entry
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let state = entry
        .get("state")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // CheckRun uses `status` + `conclusion`
    if let Some(conc) = conclusion {
        return match conc.to_ascii_uppercase().as_str() {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => CheckOutcome::Pass,
            "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
            | "STALE" => CheckOutcome::Fail,
            _ => CheckOutcome::Pending,
        };
    }

    // StatusContext uses `state`
    if let Some(st) = state {
        return match st.to_ascii_uppercase().as_str() {
            "SUCCESS" => CheckOutcome::Pass,
            "FAILURE" | "ERROR" => CheckOutcome::Fail,
            _ => CheckOutcome::Pending,
        };
    }

    // CheckRun without conclusion yet (QUEUED, IN_PROGRESS, WAITING, PENDING, etc.)
    if let Some(st) = status {
        return match st.to_ascii_uppercase().as_str() {
            "COMPLETED" => CheckOutcome::Pass,
            _ => CheckOutcome::Pending,
        };
    }

    CheckOutcome::Pending
}

fn format_check_counts(passed: usize, failed: usize, pending: usize) -> String {
    let mut parts = Vec::new();
    if passed > 0 {
        parts.push(format!("{passed} passed"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if pending > 0 {
        parts.push(format!("{pending} pending"));
    }
    if parts.is_empty() {
        "no checks".to_string()
    } else {
        parts.join(", ")
    }
}

#[derive(Debug, Deserialize)]
struct GlabMrJson {
    iid: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    web_url: String,
    #[serde(default)]
    source_branch: String,
    #[serde(default)]
    target_branch: String,
    #[serde(default)]
    head_pipeline: Option<GlabPipelineJson>,
    #[serde(default)]
    detailed_merge_status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GlabPipelineJson {
    #[serde(default)]
    status: String,
}

impl GlabMrJson {
    fn into_pull_request_info(self) -> PullRequestInfo {
        let checks_summary = match self.head_pipeline.as_ref().map(|p| p.status.as_str()) {
            Some("success") => "1 passed".to_string(),
            Some("failed" | "canceled") => "1 failed".to_string(),
            Some("running" | "pending" | "created" | "waiting_for_resource" | "preparing") => {
                "1 pending".to_string()
            }
            Some(other) if !other.trim().is_empty() => other.trim().to_string(),
            _ => "no checks".to_string(),
        };

        PullRequestInfo {
            number: self.iid,
            title: self.title,
            state: self.state.to_ascii_uppercase(),
            url: self.web_url,
            head_branch: self.source_branch,
            base_branch: self.target_branch,
            checks_summary,
            review_decision: normalize_optional_str(self.detailed_merge_status),
            forge: ForgeKind::GitLab,
        }
    }
}

fn parse_glab_mr_list_json(raw: &str) -> Result<Vec<PullRequestInfo>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<GlabMrJson> =
        serde_json::from_str(trimmed).context("parsing glab mr list JSON output")?;
    Ok(items
        .into_iter()
        .map(GlabMrJson::into_pull_request_info)
        .collect())
}

fn parse_glab_mr_view_json(raw: &str) -> Result<PullRequestInfo> {
    let item: GlabMrJson =
        serde_json::from_str(raw.trim()).context("parsing glab mr view JSON output")?;
    Ok(item.into_pull_request_info())
}

#[derive(Debug, Deserialize)]
struct TeaPullJson {
    #[serde(alias = "index")]
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    base: Option<String>,
}

fn parse_tea_pulls_list_json(raw: &str) -> Result<Vec<PullRequestInfo>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<TeaPullJson> =
        serde_json::from_str(trimmed).context("parsing tea pulls list JSON output")?;
    Ok(items
        .into_iter()
        .map(|item| PullRequestInfo {
            number: item.number,
            title: item.title,
            state: item.state.to_ascii_uppercase(),
            url: item.url,
            head_branch: item.head.unwrap_or_default(),
            base_branch: item.base.unwrap_or_default(),
            checks_summary: "no checks".to_string(),
            review_decision: None,
            forge: ForgeKind::Forgejo,
        })
        .collect())
}

fn normalize_optional_str(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_kind_labels_and_cli_binaries() {
        assert_eq!(ForgeKind::GitHub.label(), "GitHub");
        assert_eq!(ForgeKind::GitHub.cli_binary(), Some("gh"));

        assert_eq!(ForgeKind::GitLab.label(), "GitLab");
        assert_eq!(ForgeKind::GitLab.cli_binary(), Some("glab"));

        assert_eq!(ForgeKind::Bitbucket.label(), "Bitbucket");
        assert_eq!(ForgeKind::Bitbucket.cli_binary(), None);

        assert_eq!(ForgeKind::Forgejo.label(), "Forgejo");
        assert_eq!(ForgeKind::Forgejo.cli_binary(), Some("tea"));

        assert_eq!(ForgeKind::Unknown.label(), "Unknown");
        assert_eq!(ForgeKind::Unknown.cli_binary(), None);
    }

    #[test]
    fn detects_forges_from_ssh_and_https_urls() {
        // GitHub
        assert_eq!(
            detect_forge_from_url("git@github.com:org/repo.git"),
            ForgeKind::GitHub
        );
        assert_eq!(
            detect_forge_from_url("https://github.com/org/repo.git"),
            ForgeKind::GitHub
        );
        assert_eq!(
            detect_forge_from_url("ssh://git@github.com/org/repo.git"),
            ForgeKind::GitHub
        );
        assert_eq!(
            detect_forge_from_url("https://github.enterprise.corp/org/repo"),
            ForgeKind::GitHub
        );

        // GitLab & self-hosted GitLab
        assert_eq!(
            detect_forge_from_url("git@gitlab.com:org/repo.git"),
            ForgeKind::GitLab
        );
        assert_eq!(
            detect_forge_from_url("https://gitlab.com/group/subgroup/repo.git"),
            ForgeKind::GitLab
        );
        assert_eq!(
            detect_forge_from_url("https://gitlab.example.com/org/repo.git"),
            ForgeKind::GitLab
        );
        assert_eq!(
            detect_forge_from_url("git@gitlab.internal.corp:team/service.git"),
            ForgeKind::GitLab
        );

        // Bitbucket
        assert_eq!(
            detect_forge_from_url("git@bitbucket.org:org/repo.git"),
            ForgeKind::Bitbucket
        );
        assert_eq!(
            detect_forge_from_url("https://user@bitbucket.org/org/repo.git"),
            ForgeKind::Bitbucket
        );

        // Codeberg / Forgejo
        assert_eq!(
            detect_forge_from_url("ssh://git@codeberg.org/org/repo.git"),
            ForgeKind::Forgejo
        );
        assert_eq!(
            detect_forge_from_url("https://codeberg.org/org/repo.git"),
            ForgeKind::Forgejo
        );
        assert_eq!(
            detect_forge_from_url("https://forgejo.example.org/org/repo.git"),
            ForgeKind::Forgejo
        );
        assert_eq!(
            detect_forge_from_url("git@forgejo.myhost.dev:org/repo.git"),
            ForgeKind::Forgejo
        );

        // Unknown & local paths (path containing 'github' must not false-positive)
        assert_eq!(
            detect_forge_from_url("https://example.com/github/repo.git"),
            ForgeKind::Unknown
        );
        assert_eq!(
            detect_forge_from_url("file:///tmp/github-mirror/repo.git"),
            ForgeKind::Unknown
        );
        assert_eq!(detect_forge_from_url(""), ForgeKind::Unknown);
    }

    #[test]
    fn parses_gh_pr_list_json() {
        let raw = r#"[
            {
                "number": 101,
                "title": "Add multi-forge support",
                "state": "OPEN",
                "url": "https://github.com/athena/app/pull/101",
                "headRefName": "feat/multi-forge",
                "baseRefName": "main",
                "reviewDecision": "APPROVED"
            },
            {
                "number": 102,
                "title": "WIP refactor",
                "state": "OPEN",
                "url": "https://github.com/athena/app/pull/102",
                "headRefName": "chore/refactor",
                "baseRefName": "main",
                "reviewDecision": ""
            }
        ]"#;

        let prs = parse_gh_pr_list_json(raw).unwrap();
        assert_eq!(prs.len(), 2);

        assert_eq!(prs[0].number, 101);
        assert_eq!(prs[0].title, "Add multi-forge support");
        assert_eq!(prs[0].state, "OPEN");
        assert_eq!(prs[0].url, "https://github.com/athena/app/pull/101");
        assert_eq!(prs[0].head_branch, "feat/multi-forge");
        assert_eq!(prs[0].base_branch, "main");
        assert_eq!(prs[0].review_decision.as_deref(), Some("APPROVED"));
        assert_eq!(prs[0].checks_summary, "no checks");
        assert_eq!(prs[0].forge, ForgeKind::GitHub);

        assert_eq!(prs[1].number, 102);
        assert_eq!(prs[1].review_decision, None);
    }

    #[test]
    fn parses_gh_pr_view_json_with_status_check_rollup() {
        let raw = r#"{
            "number": 42,
            "title": "Upgrade git forge manager",
            "state": "OPEN",
            "url": "https://github.com/athena/app/pull/42",
            "headRefName": "feat/forge",
            "baseRefName": "main",
            "reviewDecision": "REVIEW_REQUIRED",
            "statusCheckRollup": [
                {
                    "__typename": "CheckRun",
                    "name": "cargo test",
                    "status": "COMPLETED",
                    "conclusion": "SUCCESS"
                },
                {
                    "__typename": "CheckRun",
                    "name": "clippy",
                    "status": "COMPLETED",
                    "conclusion": "FAILURE"
                },
                {
                    "__typename": "CheckRun",
                    "name": "build-macos",
                    "status": "IN_PROGRESS",
                    "conclusion": ""
                },
                {
                    "__typename": "StatusContext",
                    "context": "ci/deploy-preview",
                    "state": "SUCCESS"
                },
                {
                    "__typename": "StatusContext",
                    "context": "ci/security",
                    "state": "PENDING"
                },
                {
                    "__typename": "StatusContext",
                    "context": "ci/lint",
                    "state": "ERROR"
                }
            ]
        }"#;

        let pr = parse_gh_pr_view_json(raw).unwrap();
        assert_eq!(pr.number, 42);
        assert_eq!(pr.title, "Upgrade git forge manager");
        assert_eq!(pr.state, "OPEN");
        assert_eq!(pr.head_branch, "feat/forge");
        assert_eq!(pr.base_branch, "main");
        assert_eq!(pr.review_decision.as_deref(), Some("REVIEW_REQUIRED"));
        assert_eq!(pr.checks_summary, "2 passed, 2 failed, 2 pending");
        assert_eq!(pr.forge, ForgeKind::GitHub);
    }

    #[test]
    fn parses_gh_pr_view_json_with_empty_or_all_passing_checks() {
        let all_pass = r#"{
            "number": 7,
            "title": "Clean PR",
            "state": "MERGED",
            "url": "https://github.com/athena/app/pull/7",
            "headRefName": "fix/clean",
            "baseRefName": "main",
            "reviewDecision": null,
            "statusCheckRollup": [
                { "status": "COMPLETED", "conclusion": "SUCCESS" },
                { "status": "COMPLETED", "conclusion": "SKIPPED" }
            ]
        }"#;
        let pr = parse_gh_pr_view_json(all_pass).unwrap();
        assert_eq!(pr.checks_summary, "2 passed");
        assert_eq!(pr.review_decision, None);

        let no_checks = r#"{
            "number": 8,
            "title": "No CI",
            "state": "OPEN",
            "url": "https://github.com/athena/app/pull/8",
            "headRefName": "docs/readme",
            "baseRefName": "main",
            "statusCheckRollup": []
        }"#;
        let pr2 = parse_gh_pr_view_json(no_checks).unwrap();
        assert_eq!(pr2.checks_summary, "no checks");
    }

    #[test]
    fn parses_glab_mr_list_and_view_json() {
        let raw = r#"[
            {
                "iid": 15,
                "title": "GitLab feature",
                "state": "opened",
                "web_url": "https://gitlab.example.com/org/repo/-/merge_requests/15",
                "source_branch": "feat/gl",
                "target_branch": "main",
                "head_pipeline": { "status": "success" },
                "detailed_merge_status": "mergeable"
            }
        ]"#;
        let mrs = parse_glab_mr_list_json(raw).unwrap();
        assert_eq!(mrs.len(), 1);
        assert_eq!(mrs[0].number, 15);
        assert_eq!(mrs[0].state, "OPENED");
        assert_eq!(mrs[0].head_branch, "feat/gl");
        assert_eq!(mrs[0].base_branch, "main");
        assert_eq!(mrs[0].checks_summary, "1 passed");
        assert_eq!(mrs[0].review_decision.as_deref(), Some("mergeable"));
        assert_eq!(mrs[0].forge, ForgeKind::GitLab);
    }
}
