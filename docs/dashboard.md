# Dashboard

A local, real-time observability UI for claude-ctx-guard. The dashboard reads the same JSONL logs that the hooks write and presents token usage, compaction events, hook health, and per-session trajectories in a single browser tab.

## Quick start

```bash
python3 dashboard/server.py              # http://127.0.0.1:8765
python3 dashboard/server.py --port 9000  # custom port
```

To run it in the background and control it, use `ctx-guard dashboard start|stop|restart|status [--port N]`. `stop` only stops our own server (it checks the port and the process command line), and it writes `~/.claude/context-guard/dashboard-stopped` so the menu bar app does not bring the server back. `start` removes that file. A tray app older than this feature ignores the file, and when the server is stopped from outside it counts that as a compiled-server failure and runs `server.py` with Python from then on; update the tray app to avoid that. See [observability.md](observability.md#web-dashboard) for the details and the menu bar app's Restart Dashboard, Stop Dashboard and Start Dashboard items.

The server binds to **127.0.0.1 only** — it is not reachable from other machines. Press `Ctrl+C` to stop; the server tells open SSE streams to stop and exits without waiting for them.

## Architecture

```
~/.claude/context-guard/
├── log.jsonl              ← hook events (context-guard, ctxwarn, idle-compact, …)
└── session-outcomes.jsonl ← compact outcomes + token snapshots

dashboard/
├── server.py              ← stdlib HTTP server + JSON API + SSE
├── index.html             ← self-contained SPA (Chart.js via CDN)
└── src/main.ts            ← TypeScript client (Vite+ → dist/main.js)
```

`server.py` has zero runtime dependencies beyond Python 3.10+. The front end builds with Vite+ (`vp`); Chart.js is loaded from jsDelivr at runtime.

## Endpoints

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/` | Dashboard HTML. Self-contained; no build step needed to view. |
| `GET` | `/api/stats` | Aggregated statistics: hook counts, error rates, idle-compact funnel, cache ratios, hourly/minute activity heatmaps. Accepts `?days=N` to limit every section to the last N days (0 or missing means all time). Each `hooks[name]` object carries `last_ts`, the epoch timestamp of that hook's newest log entry, or `null` when none has a numeric `ts`. |
| `GET` | `/api/timeline` | Per-event time series: token usage (input/output/cached), compaction markers, cache-ratio samples, session trajectories. Accepts `?days=N` like `/api/stats`. Hour and minute buckets use the local time of the machine running the server. |
| `GET` | `/api/live` | Server-Sent Events stream. Pushes an update every 5 s from the shared incremental cache. Accepts `?days=N`. |
| `GET` | `/api/info` | Static facts about the running server: `{ "server": "python" or "rust", "version", "started_at" (epoch seconds), "uptime_s", "port", "pid", "files": [{ "name", "path", "bytes", "mtime" }] }`. `version` is the first line of `~/.claude/scripts/VERSION` (`unknown` when missing). `files` lists `log.jsonl`, `session-outcomes.jsonl` and `config.json` with `~` for the home folder; `bytes` and `mtime` are `null` for a missing file. Not part of the `/api/live` stream. The Python and Rust servers answer alike apart from `server`, `started_at`, `uptime_s` and `pid`. |
| `GET` | `/api/config` | Current resolved thresholds from `ctx_guard_config`. Read-only snapshot. |
| `POST` | `/api/config` | Update one or more numeric thresholds. Body: `{ "KEY": value, … }`. Validates type and min/max bounds before writing. Returns `{ "status": "ok", "updated": [...] }` or a 400 with per-key errors. |

All JSON responses include security headers (`Content-Security-Policy`, `X-Content-Type-Options: nosniff`, `Cache-Control: no-store`). File reads are guarded against path traversal outside `~/.claude/context-guard/`.

## What the dashboard shows

### Stats cards
Top-level KPIs computed in a single pass over both log files:
- **Total hook invocations** and per-hook breakdown with result distribution
- **Error count** per hook with the most recent error message and timestamp
- **Idle-compact funnel**: sent → confirmed → skipped, with skip-reason counts (`skipped-cache`, `activity-during-wait`, `screen-not-safe`, `no-transcript`, `needs-compact`, `queued`)
- **Cache ratio** timeline (sampled on `skipped-cache` events)

### Recall card
Summarizes the recall hook's rows in the selected date range: injections, hit rate (injections as a percent of injections plus misses, shown as a dash when there are none), estimated tokens added (characters / 4) and index runs, plus a small "N errors" line when the hook logged failures (`recall_error`). `/api/stats` carries the same numbers in a `recall` block, along with `chunks_indexed`, `misses`, `errors`, `chars_injected` and `sessions_with_recall`. The card reads "No recall yet" until the hook has logged something.

### Token timeline chart
Time-series line chart of input, output, and cached tokens across all live sessions. Compaction events appear as amber dashed vertical markers. A date-frame selector filters to 24 h, 3 d, or 7 d windows. Hover tooltips show exact values; keyboard navigation moves between points.

### Session trajectories
Per-session token-usage curves for open sessions. A session is open while a file in `~/.claude/sessions` names it (as `sessionId` or in `formerNames`) and `ps` does not prove that file's process gone (no such pid, or one that started at another time). An open session is listed however old its last reading is: `idle` when its file says `idle` or after 30 quiet minutes, `active` while it says `busy` or `shell`. Every other session has closed: it is listed as `closed` for 10 minutes after its last reading, then dropped, even when no session is open at all. The check is one `ps -A` run per refresh, taken after the files are read. If that run fails, times out, does not list the dashboard's own process or has a line that cannot be read, no file is called gone and nothing is closed. A file without a usable pid, or whose pid runs another program started at the same time, keeps its session open. While `ps` is broken a closed session can show as working until the next good check, deleting the sessions folder turns off closing (so a busy session falls back to the 30-minute rule), and an empty sessions folder shows every listed session as closed. A dashboard that cannot see the session processes (another user, a container) sees every session as closed. The chart and the open-session counts leave closed sessions out, and the tray shows them without a Compact button. With no sessions folder, `ps` unavailable (Windows), or a file there that cannot be read, nothing is called closed and sessions are listed for 4 hours after their last reading. Each trajectory is derived from the working directory basename so you can tell projects apart at a glance.

### Activity heatmap
Hourly and per-minute hook-invocation counts, useful for spotting when background hooks fire unexpectedly or when idle-compact triggers cluster.

### Config panel
Live view of the resolved threshold configuration. Editable fields validate on submit — non-numeric values, out-of-range numbers, and unknown keys are rejected with inline error messages before any write occurs.

## Security model

- **Localhost-only binding.** The server never listens on `0.0.0.0` or `::`. There is no authentication because there is no network exposure.
- **Path traversal guard.** Every log read resolves the target and verifies it lives under `STATE_DIR`; anything else is ignored. The built bundle is served only from `dashboard/dist/`. Symlinks that escape the state directory are rejected.
- **Input validation.** The `--port` flag is bounds-checked (1024–65535). Config POST bodies are validated key-by-key; malformed payloads get a 400, not a 500, and a body over 64 KB gets a 413 before it is read.
- **Graceful shutdown.** `SIGTERM` and `SIGINT` set a shutdown event and stop the accept loop from a helper thread (calling `shutdown()` from the signal handler would deadlock the main thread). The event wakes every SSE stream, so each one ends its loop at once instead of waiting for the next tick. Request threads are daemon threads and are not joined: the server socket closes and the process exits without waiting for them, so a request still in flight at that moment is cut off.
- **No external writes.** The dashboard reads logs and config; it never modifies log files, outcomes, or any state outside the explicit `/api/config` endpoint.

## Data freshness

Every endpoint reads through one shared cache per file (`CachedJsonl`). It remembers the byte offset and inode, parses only the lines appended since the last call, leaves a half-written last line for the next call, and starts over when the file is truncated or replaced (for example by log rotation). Repeated `/api/stats`, `/api/timeline` and SSE ticks therefore cost one `stat` call when nothing changed, and no connection keeps its own copy of the log in memory.

The browser pauses its fallback polling while the stream is open or the tab is hidden. The tray monitor window stops polling while it is hidden and only asks for the last day (`?days=1`).

## Integration with the hook loop

The dashboard is a **read-only observer** of the same data pipeline the hooks use:

```
hooks write → log.jsonl / session-outcomes.jsonl → dashboard reads → browser renders
                                         ↑
                              calibrate-thresholds also reads these
```

Changes made through `/api/config` take effect on the next hook invocation because `ctx_guard_config` re-resolves thresholds on every call. There is no restart required for either the hooks or the dashboard server.

## Development

```bash
cd dashboard
npm install
npm run build      # vp build: bundle src/main.ts → dist/main.js
npm run watch      # rebuild on source changes
npm run check      # vp check: format, lint and type check
npm run format     # vp fmt
npm test           # vp test
```

Tests live in `tests/test_dashboard.py` and cover the JSONL reader, incremental reader, stats computation, API endpoints, SSE streaming, config validation, and security guards. Run them with:

```bash
python3 -m pytest tests/test_dashboard.py -v
```