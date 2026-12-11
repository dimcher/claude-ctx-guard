# Session Snapshot Hook

## Overview

The `session-snapshot` hook records a token usage snapshot to `session-outcomes.jsonl` every time a Claude Code session ends. This ensures the dashboard's **Context Token Timeline** chart shows data for *every* session, not just sessions where idle-compact triggered.

## Why It Exists

Previously, `session-outcomes.jsonl` only received entries when the `idle-compact` hook fired during idle periods. If you worked intensively without triggering auto-compaction, your sessions produced zero data points on the Token Timeline chart — even though `log.jsonl` captured hundreds of hook invocations.

The `session-snapshot` hook closes this gap by recording the final token count at session teardown, giving the dashboard complete visibility into all session activity.

## How It Works

1. **Trigger**: Claude Code fires the `Stop` hook event when a session ends (user exits, `/exit`, timeout, etc.)
2. **Payload**: The hook receives a JSON payload on stdin containing:
   - `transcript_path`: Path to the session transcript JSONL file
   - `session_id`: Unique session identifier
   - `cwd`: Working directory at session end
3. **Token extraction**: Reads the last ~64KB of the transcript, parses the most recent usage entry, and sums `input_tokens + cache_creation_input_tokens + cache_read_input_tokens + output_tokens`
4. **Recording**: Appends a record to `~/.claude/context-guard/session-outcomes.jsonl` with:
   ```json
   {
     "ts": 1797017505.92,
     "tokens": 85432,
     "compacted": false,
     "cwd": "/Users/dimcher/GitHub/my-project",
     "session_id": "abc123",
     "source": "stop-hook"
   }
   ```
5. **Logging**: Also appends to `log.jsonl` for observability:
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
| No usage data in transcript tail | Records `tokens: 0` | `result: "recorded", tokens: 0` |
| JSON parse error on stdin | Exits immediately | Nothing logged |
| `ctx_guard_log` module missing | Falls back to direct file append | Still works |

## Installation

### Automatic (via install.sh)

Future versions of `install.sh` will register this hook automatically. For now, add it manually.

### Manual Registration

Add to `~/.claude/settings.json` under the `Stop` event:

```json
{
  "hooks": {
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "[ -f ~/.claude/scripts/hooks/session-snapshot ] && exec python3 -S ~/.claude/scripts/hooks/session-snapshot || exit 0",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
```

The script must be executable:
```bash
chmod +x ~/.claude/scripts/hooks/session-snapshot
```

## Relationship to idle-compact

Both hooks write to `session-outcomes.jsonl`, but serve different purposes:

| Aspect | session-snapshot | idle-compact |
|--------|-----------------|--------------|
| **Trigger** | Every session end (`Stop` event) | Idle period detection (`Notification` event) |
| **Purpose** | Record final token count for dashboard | Decide whether to auto-compact |
| **`compacted` field** | Always `false` | `true`, `false`, or `null` (pending) |
| **`source` field** | `"stop-hook"` | Not set (implicit) |
| **Decision metadata** | None | threshold, ceiling, would_compact, decision, regret |
| **Frequency** | Once per session | Multiple times per session (each idle period) |

Records from both hooks coexist in `session-outcomes.jsonl`. The dashboard distinguishes them by the `source` field when present. Calibration (`calibrate-thresholds`) ignores `source: "stop-hook"` records since they lack decision context.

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

To disable, remove the `Stop` hook entry from `settings.json` or delete the script file.

## File Locations

| File | Purpose |
|------|---------|
| `hooks/session-snapshot` | Hook script (in repo) |
| `~/.claude/scripts/hooks/session-snapshot` | Installed hook script |
| `~/.claude/context-guard/session-outcomes.jsonl` | Outcome records (shared with idle-compact) |
| `~/.claude/context-guard/log.jsonl` | Hook invocation log |