# Changelog

All notable changes to **Athena ADE** are documented in this file.

## [0.1.0] - 2026-12-01

### Added
- **Rust + GPUI Frosted-Glass Desktop App (`athena-app`)**:
  - Native macOS `WindowBackgroundAppearance::Blurred` vibrancy over idle-paused ASCII backgrounds (`Topography`, `Circuit`, `Starfield`, `Matrix`, `Off`).
  - Per-thread concurrent agent turns (`HashMap<ThreadId, ActiveThreadTurn>`) with event-driven `UiWakeEvent` push updates and zero idle polling.
  - Inline `ModelSwitch` dividers, real token-budgeted `FullThreadBudgeted` & `DeltaSinceLastSeen` cross-provider context handoffs, native `PermissionMode` (`Supervised`, `Auto-accept edits`, `Auto`, `Full access`), and inline `ApprovalRequest` cards.
  - Embedded `AthenaDaemon` booting automatically on `127.0.0.1:0` with per-session bearer auth + remote Tailscale/SSH daemon connect UI.
  - Inline Diff Reviewer with 4 diff sources (`Uncommitted`, `Turn Changes`, `Branch vs Base`, `Commits`), Unified & Side-by-Side Split diff layouts, line-level review comment chips, and multi-forge PR creation/status.
  - Per-thread multi-tab ANSI-colored VT100 PTYs (5,000-line scrollback + scrollback navigation + direct keyboard focus) and 8 MiB `CommandOutputHub`.
  - Multi-tab `wry` (`WKWebView`) Browser with GPUI-measured bounds, Design Mode DOM attribute annotations, **Take Control** toggle, agent `PreviewBridge`, and live 2 FPS iOS Simulator frame streaming.
  - Durable checkpointed Workflows UI with interactive Approval Gates alongside 5-field Cron/Interval/Event automations.
  - Fast transcript & thread search across projects.
- **Agent Protocol & Orchestration Layer (`athena-agents`, `athena-mcp`, `athena-swarm`)**:
  - Bidirectional ACP JSON-RPC 2.0 client (`agy --acp`), bidirectional Claude `stream-json` with mid-turn `Steer`, Codex `app-server` JSON-RPC, multi-turn Direct HTTP SSE APIs (`x-goog-api-key` header auth), `UsageLimit` classification, multi-account `ProviderInstanceConfig` isolation, bundled/remote `ModelManifest`, and recorded wire-protocol replay fixtures.
  - T3-Code-style `<4 KB`-sectioned orchestration & delegation instructions automatically injected per provider alongside live `/mcp` server config and `athena mcp-call` CLI fallback.
  - Built-in `athena-mcp` server exposing 25+ orchestration, live `LocalDelegationRuntime`, browser preview, simulator device, multi-forge PR, workflow, and transcript search tools over stdio & authenticated HTTP.
- **Git & Multi-Forge Layer (`athena-git`)**:
  - Temporary-index hidden Git ref checkpoints (`refs/athena/checkpoints/...`) with capability- and `SharedCheckoutGuard`-gated rollback.
  - Collision-safe per-chat worktrees, `athena.json` (with `t3.json` fallback) project setup/settle scripts, and multi-forge PR/MR support (`GitHub`, `GitLab`, `Bitbucket`, `Forgejo`).
- **Headless Daemon, TUI & CLI (`athena-daemon`, `athena-tui`, `athena-cli`)**:
  - Axum HTTP/WebSocket RPC daemon (`/api/health`, `/api/snapshot`, `/api/rpc`, `/mcp`, `/ws`, SSRF-hardened `/api/preview/proxy`, 24/7 automation scheduler, startup crash recovery).
  - Terminal-only `ratatui` TUI (`athena tui [--daemon <url>]`) and scriptable CLI (`athena daemon`, `athena mcp`, `athena mcp-call`, `athena thread`, `athena checkpoints`, `athena workflow`, `athena search`).
- **Release Tooling**:
  - `scripts/release_check.sh`, `scripts/bundle_macos.sh`, dogfooded `athena.json`, and GitHub Actions CI (`.github/workflows/ci.yml`).
