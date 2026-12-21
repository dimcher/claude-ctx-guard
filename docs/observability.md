# Observability

Logs, health reports, the web dashboard, the menu bar app and the commands you type in Claude Code.

## Log File

All hooks write to `~/.claude/context-guard/log.jsonl`:

```json
{"ts": 1796487725.3, "hook": "idle-compact", "result": "skipped", "tokens": 45000, "would_compact": false}
{"ts": 1796487725.4, "hook": "context-guard", "event": "read", "path": "/large/file.txt", "bytes": 120000}
```

Both `log.jsonl` and `session-outcomes.jsonl` stay small on their own. When a file passes 1 MB, the next write cuts it down to its newest lines (about half a MB) first. Old lines are gone for good, so a `grep` over the log only sees recent history. The health dashboard and the calibration read what is left, and the calibration weights old sessions low anyway.

## Signals Store

ctxwarn writes its latest reading to `~/.claude/context-guard/signals/ctxwarn.json`:

```json
{"ts": ..., "tokens": 45000, "compactions": 0, "growth": {"rate_per_turn": 3200, "samples": 12}}
```

## Health check (`health-dashboard`)

`health-dashboard` (or `--json`) reads the log and session outcomes and prints hook timing, decision counts and anomalies. One anomaly, `hook_failing`, fires when 3 or more of a hook's last 10 log lines are errors. That catches a hook that logs its decision and then crashes on every run, which otherwise looks normal.

An Idle-Compact Sends section shows whether compacts really happen: how many idle-compact workers ended as sent, compact-confirmed, compact-missed, screen-not-safe (by failed check, with the top busy matches) and so on, the confirm rate (confirms that pair with a sent line in the window, over the sends), and the median and longest time from sent to confirmed. If nothing was sent but the screen check refused, it prints one plain line with the biggest reason. Anything unnamed is counted as `other`, with its top result texts listed. `paused-after-misses` counts only the worker's line, not the same line logged for each idle prompt. It uses the same `--days` window.

It also shows each hook's error rate, and a Compiled Hooks section: whether each hook runs as Rust or Python (and why Python: no binary, or `CTX_GUARD_COMPILED=off`), and the content key of the installed binaries.

```bash
~/.claude/scripts/hooks/health-dashboard
~/.claude/scripts/hooks/health-dashboard --json
```

## Web dashboard

The page on the dashboard itself is [dashboard.md](dashboard.md).

A browser-based observability UI that reads the same JSONL logs and presents them in real time:

```bash
ctx-guard dashboard              # http://127.0.0.1:8765, opens the browser
ctx-guard dashboard --port 9000  # custom port
python3 dashboard/server.py      # from a git checkout
```

`ctx-guard dashboard` runs in the foreground and Ctrl+C stops it. To keep it running in the background, use the control commands. Each takes `--port N` (default 8765):

```bash
ctx-guard dashboard start     # background, log in ~/.claude/context-guard/dashboard.log
ctx-guard dashboard status    # running or not, the pid, compiled server or Python server.py
ctx-guard dashboard restart   # stop, then start
ctx-guard dashboard stop      # SIGTERM, then waits for it to exit
```

`start` prints the URL once the server answers, and does nothing if one already answers on the port. `stop` only stops a process that listens on the port and whose command line names our `server.py` (a path ending in `dashboard/server.py`, or a bare `server.py` run from the `dashboard` folder of the install) or `ctx-guard-dashboard` as a whole path word, and only when that path is under this `ctx-guard` install or under `~/.claude/scripts` of the current HOME; a server of another user or another HOME, a bare `ctx-guard-dashboard` name, or a name that merely contains those letters does not count, and only SIGTERM is sent. If another program holds the port it says so, stops nothing and exits non-zero. `status` exits 0 when the dashboard runs and 1 when it does not. `stop` needs `lsof`; on Windows it finds the pid with `netstat -ano`, reads the command line through WMI and ends the process with `taskkill /T /F`. There the working directory cannot be read, so a bare `server.py` is never stopped from the shell — only a whole path word counts. An upgrade restarts a running dashboard on Windows too.

`stop` also creates `~/.claude/context-guard/dashboard-stopped`. While that file exists the menu bar app does not start the server, and its health check does not bring it back. `start` and `restart` remove the file. `status` mentions it when it is there. Only a tray app of this version obeys the file; an older tray app does not know it and may start the server again.

`install.sh` and `update.sh` put the dashboard in `~/.claude/scripts/dashboard/` and `ctx-guard` in `~/.claude/scripts/bin/`; Homebrew puts it in its `libexec`. `ctx-guard dashboard` runs the compiled server `~/.claude/scripts/bin/ctx-guard-dashboard` when it is installed, else `server.py` with the Python the installer recorded (`CTX_GUARD_COMPILED=off` forces Python). If `~/.claude/scripts/bin` is not on your PATH, `install.sh` adds one line to `~/.zshrc` (bash on macOS: the first of `~/.bash_profile`, `~/.bash_login`, `~/.profile` that exists, else `~/.bash_profile`; bash elsewhere: `~/.bashrc`), backs the file up first, and removes the line again on uninstall. If the file cannot be written, the install goes on and prints the line to add. Open a new terminal after installing. Pass `--no-path` to skip this; for other shells it prints the line to add. You can always run `~/.claude/scripts/bin/ctx-guard dashboard`.

The dashboard shows token usage timelines (input / output / cached) with compaction markers, per-session trajectories for active sessions, hook invocation stats with error rates, an idle-compact funnel (sent → confirmed → skipped with reasons), and a live config editor that validates thresholds before writing. Updates stream via SSE every 5 s; the server binds to localhost only and requires no authentication. See [docs/dashboard.md](dashboard.md) for the full endpoint reference, security model, and development setup.

## Menu bar app (macOS) and tray app (Windows)

On macOS, `install.sh` also installs `CtxGuard.app`, a menu bar icon that opens the dashboard. It takes the prebuilt app from the release it installs and checks it with `gh attestation verify`, like the prebuilt hooks (without a signed-in `gh`, set `CTX_GUARD_ALLOW_UNVERIFIED=1` to accept it unverified). When the release has no app and `cargo tauri` is installed (`cargo install tauri-cli --locked`), it builds the app instead. The app goes to `/Applications`, or to `~/Applications` when `/Applications` cannot be written, and a LaunchAgent starts it at login. Its log is `~/Library/Logs/ctx-guard-tray.log`.

The installer records the app's checksum in `~/.claude/context-guard/installed-tray.sha256`. An upgrade replaces only that app; a `CtxGuard.app` it did not install is left as it is (the tray app is then not installed there, and the installer says what to do: remove that app by hand and run it again; an older install without a manifest counts as ours only under your home folder and with our bundle id; one in /Applications is left alone), and uninstall leaves it in place. `ctx-guard tray stop` and `uninstall` stop only the app recorded there, `~/Applications/CtxGuard.app` or `/Applications/CtxGuard.app`, matched by its full path. The icon stays in the menu bar and its tooltip says whether a Claude Code session is open. A session counts as open while it is active or idle; only a closed one does not. To hide the icon while no session is open, create `~/.claude/context-guard/tray-hide-when-idle`. The number of open sessions shows next to the icon on macOS (nothing while there are none) and in the tooltip on Windows. It comes from the same check that wakes and sleeps the app, and keeps its last value when that check cannot tell. Untick "Show session count" in the icon's menu to turn it off; this creates `~/.claude/context-guard/tray-hide-session-count`, and deleting that file turns it back on.

The app keeps running, but it sleeps while no Claude Code session is open. It finds open sessions from the files Claude Code keeps in `~/.claude/sessions` (one per session, written when the session starts and removed when it ends). A file counts only while its process runs and started at the time the file says, so a file left behind by a crash or a reused process id does not count. The app watches that folder, so it wakes as soon as a session starts. As a backstop it also looks every 30 seconds while awake and every 5 minutes while asleep (every 30 seconds when the folder cannot be watched). When it cannot tell (the folder cannot be read, or a file that cannot be read was written in the last minute), it keeps its current state. A bad file older than a minute is treated as left behind.

Asleep, the app stops its health checks and stops the dashboard server it started itself. A server started another way, such as `ctx-guard dashboard start`, keeps running. It does not write `dashboard-stopped`, so the server comes back when a session starts. Opening the dashboard or the panel from the icon while asleep starts the server right away. If you stopped the dashboard on purpose, it stays stopped in both cases. `ctx-guard tray status|start|stop` manages the running app.

### On Windows

`install.sh` (run in Git Bash, or through `install.ps1`) installs the same app as `%LOCALAPPDATA%\Programs\CtxGuard\CtxGuard.exe`. It takes `ctx-guard-tray-windows.zip` from the release, checks it like the macOS app, and builds it with `cargo` when the release has none. The `CtxGuard` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` starts it at login. The checksum goes in the same `installed-tray.sha256`; a `CtxGuard.exe` the installer did not put there is moved to `.stale/`.

The icon sits in the notification area. Windows hides new icons in the ^ overflow next to the clock until you drag them onto the taskbar. Left click opens the panel, above the icon when the icon is in the lower half of the screen and below it otherwise. The Compact button is not shown, because it needs iTerm2. The app needs the WebView2 runtime that comes with Windows 10 and 11. Starting it a second time does nothing: the running copy keeps going.

`ctx-guard tray status|start|stop` works on Windows. `stop` ends only the app installed at the recorded path, together with the dashboard server it started, and no other program called CtxGuard.exe. The installer does the same before an upgrade or uninstall. A dashboard server started by hand with `ctx-guard dashboard start` is left running. `ctx-guard tray install` and `uninstall` are macOS only. Stopping the dashboard server from the app ends it and its children with `taskkill /T /F` (a windowless console program ignores a polite stop), only for a server that passes the same ownership check as on macOS. That check also requires an absolute `dashboard/server.py` path to be one of the places the app starts it from.

The app starts the dashboard server and restarts it when it stops answering. Right-click the icon for the menu: Open Dashboard, Restart Dashboard, Stop Dashboard (it reads Start Dashboard while the server is stopped on purpose) and Quit CtxGuard. Stop and Start use the same `dashboard-stopped` file as `ctx-guard dashboard stop`, so a stopped server stays stopped until you start it, also after the app restarts. The panel that opens on left click has a Restart button next to Dashboard and Health. It restarts the server through the app, shows "Restarting…" while it runs, and goes back to "Restart" once the server answers (or shows a short error). Stop and Restart act on any dashboard server of ours that listens on port 8765, including one started by `ctx-guard dashboard start` or by the installer (same ownership check as the CLI, SIGTERM only). If another program holds the port, or the old server will not exit, nothing is killed and the panel shows the reason instead of "Dashboard restarted". While the dashboard is stopped on purpose, the panel says so and tells you to press Restart or run `ctx-guard dashboard start`.

## What fills the context (`context-base`)

See also [context-base.md](context-base.md).

The hooks above cap what a tool adds. Most of the context after a compact is not tool output, though: it is what Claude Code attaches again (skill list, invoked skills, deferred tool list, instructions). `context-base` reads the transcripts and shows it:

```bash
~/.claude/scripts/hooks/context-base            # last 7 days
~/.claude/scripts/hooks/context-base --days 14 --json
```

It reports the tokens on the first call of each session and on the first call after each compact (by trigger), the average estimated tokens per attachment type after a compact, the invoked skills attached again most, and the deferred tools per MCP server, with the servers that are listed but not connected. Token counts per attachment are estimates (characters / 4); the session-start and after-compact numbers are the real usage from the API.

## Does the compact really happen

After the worker types `/compact`, it keeps watching the transcript for the compact boundary line. If the line shows up it logs `compact-confirmed`. If not, it logs `compact-missed`. If the session has left its terminal by then, it logs `compact-unconfirmed` instead and does not count a miss. Each worker outcome in `session-outcomes.jsonl` is written after this check, so `compacted` is true only for a confirmed compact.

A miss more than 24 hours after the last one starts the count again at 1. Three misses in a row pause idle-compact for 24 hours. A `paused` line (with `until`) is logged when the pause starts. While it lasts, each idle prompt that would compact logs `paused-after-misses` and starts no worker. A worker that was already waiting checks the pause again just before it types, and logs `paused-after-misses` instead of typing. When the 24 hours are over, the miss count resets. A confirmed compact also resets the count. The count lives in `idle-compact.json` under the `_confirm` key.

To try idle-compact without typing anything, set `IDLE_COMPACT=shadow`. The decision, the queue, the wait and the screen check all run as usual, and the log shows `would-send` where `sent` would be. A shadow run marks the idle period `shadow` in `idle-compact.json`, so it stops a re-queue but does not count as a compact and does not lengthen the wait. `calibrate-thresholds` ignores outcomes with decision `would-send`, `compact-missed`, `compact-unconfirmed`, `paused-after-misses`, `worker-error` or `worker-error-after-send`.

If the worker fails before it writes its outcome (a transcript read, osascript or state lock error), it writes one with `compacted` false and decision `worker-error`, so the pending record never stays open. The error line is still logged. If the error comes after `/compact` was typed, the outcome is `compacted` true with decision `worker-error-after-send` (sent, not confirmed); it counts no miss, and `calibrate-thresholds` ignores it. A worker killed by a signal, or a Rust panic, writes no outcome and leaves the decision-time record pending: the crash guard in the Rust build only logs the panic and runs around the whole hook, so the worker never gets to record anything. To clean those up, each idle prompt checks the end of `session-outcomes.jsonl` first. A pending record of a session that has no worker outcome after it, and that is older than the longest a worker can run (the longest idle wait with backoff, plus the confirm window, plus 10 minutes), is closed with `compacted` false and decision `worker-lost`. Closing only appends a line, under the same lock as `idle-compact.json`, and does nothing when no record is that old. `calibrate-thresholds` ignores `worker-lost` the same way it ignores `worker-error`. The close is best effort: a laptop that slept, or a lowered wait setting, can close a worker that later still writes its own outcome. That does no harm, because `calibrate-thresholds` ignores `worker-lost`. When the idle period is already claimed and no worker is queued, the hook writes its own outcome right away with `compacted` false and decision `already-handled` (ignored by `calibrate-thresholds` too), so its pending record never takes the answer meant for another one.

`IDLE_COMPACT=off` stops new compacts. It does not stop a worker that is already waiting to send one. To cancel that worker too:

```bash
pkill -f 'idle-compact --worker'
```

When the worker sees background work on screen, it logs `screen-not-safe` with `failed_check: background-work` and `busy_match`, the text that matched (for example `2 shells`).

Background work is this session's own: `esc to interrupt`, a count like `2 shells` or `1 agent`, the `↓ to manage` hint, or a `◯ name` row in the agent list. A subagent with no shell shows only the last two. The footer's `← N agents` pill is ignored, because it counts other Claude Code sessions on the machine.

The prompt counts as empty when the `❯` line has nothing after it, or only the grey hint a fresh prompt shows, like `Try "how does <filepath> work?"`. Anything else on that line is `prompt-not-empty`, and the log keeps the first 80 characters of it.

## User Commands

Type these in any Claude Code prompt to interact with claude-ctx-guard directly.

### `/ctx-status` — Quick health check

Shows context size, version, compaction count, signal staleness, confidence score, and hook health in one line:

```
/ctx-status
→ claude-ctx-guard v0.606.9 · Confidence: 95% (high) · Signal: 12s ago
  Context: 42k tokens (+~500/turn) · Compactions: 1 · Hooks: all healthy
```

Add `--verbose` for per-hook error breakdown and idle-compact decision stats:

```
/ctx-status --verbose
```

Confidence is a 0–100 score derived from recent hook error rates and signal freshness. Stale signals (>5 min) or hooks with >5% error rate reduce it.

### `/ctxGuard` — Unified command dispatcher

A single entry point for all interactive operations. It is a Claude Code skill: Homebrew links it, and `install.sh` copies it with `--with-skill` or `--interactive`. `update.sh` refreshes it only when the installer put it there and it was not edited since. Automatic hooks (context-guard, bash-budget, output-budget, idle-compact, ctxwarn) stay on their native events and are not affected.

| Subcommand | Description |
|-----------|-------------|
| `/ctxGuard status` | Same as `/ctx-status` (default when no subcommand given) |
| `/ctxGuard health` | Full health dashboard with timing, anomalies, send outcomes |
| `/ctxGuard calibrate` | Re-run threshold calibration |
| `/ctxGuard base` | Show what fills the context at start and after compacts |
| `/ctxGuard compact` | Trigger manual compaction without waiting for idle |
| `/ctxGuard config` | View or set configuration values |
| `/ctxGuard help` | List all subcommands with descriptions |
