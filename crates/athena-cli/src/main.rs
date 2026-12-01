use anyhow::Result;
use athena_agents::CliDetector;
use athena_browser::DeviceEmulatorManager;
use athena_env::{
    Environment, EnvironmentHealth, EnvironmentKind, LoadBalancePolicy, LoadBalancer,
    TaskRequirements, discover_tailscale_nodes, load_user_ssh_hosts, ssh_entry_to_environment,
    tailscale_node_to_environment,
};
use athena_git::GitWorktreeManager;
use athena_store::AthenaStore;
use athena_tui::AthenaTuiApp;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "athena",
    version,
    about = "Athena ADE — Terminal-only mode & orchestration CLI"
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
    Tui,
    /// Show projects, thread counts, installed agent CLIs, and usage meters
    Status,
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
}

fn default_db_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("athena")
        .join("athena.db")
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

fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = open_seeded_store(cli.db)?;

    match cli.command.unwrap_or(Commands::Status) {
        Commands::Tui => {
            let mut app = AthenaTuiApp::new(store);
            app.run()?;
        }
        Commands::Status => {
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
                    let user = std::env::var("USER").unwrap_or_else(|_| "root".into());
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
                println!("  • [{:?}] {} ({}) — {}", d.platform, d.name, d.runtime, d.state);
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
                println!(
                    "  • [{}] {} ({} `{}`) -> {}",
                    if a.enabled { "ON" } else { "OFF" },
                    a.name,
                    a.trigger_kind,
                    a.schedule_expr,
                    a.action_payload
                );
            }
        }
    }

    Ok(())
}
