# Getting started: install, check, use

A walk-through of claude-ctx-guard from install to daily use, with real terminal output and dashboard screenshots. The screenshots come from a test install with made-up sessions (`shop-api`, `notes-app`, `infra-tools`).

![The web dashboard: stat cards and the context token timeline](images/dashboard-1-overview.png)

## Why

Every byte a tool prints stays in the conversation and is sent again on every turn. claude-ctx-guard trims big output before it lands, warns you when the window fills up, and runs `/compact` for you when you step away.

| What | Before | After |
|---|---|---|
| Long Bash log (errors kept) | 20,870 characters | about 5,600 |
| Read of a 227 KB file | the whole file | first 500 lines |
| Idle compact of a busy session | 102k tokens | 20k tokens |

## How it works

The hooks plug into Claude Code's own hook events. Nothing patches Claude Code itself.

| Layer | Hook event | Hook | What it does |
|---|---|---|---|
| Cap | PreToolUse | `context-guard` | Limits a file Read to 500 lines and shrinks images over 250 KB. Long Bash runs through a filter that keeps the first 3 KB, the last 2 KB and the error lines. |
| Trim | PostToolUse | `bash-budget`, `output-budget` | Cuts Bash output over 8 KB, and MCP results over 20 KB, to head, tail and up to 20 error lines. The full text goes to a spill file. |
| Warn | UserPromptSubmit | `ctxwarn` | Reads only the new part of the transcript and warns past 60K tokens, or after 2 compacts, when `/clear` is the better move. |
| Compact | Notification (idle) | `idle-compact` | Waits until you are away, checks it is safe and worth it, then types `/compact` into the right iTerm2 tab. macOS only. |

How idle-compact decides:

1. **Below 60K tokens?** Skip. There is nothing worth saving.
2. **Above the 120K ceiling?** Compact, whatever the cache says. This is the safety net.
3. **Prompt cache hit ratio 85% or more?** Skip. A warm cache makes the next turns cheap anyway, and compacting would rewrite it.
4. **Still idle after the wait (300 s by default)?** The wait grows up to 2× for an hour after each compact, so it never compacts again and again.
5. **Screen safe?** It types only when the prompt is empty, no dialog is open, and the screen is the same one it judged, in the same tab, matched by tty.

Two extras sit on top. **recall** (off by default) brings back up to 2 short excerpts from before a compact for the next 3 prompts, with likely secrets redacted. **calibrate-thresholds** learns per-project thresholds once 5 or more outcomes have piled up. More in [how-it-works.md](how-it-works.md).

## Install

You need Claude Code. Python 3.10+ is optional: without it the compiled hooks are used. Auto-compact needs macOS with iTerm2. On Windows, Claude Code needs Git Bash.

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh | bash
```

To choose a preset and features as you go, add `--interactive`:

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh | bash -s -- --interactive
```

Windows (CMD, PowerShell or Windows Terminal):

```
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex"
```

Homebrew:

```bash
brew install dimcher/tap/claude-ctx-guard
```

The installer copies the hooks into `~/.claude`, backs up `~/.claude/settings.json` and merges the hook entries into it. Your own hooks stay as they are. This is what it prints (trimmed):

```
[INFO] Running pre-flight checks...
[OK] Python 3 found: Python 3.13.13
[OK] git found
[OK] iTerm2 detected (auto-compact typing enabled)
[INFO] Installing hooks with defaults (use --interactive for feature selection)
[OK] Core hooks installed
[OK] Helper scripts installed to ~/.claude/scripts/bin (shrink, claude-roomy, ctx-guard)
[OK] Dashboard installed to ~/.claude/scripts/dashboard (run: ctx-guard dashboard)
[INFO] Installing compiled hooks: prebuilt from the release, else built with cargo...
[INFO] Configuring settings.json...
[OK] settings.json updated (a changed file is backed up first)
[OK] Installation verified successfully

Installed components:
  ✓ context-guard    (PreToolUse Read and image capping)
  ✓ bash-budget      (PostToolUse Bash output capping)
  ✓ output-budget    (PostToolUse MCP result capping)
  ✓ ctxwarn          (UserPromptSubmit context warnings)
  ✓ ctx-status       (UserPromptSubmit /ctx-status command)
  ✓ idle-compact     (Notification auto-compaction)
  ✓ session-snapshot (Stop token snapshots for the dashboard)
  ✓ recall           (excerpts from before a compact, off by default)

Restart Claude Code to activate hooks.
```

Then:

1. **Open a new terminal.** The installer adds `~/.claude/scripts/bin` to your PATH in `~/.zshrc` or `~/.bashrc`, so `ctx-guard` works by name. If you installed with `--no-path`, add this line yourself:

   ```bash
   export PATH="$HOME/.claude/scripts/bin:$PATH"
   ```

2. **Restart Claude Code.** Hooks are read when a session starts.
3. **Type `/ctx-status` in Claude Code.** If you see the health block below, everything is wired up.

All options, manual setup and Windows notes: [install.md](install.md).

## Check it works: `/ctx-status`

`/ctx-status` prints its answer right in the Claude Code window: the version, how big this session's context is, how many compacts happened, and whether any hook is failing. Add `--verbose` for calls and errors per hook and the last idle-compact decisions.

```
claude-ctx-guard v0.633.8
Confidence: 100% (high) · Signal: 0s ago
Context: 83k tokens
Compactions: 0
Hooks: all healthy
Last compact: 20m ago, 102k → 20k tokens (80% saved)
Idle-compact: 4/50 compacted (8%)

Per-hook (last 200 invocations):
  bash-budget: 40 calls, 0 errors (0.0%)
  context-guard: 28 calls, 0 errors (0.0%)
  ctxwarn: 30 calls, 0 errors (0.0%)
  idle-compact: 45 calls, 0 errors (0.0%)
  output-budget: 28 calls, 0 errors (0.0%)

Recent idle-compact decisions (last 5):
  2121s ago: below-threshold (tokens=28287)
  1219s ago: compacted (tokens=102637)
   737s ago: below-threshold (tokens=72408)
```

Confidence starts at 100. It loses 15 points per hook with more than 5% errors, 20 if the size reading is older than 5 minutes, and 30 if there is none. See [ctx-status.md](ctx-status.md).

## Long output: the model gets the part that matters

A test run printed 241 lines of order logs with one card error and one timeout buried in the middle. Without the hook, all 20,870 characters would sit in context for the rest of the session.

Before (raw Bash output):

```
10:00:00 INFO  shop-api.orders  processed order #10000
10:00:01 INFO  shop-api.orders  processed order #10001
… 117 more lines like this …
10:02:00 ERROR shop-api.payments  card declined for order #10120
… 60 more lines …
Traceback (most recent call last):
  File "app/orders.py", line 88, in retry
  TimeoutError: upstream timed out
… 60 more lines …
```

After (what Claude sees, about 5,600 characters):

```
… first 2,949 characters …
[bash-budget: stdout was 20870 characters. Showing the first 2949 and last 1995.
 Full output: ~/.claude/context-guard/spill/bash-….txt]
[bash-budget: error-looking lines from the hidden middle, first 20 at most:]
- 10:02:00 ERROR shop-api.payments  card declined for order #10120
- Traceback (most recent call last):
  File "app/orders.py", line 88, in retry
  TimeoutError: upstream timed out
… last 1,995 characters …
```

Nothing is lost: the full text is in the spill file, and Claude can grep it or read the part it needs. See [budgets.md](budgets.md).

Big file reads are capped before they happen. When Claude asks to read a 227 KB file, `context-guard` rewrites the request:

```json
{"hookSpecificOutput": {
  "hookEventName": "PreToolUse",
  "updatedInput": {"file_path": "~/big-file.py", "limit": 500},
  "additionalContext": "context-guard: ~/big-file.py is 227669 bytes, so only the first 500 lines were read. Use offset/limit or Grep for the rest, or hand the whole file to a subagent."
}}
```

## Warnings

When a session passes 60K tokens, `ctxwarn` adds one short line to the conversation:

```
Context is 83K tokens. Each turn re-reads all of it. Consider /compact, or /clear if this is a new task.
```

After 2 compacts in one session, the advice changes to `/clear` with a handoff note, because each compact throws away detail. See [ctxwarn.md](ctxwarn.md).

## Configure

Settings live in `~/.claude/context-guard/config.json`. Precedence: environment variable, then `config.json`, then per-project calibrated values, then the default.

```bash
claude-ctx-guard-config show                          # every value and where it comes from
claude-ctx-guard-config preset conservative           # apply a preset
claude-ctx-guard-config set idle_compact_tokens 80000 # change one value
claude-ctx-guard-config wizard                        # guided setup
```

| Preset | Compact above | Always compact at | Skip if cache hit ≥ | Idle wait | Good for |
|---|---|---|---|---|---|
| Conservative | 80K | 150K | 90% | 600 s | Long sessions, multi-file refactors |
| **Balanced (default)** | **60K** | **120K** | **85%** | **300 s** | Typical dev work |
| Aggressive | 40K | 80K | 75% | 120 s | Short tasks, saving money |

```
=== Effective Settings ===

  idle_compact_cache_ratio  0.85        [default]
  idle_compact_ceiling      120000      [default]
  idle_compact_tokens       60000       [default]
  idle_compact_wait         300         [default]
  recall_enabled            0           [default]
  recall_max_snippets       2           [default]
  recall_prompts            3           [default]

Config file: ~/.claude/context-guard/config.json
```

To turn on recall: `claude-ctx-guard-config set recall_enabled 1`. To switch auto-compact off for one shell: `export IDLE_COMPACT=off`. All keys: [configuration.md](configuration.md).

## Dashboard

Start it with `ctx-guard dashboard` and open http://127.0.0.1:8765. It reads the logs the hooks already write and updates every 5 seconds. It listens on 127.0.0.1 only. Run it in the background with `ctx-guard dashboard start`, stop it with `ctx-guard dashboard stop`. On macOS a menu bar app can keep it running.

**Dashboard tab.** Context tokens per session over time, with the threshold and ceiling lines. Below: tokens saved per compact, what idle-compact decided and why, hook activity by hour, and a health table per hook.

![Dashboard tab, full page](images/dashboard-1b-overview-full.png)

**Timeline detail.** Hover any point to see the session, its token count and the time. Each drop is a compact.

![Timeline tooltip](images/dashboard-1c-timeline-tooltip.png)

**Technical Details tab.** Hook timings, cache hit ratios and activity heatmaps, for when you want to know why a compact did or did not happen.

![Technical Details tab](images/dashboard-2-technical.png)

**Settings tab.** The same presets and keys as the config tool.

![Settings tab](images/dashboard-3-settings.png)

**Dark theme.** Toggle it with the moon button next to the range picker.

![Dark theme](images/dashboard-4-dark.png)

More in [dashboard.md](dashboard.md).

## Commands

`ctx-guard` (alias `cg`) is the entry point outside Claude Code. Inside Claude Code, the `/ctxGuard` skill does the same.

```
Usage: ctx-guard <subcommand> [args...]

  health           Full health dashboard with timing, anomalies
  calibrate        Re-run threshold calibration from session history
  base             What fills context at start and after compacts
  compact          Trigger manual compaction via iTerm2
  compact-session  Compact one session in its own iTerm2 tab
  config           View or set configuration values
  dashboard        Web dashboard: run it, or start|stop|restart|status
  tray             Manage the menu bar app
  help             Show this help message
```

`claude-roomy` starts Claude Code with a larger compact window (400K by default) for one session only. `settings.json` is not touched, and the next plain `claude` is back to normal.

```bash
claude-roomy                 # resume picker, 400K window
claude-roomy -c              # continue the last session
claude-roomy 600000 -r <id>  # one session, 600K
```

## Safety

- **Fail open.** A missing or broken hook exits quietly and the tool call goes ahead untouched.
- **Nothing leaves your machine.** Logs, spill files and the recall index stay in `~/.claude/context-guard`.
- **Settings are backed up.** `settings.json` is written through a temp file and a backup is kept. A file that doesn't parse is left alone.
- **Uninstall removes only its own files**, checked against the list it installed, and keeps your data unless you add `--purge`.

| | macOS | Linux | Windows |
|---|---|---|---|
| Trimming, warnings, `/ctx-status`, dashboard | Yes | Yes | Yes |
| Auto-compact (`idle-compact`) | Yes (iTerm2) | No | No |
| Menu bar app | Yes | No | No |
| Compiled hooks, no Python | Yes | Yes | Yes, except idle-compact |

## Update and remove

| | Update | Uninstall |
|---|---|---|
| macOS, Linux | `curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/update.sh \| bash` | `curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh \| bash -s -- --uninstall` |
| Windows | run the install command again | CMD `set CTX_GUARD_INSTALL_ARGS=--uninstall`, PowerShell `$env:CTX_GUARD_INSTALL_ARGS='--uninstall'`, then run the install command |
| Homebrew | `brew update && brew upgrade claude-ctx-guard` | see [Homebrew](install.md#homebrew-recommended) |

Your `config.json` is never overwritten on upgrade.
