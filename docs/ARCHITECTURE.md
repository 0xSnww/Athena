# Athena ADE — Architecture Blueprint

> **Athena** is a local-first, GPU-accelerated **Agentic Development Environment (ADE)** written in Rust + GPUI. It fuses **Zeron's** native frosted-glass aesthetic with an animated ASCII background, **Cursor-like** spatial organization, **T3 Code's** multi-agent switchboard and inbox workflow, and **Antigravity (AGY)** Swarm & Teamwork orchestration.

---

## 1. Crate Topology (14-Crate Workspace)

```
athena/
├── crates/
│   ├── athena-core        # Domain models, PermissionMode, ProviderCapabilities, context math, ASCII generator
│   ├── athena-store       # SQLite WAL persistence (14 tables: threads, checkpoints, approvals, reviews) + startup crash recovery
│   ├── athena-git         # Hidden Git ref checkpoints & rollback, 4 diff sources, SharedCheckoutGuard, athena.json/t3.json config
│   ├── athena-env         # Linked environments, in-process sysinfo telemetry, Easy SSH, Easy Tailscale, Load Balancer
│   ├── athena-terminal    # Per-thread multi-tab ANSI PTYs (5k scrollback), CommandOutputHub (8 MiB ring), safe spawn_program
│   ├── athena-agents      # ACP JSON-RPC 2.0 client, persistent Claude/Codex sessions, multi-turn Direct API, budgeted full & delta handoffs, ModelManifest
│   ├── athena-swarm       # Real cancellation handles (SwarmRunHandle), permission ceilings, parallel @mention board dispatch
│   ├── athena-automation  # 5-field Cron parser, AutomationScheduler, durable checkpointed WorkflowEngine with ApprovalGate
│   ├── athena-browser     # Multi-tab wry WKWebView with GPUI-measured bounds, Take Control, Design Mode IPC, simctl / adb
│   ├── athena-mcp         # Built-in MCP JSON-RPC 2.0 server (10 orchestration tools over stdio & bearer-auth HTTP)
│   ├── athena-daemon      # Headless Axum HTTP/WebSocket RPC daemon (/ws, /api/rpc, /mcp) + 24/7 automation scheduler
│   ├── athena-tui         # Terminal-only Ratatui interface with permission cycling, approval resolution & throttled redraws
│   ├── athena-cli         # Unified `athena` CLI (`tui`, `daemon`, `mcp`, `thread`, `checkpoints`, `status`, `worktrees`, `env`, `devices`, `swarm`, `automations`)
│   └── athena-app         # Flagship Rust + GPUI frosted-glass desktop app (per-thread concurrent turns + event-driven push UI)
```

```
                 ┌──────────────────┐        ┌──────────────────┐
                 │    athena-app    │        │    athena-cli    │
                 │  (Rust + GPUI)   │        │   (clap + TUI)   │
                 └────────┬─────────┘        └────────┬─────────┘
                          │                           │
            ┌─────────────┼─────────────┬─────────────┼─────────────┐
            ▼             ▼             ▼             ▼             ▼
      athena-browser  athena-tui   athena-agents  athena-swarm  athena-automation
            │             │             │             │             │
            └─────────────┴──────┬──────┴──────┬──────┴─────────────┘
                                 ▼             ▼
                           athena-terminal  athena-env   athena-git
                                 │             │             │
                                 └──────┬──────┴──────┬──────┘
                                        ▼             ▼
                                  athena-store ──▶ athena-core
```

---

## 2. Persistence Schema (`athena-store`)

Backed by SQLite (`~/.local/share/athena/athena.db` in production, `:memory:` in tests):
- `projects`: `id`, `name`, `root_path`, `default_branch`, `pinned_env_id`, `created_at`
- `threads`: `id`, `project_id`, `title`, `status_json` (`Active | NeedsAttention | Snoozed{until} | Settled{summary,settled_at} | Archived`), `worktree_path`, `worktree_branch`, `active_provider`, `active_model`, `follow_up_mode` (`Steer | Queue`), `env_id`, `context_json`, `updated_at`
- `chat_items`: `id`, `thread_id`, `seq`, `kind_json` (`UserMessage | AssistantMessage | ModelSwitch | ContextHandoff | TerminalProgress | SubagentEvent | DesignAnnotation`), `created_at`
- `follow_up_queue`: `id`, `thread_id`, `prompt`, `mode`, `created_at`, `dispatched`
- `environments`: `id`, `name`, `kind_json` (`Local | Ssh | Tailscale | RemoteDaemon`), `host`, `port`, `user`, `tags_json`, `health_json`, `pinned_project_id`
- `subagents`: `id`, `thread_id`, `role`, `model`, `env_id`, `status`, `progress_pct`, `last_action`, `elapsed_secs`
- `swarm_workers`: `id`, `name`, `model`, `workspace` (`Inherit | Share | Branch`), `state` (`Working | Waiting | Stopped | Killed`), `brief`, `updated_at`
- `teamwork_posts`: `id`, `author`, `mentions_json`, `group_tag`, `body`, `created_at`
- `automations` & `automation_runs`: cron/interval/event rules and execution history
- `design_annotations`: saved DOM element snapshots + clicked attribute notes
- `usage_meters`: per-provider session token/cost utilization

---

## 3. Core Subsystems

### 3.1 Agent Harness, NDJSON Streaming & Direct APIs (`athena-agents`)
- **CLI Detection (`CliDetector`)**: Discovers installed `agy`, `claude`, and `codex` binaries on `PATH` and queries their versions and model catalogs.
- **Unified `AgentHarness` (`AgentRunner::start_turn`)**:
  - `AgyHarness`: invokes `agy --print --input-format stream-json --output-format stream-json --model <id>` (supports live mid-turn `steer()` over stdin NDJSON and `--conversation` resume)
  - `ClaudeCodeHarness`: invokes `claude -p --output-format stream-json --verbose`
  - `CodexHarness`: invokes `codex exec --json`
  - `DirectApiRunner`: SSE streaming via `reqwest` for `AnthropicApi`, `OpenAiApi`, `GeminiApi`, and `Ollama`
  - `SecretStore`: macOS Keychain (`security add-generic-password` / `find-generic-password`) with env-var fallback
  - `AgentTurnHandle`: true mid-turn `steer()` and `cancel()` (`Stop` / `Esc`)
  - `SimulatedFallbackHarness`: non-blocking offline/demo responder when `use_live_cli` is toggled off.
- **T3-Code-Style Inline Model Switching**: Changing models mid-thread emits a `ChatItem::ModelSwitch { from, to, reason, context_carried_pct }` divider directly in the conversation stream, updates `threads.active_model`, and triggers a lightweight summary bridge when switching across providers.

### 3.2 Follow-Up Behavior: `Steer` vs `Queue`
- **`Steer` mode**: While a turn is running, submitting a follow-up injects a steering directive (`FollowUpQueueController::submit`), interrupting/redirecting the active agent stream at the next safe checkpoint.
- **`Queue` mode**: Follow-ups append to an ordered per-thread FIFO queue rendered as glass chips above the composer; as soon as the active turn completes, the next queued prompt auto-dispatches.

### 3.3 Context Handoff, Context Circles & Usage Meters
- **Context Circles**: Track `tokens_used / context_limit` segmented into `system`, `history`, `files`, and `tools`. Rendered as radial/ring gauges (`<65%` emerald, `65–85%` amber, `>85%` rose).
- **Context Handoff (`ContextHandoffBuilder`)**: Compacts thread intent, modified files, open decisions, worktree branch, and active model into a structured `HandoffPacket`. Users can drop a handoff card inline or spawn a fresh child thread seeded solely with that compact packet.
- **Usage Meters**: Track token consumption, window quota %, and estimated USD cost per provider (`agy`, `claude`, `codex`, API keys).

### 3.4 Per-Chat Git Worktrees (`athena-git`)
When **"New Worktree"** is enabled on chat creation:
1. `GitWorktreeManager::create_chat_worktree(repo_root, slug, base_branch)` creates `.athena-worktrees/<slug>` checked out to branch `athena/<slug>`.
2. Every agent turn, terminal command, and diff view for that chat runs isolated inside `worktree_path`, preventing parallel agents from stepping on each other.
3. Settling or archiving a thread exposes diff stats and one-click worktree cleanup (`git worktree remove`).

### 3.5 Linked Environments, Easy SSH, Easy Tailscale & Load Balancer (`athena-env`)
- **Easy SSH Setup**: Parses `~/.ssh/config` hosts, appends clean host blocks via `format_ssh_config_entry`, and tests connectivity non-interactively (`ssh -o BatchMode=yes`).
- **Easy Tailscale Setup**: Runs `tailscale status --json`, extracts Self + Peer tailnet nodes (DNS name, Tailscale IPs, OS, Online status), and generates Tailscale SSH targets.
- **Load Balancer (`LoadBalancer`)**: Routes agent turns, builds, and subagents across online environments using selectable policies:
  - `LeastLoaded` (penalizes active agents, CPU %, memory %, latency)
  - `LowestLatency` (prefers lowest RTT ms)
  - `PinnedProject` (honors project affinity)
  - `CapabilityMatch` (matches tags such as `macos`, `xcode`, `gpu`, `linux`)

### 3.6 Terminal Progress & PTY Runner (`athena-terminal`)
- `CommandRunner` executes commands asynchronously and feeds each stdout/stderr line into `BuildProgressParser`.
- `BuildProgressParser` recognizes `cargo` (`Compiling crate vX.Y.Z`, `Finished`, `error[E...]`, `warning:`), `npm`/`vite`/`tsc`, `xcodebuild`, and `pytest` patterns, emitting live `TerminalBuildProgress` cards both inline in chat (AGY style) and in the collapsible bottom Terminal Drawer.

### 3.7 In-App Browser, Design Mode & Device Emulation (`athena-browser`)
- **Rust + GPUI Chrome + Embedded `wry` WKWebView**: Mounted as a child view via `Window::window_handle()` (`raw-window-handle 0.6`), dynamically sized to the GPUI viewport bounds and hidden whenever another center panel is active.
- **Design Mode Clickable Attributes**: Injects `DESIGN_MODE_BRIDGE_JS` to highlight hovered DOM nodes and intercept clicks. Clicking any element streams its CSS selector, tag, bounding box, and clickable attributes (`class`, `id`, `data-*`, `aria-*`, `style`, `href`, computed metrics) over `window.ipc.postMessage` into GPUI attribute chips. Users click any attribute, write an annotation, and push a `ChatItem::DesignAnnotation` straight to the active agent thread.
- **Device Emulation**: Web viewport presets (`Desktop 1440`, `iPhone 18 Pro`, `iPad Pro 13"`, `Pixel 9 Pro`) plus live native macOS iOS Simulator control via `xcrun simctl` (`list`, `boot`, `shutdown`, `openurl`, `screenshot`) and Android `adb` probing.

### 3.8 Right-Side Buddy, AGY Swarm & Teamwork Message Board (`athena-swarm`)
- **Athena Buddy**: Persistent right-hand companion rail with an animated ASCII sentinel reacting to live state (`Idle`, `Thinking`, `Building`, `Swarming`, `Attention`, `Success`) alongside live progress cards for every delegated subagent.
- **AGY Swarm & Teamwork Board**: Tracks coordinator + workers (`working`, `waiting`, `stopped`, `killed`; `inherit`, `share`, `branch` workspaces) and renders the shared **Teamwork Message Board** with `@mention` extraction, group filtering, and direct posting.

### 3.9 Automations & Scheduled Tasks (`athena-automation`)
- Built-in 5-field `CronSchedule` parser (`*`, `*/n`, ranges, lists), interval triggers, git/build-failure event triggers, manual "Run Now", and persistent run logs.

### 3.10 Terminal-Only Mode (`athena-tui` & `athena-cli`)
- `athena tui` launches a full-screen `ratatui` workspace sharing the exact same SQLite database (`AthenaStore`), giving SSH and headless CLI users full thread inbox management, model switching, Steer/Queue, Swarm Message Board, Environments, Automations, and Buddy visibility.
