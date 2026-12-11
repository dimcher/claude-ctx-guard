---
name: ctxGuard
description: Unified dispatcher for claude-ctx-guard — status, health, calibrate, base, compact, config, help
triggers:
  - /ctxGuard
  - /cg
  - ctxGuard status
  - ctxGuard health
  - ctxGuard calibrate
  - ctxGuard base
  - ctxGuard compact
  - ctxGuard config
  - ctxGuard help
---

# /ctxGuard — Context Guard Dispatcher

Unified slash command for [claude-ctx-guard](https://github.com/dimcher/claude-ctx-guard). Dispatches to the underlying hook scripts installed by Homebrew or install.sh.

## Subcommands

| Subcommand | Description | Hook |
|------------|-------------|------|
| `status` | Context size, version, health (default when no subcommand given) | `ctx-status` / `ctxwarn --status` |
| `health` | Full health dashboard with timing, anomalies, send outcomes | `health-dashboard` |
| `calibrate` | Re-run threshold calibration from session history | `calibrate-thresholds` |
| `base` | Show what fills context at start and after compacts | `context-base` |
| `compact` | Trigger manual compaction without waiting for idle | *(types `/compact` via iTerm2 or prints instruction)* |
| `config [show\|set\|reset\|preset\|wizard]` | View or set configuration values | `claude-ctx-guard-config` |
| `help` | List all subcommands with descriptions | *(this skill)* |

Short aliases: `/cg status`, `/cg health`, `/cg calibrate`, `/cg base`, `/cg compact`, `/cg config`, `/cg help`.

## How to dispatch

1. Parse `$ARGUMENTS` to extract the subcommand (first word) and any remaining args.
2. If no subcommand is given, default to `status`.
3. Resolve the hook binary path using this discovery order:
   - `which <hook-name>` (works for Homebrew installs where hooks are symlinked into PATH)
   - `$(brew --prefix)/opt/claude-ctx-guard/libexec/hooks/<hook-name>` (Homebrew)
   - `~/.claude/scripts/hooks/<hook-name>` (manual/curl install)
4. Run the resolved hook with any remaining arguments passed through.
5. For `compact`: if iTerm2 is available, type `/compact` into the terminal; otherwise print "Type `/compact` manually to trigger compaction."
6. For `help`: print the subcommand table above directly — no external script needed.
7. For `config`: delegate entirely to `claude-ctx-guard-config` with the remaining args (`show`, `set <key> <value>`, `reset [key]`, `preset <name>`, `wizard`).

## Path resolution helper

```bash
resolve_hook() {
    local name="$1"
    if command -v "$name" >/dev/null 2>&1; then
        command -v "$name"
    elif [ -x "$(brew --prefix 2>/dev/null)/opt/claude-ctx-guard/libexec/hooks/$name" ]; then
        echo "$(brew --prefix)/opt/claude-ctx-guard/libexec/hooks/$name"
    elif [ -x "$HOME/.claude/scripts/hooks/$name" ]; then
        echo "$HOME/.claude/scripts/hooks/$name"
    else
        echo ""
    fi
}
```

## Notes

- All hook scripts accept `--help` for their own usage.
- `health-dashboard` reads from `~/.claude/context-guard/log.jsonl` and `session-outcomes.jsonl`.
- `calibrate-thresholds` writes to `~/.claude/context-guard/calibrated_thresholds.json`.
- `context-base` scans transcripts under `~/.claude/projects`; pass `--days N` to adjust the window.
- If a hook is not found, report which install method was expected and suggest `brew install dimcher/tap/claude-ctx-guard` or the curl one-liner.