# Session Snapshot Hook

## Overview

The `session-snapshot` hook keeps one token snapshot per session in `session-outcomes.jsonl`. This ensures the dashboard's **Context Token Timeline** chart shows data for *every* session, not just sessions where idle-compact triggered.

## Why It Exists

Previously, `session-outcomes.jsonl` only received entries when the `idle-compact` hook fired during idle periods. If you worked intensively without triggering auto-compaction, your sessions produced zero data points on the Token Timeline chart, even though `log.jsonl` captured hundreds of hook invocations.

The `session-snapshot` hook closes this gap by recording the latest token count of every session.

## How It Works

1. **Trigger**: Claude Code fires the `Stop` hook event after every assistant turn, not only at the end of a session. The hook therefore keeps one record per session and replaces it on each Stop, so the record always holds the latest count.
2. **Payload**: The hook receives a JSON payload on stdin containing:
   - `transcript_path`: Path to the session transcript JSONL file
   - `session_id`: Unique session identifier (a payload without one writes nothing)
   - `cwd`: Working directory
3. **Token extraction**: Reads the last ~2 MB of the transcript and takes the latest main-thread usage entry (sidechain and synthetic entries are skipped). The total is `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`, the same formula as every other hook; `output_tokens` is not counted. If a compact marker (`compact_boundary` or `isCompactSummary`) comes after the last usage, the count is `0`.
4. **Recording**: The first Stop of a session appends a record to `~/.claude/context-guard/session-outcomes.jsonl`; later Stops of the same session rewrite the file with that record replaced (other records are kept as they are). Both happen under the file's lock, the rewrite goes through a temp file and a rename, and a file over 1 MB is cut to its newest 512 KB of whole lines, the same rule as `log.jsonl`:
   ```json
   {
     "ts": 1797017505.92,
     "tokens": 85432,
     "compacted": false,
     "cwd": "/Users/dimcher/GitHub/my-project",
     "session_id": "abc123",
     "source": "session-snapshot"
   }
   ```
5. **Logging**: Only the first Stop of a session appends to `log.jsonl`:
   ```json
   {
     "ts": 1797017505.92,
     "hook": "session-snapshot",
     "result": "recorded",
     "tokens": 85432,
     "session_id": "abc123"
   }
   ```

## Failure Modes

The hook **fails open** — any error is silently ignored so session teardown is never blocked:

| Scenario | Behavior | Log Entry |
|----------|----------|-----------|
| No transcript path in payload | Skips recording | `result: "no-transcript"` |
| Transcript file doesn't exist | Skips recording | `result: "no-transcript"` |
| Transcript unreadable (permissions) | Skips recording | Silently ignored |
| No session id in payload | Skips recording | `result: "no-session-id"` |
| No usage data in transcript tail | Records `tokens: 0` | `result: "recorded", tokens: 0` |
| JSON parse error on stdin | Exits immediately | Nothing logged |
| `ctx_guard_log` or `ctx_guard_transcript` module missing | Writes nothing | Nothing logged |

## Installation

`install.sh` and `update.sh` copy the script and wire it under the `Stop` event with a 10 second timeout, and uninstall takes the entry out again. It is in `HOOK_SPECS` in `hooks/ctx_guard_settings.py` like the other hooks.

It also has a compiled twin (`session-snapshot`, written in Rust), so installs without Python 3, including Windows installs, record snapshots too. The twin writes the same log rows and the same `session-outcomes.jsonl` records.

If you added the hook to `settings.json` by hand before it was wired, remove that entry. It looked like this:

```json
"command": "[ -f ~/.claude/scripts/hooks/session-snapshot ] && exec python3 -S ~/.claude/scripts/hooks/session-snapshot || exit 0"
```

The installer does not recognise that hand-written form as its own, so leaving it in runs the hook twice on every turn. That is harmless (each run replaces the same record) but wasted work.

## Relationship to idle-compact

Both hooks write to `session-outcomes.jsonl`, but serve different purposes:

| Aspect | session-snapshot | idle-compact |
|--------|-----------------|--------------|
| **Trigger** | Every assistant turn (`Stop` event) | Idle period detection (`Notification` event) |
| **Purpose** | Record latest token count for dashboard | Decide whether to auto-compact |
| **`compacted` field** | Always `false` | `true`, `false`, or `null` (pending) |
| **`source` field** | `"session-snapshot"` | Not set (implicit) |
| **Decision metadata** | None | threshold, ceiling, would_compact, decision, regret |
| **Frequency** | One record per session, replaced on each Stop | Multiple times per session (each idle period) |

Records from both hooks coexist in `session-outcomes.jsonl`. The dashboard distinguishes them by the `source` field when present. Calibration (`calibrate-thresholds`) ignores records with `source` `"session-snapshot"` (and the older `"stop-hook"`), and any record without a numeric `tokens` field, since snapshots lack decision context and would skew its percentile and fallback pool.

## Dashboard Integration

The dashboard's Token Timeline chart plots all entries from `session-outcomes.jsonl` where `tokens > 0`. With `session-snapshot` active:

- **Before**: Only sessions where idle-compact fired appeared on the chart
- **After**: Every session with recorded token usage appears, regardless of compaction

The Hook Activity chart (which reads `log.jsonl`) already showed all sessions. The Token Timeline now matches that completeness.

## Testing

Test with a mock payload:
```bash
echo '{"transcript_path": "/path/to/transcript.jsonl", "session_id": "test-123", "cwd": "/tmp"}' | \
  python3 ~/.claude/scripts/hooks/session-snapshot
```

Verify the log entry:
```bash
tail -1 ~/.claude/context-guard/log.jsonl | python3 -m json.tool
```

## Configuration

No environment variables or configuration options. The hook is intentionally minimal — it either records a snapshot or silently does nothing.

To turn it off, remove its `Stop` entry from `settings.json` or delete the script (the wired command exits quietly when the script is gone). Either one comes back on the next install or update.

## File Locations

| File | Purpose |
|------|---------|
| `hooks/session-snapshot` | Hook script (in repo) |
| `~/.claude/scripts/hooks/session-snapshot` | Installed hook script |
| `~/.claude/context-guard/session-outcomes.jsonl` | Outcome records (shared with idle-compact) |
| `~/.claude/context-guard/log.jsonl` | Hook invocation log |