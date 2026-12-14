# ctx-status — quick health check

A UserPromptSubmit hook that responds to `/ctx-status` with a one-line summary of context health, version, and hook status. Does nothing on any other prompt.

## Usage

```
/ctx-status            # compact summary
/ctx-status --verbose  # adds per-hook breakdown and idle-compact stats
```

## Output fields

| Field | Source | Description |
|-------|--------|-------------|
| Version | `git describe --tags --always` or `VERSION` file | Installed version string |
| Confidence | Computed (0–100) | Derived from hook error rates and signal freshness |
| Signal age | `signals/ctxwarn.json` → `ts` | How old the latest ctxwarn reading is |
| Context size | `signals/ctxwarn.json` → `tokens` | Current token count (input + cache) |
| Growth rate | `signals/ctxwarn.json` → `growth.rate_per_turn` | Tokens added per turn (rolling average) |
| Compactions | `signals/ctxwarn.json` → `compactions` | Number of compaction boundaries seen |
| Hook health | `log.jsonl` last 200 lines | Per-hook error counts; flags hooks with >5% error rate |
| Idle-compact stats | `session-outcomes.jsonl` last 50 records | Compact/skip/lost/error breakdown (verbose only) |

## Confidence scoring

Starts at 100 and deducts:

- **−15** for each hook with >5% error rate in the last 200 log lines (minimum 5 calls)
- **−20** if the ctxwarn signal is older than 5 minutes
- **−30** if no ctxwarn signal file exists

Clamped to [0, 100]. Labels: ≥90 high, ≥70 medium, <70 low.

## Staleness display

Signal age is shown as:
- `<60s` → "Ns ago"
- `<60m` → "Nm ago"
- Otherwise → "Nh ago"
- Missing → "no signal"

## Verbose mode

`/ctx-status --verbose` adds:

1. **Per-hook breakdown**: call count and error percentage for every hook seen in the last 200 log lines
2. **Idle-compact decision stats**: compacted/total ratio, worker-lost count, error count (only shown in compact mode if there are problems)

## Files read

| File | Purpose |
|------|---------|
| `~/.claude/context-guard/signals/sessions/<session_id>.json` | Token count, compactions, growth, timestamp for this session (falls back to `signals/ctxwarn.json` when the session has none yet) |
| `~/.claude/context-guard/log.jsonl` | Hook health (last 200 lines) |
| `~/.claude/context-guard/session-outcomes.jsonl` | Idle-compact decisions (last 50 lines) |

All reads are fail-open: missing or unparseable files produce graceful fallbacks, never errors.

## Registration

Registered in `ctx_guard_settings.py` as:

```python
("UserPromptSubmit", None, "ctx-status", 10),
```

Coexists with `ctxwarn` on the same event. Uses `-S` (no site module) for fast startup since it only imports the standard library.

## Design notes

- Responds only when the prompt is exactly `/ctx-status` or starts with `/ctx-status --verbose`. All other prompts pass through with zero cost.
- Returns output via `systemMessage` so Claude sees it and can respond naturally.
- No compiled binary planned: this hook runs only on explicit user invocation, so Python startup cost is acceptable.