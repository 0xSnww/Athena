# Athena ADE

A fast, lightweight **Agentic Development Environment (ADE)** built in **Rust + GPUI**, blending **Zeron's** frosted-glass aesthetic with an animated ASCII background, **Cursor-like** spatial organization, **T3 Code's** multi-agent orchestration, and **Antigravity (AGY)** Swarm & Teamwork support.

## Highlights

- **Frosted Glass + Animated ASCII Background**: Native macOS `WindowBackgroundAppearance::Blurred` vibrancy over switchable ASCII presets (`Topography`, `Circuit`, `Starfield`, `Matrix`, `Off`), paired with `8px` rounded-square buttons and smooth GPUI animations.
- **Multi-Agent Switchboard (`agy`, `claude`, `codex` + APIs)**: Swap models mid-thread with inline T3-Code-style `ModelSwitch` dividers, compact `ContextHandoff` packets, Context Circles, and provider Usage Meters.
- **Follow-Up Behavior (`Steer` / `Queue`)**: Redirect a running agent immediately (`Steer`) or enqueue follow-up prompts (`Queue`).
- **Per-Chat Git Worktrees**: Toggle **New Worktree** when creating a chat to isolate each agent conversation in `.athena-worktrees/<slug>`.
- **Inbox Thread Lifecycle**: Snooze, Settle, and Archive chats across Projects.
- **Live Terminal Build Progress**: Structured Cargo/npm/xcode/pytest progress cards inside chat plus a collapsible bottom Terminal Drawer.
- **In-App Browser + Design Mode + Device Emulation**: Native `wry` (`WKWebView`) embedded inside GPUI with responsive device frames, clickable DOM attribute inspection for writing annotations straight to chat, and `xcrun simctl` iOS Simulator / `adb` controls.
- **Linked Environments + Easy SSH + Easy Tailscale + Load Balancer**: Auto-import `~/.ssh/config`, discover Tailscale tailnet nodes (`tailscale status --json`), and route tasks with `LeastLoaded`, `LowestLatency`, `PinnedProject`, or `CapabilityMatch`.
- **Right-Side Buddy + AGY Swarm & Teamwork Board**: Animated sentinel showing running subagents on the right rail, plus full Swarm worker roster and `@mention` Teamwork Message Board.
- **Automations & Terminal-Only Mode**: 5-field cron & event automations plus a full `ratatui` TUI (`athena tui`) and CLI (`athena`) sharing the same SQLite store.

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
cargo run -p athena-cli -- env --discover
cargo run -p athena-cli -- devices
cargo run -p athena-cli -- worktrees
cargo run -p athena-cli -- swarm
cargo run -p athena-cli -- automations
```
