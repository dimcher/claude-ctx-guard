# claude-ctx-guard

![License](https://img.shields.io/github/license/dimcher/claude-ctx-guard)

Smart auto-compaction hooks for [Claude Code](https://claude.com/claude-code) that keep context windows small without harming active sessions.

See [CHANGELOG.md](CHANGELOG.md) for version history and release notes.

> **Changed defaults after v0.600.11.** MCP results over 20 KB in the main thread are cut to their first 6 KB and last 2 KB (`OUTPUT_BUDGET=off` to keep them whole). Bash output is trimmed after the call instead of by rewriting the command, on Claude Code 2.1.339 and newer only; older versions keep the wrapper (`CONTEXT_GUARD_BASH_WRAP=on BASH_BUDGET=off` for the old behaviour in the main thread; subagent Bash is never wrapped). idle-compact keeps its ceiling 20K below Claude Code's own compact point, learned from past compacts, so it can only go down.

## Quick Install

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh | bash
```

The installer will:
1. Check prerequisites (git; Python 3 if found; optionally iTerm2)
2. Ask which threshold preset to use (interactive mode)
3. Copy hook scripts to `~/.claude/scripts/hooks/`
4. Safely merge hook entries into `~/.claude/settings.json` (backs up first)
5. Create state directories (`~/.claude/context-guard/signals/`)
6. Verify the installation (hooks executable, syntax checks, settings wired, dry-run hooks). The test suite runs only with `--verify`

### Without Python

Python 3 is optional on macOS, Linux and Windows. When the installer finds no usable `python3` and `CTX_GUARD_PYTHON` is not set, it installs the compiled hooks (prebuilt, or built with `cargo`) and wires each hook to its binary alone. If not every binary can be installed, it stops with a message to install Python 3 or Rust, and leaves `settings.json` as it was. `update.sh` and the uninstaller follow the same rules.

Without Python, `ctx-guard` runs as the compiled `ctx-guard-cli` when it was built, and each subcommand runs its compiled tool; `ctx-guard base` and `ctx-guard config` run the compiled `context-base` and `claude-ctx-guard-config`. A subcommand with no compiled tool prints a short "needs Python 3" note. Without the compiled CLI, `ctx-guard` prints that note (`ctx-guard dashboard` still starts the compiled web dashboard), while `context-base` runs as its compiled binary from `~/.claude/scripts/bin`. You also do not get `health-dashboard`, `calibrate-thresholds` or the test suite in the install check. The hooks themselves work the same. Install Python 3 later and run `update.sh` to switch to the full set.

### Windows

Python 3 is optional (see Without Python above). For the full set of tools, install [Python 3](https://www.python.org/downloads/windows/) first and tick "Add python.exe to PATH". Then paste this into CMD, PowerShell, Windows Terminal or the Win+R box:

```
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.ps1 | iex"
```

`install.ps1` finds Git Bash and runs `install.sh` in it. If Git for Windows is not installed, it installs it with winget first (set `CTX_GUARD_NO_WINGET=1` to stop that; then install it from [git-scm.com](https://git-scm.com/download/win)). Claude Code needs Git Bash too: without it, it runs PowerShell in place of the Bash tool and the Bash hooks never fire.

In Git Bash you can also run the usual command:

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh | bash
```

Do not run that one in CMD or PowerShell: there `bash` starts WSL, and it fails with "Windows Subsystem for Linux has no installed distributions" when no Linux is installed.

To uninstall, run `install.ps1` with `--uninstall` (`.\install.ps1 --uninstall`, or set `CTX_GUARD_INSTALL_ARGS=--uninstall` before the one-line command). Running it again updates. Without Python the compiled hooks do all the work. A `python3` command is not needed: a python.org install with only `python.exe` works. The hooks go into `%USERPROFILE%\.claude`, the folder Claude Code reads, even when Git Bash's `HOME` points somewhere else.

On Windows you get the context warnings, Read and output budgets, stats and the web dashboard. These parts stay macOS only:

- **Auto-compaction and the Compact buttons**: they read and type into an iTerm2 tab. On Windows the idle-compact hook does nothing; Claude Code's own idle compaction runs instead. To make it compact earlier than its default of 200k tokens, set `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS` in the `env` block of `~/.claude/settings.json`.
- **The menu bar app**.

The compiled hooks do install on Windows, as `.exe` files from the release (or built with cargo), for every hook but idle-compact. Without Python, idle-compact stays wired and exits at once, since it has no Windows build.

Inside WSL it works the same way, as long as Claude Code also runs inside WSL. The native Windows app does not read hooks installed in WSL.

### Install Options

| Flag | Description |
|------|-------------|
| *(none)* | Non-interactive: installs hooks with safe defaults |
| `--interactive` | Ask for a threshold preset |
| `--verify` | Check the installed copy without reinstalling: the same checks as an install, plus the test suite |
| `--with-skill` | Also install the `/ctxGuard` skill to `~/.claude/skills/ctxGuard` (interactive mode always does). A `SKILL.md` there that is not ours is saved as `SKILL.md.bak.*` first |
| `--no-path` | Do not add `~/.claude/scripts/bin` to PATH in your shell rc file (same as `CTX_GUARD_NO_PATH=1`) |
| `--no-tray` | Do not install the CtxGuard menu bar app on macOS (same as `CTX_GUARD_NO_TRAY=1`) |
| `--uninstall` | Remove the hooks and settings entries that are ours. A hook file you wrote yourself, or one of ours you changed, is left in place with a warning. The `/ctxGuard` skill is removed only if it is the copy we installed, and folders the installer created are removed only if they are empty. Only the `export SMART_COMPACT=observe` line older installers wrote is taken out of shell profiles. `settings.json` and shell profiles are backed up first, and the state directory (config, logs, learned data) is moved to `~/.claude/context-guard.removed-<timestamp>` |
| `--uninstall --purge` | Same, but delete the state directory instead of moving it aside |

### Homebrew (Recommended)

```bash
brew install dimcher/tap/claude-ctx-guard
```

That's it. The formula automatically installs all hooks, creates state directories, discovers your Python path, and wires hook entries into `~/.claude/settings.json`. Restart Claude Code to activate.

To remove it, take the hooks out of `settings.json` first, then uninstall:

```bash
python3 "$(brew --prefix)/opt/claude-ctx-guard/libexec/hooks/ctx_guard_settings.py" --remove ~/.claude/settings.json
brew uninstall claude-ctx-guard
```

To update later:

```bash
brew update && brew upgrade claude-ctx-guard
```

Upgrading refreshes symlinks and reconciles `settings.json` automatically. A file in `~/.claude/scripts/hooks` that is not a link into the formula and does not match `installed-hooks.sha256` is left alone with a warning. The formula also links the `/ctxGuard` skill (set `CONTEXT_GUARD_SKIP_SKILL=1` to skip it), unless a `SKILL.md` that is not ours is already there.

`Formula/claude-ctx-guard.rb` in this repo is a template (`vVERSION` and a placeholder hash). The tap's own update workflow publishes the real formula for each release.

### Manual Installation

If you prefer not to use the installer or Homebrew, see the [Manual Setup](#manual-setup) section below.

## Architecture Overview

```
┌─────────────────────────────────────────────────────────────────────┐
│                        Claude Code Session                          │
│                                                                     │
│  User Prompt ──► ctxwarn ──► Warn if context > threshold            │
│       │              │         • Incremental scan (O(δ) per turn)   │
│       │              │         • Growth rate tracking               │
│       │              │         • Writes signals.json["ctxwarn"]     │
│       │              ▼                                              │
│       │         Claude responds                                     │
│       │              │                                              │
│       │         Tool call (Bash/Read)                               │
│       │              │                                              │
│       │              ▼                                              │
│       │         context-guard ──► Cap output before it enters ctx   │
│       │              │           • Bash → wrap only if needed       │
│       │              │           • Read → limit to 500 lines        │
│       │              │           • Image → shrink if > 250KB        │
│       │              ▼                                              │
│       │         context-guard-filter                                │
│       │              │           • First 3KB live                   │
│       │              │           • Error lines preserved            │
│       │              │           • Last 2KB kept                    │
│       │              │           • Middle → spill file reference    │
│       │              ▼                                              │
│       │         bash-budget / output-budget (PostToolUse)           │
│       │              │           • Bash over 8KB → head+errors+tail │
│       │              │           • MCP over 20KB → head+tail+spill  │
│       │              ▼                                              │
│       │         Tool result enters context                          │
│       │                                                             │
│       │  ◄── 60s idle ──────────────────────────────────────────►   │
│       │              │                                              │
│       │              ▼                                              │
│       │         idle-compact ──► Decision                           │
│       │              │           • Cache ratio check (skip if >85%) │
│       │              │           • Absolute ceiling (always compact)│
│       │              │           • Cooldown scaling (backoff)       │
│       │              ▼                                              │
│       │         Types /compact into iTerm2 tab                      │
│       │                                                             │
│  Shared state: ~/.claude/context-guard/signals/                     │
│  Logs:         ~/.claude/context-guard/log.jsonl                    │
└─────────────────────────────────────────────────────────────────────┘
```

## How It Works (the friendly version)

Think of it as three bodyguards for your context window:

```
   you type something
        │
        ▼
  ┌───────────┐   "your context is getting full —
  │  ctxwarn  │    78% and climbing"            ← the lookout
  └───────────┘
        │
        ▼
  ┌──────────────┐  every Bash/Read/MCP result gets trimmed
  │context-guard │  BEFORE it enters the window:    ← the bouncer
  │ bash-budget  │  • Bash over 8KB? middle → spill file,
  │output-budget │    errors kept, head and tail kept
  └──────────────┘  • MCP over 20KB? head, tail, spill path
                    • big images shrunk, big reads capped
        │
        ▼
  ┌──────────────┐  you walk away for 60s and the
  │ idle-compact │  window is still heavy:          ← the janitor
  └──────────────┘  it types /compact for you
                    (only when it's actually safe
                     and worth it)
```

Result: the model sees the head, the tail and every error of long output — never the 200KB of npm noise in between.

### Layer 1: Prevention (`bash-budget`, `output-budget`, `context-guard`)

```
   A Bash command produces 250 KB of output
   ┌──────────────────────────────────────────────┐
   │ ①  first 3 KB ──► stream LIVE into context   │
   │ ②  total ≤ 8 KB? ──► everything passes, done │
   │ ③  over 8 KB:                                │
   │       middle ──► saved to a spill file       │
   │       error lines ──► kept (up to 20)        │
   │       last 2 KB ──► kept                     │
   │       a short note points to the spill file  │
   └──────────────────────────────────────────────┘
   Result: Claude sees ~8 KB instead of 250 KB —
   and can Grep the spill file for the part it needs.
```

Runs **before** tool output enters the context. This is the most important layer — preventing bloat is cheaper than cleaning it up.

- **Bash commands** (`bash-budget`, PostToolUse): over 8KB of stdout and stderr together, Claude sees about 5KB shared by the two streams (for one stream, the first ~3KB and last ~2KB, cut at line breaks) plus up to 20 error-looking lines from the hidden middle, each with up to 2 non-blank lines after it (10 such lines at most), and the full output goes to a spill file. The fallback `context-guard-filter` lists the error lines only. Output at or over `BASH_MAX_OUTPUT_LENGTH` (default 30000) is left to Claude Code, which already saves it to a file. The command itself is never changed.
- **MCP results** (`output-budget`, PostToolUse): a text result over 20KB in the main thread is cut to its first 6KB and last 2KB (where paging cursors sit) plus the path of the full copy. Subagents get the full result. Results that carry images are left alone. One connector call (a Slack channel, a Rally list, a PR diff) can otherwise add 50–150KB in one go.
- **File reads** (`context-guard`): Large text files (>60KB) are capped at 500 lines in the main thread. The hook suggests using `offset`/`limit`, Grep, or a subagent for the rest.
- **Images** (`context-guard` + `~/.claude/scripts/bin/shrink`): Files over 250KB are shrunk to at most 1000px with `sips` before reading (macOS). The model can also call `shrink <png> [max-px] [WxH+X+Y]` itself to crop a screenshot.

**Why Bash is trimmed after the call now.** The old PreToolUse wrapper rewrote every Bash command to pipe it through `context-guard-filter`. In auto mode Claude Code sometimes refuses a call whose input a hook changed, so Bash calls from subagents are never wrapped. `bash-budget` gets the same result without touching the command. But a Claude Code version that ignores the trimmed output would let full output through without any error, so the wrapper stays on where that is not known: `CONTEXT_GUARD_BASH_WRAP=auto` (default) turns it off only on Claude Code 2.1.339 and newer, and back on for any version where a trim is seen ignored in the transcript. See [docs/budgets.md](docs/budgets.md).

### What it saves you (measured, not guessed)

Running Claude Code without this means every byte of tool output lands in your context — and you pay for it twice: once as input tokens on **every** subsequent turn of the session, and again as slower responses and earlier compaction.

Numbers from a real installation (~4 weeks of daily use, `~/.claude/context-guard/`):

| Metric | Value | What it means |
|---|---|---|
| Spill files written | 106 | Bash/Read results that overflowed the 8KB budget |
| Output kept out of context | ~10.2 MB | ≈ **2.5M tokens** that never entered the window |
| Average spill size | ~96 KB | what ONE command would have cost without the filter |
| Idle-compact decisions logged | 432 | 133 skipped (below threshold), 123 skipped (cache intact), 57 compacts fired, 2 sent |

Why 2.5M tokens matters: without the filter, that output is re-sent as input on every following turn of the session. At ~$3/M input tokens (Sonnet-class), a long session re-reading that content 10× would burn roughly **$75 of redundant input** — the filter reduces it to one ~8KB view per command. Compaction is cheaper per event, but each one still costs a full re-read of the session and throws away detail; preventing bloat avoids both.

The exact economics depend on your model, pricing and session length — your own counters live in `~/.claude/context-guard/log.jsonl` and the spill directory, so you can run the same math on your machine:

```bash
# bytes kept out of your context
du -sh ~/.claude/context-guard/spill | awk '{print $1" of output spilled (≈ " $1"*250 tokens)"}'
# decision log
grep -o '"result": "[a-z-]*"' ~/.claude/context-guard/log.jsonl | sort | uniq -c | sort -rn
```

### Layer 2: Warning (`ctxwarn`)

Runs on **every prompt submit**. Uses incremental scanning (only reads new bytes since last call) to avoid O(n) cost per turn.

- Warns when context exceeds token threshold (default: 60K)
- Warns after N compactions (default: 2), suggesting `/clear` + handoff
- Tracks growth rate (tokens/turn)
- Writes signals to shared `signals.json` for cross-hook coordination

### Recall after a compact (`recall`)
A compact drops detail. `recall` indexes the text from before each compact (and the spill files it mentions) into a local SQLite FTS5 file, `~/.claude/context-guard/recall.db`. For the next 3 prompts it looks the prompt's words up and adds at most 2 matching excerpts as extra context. It is off by default; turn it on with `claude-ctx-guard-config set recall_enabled 1`. Likely secrets are replaced with `[redacted]` before anything is stored. It is keyword search with SQLite only, runs as Python or as the compiled `recall` binary (so it works without Python too; meaning search needs the Python hook), and keeps everything on your machine. `claude-ctx-guard-config recall search` and `recall report` search the index by hand and show how it was used. See [docs/recall.md](docs/recall.md).

### Layer 3: Auto-Compaction (`idle-compact`)

Runs **after idle timeout** (default: 60s notification + configurable wait). Makes the actual compact decision.

```
Token count ──► Below threshold? ──YES──► Skip
      │
      NO
      ▼
Above absolute ceiling? ──YES──► Compact (regardless of cache)
      │
      NO
      ▼
Cache hit ratio ≥ 85%? ──YES──► Skip (cache makes it cheap)
      │                            Logs "skipped-cache" with ratio
      NO
      ▼
Queue compact worker
      │
      ▼
Wait for continued idle (scaled by recent compacts)
      │
      ▼
Screen safe? (no dialogs/prompts) ──NO──► Skip
      │
      YES
      ▼
Type /compact into iTerm2 tab
```

**Cooldown scaling**: After each successful compact, the idle wait increases up to 2× for one hour, preventing rapid re-compaction cycles on freshly cleaned context.

**Cache-timed wait (opt-in)**: With `IDLE_COMPACT_CACHE_WAIT=on`, no `IDLE_COMPACT_WAIT` set, and a session that writes to the 1-hour prompt cache (`cache_creation.ephemeral_1h_input_tokens` in the transcript), the wait is 3000s instead of 300s, with no backoff. Compacting a warm cache rewrites the whole context and pays back only after many calls; just before the cache would expire anyway is the cheap moment. The default, `log`, keeps the 300s wait and logs `cache-wait-candidate` with `would_wait: 3000`, so you can see how often it would apply before turning it on. It only matters above the ceiling: below it, a warm cache is skipped by the cache-ratio rule anyway.

**Claude Code's own compact point**: idle-compact tracks the point where Claude Code compacts by itself, but that point never lowers the effective ceiling, which stays `max(configured ceiling, threshold + 20K)`. A point measured on short sessions would otherwise collapse the safety net of long ones. If your configured ceiling sits above Claude Code's compact point, Claude Code compacts first; set `IDLE_COMPACT_CEILING` about 20K under it if you want idle-compact to win. That point is learned: after each automatic compact, context-guard records its `preTokens` per window setting, and after 3 compacts idle-compact uses the low 10th percentile of the last 20 (compacts sometimes fire late, so the low end is the one to stay under). Until then it falls back to the window minus 32K when `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set (measured: window 250K → 201K–242K, median 218K).

**Choosing the window**: after a compact the context is not empty. Skills, the tool list, CLAUDE.md and memory come back, often 70–130K. If the window minus 32K sits close to that, Claude Code compacts every few turns ("thrash"). Measure your post-compact size first (the first `usage` after a `compact_boundary` line in a transcript) and keep the window well above it.

### Threshold Calibration (Phase 3 — Self-Tuning)

The system closes the loop on its own decisions. Every idle check records a session outcome to `~/.claude/context-guard/session-outcomes.jsonl` — the token size, whether a compact was queued, and the threshold/ceiling active at decision time.

When 5+ new outcomes have accumulated since the last calibration (and at most once per day), `calibrate-thresholds` runs automatically in the background. It computes per-project thresholds and writes them to `~/.claude/context-guard/calibrated_thresholds.json`:

- **Threshold**: weighted median of tokens among sessions that reached the threshold and were *rightly skipped* (non-compacted), with 30-day exponential recency decay
- **Ceiling**: p90 of all sessions + 20% headroom, always ≥ threshold × 1.25
- **Damping**: threshold jumps greater than 25% are applied at 50% of the delta to prevent oscillation
- **Clamping**: calibrated values are clamped to the same bounds as `config.json`

Calibrated values slot into config resolution as a per-project tier:

```
env var > config.json > calibrated_thresholds.json[cwd] > default
```

Run `calibrate-thresholds --dry-run` to preview what would be written, or delete `calibrated_thresholds.json` to return to fixed defaults.

## Manual Setup

If you used `install.sh` above, skip this section. These steps are for users who prefer manual configuration.

### Prerequisites

- macOS with iTerm2 (idle-compact types `/compact` via AppleScript)
- Python 3.8+
- Claude Code installed and configured

### Step 1: Copy Hook Scripts

```bash
mkdir -p ~/.claude/scripts/hooks
cp hooks/idle-compact ~/.claude/scripts/hooks/
cp hooks/context-guard ~/.claude/scripts/hooks/
cp hooks/context-guard-filter ~/.claude/scripts/hooks/
cp hooks/ctxwarn ~/.claude/scripts/hooks/
cp hooks/bash-budget hooks/output-budget ~/.claude/scripts/hooks/
chmod +x ~/.claude/scripts/hooks/*
cp hooks/ctx_guard_*.py ~/.claude/scripts/hooks/
mkdir -p ~/.claude/scripts/bin
cp bin/shrink bin/claude-roomy bin/ctx-guard ~/.claude/scripts/bin/
mkdir -p ~/.claude/scripts/dashboard/dist
cp dashboard/server.py dashboard/index.html ~/.claude/scripts/dashboard/
cp dashboard/dist/main.js dashboard/dist/main.js.map ~/.claude/scripts/dashboard/dist/
```

Use the path of your real interpreter (`python3 -c 'import sys; print(sys.executable)'`) in the commands below. `/usr/bin/python3` on a Mac without the command line tools is a stub that opens an install dialog.

The newer the Python, the faster each hook starts: on one Mac, context-guard took 105 ms on 3.7 and 63 ms on 3.13. install.sh picks the newest of `python3.14` … `python3.10` on your PATH, then plain `python3`; set `CTX_GUARD_PYTHON` to choose one. It also starts the four hooks that run on every prompt or tool call with `-S`, which skips the site module (they use only the standard library) and saves about 10 ms more.

### Step 2: Wire Hooks in settings.json

Add to `~/.claude/settings.json`:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash|Read",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/context-guard",
            "timeout": 30
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/bash-budget",
            "timeout": 15
          }
        ]
      },
      {
        "matcher": "mcp__.*",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/output-budget",
            "timeout": 15
          }
        ]
      }
    ],
    "SessionStart": [
      {
        "matcher": "compact",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/context-guard",
            "timeout": 15
          }
        ]
      }
    ],
    "UserPromptSubmit": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/ctxwarn",
            "timeout": 15
          }
        ]
      }
    ],
    "Notification": [
      {
        "matcher": "idle_prompt",
        "hooks": [
          {
            "type": "command",
            "command": "/path/to/python3 ~/.claude/scripts/hooks/idle-compact",
            "timeout": 15
          }
        ]
      }
    ]
  }
}
```

### Compiled hooks (fast path)

The hooks that run on every tool call pay Python start-up each time. Behavior-identical Rust builds remove most of it. The Rust workspace in `rust/` builds `context-guard-filter`, `context-guard`, `bash-budget`, `output-budget`, `ctxwarn`, `idle-compact`, `ctx-status`, `recall` and the web dashboard server `ctx-guard-dashboard`, plus `ctx-guard-settings`, which `install.sh`, `update.sh` and the uninstaller use to edit `settings.json` instead of `hooks/ctx_guard_settings.py` when it is installed (`CTX_GUARD_COMPILED=off` makes them use the Python script).

**`install.sh` and `update.sh` install them** into `~/.claude/scripts/bin/`, from the first source that works:

1. The prebuilt binaries on a GitHub release built from the same Rust sources. There is one asset for macOS (both CPUs in one file) and one each for Linux on x86_64 and arm64 (static, so they run on any distribution). The Linux assets leave out idle-compact, which only works with iTerm2. The release asset is named after a hash of `rust/`, `Cargo.toml`, `Cargo.lock`, the list of binaries and the packaging scripts, so a binary is only used for the sources it was built from. The archive is checked against its `SHA256SUMS`. The archive must also pass `gh attestation verify`, which shows it was built by this repo's release workflow from `main`. Without a signed-in `gh` the prebuilt binaries are not installed (the checksums come from the same archive, so they prove nothing on their own): the installer prints one line saying why and goes on to the next source. `CTX_GUARD_ALLOW_UNVERIFIED=1` accepts the prebuilt binaries without that check. It never overrides a failed attestation.
2. A local `cargo build --release --locked`.
3. Neither: the Python hooks run. Binaries already installed from the same sources stay.

Each binary is checked on a short sample before it is moved into place, and its checksum is recorded in `~/.claude/context-guard/rust-binaries.sha256`. Binaries that cannot be refreshed are moved aside to `~/.claude/scripts/bin/.stale/`, never deleted.

To pick the source:

```bash
CTX_GUARD_BUILD=prebuilt ./update.sh   # release binaries only
CTX_GUARD_BUILD=source ./update.sh     # cargo only, no download
CTX_GUARD_BUILD=off ./update.sh        # no compiled hooks, Python only
CTX_GUARD_ALLOW_UNVERIFIED=1 ./update.sh   # accept prebuilt binaries without gh attestation
```

`install.sh` and `update.sh` clone the latest `vX.Y.Z` release tag, not the tip of `main`. `CTX_GUARD_REF=<tag or branch>` picks another ref, and an unknown ref is an error. Only a repo with no release tag is cloned from the default branch.

Every change to `settings.json` saves `settings.json.bak.<timestamp>` first (nothing is saved when the file would not change) and keeps the newest five. A symlinked `settings.json` is written through to its target. Non-ASCII text is kept as written, and hook entries stay at their old position in each event.

To build by hand:

```bash
cargo build --release --locked
```

The hook command runs the binary when it exists and falls back to the Python hook otherwise. To run the Python hooks without removing any binary:

```bash
export CTX_GUARD_COMPILED=off
```

## Configuration Reference

All thresholds are configurable via environment variables or `~/.claude/context-guard/config.json`. Environment variables take precedence over the config file.

### Config File (`config.json`)

Create `~/.claude/context-guard/config.json` to set thresholds without modifying your shell profile. Changes take effect on the next idle check — no restart needed.

```json
{
  "idle_compact_tokens": 80000,
  "idle_compact_ceiling": 100000,
  "idle_compact_cache_ratio": 0.80,
  "idle_compact_wait": 300
}
```

Include only the keys you want to override; omitted keys fall back to their defaults.

### CLI Config Tool

After installation, manage thresholds without editing JSON directly:

```bash
# Show effective values with source attribution (env/config/default)
claude-ctx-guard-config show

# Set a single threshold with validation
claude-ctx-guard-config set idle_compact_tokens 80000

# Remove an override (revert to env/default)
claude-ctx-guard-config reset idle_compact_tokens

# Apply a named preset (conservative, balanced, aggressive)
claude-ctx-guard-config preset conservative

# Interactive guided setup
claude-ctx-guard-config wizard
```

Validation rules: `idle_compact_tokens` (10K–200K), `idle_compact_ceiling` (20K–500K), `idle_compact_cache_ratio` (0.0–1.0), `idle_compact_wait` (30–3600). Cross-validation warns when tokens ≥ ceiling.

### Installation Presets

During `install.sh --interactive`, choose a preset for fresh installs:

| Preset | Tokens | Ceiling | Cache Ratio | Wait | Best For |
|--------|--------|---------|-------------|------|----------|
| Conservative | 80K | 150K | 0.90 | 600s | Long sessions, multi-file refactors |
| Balanced | 60K | 120K | 0.85 | 300s | Typical dev work (default) |
| Aggressive | 40K | 80K | 0.75 | 120s | Cost-sensitive, short tasks |

Existing `config.json` is never overwritten on upgrade. Non-interactive installs use balanced defaults silently.
### Environment Variables

| Variable | Config Key | Default | Description |
|----------|------------|---------|-------------|
| `IDLE_COMPACT_TOKENS` | `idle_compact_tokens` | 60000 | Token threshold for auto-compact |
| `IDLE_COMPACT_CEILING` | `idle_compact_ceiling` | 120000 | Absolute ceiling (compacts regardless of cache) |
| `IDLE_COMPACT_CACHE_RATIO` | `idle_compact_cache_ratio` | 0.85 | Skip compact when cache hit rate exceeds this |
| `IDLE_COMPACT_WAIT` | `idle_compact_wait` | 300 | Seconds of idle before compacting |
| `IDLE_COMPACT_MIN_GAIN` | — | 40000 | Skip idle compact when tokens minus the session base (first usage after the last compact) is below this. For a large base it scales up to 15% of the base, at most 80000 or this value, whichever is higher |
| `CTXWARN_TOKENS` | — | *(idle-compact's threshold)* | Token threshold for the user warning. A positive whole number wins; otherwise ctxwarn uses `idle_compact_tokens` (env, config.json, calibrated, then 60000) |
| `CTXWARN_COMPACTIONS` | — | 2 | Compaction count before warning |
| `IDLE_COMPACT_CACHE_WAIT` | — | `log` | `on` waits 3000s on 1-hour-cache sessions; `log` only records it; `off` neither |
| `IDLE_COMPACT_AUTO_CALIBRATE` | — | *(unset)* | `off` stops idle-compact from starting `calibrate-thresholds` by itself; you can still run it by hand. Every value it changes is logged as a `calibrated` event |
| `CONTEXT_GUARD` | — | *(unset)* | Set to `off` (any case, spaces around it are fine) to disable context-guard, bash-budget and output-budget |
| `CONTEXT_GUARD_BASH_WRAP` | — | `auto` | `auto` wraps Bash only where the after-call trim is not known to work; `on` always in the main thread (old behaviour; subagents are never wrapped); `off` never. With `off` in settings.json, install.sh wires context-guard for `Read` only, so no process starts on Bash calls; run install.sh again after changing it |
| `BASH_BUDGET` | — | `trim` | `off` disables bash-budget; `log` only records the response shape |
| `BASH_MAX_OUTPUT_LENGTH` | — | 30000 | Claude Code's own limit. bash-budget leaves output at or over it to Claude Code, which saves it to a file |
| `OUTPUT_BUDGET` | — | `trim` | `off` disables output-budget; `log` records what it would cut |
| `OUTPUT_BUDGET_BYTES` | — | 20000 | MCP results above this many bytes are cut (main thread only) |
| `OUTPUT_BUDGET_HEAD` | — | 6000 | Bytes kept from the start of the result. When head plus tail is more than `OUTPUT_BUDGET_BYTES`, both are scaled down to fit |
| `OUTPUT_BUDGET_TAIL` | — | 2000 | Bytes kept from the end; `0` for head only |
| `OUTPUT_BUDGET_EXEMPT` | — | *(unset)* | Comma-separated tool-name prefixes never cut, e.g. `mcp__codegraph__` |
| `RECALL_ENABLED` | `recall_enabled` | 0 | `1` turns on `recall`, the hook that brings back excerpts from before a compact. It is off until you do (`claude-ctx-guard-config set recall_enabled 1`). `CONTEXT_GUARD=off` also turns it off |
| `RECALL_PROMPTS` | `recall_prompts` | 3 | How many prompts after a compact may get excerpts (1 to 20) |
| `RECALL_MAX_SNIPPETS` | `recall_max_snippets` | 2 | Most excerpts added to one prompt (1 to 5) |
| `RECALL_MAX_CHARS` | `recall_max_chars` | 6000 | Most characters added to one prompt (500 to 20000) |
| `RECALL_TOKENIZER` | `recall_tokenizer` | unicode61 | How recall splits text into words: `unicode61` or `trigram` (`trigram` makes Chinese, Japanese and Hindi match) |
| `RECALL_SCOPE` | `recall_scope` | session | `session`, or `project` to also search the project's other sessions |
| `RECALL_VECTORS` | `recall_vectors` | 0 | `1` adds meaning search to recall. Needs `pip install model2vec` and `claude-ctx-guard-config recall vectors fetch`; without them recall stays keyword-only |
| `RECALL_VECTOR_MODEL` | `recall_vector_model` | minishlab/potion-base-8M | The model2vec model recall uses when vectors are on |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | — | *(Claude Code's)* | Read by idle-compact to keep the ceiling below Claude Code's own compact point |
| `IDLE_COMPACT` | — | *(unset)* | `off` disables idle-compact. `shadow` runs everything except the typing: the worker logs `would-send` instead of typing `/compact` |
| `IDLE_COMPACT_CONFIRM_SECONDS` | — | 300 | After a send, how long the worker watches the transcript for the compact boundary. A bad or negative value falls back to 300 |

The four settings with a config key follow the same ranges as `claude-ctx-guard-config set`: tokens 10000 to 200000, ceiling 20000 to 500000, cache ratio 0 to 1, wait 30 to 3600. An env value outside its range, or one that is not a plain ASCII number, is ignored and the next source (config.json, calibrated, default) is used.

### Calibrated thresholds

Calibration requires no configuration — it runs automatically once session outcomes accumulate. To inspect or manage it:

```bash
~/.claude/scripts/hooks/calibrate-thresholds --dry-run   # preview per-project values
cat ~/.claude/context-guard/calibrated_thresholds.json   # what is currently applied
rm ~/.claude/context-guard/calibrated_thresholds.json    # disable: back to fixed defaults
```

Config.json entries and environment variables always override calibrated values.

## Safety Design

The system is designed to **never harm active sessions**:

- **Fail-open**: All hooks catch exceptions silently and return without modifying behavior. A crashed hook never blocks tool use or prompt submission.
- **Absolute ceiling safety net**: Even with high cache ratios, compaction triggers at the ceiling to prevent unbounded growth.
- **Cooldown prevents thrashing**: Post-compact wait scaling prevents rapid re-compaction cycles.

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

## Observability

### Log File

All hooks write to `~/.claude/context-guard/log.jsonl`:

```json
{"ts": 1796487725.3, "hook": "idle-compact", "result": "skipped", "tokens": 45000, "would_compact": false}
{"ts": 1796487725.4, "hook": "context-guard", "event": "read", "path": "/large/file.txt", "bytes": 120000}
```

Both `log.jsonl` and `session-outcomes.jsonl` stay small on their own. When a file passes 1 MB, the next write cuts it down to its newest lines (about half a MB) first. Old lines are gone for good, so a `grep` over the log only sees recent history. The health dashboard and the calibration read what is left, and the calibration weights old sessions low anyway.

### Signals Store

ctxwarn writes its latest reading to `~/.claude/context-guard/signals/ctxwarn.json`:

```json
{"ts": ..., "tokens": 45000, "compactions": 0, "growth": {"rate_per_turn": 3200, "samples": 12}}
```

### Health check (`health-dashboard`)

`health-dashboard` (or `--json`) reads the log and session outcomes and prints hook timing, decision counts and anomalies. One anomaly, `hook_failing`, fires when 3 or more of a hook's last 10 log lines are errors. That catches a hook that logs its decision and then crashes on every run, which otherwise looks normal.

An Idle-Compact Sends section shows whether compacts really happen: how many idle-compact workers ended as sent, compact-confirmed, compact-missed, screen-not-safe (by failed check, with the top busy matches) and so on, the confirm rate (confirms that pair with a sent line in the window, over the sends), and the median and longest time from sent to confirmed. If nothing was sent but the screen check refused, it prints one plain line with the biggest reason. Anything unnamed is counted as `other`, with its top result texts listed. `paused-after-misses` counts only the worker's line, not the same line logged for each idle prompt. It uses the same `--days` window.

It also shows each hook's error rate, and a Compiled Hooks section: whether each hook runs as Rust or Python (and why Python: no binary, or `CTX_GUARD_COMPILED=off`), and the content key of the installed binaries.

```bash
~/.claude/scripts/hooks/health-dashboard
~/.claude/scripts/hooks/health-dashboard --json
```

### Web dashboard

A browser-based observability UI that reads the same JSONL logs and presents them in real time:

```bash
ctx-guard dashboard              # http://127.0.0.1:8765, opens the browser
ctx-guard dashboard --port 9000  # custom port
python3 dashboard/server.py      # from a git checkout
```

`install.sh` and `update.sh` put the dashboard in `~/.claude/scripts/dashboard/` and `ctx-guard` in `~/.claude/scripts/bin/`; Homebrew puts it in its `libexec`. `ctx-guard dashboard` runs the compiled server `~/.claude/scripts/bin/ctx-guard-dashboard` when it is installed, else `server.py` with the Python the installer recorded (`CTX_GUARD_COMPILED=off` forces Python). If `~/.claude/scripts/bin` is not on your PATH, `install.sh` adds one line to `~/.zshrc` (bash on macOS: the first of `~/.bash_profile`, `~/.bash_login`, `~/.profile` that exists, else `~/.bash_profile`; bash elsewhere: `~/.bashrc`), backs the file up first, and removes the line again on uninstall. If the file cannot be written, the install goes on and prints the line to add. Open a new terminal after installing. Pass `--no-path` to skip this; for other shells it prints the line to add. You can always run `~/.claude/scripts/bin/ctx-guard dashboard`.

The dashboard shows token usage timelines (input / output / cached) with compaction markers, per-session trajectories for active sessions, hook invocation stats with error rates, an idle-compact funnel (sent → confirmed → skipped with reasons), and a live config editor that validates thresholds before writing. Updates stream via SSE every 5 s; the server binds to localhost only and requires no authentication. See [docs/dashboard.md](docs/dashboard.md) for the full endpoint reference, security model, and development setup.

### Menu bar app (macOS)

On macOS, `install.sh` also installs `CtxGuard.app`, a menu bar icon that opens the dashboard. It takes the prebuilt app from the release it installs and checks it with `gh attestation verify`, like the prebuilt hooks (without a signed-in `gh`, set `CTX_GUARD_ALLOW_UNVERIFIED=1` to accept it unverified). When the release has no app and `cargo tauri` is installed (`cargo install tauri-cli --locked`), it builds the app instead. The app goes to `/Applications`, or to `~/Applications` when `/Applications` cannot be written, and a LaunchAgent starts it at login. Its log is `~/Library/Logs/ctx-guard-tray.log`.

The installer records the app's checksum in `~/.claude/context-guard/installed-tray.sha256`. An upgrade replaces only that app; a `CtxGuard.app` it did not install is moved to `~/.claude/context-guard/.stale/`, and uninstall leaves it in place. The icon stays in the menu bar and its tooltip says whether a session is active. To hide it while no session is active, create `~/.claude/context-guard/tray-hide-when-idle`. `ctx-guard tray status|start|stop` manages the running app.

### What fills the context (`context-base`)

The hooks above cap what a tool adds. Most of the context after a compact is not tool output, though: it is what Claude Code attaches again (skill list, invoked skills, deferred tool list, instructions). `context-base` reads the transcripts and shows it:

```bash
~/.claude/scripts/hooks/context-base            # last 7 days
~/.claude/scripts/hooks/context-base --days 14 --json
```

It reports the tokens on the first call of each session and on the first call after each compact (by trigger), the average estimated tokens per attachment type after a compact, the invoked skills attached again most, and the deferred tools per MCP server, with the servers that are listed but not connected. Token counts per attachment are estimates (characters / 4); the session-start and after-compact numbers are the real usage from the API.

### Disabling Individual Components

```bash
# Disable auto-compact but keep warnings and output capping
export IDLE_COMPACT=off

# Disable output capping but keep auto-compact
export CONTEXT_GUARD=off
```

### Does the compact really happen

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

## Testing

```bash
cd /path/to/claude-ctx-guard
python3 -m unittest discover -s tests -v
```

For a quick local check, run the fast set. It skips the slow modules (`test_rust_parity_*`, `test_rust_crash`, `test_rust_binary_install`) and says which ones it skipped:

```bash
scripts/run-tests.py
```

To run every module, one process each and four at a time, use `--all`. It fails if any module fails and prints the output of each failing module. Build the Rust hooks first (`cargo build --release`) so the parity tests run against fresh binaries. CI still runs the full suite.

```bash
scripts/run-tests.py --all
```

The suite runs with a temp `HOME`. `tests/test_budgets.py` covers bash-budget, output-budget, the Bash wrapper modes and the trim self-check, learned compact points, the settings merge (two PostToolUse hooks, unparseable settings left alone), and the transcript-reading fixes in ctxwarn and idle-compact. `tests/test_context_base.py` covers the context-base report on fake transcripts. `tests/test_entry_points.py` starts every hook and report as its own process with a JSON payload on stdin, the way Claude Code does, and fails on any error line in the log.

## Versioning

Every push to `master` is released as `MAJOR.MMM.P` (for example `0.601.0`), worked out from the squash-merge title:

| Title starts with | Next version |
|---|---|
| `feat!:`, `fix!:` or a `BREAKING CHANGE:` footer | next major, `1.000.0` |
| `feat:`, `build:`, `refactor:` | next middle number, last digit back to 0 (`0.601.0` → `0.602.0`) |
| `fix:`, `perf:`, or no prefix | last digit +1 (`0.601.0` → `0.601.1`) |
| only `docs:`, `ci:`, `test:`, `chore:`, `style:` | no release |

The last digit stops at 9. A small fix on `0.601.9` becomes `0.602.0`. Anything bigger than a small fix should be titled `feat:`. The release workflow only runs for `master`.

### Releasing

Releases come from `.github/workflows/auto-release.yml`: it runs on every push to `master`, tags the version, builds the release assets and updates the Homebrew tap. To re-run it by hand:

```bash
gh workflow run auto-release.yml --ref master
```

`release.sh` is a manual fallback for when the workflow cannot run. It only tags and updates the tap (no prebuilt assets), so it refuses to start without `--manual`:

```bash
./release.sh --manual 0.3.0 "Description of changes"
```

Before it changes anything it checks that the checkout is on `master`, has no uncommitted changes, matches `origin/master`, and that the tag does not exist on `origin` yet. If the tap push fails after the tag was pushed, it prints the formula URL and hash to finish by hand, and how to delete the tag.

## Files

```
hooks/
├── idle-compact          # Auto-compact on idle
├── context-guard         # PreToolUse output capping
├── context-guard-filter  # Streaming Bash output filter
├── ctxwarn               # User-facing context warnings
├── ctx-status            # /ctx-status command: context size, version, health
├── recall                # UserPromptSubmit excerpts from before a compact (compiled twin: bin/recall)
├── bash-budget           # PostToolUse Bash output capping
├── output-budget         # PostToolUse MCP result capping
└── context-base          # Report: what fills the context at start and after a compact
bin/
├── shrink                # Image shrink/crop (sips), used by context-guard
└── claude-roomy          # One run with a bigger compact window
tests/
├── test_hooks.py
├── test_budgets.py
├── test_context_base.py
└── ...
```

### `claude-roomy`

Starts one Claude Code run with a bigger `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (default 400000) through `--settings`, without touching `settings.json`. Useful to finish one long task without a compact. `claude-roomy` alone opens the resume picker; `claude-roomy 600000 -r <id>` resumes one session with a 600K window.

## License

MIT