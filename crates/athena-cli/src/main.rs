use anyhow::{Context, Result, anyhow, bail};
use athena_agents::CliDetector;
use athena_automation::{AutomationAction, TriggerKind};
use athena_browser::DeviceEmulatorManager;
use athena_core::{
    ChatItem, ChatItemKind, ModelRef, PermissionMode, Project, Thread, default_username,
};
use athena_daemon::{
    AthenaDaemon, DaemonClient, DaemonConfig, DaemonEvent, DaemonRequest,
};
use athena_env::{
    Environment, EnvironmentHealth, EnvironmentKind, LoadBalancePolicy, LoadBalancer,
    TaskRequirements, discover_tailscale_nodes, load_user_ssh_hosts, ssh_entry_to_environment,
    tailscale_node_to_environment,
};
use athena_git::{ForgeManager, GitWorktreeManager};
use athena_mcp::{LocalDelegationRuntime, McpAuthConfig, McpServer};
use athena_store::{AthenaStore, StoredCheckpoint};
use athena_tui::AthenaTuiApp;
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(
    name = "athena",
    version,
    about = "Athena ADE — Terminal-only mode, headless daemon, MCP & orchestration CLI"
)]
struct Cli {
    /// Optional path to SQLite database (defaults to ~/.local/share/athena/athena.db)
    #[arg(long)]
    db: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch interactive terminal-only TUI mode
    Tui {
        /// Optional running AthenaDaemon URL (e.g. http://127.0.0.1:7337)
        #[arg(long)]
        daemon: Option<String>,
        /// Optional bearer token for authenticating with the daemon
        #[arg(long)]
        token: Option<String>,
    },
    /// Show projects, thread counts, installed agent CLIs, and usage meters
    Status {
        /// Optional running AthenaDaemon URL to query remotely instead of local SQLite
        #[arg(long)]
        daemon: Option<String>,
        /// Optional bearer token for authenticating with the daemon
        #[arg(long)]
        token: Option<String>,
    },
    /// List git worktrees for the current or specified repository
    Worktrees {
        #[arg(default_value = ".")]
        repo: PathBuf,
    },
    /// Show linked environments, discover Tailscale/SSH hosts, and preview Load Balancer routing
    Env {
        #[arg(long)]
        discover: bool,
    },
    /// List available iOS Simulators and Android emulators
    Devices,
    /// Show AGY Swarm worker roster and Teamwork Message Board
    Swarm,
    /// List configured automations and cron schedules
    Automations,
    /// Start the headless AthenaDaemon (HTTP + WebSocket RPC + embedded /mcp + 24/7 scheduler)
    Daemon {
        /// Socket address to bind the HTTP/WS/MCP server on
        #[arg(long, default_value = "127.0.0.1:7337")]
        bind: SocketAddr,
        /// Optional bearer token protecting /api/snapshot, /api/rpc, /api/preview/proxy, /mcp, and /ws
        #[arg(long)]
        token: Option<String>,
        /// Repository root path for worktrees, checkpoints, and MCP tools
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Run the built-in Athena MCP JSON-RPC 2.0 server over stdin/stdout
    Mcp {
        /// Repository root path for worktrees and MCP tools
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Invoke a single Athena MCP tool directly from the shell (ACP CLI fallback)
    McpCall {
        /// Athena MCP tool name (e.g. athena_orchestrator_capabilities, athena_delegate_task)
        tool: String,
        /// JSON arguments object, or '-' to read JSON from stdin (defaults to '{}')
        args_json: Option<String>,
        /// Repository root path for worktrees and MCP tools
        #[arg(long)]
        repo: Option<PathBuf>,
        /// Dispatch delegated subagents to live CLI harnesses instead of deterministic fallback
        #[arg(long)]
        live: bool,
    },
    /// Manage and interact with Athena conversation threads
    Thread {
        /// Optional running AthenaDaemon URL to query/control remotely instead of local SQLite
        #[arg(long, global = true)]
        daemon: Option<String>,
        /// Optional bearer token for authenticating with the daemon
        #[arg(long, global = true)]
        token: Option<String>,
        #[command(subcommand)]
        action: ThreadAction,
    },
    /// List hidden Git ref checkpoints stored for a thread
    Checkpoints {
        /// Thread ID whose checkpoints should be listed
        thread_id: String,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Search stored conversation transcripts and thread titles
    Search {
        /// Case-insensitive search query
        query: String,
        /// Optional project ID filter
        #[arg(long)]
        project: Option<String>,
        /// Maximum number of matches to return
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Multi-forge Pull/Merge Request inspection & creation (GitHub, GitLab, Bitbucket, Forgejo)
    Pr {
        #[command(subcommand)]
        action: PrAction,
    },
    /// Manage durable checkpointed workflows & approval gates
    Workflow {
        #[command(subcommand)]
        action: WorkflowAction,
    },
}

#[derive(Subcommand)]
enum PrAction {
    /// List open PRs/MRs on the detected forge
    List {
        #[arg(long)]
        repo: Option<PathBuf>,
        #[arg(long, default_value_t = 15)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show the current branch's PR/MR status & CI checks
    Status {
        #[arg(long)]
        repo: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Open a PR/MR on the detected forge
    Create {
        #[arg(long)]
        title: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        draft: bool,
        #[arg(long)]
        repo: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WorkflowAction {
    /// List persisted workflow runs
    List {
        #[arg(long)]
        json: bool,
    },
    /// Start a new durable workflow with an Approval Gate
    Start {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Approve or reject a workflow currently waiting at an Approval Gate
    Approve {
        run_id: String,
        choice: String,
        #[arg(long)]
        json: bool,
    },
    /// Cancel a workflow run
    Cancel {
        run_id: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ThreadAction {
    /// List threads across projects
    List {
        #[arg(long)]
        json: bool,
    },
    /// Start a new thread (optionally inside a fresh Git worktree)
    Start {
        /// Human-readable thread title
        title: String,
        /// Create an isolated `.athena-worktrees/<slug>` Git worktree
        #[arg(long)]
        worktree: bool,
        /// Base branch or commit ref when creating a worktree
        #[arg(long)]
        base: Option<String>,
        /// Model ID or display name from the catalog
        #[arg(long)]
        model: Option<String>,
        /// Permission mode (Supervised, Auto-accept edits, Auto, Full access)
        #[arg(long)]
        permission: Option<String>,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Send a prompt to a thread (use --wait to run synchronously and stream the response)
    Send {
        /// Target thread ID
        thread_id: String,
        /// Prompt text to dispatch
        prompt: String,
        /// Dispatch to live CLI harness / direct API instead of deterministic fallback
        #[arg(long)]
        live: bool,
        /// Wait for turn completion and print the full response
        #[arg(long)]
        wait: bool,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show thread metadata, timeline items, and checkpoints
    Show {
        /// Target thread ID
        thread_id: String,
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

fn default_db_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("athena")
        .join("athena.db")
}

fn resolve_repo_path(repo: Option<PathBuf>) -> PathBuf {
    repo.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn open_seeded_store(db_override: Option<PathBuf>) -> Result<AthenaStore> {
    let path = db_override.unwrap_or_else(default_db_path);
    let store = AthenaStore::open(path)?;
    let cwd = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string();
    store.seed_demo_workspace_if_empty(&cwd)?;
    Ok(store)
}

fn resolve_model_ref(spec: Option<&str>) -> ModelRef {
    let catalog = ModelRef::default_catalog();
    let Some(raw) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return catalog.into_iter().next().expect("catalog not empty");
    };
    let lower = raw.to_ascii_lowercase();
    if let Some(found) = catalog.iter().find(|m| {
        m.model_id.eq_ignore_ascii_case(raw) || m.display_name.eq_ignore_ascii_case(raw)
    }) {
        return found.clone();
    }
    if let Some(found) = catalog.iter().find(|m| {
        m.model_id.to_ascii_lowercase().contains(&lower)
            || m.display_name.to_ascii_lowercase().contains(&lower)
    }) {
        return found.clone();
    }
    let mut fallback = catalog.into_iter().next().expect("catalog not empty");
    fallback.model_id = raw.to_string();
    fallback.display_name = raw.to_string();
    fallback
}

fn start_thread_in_store(
    store: &AthenaStore,
    repo_root: &PathBuf,
    title: String,
    worktree: bool,
    base: Option<String>,
    model: Option<String>,
    permission: Option<String>,
) -> Result<Thread> {
    let title = title.trim().to_string();
    if title.is_empty() {
        bail!("Thread title cannot be empty");
    }

    let project = match store.list_projects()?.into_iter().next() {
        Some(p) => p,
        None => {
            let p = Project::new(
                "Workspace",
                repo_root.to_string_lossy().to_string(),
                "main",
            );
            store.upsert_project(&p)?;
            p
        }
    };

    let model_ref = resolve_model_ref(model.as_deref());
    let mut thread = Thread::new(project.id, title.clone(), model_ref, "env-local");
    if let Some(perm) = permission {
        thread.permission_mode = PermissionMode::from_label(&perm);
    }

    if worktree {
        let wt = GitWorktreeManager::create_chat_worktree(repo_root, &title, base.as_deref())
            .context("creating isolated git worktree for thread")?;
        thread.worktree_path = Some(wt.path);
        thread.worktree_branch = wt.branch;
    }

    store.upsert_thread(&thread)?;
    Ok(thread)
}

async fn run_thread_send(
    store: AthenaStore,
    repo_root: PathBuf,
    thread_id: String,
    prompt: String,
    live: bool,
    wait: bool,
    json_out: bool,
) -> Result<()> {
    if store.get_thread(&thread_id)?.is_none() {
        bail!("Thread not found: {thread_id}");
    }

    if !wait {
        let mcp = McpServer::new(store, repo_root, McpAuthConfig::default());
        let resp = mcp
            .handle_json_rpc(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "athena_thread_send",
                    "arguments": {
                        "thread_id": thread_id,
                        "prompt": prompt,
                        "mode": "queue"
                    }
                }
            }))
            .await;
        let is_err = resp["result"]["isError"].as_bool().unwrap_or(true);
        if is_err {
            let msg = resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("Failed to queue prompt");
            bail!("{msg}");
        }
        if json_out {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "thread_id": thread_id,
                    "status": "queued",
                    "prompt": prompt,
                }))?
            );
        } else {
            println!(
                "Queued prompt for thread {thread_id} (use --wait to run synchronously and stream the reply)."
            );
        }
        return Ok(());
    }

    let config = DaemonConfig {
        repo_root,
        enable_scheduler: false,
        ..DaemonConfig::default()
    };
    let daemon = AthenaDaemon::new(store, config)?;
    let mut rx = daemon.subscribe_events();
    daemon
        .send_turn(thread_id.clone(), prompt, None, live)
        .await?;

    let mut last_checkpoint: Option<String> = None;
    let final_text = loop {
        match rx.recv().await {
            Ok(DaemonEvent::TextDelta {
                thread_id: tid,
                delta,
            }) if tid == thread_id => {
                if !json_out {
                    print!("{delta}");
                    let _ = std::io::stdout().flush();
                }
            }
            Ok(DaemonEvent::CheckpointCaptured {
                thread_id: tid,
                git_ref,
                ..
            }) if tid == thread_id => {
                last_checkpoint = Some(git_ref);
            }
            Ok(DaemonEvent::TurnCompleted {
                thread_id: tid,
                full_text,
            }) if tid == thread_id => {
                break full_text;
            }
            Ok(DaemonEvent::UsageLimit {
                thread_id: tid,
                reset_at,
                message,
            }) if tid == thread_id => {
                let reset_note = reset_at
                    .as_deref()
                    .map(|ts| format!(" (resets at {ts})"))
                    .unwrap_or_default();
                return Err(anyhow!("Usage limit reached{reset_note}: {message}"));
            }
            Ok(DaemonEvent::TurnError {
                thread_id: tid,
                error,
            }) if tid == thread_id => {
                return Err(anyhow!("Turn failed: {error}"));
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                bail!("Daemon event stream closed before turn completed");
            }
        }
    };

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "thread_id": thread_id,
                "status": "completed",
                "text": final_text,
                "checkpoint_ref": last_checkpoint,
            }))?
        );
    } else {
        println!();
    }
    Ok(())
}

fn parse_mcp_call_arguments(args_json: Option<&str>) -> Result<Value> {
    let raw = match args_json {
        Some("-") => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .context("reading MCP arguments JSON from stdin")?;
            buf
        }
        Some(s) => s.to_string(),
        None => "{}".to_string(),
    };
    let trimmed = raw.trim();
    let effective = if trimmed.is_empty() { "{}" } else { trimmed };
    let parsed: Value = serde_json::from_str(effective)
        .with_context(|| format!("parsing MCP arguments JSON: {effective}"))?;
    if !parsed.is_object() {
        bail!("MCP tool arguments must be a JSON object (e.g. '{{\"key\":\"value\"}}')");
    }
    Ok(parsed)
}

async fn run_mcp_call(
    store: AthenaStore,
    repo_root: PathBuf,
    tool: &str,
    args_json: Option<&str>,
    use_live_cli: bool,
) -> Result<Value> {
    let arguments = parse_mcp_call_arguments(args_json)?;
    let delegation = LocalDelegationRuntime::new(
        store.clone(),
        repo_root.clone(),
        None,
        None,
        use_live_cli,
    );
    let server = McpServer::new(store, repo_root, McpAuthConfig::default())
        .with_delegation(Arc::new(delegation));

    let resp = server
        .handle_json_rpc(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": arguments,
            }
        }))
        .await;

    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("MCP JSON-RPC error");
        bail!("{msg}");
    }

    let result = resp
        .get("result")
        .ok_or_else(|| anyhow!("Malformed MCP response: missing 'result'"))?;
    let is_error = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let text = result
        .get("content")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("text"))
        .and_then(|t| t.as_str())
        .unwrap_or("");

    if is_error {
        bail!("{text}");
    }

    let parsed = serde_json::from_str::<Value>(text)
        .unwrap_or_else(|_| Value::String(text.to_string()));
    Ok(parsed)
}

async fn run_remote_status(daemon_url: &str, token: Option<String>) -> Result<()> {
    let client = DaemonClient::new(daemon_url, token);
    let health = client.health().await?;
    let snap = client.snapshot().await?;

    println!("=== Athena ADE Status (Daemon: {}) ===", client.base_url);
    println!(
        "Health: {} | Host: {} | Version: {} | MCP={} Checkpoints={} ACP={}",
        health.status,
        health.capabilities.host_name,
        health.capabilities.version,
        health.capabilities.mcp_enabled,
        health.capabilities.checkpoints_enabled,
        health.capabilities.acp_enabled,
    );
    println!("Recovery: {}", snap.recovery_report_summary);
    println!(
        "Projects: {} | Threads: {} | Environments: {} | Automations: {}",
        snap.projects.len(),
        snap.threads.len(),
        snap.environments.len(),
        snap.automations.len(),
    );
    for t in &snap.threads {
        println!(
            "  • [{}] {} · {} ({}%) · branch={}",
            t.status.label(),
            t.title,
            t.active_model.display_name,
            t.context.percentage(),
            t.worktree_branch.as_deref().unwrap_or("main")
        );
    }
    Ok(())
}

async fn run_remote_thread_action(
    daemon_url: &str,
    token: Option<String>,
    action: ThreadAction,
) -> Result<()> {
    let client = DaemonClient::new(daemon_url, token);
    match action {
        ThreadAction::List { json: json_out } => {
            let val = client
                .rpc(&DaemonRequest::ListThreads { project_id: None })
                .await?;
            let threads: Vec<Thread> = serde_json::from_value(val)?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&threads)?);
            } else {
                println!("=== Remote Threads ({}) ===", threads.len());
                for t in &threads {
                    println!(
                        "  • {}  [{}] {} · {} · perm={} · branch={}",
                        t.id,
                        t.status.label(),
                        t.title,
                        t.active_model.display_name,
                        t.permission_mode.short_label(),
                        t.worktree_branch.as_deref().unwrap_or("main")
                    );
                }
            }
        }
        ThreadAction::Start {
            title,
            worktree,
            base,
            model: _,
            permission,
            json: json_out,
        } => {
            let snap = client.snapshot().await?;
            let project_id = snap
                .projects
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "proj-default".to_string());
            let perm_mode = permission.as_deref().map(PermissionMode::from_label);
            let val = client
                .rpc(&DaemonRequest::CreateThread {
                    project_id,
                    title,
                    create_worktree: worktree,
                    base_branch: base,
                    permission_mode: perm_mode,
                })
                .await?;
            let thread: Thread = serde_json::from_value(val)?;
            if json_out {
                println!("{}", serde_json::to_string_pretty(&thread)?);
            } else {
                println!("Created remote thread {}", thread.id);
                println!("  Title      : {}", thread.title);
                println!("  Model      : {}", thread.active_model.display_name);
                println!("  Permission : {}", thread.permission_mode.label());
                if let Some(ref br) = thread.worktree_branch {
                    println!(
                        "  Worktree   : {} ({})",
                        br,
                        thread.worktree_path.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        ThreadAction::Send {
            thread_id,
            prompt,
            live,
            wait,
            json: json_out,
        } => {
            if !wait {
                let res = client
                    .rpc(&DaemonRequest::SendTurn {
                        thread_id: thread_id.clone(),
                        prompt,
                        permission_mode: None,
                        use_live_cli: live,
                    })
                    .await?;
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Started turn on remote thread {thread_id} (use --wait to stream the reply)."
                    );
                }
                return Ok(());
            }

            let mut rx = client.subscribe_events().await?;
            client
                .rpc(&DaemonRequest::SendTurn {
                    thread_id: thread_id.clone(),
                    prompt,
                    permission_mode: None,
                    use_live_cli: live,
                })
                .await?;

            let mut last_checkpoint: Option<String> = None;
            let final_text = loop {
                match rx.recv().await {
                    Some(DaemonEvent::TextDelta {
                        thread_id: tid,
                        delta,
                    }) if tid == thread_id => {
                        if !json_out {
                            print!("{delta}");
                            let _ = std::io::stdout().flush();
                        }
                    }
                    Some(DaemonEvent::CheckpointCaptured {
                        thread_id: tid,
                        git_ref,
                        ..
                    }) if tid == thread_id => {
                        last_checkpoint = Some(git_ref);
                    }
                    Some(DaemonEvent::TurnCompleted {
                        thread_id: tid,
                        full_text,
                    }) if tid == thread_id => {
                        break full_text;
                    }
                    Some(DaemonEvent::UsageLimit {
                        thread_id: tid,
                        reset_at,
                        message,
                    }) if tid == thread_id => {
                        let reset_note = reset_at
                            .as_deref()
                            .map(|ts| format!(" (resets at {ts})"))
                            .unwrap_or_default();
                        return Err(anyhow!("Usage limit reached{reset_note}: {message}"));
                    }
                    Some(DaemonEvent::TurnError {
                        thread_id: tid,
                        error,
                    }) if tid == thread_id => {
                        return Err(anyhow!("Turn failed: {error}"));
                    }
                    Some(_) => {}
                    None => bail!("Remote daemon WebSocket stream closed before turn completed"),
                }
            };

            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "thread_id": thread_id,
                        "status": "completed",
                        "text": final_text,
                        "checkpoint_ref": last_checkpoint,
                    }))?
                );
            } else {
                println!();
            }
        }
        ThreadAction::Show {
            thread_id,
            json: json_out,
        } => {
            let threads_val = client
                .rpc(&DaemonRequest::ListThreads { project_id: None })
                .await?;
            let threads: Vec<Thread> = serde_json::from_value(threads_val)?;
            let thread = threads
                .into_iter()
                .find(|t| t.id == thread_id)
                .ok_or_else(|| anyhow!("Remote thread not found: {thread_id}"))?;
            let items: Vec<ChatItem> = serde_json::from_value(
                client
                    .rpc(&DaemonRequest::GetThreadItems {
                        thread_id: thread_id.clone(),
                    })
                    .await?,
            )?;
            let checkpoints: Vec<StoredCheckpoint> = serde_json::from_value(
                client
                    .rpc(&DaemonRequest::ListCheckpoints {
                        thread_id: thread_id.clone(),
                    })
                    .await?,
            )?;

            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "thread": thread,
                        "items": items,
                        "checkpoints": checkpoints,
                    }))?
                );
            } else {
                println!("=== Remote Thread {} ===", thread.id);
                println!("  Title      : {}", thread.title);
                println!("  Status     : {}", thread.status.label());
                println!("  Model      : {}", thread.active_model.display_name);
                println!("  Permission : {}", thread.permission_mode.label());
                println!(
                    "  Branch     : {}",
                    thread.worktree_branch.as_deref().unwrap_or("main")
                );
                println!("\nTimeline ({} items):", items.len());
                for item in &items {
                    let summary = format_chat_item_summary(&item.kind);
                    println!("  #{:<3} {summary}", item.seq);
                }
                if !checkpoints.is_empty() {
                    println!("\nCheckpoints ({}):", checkpoints.len());
                    for cp in &checkpoints {
                        println!(
                            "  • turn #{}  {}  ({} files, rolled_back={})",
                            cp.turn_seq,
                            cp.git_ref,
                            cp.files_changed.len(),
                            cp.rolled_back
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let command = cli.command.unwrap_or(Commands::Status {
        daemon: None,
        token: None,
    });

    // Handle remote-daemon commands directly without opening/seeding a local SQLite DB.
    match &command {
        Commands::Tui {
            daemon: Some(url),
            token,
        } => {
            let store = match cli.db {
                Some(path) => AthenaStore::open(path)?,
                None => AthenaStore::open_in_memory()?,
            };
            let client = DaemonClient::new(url.clone(), token.clone());
            let mut app = AthenaTuiApp::with_remote_daemon(store, client);
            app.run()?;
            return Ok(());
        }
        Commands::Status {
            daemon: Some(url),
            token,
        } => {
            return run_remote_status(url, token.clone()).await;
        }
        Commands::Thread {
            daemon: Some(_), ..
        } => {
            if let Commands::Thread {
                daemon: Some(url),
                token,
                action,
            } = command
            {
                return run_remote_thread_action(&url, token, action).await;
            }
            unreachable!()
        }
        _ => {}
    }

    let store = open_seeded_store(cli.db)?;

    match command {
        Commands::Tui { .. } => {
            let mut app = AthenaTuiApp::new(store);
            app.run()?;
        }
        Commands::Status { .. } => {
            let projects = store.list_projects()?;
            let threads = store.list_threads(None)?;
            let meters = store.list_usage_meters()?;
            let clis = CliDetector::detect_all();

            println!("=== Athena ADE Status ===");
            println!("Projects: {} | Threads: {}", projects.len(), threads.len());
            for t in &threads {
                println!(
                    "  • [{}] {} · {} ({}%) · branch={}",
                    t.status.label(),
                    t.title,
                    t.active_model.display_name,
                    t.context.percentage(),
                    t.worktree_branch.as_deref().unwrap_or("main")
                );
            }

            println!("\nDetected Agent CLIs:");
            for c in clis {
                println!(
                    "  • {:<8} installed={} version={}",
                    c.binary,
                    c.installed,
                    c.version.as_deref().unwrap_or("-")
                );
            }

            println!("\nUsage Meters:");
            for m in meters {
                println!(
                    "  • {:<12} {:>5.1}% ({}/{}) ${:.2} [{}]",
                    m.label,
                    m.percentage(),
                    m.tokens_used,
                    m.tokens_limit,
                    m.cost_usd,
                    m.window_label
                );
            }
        }
        Commands::Worktrees { repo } => {
            let list = GitWorktreeManager::list_worktrees(&repo)?;
            println!("=== Git Worktrees ({}) ===", repo.display());
            for wt in list {
                println!(
                    "  • {}  [branch: {}]",
                    wt.path,
                    wt.branch.as_deref().unwrap_or("detached")
                );
            }
        }
        Commands::Env { discover } => {
            let stored = store.list_environments()?;
            let mut envs: Vec<Environment> = stored
                .into_iter()
                .map(|s| Environment {
                    id: s.id,
                    name: s.name,
                    kind: match s.kind.as_str() {
                        "Tailscale" => EnvironmentKind::Tailscale,
                        "Ssh" => EnvironmentKind::Ssh,
                        "RemoteDaemon" => EnvironmentKind::RemoteDaemon,
                        _ => EnvironmentKind::Local,
                    },
                    host: s.host,
                    port: s.port,
                    user: s.user,
                    tags: s.tags,
                    health: EnvironmentHealth {
                        online: s.online,
                        cpu_pct: s.cpu_pct,
                        mem_pct: s.mem_pct,
                        active_agents: s.active_agents,
                        latency_ms: s.latency_ms,
                    },
                    pinned_project_id: s.pinned_project_id,
                })
                .collect();

            if discover {
                for ssh in load_user_ssh_hosts() {
                    let e = ssh_entry_to_environment(&ssh);
                    if !envs.iter().any(|x| x.name == e.name) {
                        envs.push(e);
                    }
                }
                if let Ok(nodes) = discover_tailscale_nodes() {
                    let user = default_username();
                    for n in nodes {
                        let e = tailscale_node_to_environment(&n, &user);
                        if !envs.iter().any(|x| x.host == e.host) {
                            envs.push(e);
                        }
                    }
                }
            }

            println!("=== Linked Environments ({}) ===", envs.len());
            for e in &envs {
                println!(
                    "  {} {:<22} [{:<9}] {}@{}:{}  cpu={:.0}% agents={} rtt={}ms",
                    if e.health.online { "●" } else { "○" },
                    e.name,
                    e.kind.label(),
                    e.user,
                    e.host,
                    e.port,
                    e.health.cpu_pct,
                    e.health.active_agents,
                    e.health.latency_ms
                );
            }

            if let Some(decision) = LoadBalancer::select_environment(
                &envs,
                LoadBalancePolicy::LeastLoaded,
                &TaskRequirements::default(),
            ) {
                println!("\nLoad Balancer Recommendation: {}", decision.rationale);
            }
        }
        Commands::Devices => {
            let devices = DeviceEmulatorManager::list_all();
            println!("=== Emulators & Simulators ({}) ===", devices.len());
            for d in devices.iter().take(25) {
                println!(
                    "  • [{:?}] {} ({}) — {}",
                    d.platform, d.name, d.runtime, d.state
                );
            }
        }
        Commands::Swarm => {
            let workers = store.list_swarm_workers()?;
            let posts = store.list_teamwork_posts()?;
            println!("=== AGY Swarm Roster ({}) ===", workers.len());
            for w in workers {
                println!(
                    "  • @{} [{}] ({} · {}) — {}",
                    w.name, w.state, w.model, w.workspace, w.brief
                );
            }
            println!("\n=== Teamwork Message Board ({}) ===", posts.len());
            for p in posts {
                println!(
                    "  • [{}] @{}: {}",
                    p.group_tag.as_deref().unwrap_or("general"),
                    p.author,
                    p.body
                );
            }
        }
        Commands::Automations => {
            let autos = store.list_automations()?;
            println!("=== Automations ({}) ===", autos.len());
            for a in autos {
                let trigger = TriggerKind::from_parts(&a.trigger_kind, &a.schedule_expr);
                let action = AutomationAction::from_parts(&a.action_kind, &a.action_payload);
                println!(
                    "  • [{}] {} ({:?}) -> {:?}",
                    if a.enabled { "ON" } else { "OFF" },
                    a.name,
                    trigger,
                    action
                );
            }
        }
        Commands::Daemon { bind, token, repo } => {
            let repo_root = resolve_repo_path(repo);
            let auth_enabled = token.as_deref().is_some_and(|t| !t.is_empty());
            let config = DaemonConfig {
                bind_addr: bind,
                repo_root: repo_root.clone(),
                bearer_token: token,
                max_permission_mode: PermissionMode::FullAccess,
                enable_scheduler: true,
                preview_bridge: None,
                use_live_cli: false,
            };
            let daemon = AthenaDaemon::new(store, config)?;
            let recovery = daemon.recovery_report_summary.clone();
            let handle = daemon.start().await?;

            println!("=== Athena ADE Headless Daemon ===");
            println!("  Listening : {}", handle.base_url());
            println!("  WebSocket : {}", handle.ws_url());
            println!("  MCP JSON  : {}", handle.mcp_url());
            println!("  Preview   : {}/api/preview/proxy", handle.base_url());
            println!("  Repo Root : {}", repo_root.display());
            println!(
                "  Auth      : {}",
                if auth_enabled {
                    "Bearer token enabled"
                } else {
                    "Open (localhost)"
                }
            );
            println!("  Scheduler : 24/7 AutomationScheduler enabled (30s tick)");
            println!("  Recovery  : {recovery}");
            println!("Press Ctrl+C to stop.");

            handle.wait_until_ctrl_c().await?;
        }
        Commands::Mcp { repo } => {
            let repo_root = resolve_repo_path(repo);
            let delegation = LocalDelegationRuntime::new(
                store.clone(),
                repo_root.clone(),
                None,
                None,
                false,
            );
            let server = McpServer::new(store, repo_root, McpAuthConfig::default())
                .with_delegation(Arc::new(delegation));
            server.serve_stdio().await?;
        }
        Commands::McpCall {
            tool,
            args_json,
            repo,
            live,
        } => {
            let repo_root = resolve_repo_path(repo);
            let output =
                run_mcp_call(store, repo_root, &tool, args_json.as_deref(), live).await?;
            println!("{}", serde_json::to_string_pretty(&output)?);
        }
        Commands::Thread { action, .. } => match action {
            ThreadAction::List { json: json_out } => {
                let threads = store.list_threads(None)?;
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&threads)?);
                } else {
                    println!("=== Threads ({}) ===", threads.len());
                    for t in &threads {
                        println!(
                            "  • {}  [{}] {} · {} · perm={} · branch={}",
                            t.id,
                            t.status.label(),
                            t.title,
                            t.active_model.display_name,
                            t.permission_mode.short_label(),
                            t.worktree_branch.as_deref().unwrap_or("main")
                        );
                    }
                }
            }
            ThreadAction::Start {
                title,
                worktree,
                base,
                model,
                permission,
                json: json_out,
            } => {
                let repo_root = resolve_repo_path(None);
                let thread = start_thread_in_store(
                    &store,
                    &repo_root,
                    title,
                    worktree,
                    base,
                    model,
                    permission,
                )?;
                if json_out {
                    println!("{}", serde_json::to_string_pretty(&thread)?);
                } else {
                    println!("Created thread {}", thread.id);
                    println!("  Title      : {}", thread.title);
                    println!("  Model      : {}", thread.active_model.display_name);
                    println!("  Permission : {}", thread.permission_mode.label());
                    if let Some(ref br) = thread.worktree_branch {
                        println!(
                            "  Worktree   : {} ({})",
                            br,
                            thread.worktree_path.as_deref().unwrap_or("-")
                        );
                    }
                }
            }
            ThreadAction::Send {
                thread_id,
                prompt,
                live,
                wait,
                json: json_out,
            } => {
                let repo_root = resolve_repo_path(None);
                run_thread_send(store, repo_root, thread_id, prompt, live, wait, json_out).await?;
            }
            ThreadAction::Show {
                thread_id,
                json: json_out,
            } => {
                let thread = store
                    .get_thread(&thread_id)?
                    .ok_or_else(|| anyhow!("Thread not found: {thread_id}"))?;
                let items = store.list_chat_items(&thread_id)?;
                let checkpoints = store.list_checkpoints(&thread_id)?;

                if json_out {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "thread": thread,
                            "items": items,
                            "checkpoints": checkpoints,
                        }))?
                    );
                } else {
                    println!("=== Thread {} ===", thread.id);
                    println!("  Title      : {}", thread.title);
                    println!("  Status     : {}", thread.status.label());
                    println!("  Model      : {}", thread.active_model.display_name);
                    println!("  Permission : {}", thread.permission_mode.label());
                    println!(
                        "  Branch     : {}",
                        thread.worktree_branch.as_deref().unwrap_or("main")
                    );
                    println!("\nTimeline ({} items):", items.len());
                    for item in &items {
                        let summary = format_chat_item_summary(&item.kind);
                        println!("  #{:<3} {summary}", item.seq);
                    }
                    if !checkpoints.is_empty() {
                        println!("\nCheckpoints ({}):", checkpoints.len());
                        for cp in &checkpoints {
                            println!(
                                "  • turn #{}  {}  ({} files, rolled_back={})",
                                cp.turn_seq,
                                cp.git_ref,
                                cp.files_changed.len(),
                                cp.rolled_back
                            );
                        }
                    }
                }
            }
        },
        Commands::Checkpoints {
            thread_id,
            json: json_out,
        } => {
            let checkpoints = store.list_checkpoints(&thread_id)?;
            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "thread_id": thread_id,
                        "count": checkpoints.len(),
                        "checkpoints": checkpoints,
                    }))?
                );
            } else {
                println!(
                    "=== Hidden Git Checkpoints for {} ({}) ===",
                    thread_id,
                    checkpoints.len()
                );
                if checkpoints.is_empty() {
                    println!("  (no checkpoints recorded yet)");
                }
                for cp in &checkpoints {
                    let files = if cp.files_changed.is_empty() {
                        "clean".to_string()
                    } else {
                        cp.files_changed.join(", ")
                    };
                    println!(
                        "  • turn #{:<3} {}  [rolled_back={}]  files: {}",
                        cp.turn_seq, cp.git_ref, cp.rolled_back, files
                    );
                }
            }
        }
        Commands::Search {
            query,
            project,
            limit,
            json: json_out,
        } => {
            let hits = store.search_transcripts(&query, project.as_deref(), limit)?;
            if json_out {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "query": query,
                        "count": hits.len(),
                        "hits": hits,
                    }))?
                );
            } else {
                println!("=== Transcript Search: '{}' ({} hits) ===", query, hits.len());
                if hits.is_empty() {
                    println!("  (no matching transcript messages)");
                }
                for hit in &hits {
                    println!(
                        "  • [{} #{}] ({}) {}",
                        hit.thread_title, hit.seq, hit.thread_id, hit.snippet
                    );
                }
            }
        }
        Commands::Pr { action } => match action {
            PrAction::List {
                repo,
                limit,
                json: json_out,
            } => {
                let dir = resolve_repo_path(repo);
                let forge = ForgeManager::detect_repo_forge(&dir);
                let prs = ForgeManager::list_prs(&dir, limit)?;
                if json_out {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "forge": forge.label(),
                            "count": prs.len(),
                            "pull_requests": prs,
                        }))?
                    );
                } else {
                    println!("=== {} Pull/Merge Requests ({}) ===", forge.label(), prs.len());
                    for pr in &prs {
                        println!(
                            "  • #{} [{}] {} ({} -> {})  {}",
                            pr.number, pr.state, pr.title, pr.head_branch, pr.base_branch, pr.url
                        );
                    }
                }
            }
            PrAction::Status {
                repo,
                json: json_out,
            } => {
                let dir = resolve_repo_path(repo);
                let forge = ForgeManager::detect_repo_forge(&dir);
                let pr = ForgeManager::current_branch_pr_status(&dir)?;
                if json_out {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "forge": forge.label(),
                            "pull_request": pr,
                        }))?
                    );
                } else if let Some(pr) = pr {
                    println!(
                        "{} #{} [{}] — {}",
                        pr.forge.label(),
                        pr.number,
                        pr.state,
                        pr.title
                    );
                    println!("  URL    : {}", pr.url);
                    println!("  Branch : {} -> {}", pr.head_branch, pr.base_branch);
                    if !pr.checks_summary.is_empty() {
                        println!("  Checks : {}", pr.checks_summary);
                    }
                } else {
                    println!("No open {} PR/MR found for current branch.", forge.label());
                }
            }
            PrAction::Create {
                title,
                body,
                base,
                draft,
                repo,
                json: json_out,
            } => {
                let dir = resolve_repo_path(repo);
                let forge = ForgeManager::detect_repo_forge(&dir);
                let url = ForgeManager::create_pr(
                    &dir,
                    &title,
                    body.as_deref().unwrap_or("Created via Athena CLI."),
                    base.as_deref(),
                    draft,
                )?;
                if json_out {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "forge": forge.label(),
                            "url": url,
                        }))?
                    );
                } else {
                    println!("Opened {} PR/MR: {url}", forge.label());
                }
            }
        },
        Commands::Workflow { action } => {
            let repo_root = resolve_repo_path(None);
            let (tool, args_val, print_json) = match action {
                WorkflowAction::List { json } => ("athena_workflow_list", json!({}), json),
                WorkflowAction::Start { name, json } => (
                    "athena_workflow_start",
                    json!({ "name": name }),
                    json,
                ),
                WorkflowAction::Approve {
                    run_id,
                    choice,
                    json,
                } => (
                    "athena_workflow_approve",
                    json!({ "run_id": run_id, "choice": choice }),
                    json,
                ),
                WorkflowAction::Cancel { run_id, json } => (
                    "athena_workflow_cancel",
                    json!({ "run_id": run_id }),
                    json,
                ),
            };
            let args_str = args_val.to_string();
            let out = run_mcp_call(store, repo_root, tool, Some(&args_str), false).await?;
            if print_json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("{}", serde_json::to_string_pretty(&out)?);
            }
        }
    }

    Ok(())
}

fn format_chat_item_summary(kind: &ChatItemKind) -> String {
    match kind {
        ChatItemKind::UserMessage { text } => format!("[User] {text}"),
        ChatItemKind::AssistantMessage {
            text,
            model_display,
            ..
        } => format!("[Assistant · {model_display}] {text}"),
        ChatItemKind::ModelSwitch {
            from_model,
            to_model,
            ..
        } => format!("[ModelSwitch] {from_model} -> {to_model}"),
        ChatItemKind::ContextHandoff { packet } => format!("[Handoff] {}", packet.goal),
        ChatItemKind::TerminalProgress { progress } => {
            format!("[Build] `{}` -> {:?}", progress.command, progress.state)
        }
        ChatItemKind::SubagentEvent {
            role,
            status,
            summary,
            ..
        } => format!("[Subagent · {role}] ({status}) {summary}"),
        ChatItemKind::DesignAnnotation {
            selector,
            attribute_name,
            note,
            ..
        } => format!("[Design] {selector} [{attribute_name}]: {note}"),
        ChatItemKind::ToolCall {
            tool_name,
            summary,
            status,
        } => format!("[Tool · {tool_name}] ({status}) {summary}"),
        ChatItemKind::ApprovalRequest {
            tool_name,
            summary,
            decision,
            ..
        } => format!(
            "[Approval · {tool_name}] ({}) {summary}",
            decision.label()
        ),
        ChatItemKind::Checkpoint {
            checkpoint_ref,
            files_changed,
            rolled_back,
            ..
        } => format!(
            "[Checkpoint] {checkpoint_ref} ({} files, rolled_back={rolled_back})",
            files_changed.len()
        ),
        ChatItemKind::ReviewComment {
            file_path,
            start_line,
            end_line,
            comment,
        } => format!("[Review] {file_path}:{start_line}-{end_line}: {comment}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_all_new_and_existing_subcommands() {
        let daemon = Cli::try_parse_from([
            "athena",
            "daemon",
            "--bind",
            "127.0.0.1:9001",
            "--token",
            "sec",
            "--repo",
            "/tmp/repo",
        ])
        .unwrap();
        match daemon.command.unwrap() {
            Commands::Daemon { bind, token, repo } => {
                assert_eq!(bind.port(), 9001);
                assert_eq!(token.as_deref(), Some("sec"));
                assert_eq!(repo, Some(PathBuf::from("/tmp/repo")));
            }
            _ => panic!("expected Daemon"),
        }

        let mcp = Cli::try_parse_from(["athena", "mcp", "--repo", "/tmp/r"]).unwrap();
        assert!(matches!(mcp.command, Some(Commands::Mcp { .. })));

        let start = Cli::try_parse_from([
            "athena",
            "thread",
            "start",
            "Fix bug",
            "--worktree",
            "--base",
            "main",
            "--model",
            "claude-sonnet-4-5",
            "--permission",
            "Supervised",
            "--json",
        ])
        .unwrap();
        assert!(matches!(
            start.command,
            Some(Commands::Thread {
                action: ThreadAction::Start {
                    worktree: true,
                    json: true,
                    ..
                },
                ..
            })
        ));

        let send = Cli::try_parse_from([
            "athena",
            "thread",
            "send",
            "t-123",
            "Hello world",
            "--live",
            "--wait",
            "--json",
        ])
        .unwrap();
        assert!(matches!(
            send.command,
            Some(Commands::Thread {
                action: ThreadAction::Send {
                    live: true,
                    wait: true,
                    json: true,
                    ..
                },
                ..
            })
        ));

        let cps = Cli::try_parse_from(["athena", "checkpoints", "t-123", "--json"]).unwrap();
        assert!(matches!(
            cps.command,
            Some(Commands::Checkpoints { json: true, .. })
        ));

        let mcp_call_default =
            Cli::try_parse_from(["athena", "mcp-call", "athena_orchestrator_capabilities"])
                .unwrap();
        match mcp_call_default.command.unwrap() {
            Commands::McpCall {
                tool,
                args_json,
                repo,
                live,
            } => {
                assert_eq!(tool, "athena_orchestrator_capabilities");
                assert_eq!(args_json, None);
                assert_eq!(repo, None);
                assert!(!live);
            }
            _ => panic!("expected McpCall"),
        }

        let mcp_call_args = Cli::try_parse_from([
            "athena",
            "mcp-call",
            "athena_thread_list",
            r#"{"status_filter":"active"}"#,
            "--repo",
            "/tmp/repo",
            "--live",
        ])
        .unwrap();
        match mcp_call_args.command.unwrap() {
            Commands::McpCall {
                tool,
                args_json,
                repo,
                live,
            } => {
                assert_eq!(tool, "athena_thread_list");
                assert_eq!(
                    args_json.as_deref(),
                    Some(r#"{"status_filter":"active"}"#)
                );
                assert_eq!(repo, Some(PathBuf::from("/tmp/repo")));
                assert!(live);
            }
            _ => panic!("expected McpCall"),
        }

        let mcp_call_stdin =
            Cli::try_parse_from(["athena", "mcp-call", "athena_thread_list", "-"]).unwrap();
        assert!(matches!(
            mcp_call_stdin.command,
            Some(Commands::McpCall {
                args_json: Some(ref s),
                ..
            }) if s == "-"
        ));

        let tui_remote = Cli::try_parse_from([
            "athena",
            "tui",
            "--daemon",
            "http://127.0.0.1:7337",
            "--token",
            "tok-1",
        ])
        .unwrap();
        match tui_remote.command.unwrap() {
            Commands::Tui { daemon, token } => {
                assert_eq!(daemon.as_deref(), Some("http://127.0.0.1:7337"));
                assert_eq!(token.as_deref(), Some("tok-1"));
            }
            _ => panic!("expected Tui"),
        }

        let status_remote = Cli::try_parse_from([
            "athena",
            "status",
            "--daemon",
            "http://100.64.0.1:7337",
            "--token",
            "tok-2",
        ])
        .unwrap();
        match status_remote.command.unwrap() {
            Commands::Status { daemon, token } => {
                assert_eq!(daemon.as_deref(), Some("http://100.64.0.1:7337"));
                assert_eq!(token.as_deref(), Some("tok-2"));
            }
            _ => panic!("expected Status"),
        }

        let thread_remote = Cli::try_parse_from([
            "athena",
            "thread",
            "list",
            "--daemon",
            "http://127.0.0.1:7337",
            "--token",
            "tok-3",
            "--json",
        ])
        .unwrap();
        match thread_remote.command.unwrap() {
            Commands::Thread {
                daemon,
                token,
                action: ThreadAction::List { json },
            } => {
                assert_eq!(daemon.as_deref(), Some("http://127.0.0.1:7337"));
                assert_eq!(token.as_deref(), Some("tok-3"));
                assert!(json);
            }
            _ => panic!("expected Thread List"),
        }

        let search_cmd = Cli::try_parse_from([
            "athena",
            "search",
            "split diff",
            "--limit",
            "5",
            "--json",
        ])
        .unwrap();
        assert!(matches!(
            search_cmd.command,
            Some(Commands::Search { limit: 5, json: true, .. })
        ));

        let pr_cmd = Cli::try_parse_from(["athena", "pr", "status", "--json"]).unwrap();
        assert!(matches!(
            pr_cmd.command,
            Some(Commands::Pr {
                action: PrAction::Status { json: true, .. }
            })
        ));

        let wf_cmd = Cli::try_parse_from(["athena", "workflow", "start", "Release Gate"]).unwrap();
        assert!(matches!(
            wf_cmd.command,
            Some(Commands::Workflow {
                action: WorkflowAction::Start { .. }
            })
        ));
    }

    #[tokio::test]
    async fn mcp_call_executes_capabilities_and_live_delegation() {
        let store = AthenaStore::open_in_memory().unwrap();
        let temp_dir = std::env::temp_dir();

        // 1. Default omitted args -> `{}` works for `athena_orchestrator_capabilities`.
        let caps = run_mcp_call(
            store.clone(),
            temp_dir.clone(),
            "athena_orchestrator_capabilities",
            None,
            false,
        )
        .await
        .expect("athena_orchestrator_capabilities");
        assert!(caps.get("providers").is_some() || caps.get("models").is_some());

        // 2. Live sync delegation executes through LocalDelegationRuntime.
        let thread = start_thread_in_store(
            &store,
            &temp_dir,
            "MCP Call Parent".into(),
            false,
            None,
            None,
            None,
        )
        .unwrap();

        let del_args = json!({
            "thread_id": thread.id,
            "role": "CLI Subagent",
            "prompt": "Run via athena mcp-call",
            "mode": "sync"
        })
        .to_string();
        let del_out = run_mcp_call(
            store.clone(),
            temp_dir.clone(),
            "athena_delegate_task",
            Some(&del_args),
            false,
        )
        .await
        .expect("athena_delegate_task");
        assert_eq!(del_out["executed"], true);
        assert_eq!(del_out["status"], "Completed");
        assert!(
            del_out["output"]
                .as_str()
                .unwrap_or("")
                .contains("Run via athena mcp-call")
        );

        // 3. Rejects invalid JSON, non-object JSON, and unknown tools cleanly.
        assert!(
            run_mcp_call(
                store.clone(),
                temp_dir.clone(),
                "athena_thread_list",
                Some("{not-json"),
                false,
            )
            .await
            .is_err()
        );
        assert!(
            run_mcp_call(
                store.clone(),
                temp_dir.clone(),
                "athena_thread_list",
                Some("[1, 2, 3]"),
                false,
            )
            .await
            .is_err()
        );
        assert!(
            run_mcp_call(
                store,
                temp_dir,
                "athena_does_not_exist",
                Some("{}"),
                false,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn thread_start_and_sync_send_persist_messages() {
        let store = AthenaStore::open_in_memory().unwrap();
        let temp_dir = std::env::temp_dir();

        let thread = start_thread_in_store(
            &store,
            &temp_dir,
            "CLI workflow test".into(),
            false,
            None,
            Some("claude-sonnet-4-5".into()),
            Some("Auto-accept edits".into()),
        )
        .unwrap();
        assert_eq!(thread.active_model.model_id, "claude-sonnet-4-5");
        assert_eq!(thread.permission_mode, PermissionMode::AutoAcceptEdits);

        run_thread_send(
            store.clone(),
            temp_dir,
            thread.id.clone(),
            "Verify CLI turn execution".into(),
            false,
            true,
            true,
        )
        .await
        .unwrap();

        let items = store.list_chat_items(&thread.id).unwrap();
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0].kind, ChatItemKind::UserMessage { .. }));
        assert!(matches!(
            items[1].kind,
            ChatItemKind::AssistantMessage { .. }
        ));
    }
}
