# Athena ADE — Design System (Zeron × Cursor × T3 Code)

> **Design Thesis:** Native macOS frosted glass over a subtle animated ASCII topography field, anchored by crisp rounded-square controls, Cursor-grade spatial clarity, and T3 Code's calm inbox-first agent orchestration.

---

## 1. Visual Identity & Vibrancy Stack

Athena renders with `WindowBackgroundAppearance::Blurred` and a transparent unified macOS titlebar (`appears_transparent: true`, traffic lights inset at `(14px, 14px)`):

```
Layer 0 │ OS Wallpaper / Desktop (sampled through macOS NSVisualEffectView blur)
Layer 1 │ Obsidian Veil: hsla(228, 28%, 6%, 0.72)
Layer 2 │ Animated ASCII Background: subtle monospace glyphs @ 8%–13% opacity (12 fps)
Layer 3 │ Frosted Glass Panes: Sidebar (0.56 alpha), Inspector/Buddy (0.60 alpha), Cards (0.68 alpha)
Layer 4 │ 1px Specular Hairline Borders: rgba(255, 255, 255, 0.09) + subtle top highlight
Layer 5 │ Active Glow Accents: Cyan (#38BDF8), Indigo (#818CF8), Emerald (#34D399), Amber (#FBBF24), Rose (#FB7185)
```

---

## 2. Color Tokens

| Token | Value (HSLA / RGBA) | Usage |
|---|---|---|
| `shell_bg` | `hsla(228, 0.28, 0.06, 0.74)` | Root blurred window tint |
| `rail_bg` | `hsla(228, 0.26, 0.08, 0.62)` | Left icon rail |
| `sidebar_bg` | `hsla(228, 0.24, 0.08, 0.56)` | Explorer / Inbox / Buddy panels |
| `card_bg` | `hsla(228, 0.22, 0.11, 0.68)` | Glass cards, chat bubbles, swarm cards |
| `popover_bg` | `hsla(228, 0.26, 0.09, 0.90)` | Model switcher, command palettes |
| `border_hairline` | `rgba(255, 255, 255, 0.09)` | Default 1px glass edge |
| `border_focus` | `hsla(199, 0.89, 0.60, 0.55)` | Active control / focused pane |
| `text_primary` | `hsla(210, 0.30, 0.96, 0.96)` | Headings, primary copy |
| `text_secondary` | `hsla(215, 0.20, 0.74, 0.82)` | Metadata, paths, timestamps |
| `text_muted` | `hsla(215, 0.16, 0.56, 0.68)` | Subtle labels, ASCII background |
| `accent_cyan` | `#38BDF8` | Active selection, Model Switch, Tailscale |
| `accent_indigo` | `#818CF8` | AGY Swarm, Design Mode, Handoff |
| `status_emerald` | `#34D399` | Healthy context (<65%), online nodes, settled |
| `status_amber` | `#FBBF24` | Snoozed, warning context (65%–85%), building |
| `status_rose` | `#FB7185` | High context (>85%), errors, offline |

---

## 3. Animated ASCII Background

Available presets (switchable live from the Rail or Settings):
1. **Topography**: Flowing contour isolines (`· : - = + * #`) evoking Zeron's calm depth without visual clutter.
2. **Circuit**: Orthogonal trace nodes (`─ │ ┌ ┐ └ ┘ ┼ ·`) aligned on a rhythmic grid.
3. **Starfield**: Slow parallax drift of micro-glyphs (`· . + * ✦`).
4. **Matrix**: Low-contrast cascading hex/glyph columns at restrained alpha (`0.09`).
5. **Off**: Pure frosted glass.

Rendered on a capped `12 fps` GPUI animation loop (`Animation::new(...).repeat().with_max_fps(12.0)`) so GPU/CPU idle overhead remains negligible.

---

## 4. Square Buttons with Rounded Corners

All primary toolbar, rail, and quick-action buttons follow a strict **rounded-square** geometry:
- **Rail / Action Buttons**: `34px × 34px` (or `28px × 28px` compact), `border-radius: 8px`, `1px` specular border, soft translucent fill (`rgba(255,255,255,0.05)` idle → `rgba(255,255,255,0.12)` hover → tinted glow when active).
- **Compact Pill Chips**: `height: 24px`, `border-radius: 7px` for model badges, worktree tags, and clickable Design Mode attribute chips.

---

## 5. Cursor-Like 4-Zone Spatial Layout

```
┌────┬───────────────────┬─────────────────────────────────────────┬──────────────────┐
│    │ Project Switcher  │ Header: Title │ Branch │ Model │ Context│  ATHENA BUDDY    │
│ R  │ Inbox Filter Bar  ├─────────────────────────────────────────┤  ╭────────────╮  │
│ A  │  [All][Act][Snz]  │                                         │  │  (◉ ◡ ◉)   │  │
│ I  │───────────────────│   Center Stage:                         │  │  Swarming  │  │
│ L  │ • Thread Card     │   • Chat + Inline ModelSwitch Dividers  │  ╰────────────╯  │
│    │   ctx ○  branch   │   • Terminal Build Progress Cards       │                  │
│ [] │ • Thread Card     │   • Browser + Design Mode Inspector     │ RUNNING SUBAGENTS│
│ [] │                   │   • Devices / Swarm Board / Envs / Cron │ • UI Reviewer 68%│
│ [] │                   ├─────────────────────────────────────────┤ • Rust Fixer  42%│
│ [] │───────────────────│ Bottom Composer [Steer|Queue] [Send]    │                  │
│ [] │ Usage Meters      ├─────────────────────────────────────────┤ CONTEXT BREAKDOWN│
│ [] │  agy   ████░ 42%  │ Collapsible Terminal / Build Drawer     │ Sys/Hist/File/Tl │
└────┴───────────────────┴─────────────────────────────────────────┴──────────────────┘
 52px       264px                         flex-1                          276px
```

---

## 6. Signature UI Widgets

- **Context Circle**: Segmented circular/ring gauge next to every thread title and in the header. Displays exact `%` and opens a breakdown of System, History, Files, and Tool tokens.
- **Usage Meters**: Compact glass progress bars in the sidebar footer tracking token consumption and cost per provider (`agy`, `claude`, `codex`).
- **Inline Model Switch Divider**: Horizontal frosted rule inside chat (`── ⇄ Switched Claude Sonnet 4.5 → Gemini 4 Neon (82% context carried) ──`).
- **AGY Build Progress Card**: Expandable glass card inside chat showing live crate/step progress (`Compiling athena-app (14/18)`), warnings/errors counters, elapsed timer, and log tail.
- **Design Mode Clickable Attributes**: Hovering an element in the embedded WebView highlights it; clicking populates attribute chips (`class`, `id`, `data-*`, `padding`, `color`) that turn into prompt-ready annotations on click.

---

## 7. Motion & Micro-Interactions

- **ASCII Background**: `12s` seamless cyclic phase @ `12 fps`.
- **Buddy Sentinel**: `1.8s` breathing/thinking cadence; shifts glyph expression when subagents spin up or builds run.
- **Panel & Card Transitions**: Crisp `140–220ms` ease-out transitions; `reduce_motion` respected automatically via GPUI's `AnimationExt`.
