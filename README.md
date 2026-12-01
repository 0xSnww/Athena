# Athena ADE

A fast, lightweight **Agentic Development Environment (ADE)** built in **Rust + GPUI**, blending **Zeron's** frosted-glass aesthetic with an animated ASCII background, **Cursor-like** spatial organization, **T3 Code's** multi-agent orchestration, and **Antigravity (AGY)** Swarm & Teamwork support.

## Highlights

- **Frosted Glass + Idle-Aware ASCII Background**: Native macOS `WindowBackgroundAppearance::Blurred` vibrancy over switchable ASCII presets (`Topography`, `Circuit`, `Starfield`, `Matrix`, `Off`) that pause repainting when idle, paired with `8px` rounded-square buttons.
- **Concurrent Multi-Thread Switchboard + ACP & Persistent Harnesses (`agy`, `claude`, `codex` + Direct APIs)**: Run multiple threads concurrently with event-driven GPUI push updates, ACP JSON-RPC 2.0 (`agy --acp`), bidirectional `claude` stream-json, `codex app-server`, native Permission Modes (`Supervised`, `Auto-accept edits`, `Auto`, `Full access`) with inline Approval cards, and real token-budgeted full & delta `ContextHandoff` across providers.
- **Follow-Up Behavior (`Steer` / `Queue`)**: Redirect a running agent immediately (`Steer`) or enqueue follow-up prompts (`Queue`).
- **Hidden Git Ref Checkpoints, 4 Diff Sources, Inline Review Comments & `athena.json`**: Collision-safe per-chat worktrees, automatic pre/post-turn hidden Git ref checkpoints (`refs/athena/checkpoints/...`), capability- & checkout-guarded rollback, `Uncommitted` / `Turn Changes` / `Branch vs Base` / `Commits` diff views, inline line-level review comment chips, and repo-checked-in `athena.json` (with `t3.json` fallback) setup/settle scripts.
- **Per-Thread Multi-Tab ANSI Terminal + `CommandOutputHub`**: 5,000-line ANSI-colored VT100 PTYs per thread, bounded 8 MiB ring-buffer `CommandOutputHub` bypassing SQLite, structured Cargo/npm/xcode/pytest progress cards, and shell-injection-safe `spawn_program` execution.
- **In-App Multi-Tab Browser + Design Mode + Device Emulation**: Native `wry` (`WKWebView`) with GPUI-measured bounds, multi-tab support, "Take Control" handoff, clickable DOM attribute annotations, and `xcrun simctl` iOS Simulator (boot/appearance/URL/screenshot) + Android `adb` controls.
- **Linked Environments + In-Process `sysinfo` + Easy SSH/Tailscale + Load Balancer**: Zero-fork cross-platform `sysinfo` telemetry, async SSH/Tailscale discovery, and `LeastLoaded`, `LowestLatency`, `PinnedProject`, or `CapabilityMatch` routing.
- **Built-in MCP Server (`athena-mcp`) & Headless Daemon (`athena-daemon`)**: Expose 10 orchestration tools over stdio (`athena mcp`) or authenticated HTTP (`/mcp`), plus a headless WebSocket RPC daemon (`athena daemon`) with 24/7 automation scheduling, durable checkpointed workflows, and startup crash recovery.
- **Right-Side Buddy + AGY Swarm & Teamwork Board**: Animated sentinel (idle-paused) with real process cancellation handles for subagents & Swarm workers, permission ceilings, and parallel `@mention` Teamwork Message Board dispatch.
- **Terminal-Only TUI & Scriptable CLI**: Full `ratatui` TUI (`athena tui`) with permission cycling and approval resolution, plus `athena thread start/send/list/show`, `athena checkpoints`, `athena daemon`, and `athena mcp`.

## Architecture & Design Docs

- [Architecture Blueprint](docs/ARCHITECTURE.md)
- [Design System](docs/DESIGN_SYSTEM.md)

## Quick Start

```bash
# Run all workspace unit & integration tests
cargo test --workspace

# Launch the Rust + GPUI Frosted-Glass Desktop App
cargo run -p athena-app

# Package macOS .app bundle into dist/Athena.app
./scripts/bundle_macos.sh

# Launch Terminal-Only TUI Mode
cargo run -p athena-cli -- tui

# CLI Subcommands
cargo run -p athena-cli -- status
cargo run -p athena-cli -- daemon --bind 127.0.0.1:7337
cargo run -p athena-cli -- mcp
cargo run -p athena-cli -- thread list
cargo run -p athena-cli -- checkpoints <thread-id>
cargo run -p athena-cli -- env --discover
cargo run -p athena-cli -- devices
cargo run -p athena-cli -- worktrees
cargo run -p athena-cli -- swarm
cargo run -p athena-cli -- automations
```
