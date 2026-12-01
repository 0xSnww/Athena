use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AthenaProjectConfig {
    #[serde(default, alias = "defaultThreadEnvMode")]
    pub default_thread_env_mode: Option<String>,
    #[serde(default)]
    pub scripts: Vec<ProjectScript>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectScript {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, alias = "runOnWorktreeCreate")]
    pub run_on_worktree_create: bool,
    #[serde(default, alias = "asyncRun", alias = "async")]
    pub async_run: bool,
    #[serde(default, alias = "stopOnSettle")]
    pub stop_on_settle: bool,
    #[serde(default, alias = "runOnSettle")]
    pub run_on_settle: bool,
    #[serde(default, alias = "previewUrl")]
    pub preview_url: Option<String>,
    #[serde(default, alias = "autoOpenPreview")]
    pub auto_open_preview: bool,
}

impl AthenaProjectConfig {
    /// Loads repository configuration from `athena.json` at `repo_root`,
    /// falling back to `t3.json` if `athena.json` is not present.
    pub fn load_from_repo(repo_root: &Path) -> Option<AthenaProjectConfig> {
        for filename in ["athena.json", "t3.json"] {
            let candidate = repo_root.join(filename);
            if candidate.is_file() {
                let raw = std::fs::read_to_string(&candidate).ok()?;
                return serde_json::from_str::<AthenaProjectConfig>(&raw).ok();
            }
        }
        None
    }
}
