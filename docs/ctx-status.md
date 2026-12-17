# ctx-status — quick health check

A UserPromptSubmit hook that responds to `/ctx-status` with a one-line summary of context health, version, and hook status. Does nothing on any other prompt.

## Usage

```
/ctx-status            # compact summary
/ctx-status --verbose  # adds per-hook breakdown and idle-compact stats
```

The prompt must start with the word `/ctx-status`, with only white space before it. A longer word
such as `/ctx-statusfoo` is not the command. `--verbose` must be a separate word after it.

## Output fields

| Field | Source | Description |
|-------|--------|-------------|
| Version | `git describe --tags --always` or `VERSION` file | Installed version string |
| Confidence | Computed (0–100) | Derived from hook error rates and signal freshness |
| Signal age | session signal → `ts` | How old this session's latest ctxwarn reading is |
| Context size | session signal → `tokens` | Current token count (input + cache) |
| Growth rate | session signal → `growth.rate_per_turn` | Tokens added per turn (rolling average); 0 when `growth` is not an object |
| Compactions | session signal → `compactions` | Number of compaction boundaries seen |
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
| `~/.claude/context-guard/signals/sessions/<key>.json` | Token count, compactions, growth, timestamp for this session. The key is the cleaned `session_id`, or the MD5 of `transcript_path` when there is no id. A session with no file yet shows "no data for this session yet" |
| `~/.claude/context-guard/signals/ctxwarn.json` | Read only when the event names no session. It holds whichever session wrote last, so it is never shown for a named session |
| `~/.claude/context-guard/log.jsonl` | Hook health (last 200 lines) |
| `~/.claude/context-guard/session-outcomes.jsonl` | Idle-compact decisions (last 50 lines) |

All reads are fail-open: missing or unparseable files produce graceful fallbacks, never errors. A
log line that is JSON but not an object (`null`, a list, a number) is skipped. Any other failure
prints nothing.

## Registration

Registered in `ctx_guard_settings.py` as:

```python
("UserPromptSubmit", None, "ctx-status", 10),
```

Coexists with `ctxwarn` on the same event. Uses `-S` (no site module) for fast startup since it only imports the standard library.

## Design notes

- Responds only when the first word of the prompt is `/ctx-status`. All other prompts pass through with zero cost.
- Returns output via `systemMessage` so Claude sees it and can respond naturally.
- The compiled `ctx-status` binary in `rust/ctx-status` gives the same output; the parity tests in `tests/test_rust_parity_ctx_status.py` check that.