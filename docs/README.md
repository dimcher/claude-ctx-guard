# docs/ — one page per component

Each micro-service in claude-ctx-guard explained on its own page, with its role, mechanics and the invariants it protects.

## Guides

- [getting-started.md](getting-started.md): install, first check and daily use, with screenshots
- [install.md](install.md): install options, manual setup, Without Python, Windows, upgrading
- [how-it-works.md](how-it-works.md): architecture, the three layers, measured savings, safety design
- [configuration.md](configuration.md): config file, presets, environment variables
- [observability.md](observability.md): logs, health check, dashboard, menu bar app, commands
- [development.md](development.md): tests, versioning, releasing, repo layout

## Components

| Component | Hook event | Page |
|---|---|---|
| `context-guard` | PreToolUse (Bash\|Read) | [context-guard.md](context-guard.md) — the bouncer: caps Reads and images before they enter context (Bash wrap only where the after-call trim is not known to work) |
| `context-guard-filter` (Rust ⚡) | invoked by context-guard | [context-guard-filter-rust.md](context-guard-filter-rust.md) — the streaming 8KB budget filter, ~2ms per call |
| `bash-budget`, `output-budget` | PostToolUse (Bash, mcp__.*) | [budgets.md](budgets.md) — trim long Bash output and big MCP results after the call |
| `ctxwarn` | UserPromptSubmit | [ctxwarn.md](ctxwarn.md) — the lookout: incremental O(δ) size checks + adaptive warnings |
| `idle-compact` | Notification (idle_prompt) | [idle-compact.md](idle-compact.md) — the janitor: the compact decision ladder + regret scoring |
| `calibrate-thresholds` | background learner | [calibrate-thresholds.md](calibrate-thresholds.md) — turns outcome records into per-project thresholds |
| `context-base` | report (run by hand) | [context-base.md](context-base.md) — what fills the context at session start and after a compact |
| `ctx_guard_config.py` | shared module | [ctx_guard_config.md](ctx_guard_config.md) — one resolution chain so every hook agrees |
| `dashboard` | HTTP server + SPA | [dashboard.md](dashboard.md) — real-time observability UI: token timeline, compaction markers, hook health, session trajectories, config editor |

**The loop in one sentence:** context-guard prevents bloat → ctxwarn warns before the window fills → idle-compact compacts only when it's cheap and safe, recording outcomes → calibrate-thresholds learns from those outcomes → ctx_guard_config feeds the learned values back to everything else.
