# claude-auto-compact

Smart auto-compaction hooks for [Claude Code](https://claude.com/claude-code) that keep context windows small without harming active sessions.

## Architecture

Four hooks work together as a layered defense against context bloat:

| Hook | Trigger | Purpose |
|------|---------|---------|
| `context-guard` | PreToolUse (Bash, Read) | Caps tool output sizes before they enter context |
| `context-guard-filter` | Subprocess of context-guard | Streams Bash output through 8KB budget with error-line preservation |
| `idle-compact` | Notification (idle_prompt) | Auto-compacts after idle when context exceeds threshold |
| `ctxwarn` | UserPromptSubmit | Warns user when context is large or has compacted often |
| `mlx-signal-collector` | launchd / manual | Probes MLX/Metal GPU pressure for future smart scoring |

## Safety Design

The smart scoring system is **observation-only by default**. Fixed thresholds are the sole decision-maker until you explicitly opt in:

- `SMART_COMPACT=observe` enables signal collection and score logging without changing any compact decisions
- Without this env var, all new code paths are skipped entirely
- The MLX collector supports `--dry-run` to preview signals without writing to disk
- All hooks fail open — crashes never block tool use or prompt submission

## Configuration

All thresholds are configurable via environment variables:

| Variable | Default | Description |
|----------|---------|-------------|
| `IDLE_COMPACT_TOKENS` | 60000 | Token threshold for auto-compact |
| `IDLE_COMPACT_CEILING` | 120000 | Absolute ceiling (compacts regardless of cache) |
| `IDLE_COMPACT_CACHE_RATIO` | 0.85 | Skip compact when cache hit rate exceeds this |
| `IDLE_COMPACT_WAIT` | 300 | Seconds of idle before compacting |
| `CTXWARN_TOKENS` | 60000 | Token threshold for user warning |
| `CTXWARN_COMPACTIONS` | 2 | Compaction count before warning |
| `CONTEXT_GUARD` | (unset) | Set to `off` to disable context-guard |
| `IDLE_COMPACT` | (unset) | Set to `off` to disable idle-compact |
| `SMART_COMPACT` | (unset) | Set to `observe` to enable signal collection |

## Installation

### Hooks

Copy the hook scripts to `~/.claude/scripts/hooks/` and wire them in `~/.claude/settings.json`:

```json
{
  "hooks": {
    "PreToolUse": [{ "matcher": "Bash|Read", "hooks": [{ "type": "command", "command": "/usr/bin/python3 ~/.claude/scripts/hooks/context-guard" }] }],
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "/usr/bin/python3 ~/.claude/scripts/hooks/ctxwarn" }] }],
    "Notification": [{ "matcher": "idle_prompt", "hooks": [{ "type": "command", "command": "/usr/bin/python3 ~/.claude/scripts/hooks/idle-compact" }] }]
  }
}
```

### MLX Signal Collector

Install the launchd agent for automatic GPU monitoring:

```bash
cp com.claude.mlx-signal-collector.plist ~/Library/LaunchAgents/
launchctl load ~/Library/LaunchAgents/com.claude.mlx-signal-collector.plist
```

Or run manually: `./hooks/mlx-signal-collector --dry-run` (preview) or `./hooks/mlx-signal-collector --loop 30` (continuous).

## Smart Scoring (Phase 1 — Observation Only)

When `SMART_COMPACT=observe`, idle-compact computes a 0–100 urgency score from five signals:

- **Latency** (35%): Session-relative TTFT trend vs p50 baseline
- **Cache trend** (25%): Degradation direction over last 5 turns
- **Composition** (15%): Fraction of context that is compressible tool results
- **Size** (10%): Baseline token pressure
- **Growth rate** (15%): Tokens added per turn (placeholder, populated by ctxwarn)

Score breakdowns are logged to `~/.claude/context-guard/log.jsonl` with `would_compact` indicating what the smart scorer would have decided. After collecting data, review logs to calibrate weights before enabling smart decisions.

## Files

```
hooks/
├── idle-compact          # Auto-compact on idle with smart scoring
├── context-guard         # PreToolUse output capping
├── context-guard-filter  # Streaming Bash output filter
├── ctxwarn               # User-facing context warnings
└── mlx-signal-collector  # MLX/Metal GPU signal probe
```

## License

MIT