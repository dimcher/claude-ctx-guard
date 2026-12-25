# Install

Everything about installing, updating and removing context-guard. The short version is in the [README](../README.md).

## Quick Install

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/context-guard/master/install.sh | bash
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

Without Python, `ctx-guard` runs as the compiled `ctx-guard-cli` when it was built, and each subcommand runs its compiled tool; `ctx-guard base` and `ctx-guard config` run the compiled `context-base` and `context-guard-config`. A subcommand with no compiled tool prints a short "needs Python 3" note. Without the compiled CLI, `ctx-guard` prints that note (`ctx-guard dashboard` still starts the compiled web dashboard), while `context-base` runs as its compiled binary from `~/.claude/scripts/bin`. `health-dashboard` and `calibrate-thresholds` run as compiled tools too. Only the test suite in the install check needs Python. The hooks themselves work the same. Install Python 3 later and run `update.sh` to switch to the full set.

### Windows

Python 3 is optional (see Without Python above). For the full set of tools, install [Python 3](https://www.python.org/downloads/windows/) first and tick "Add python.exe to PATH". Then paste this into CMD, PowerShell, Windows Terminal or the Win+R box:

```
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/context-guard/master/install.ps1 | iex"
```

`install.ps1` finds Git Bash and runs `install.sh` in it. If Git for Windows is not installed, it installs it with winget first (set `CTX_GUARD_NO_WINGET=1` to stop that; then install it from [git-scm.com](https://git-scm.com/download/win)). Claude Code needs Git Bash too: without it, it runs PowerShell in place of the Bash tool and the Bash hooks never fire.

In Git Bash you can also run the usual command:

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/context-guard/master/install.sh | bash
```

Do not run that one in CMD or PowerShell: there `bash` starts WSL, and it fails with "Windows Subsystem for Linux has no installed distributions" when no Linux is installed.

To uninstall, set `CTX_GUARD_INSTALL_ARGS=--uninstall` before the one-line command: `set CTX_GUARD_INSTALL_ARGS=--uninstall` in CMD, `$env:CTX_GUARD_INSTALL_ARGS='--uninstall'` in PowerShell (there `set` makes a PowerShell variable, which the installer never sees). Clear it afterwards, or the next run in that window uninstalls again. With a saved copy of the script, run `powershell -ExecutionPolicy Bypass -File .\install.ps1 --uninstall`: Windows does not run a downloaded `.ps1` by default. Running it again updates. Without Python the compiled hooks do all the work. A `python3` command is not needed: a python.org install with only `python.exe` works. The hooks go into `%USERPROFILE%\.claude`, the folder Claude Code reads, even when Git Bash's `HOME` points somewhere else.

Run interactively, `install.ps1` first offers to install the GitHub CLI with winget and to sign in. The prebuilt Rust hooks and the tray app are only used once `gh` can check that the release built them; without that the Python hooks run and the tray app is skipped. Answer `n` to skip, or set `CTX_GUARD_NO_GH=1`.

The installer puts `%USERPROFILE%\.claude\scripts\bin` on your Windows user PATH and writes `ctx-guard.cmd` there, so `ctx-guard` runs in CMD, PowerShell and Git Bash. Open a new window after the install. `--no-path` (or `CTX_GUARD_NO_PATH=1`) skips the PATH change; then run `%USERPROFILE%\.claude\scripts\bin\ctx-guard.cmd`. To see the web dashboard, run `ctx-guard dashboard start` and open http://127.0.0.1:8765.

On Windows you get the context warnings, Read and output budgets, stats, the web dashboard and the tray app (see below). This part stays macOS only:

- **Auto-compaction and the Compact buttons**: they type `/compact` into the terminal (iTerm2 and Terminal.app via AppleScript, any other terminal by writing to its tty). On Windows the idle-compact hook does nothing; Claude Code's own idle compaction runs instead. To make it compact earlier than its default of 200k tokens, set `CLAUDE_CODE_IDLE_COMPACT_MIN_TOKENS` in the `env` block of `~/.claude/settings.json`.
- **The Compact session button** in the tray app panel.

The compiled hooks do install on Windows, as `.exe` files from the release (or built with cargo), for every hook but idle-compact. Without Python, idle-compact stays wired and exits at once, since it has no Windows build.

The tray app is installed by `install.sh` too, as `%LOCALAPPDATA%\Programs\CtxGuard\CtxGuard.exe`, and starts at login through the `CtxGuard` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. Windows puts a new tray icon in the ^ overflow next to the clock: drag the CtxGuard icon onto the taskbar to keep it in view. The release has the app as `ctx-guard-tray-windows.zip`. If the release has none and `cargo` is installed (with the Visual Studio C++ build tools), the installer builds it, which takes a few minutes. Use `--no-tray` to skip it. Uninstall removes the app and the login entry. The WebView2 data folder `%LOCALAPPDATA%\com.dimcher.ctx-guard` stays; delete it by hand if you want it gone.

#### Windows troubleshooting

- **`claude` fails with "running scripts is disabled on this system"**: npm installs Claude Code as `claude.ps1`, and PowerShell blocks scripts by default. This is not from ctx-guard. Run `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` once (no admin needed), answer `Y`, then run `claude` again. Or run `claude.cmd`, which works with no policy change.
- **`ctx-guard` is not found**: open a new window after the install, so it reads the new PATH.
- **The install summary shows `?` boxes instead of check marks**: the old PowerShell window's font has no check mark. Everything listed is installed.
- **"Compiled hooks: not installed"**: the Python hooks run instead; they work, just a bit slower. Run `gh auth login`, then the install command again, to get the compiled ones.

Inside WSL it works the same way, as long as Claude Code also runs inside WSL. The native Windows app does not read hooks installed in WSL.

### Install Options

| Flag | Description |
|------|-------------|
| *(none)* | Non-interactive: installs hooks with safe defaults |
| `--interactive` | Ask for a threshold preset |
| `--verify` | Check the installed copy without reinstalling: the same checks as an install, plus the test suite |
| `--with-skill` | Also install the `/ctxGuard` skill to `~/.claude/skills/ctxGuard` (interactive mode always does). A `SKILL.md` there that is not ours is saved as `SKILL.md.bak.*` first |
| `--no-path` | Do not add `~/.claude/scripts/bin` to PATH in your shell rc file (same as `CTX_GUARD_NO_PATH=1`) |
| `--no-tray` | Do not install the CtxGuard tray app on macOS or Windows (same as `CTX_GUARD_NO_TRAY=1`) |
| `--uninstall` | Remove the hooks and settings entries that are ours. A hook file you wrote yourself, or one of ours you changed, is left in place with a warning. The `/ctxGuard` skill is removed only if it is the copy we installed, and folders the installer created are removed only if they are empty. Only the `export SMART_COMPACT=observe` line older installers wrote is taken out of shell profiles. `settings.json` and shell profiles are backed up first, and the state directory (config, logs, learned data) is moved to `~/.claude/context-guard.removed-<timestamp>` |
| `--uninstall --purge` | Same, but delete the state directory instead of moving it aside |

### Homebrew (Recommended)

```bash
brew install dimcher/tap/context-guard
```

That's it. The formula automatically installs all hooks, creates state directories, discovers your Python path, and wires hook entries into `~/.claude/settings.json`. Restart Claude Code to activate.

To remove it, take the hooks out of `settings.json` first, then uninstall:

```bash
"$(brew --prefix)/opt/context-guard/libexec/compiled/ctx-guard-settings" --remove ~/.claude/settings.json
brew uninstall context-guard
```

To update later:

```bash
brew update && brew upgrade context-guard
```

The formula needs no Python: it builds the compiled hooks with Rust at install time and wires them into `settings.json` the same way `install.sh` does on a machine without Python. Upgrading from an older formula that wired the Python hooks replaces those entries with the compiled ones, once each. The Python hook files are still linked but not used. `ctx-guard` and `context-guard-config` in the formula's `bin` are the compiled builds, so they run from the formula itself even before `post_install` has linked anything.

Upgrading refreshes symlinks and reconciles `settings.json` automatically. A file in `~/.claude/scripts/hooks` that is not a link into the formula and does not match `installed-hooks.sha256` is left alone with a warning. The formula also links the `/ctxGuard` skill (set `CONTEXT_GUARD_SKIP_SKILL=1` to skip it), unless a `SKILL.md` that is not ours is already there.

`Formula/context-guard.rb` in this repo is a template (`vVERSION` and a placeholder hash). The tap's own update workflow publishes the real formula for each release.

### Manual Installation

If you prefer not to use the installer or Homebrew, see the [Manual Setup](#manual-setup) section below.

## Manual Setup

If you used `install.sh` above, skip this section. These steps are for users who prefer manual configuration.

### Prerequisites

- macOS or Linux with any terminal (idle-compact types `/compact` into it)
- Python 3.10+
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

Use the path of your real interpreter (`python3 -c 'import sys; print(sys.executable)'`) in the commands below. `/usr/bin/python3` on a Mac without the command line tools is a stub that opens an install dialog. install.sh and update.sh skip it (they check `xcode-select -p` first and never run it when that fails), so a Mac without the tools installs the compiled hooks only.

The newer the Python, the faster each hook starts: on one Mac, context-guard took 105 ms on 3.7 and 63 ms on 3.13. install.sh picks the newest of `python3.14` … `python3.10` on your PATH, then plain `python3`, skipping anything older than 3.10; on Windows it falls back to the `py` launcher (`py -3`) when nothing on PATH is new enough. Set `CTX_GUARD_PYTHON` to choose one. It also starts the four hooks that run on every prompt or tool call with `-S`, which skips the site module (they use only the standard library) and saves about 10 ms more.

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

1. The prebuilt binaries on a GitHub release built from the same Rust sources. There is one asset for macOS (both CPUs in one file) and one each for Linux on x86_64 and arm64 (static, so they run on any distribution). The Linux assets leave out idle-compact, which only works with iTerm2. The release asset is named after a hash of `rust/`, `Cargo.toml`, `Cargo.lock`, the list of binaries and the packaging scripts, so a binary is only used for the sources it was built from. The archive is checked against its `SHA256SUMS`. The archive must also pass `gh attestation verify`, which shows it was built by this repo's release workflow from `master`. Without a signed-in `gh` the prebuilt binaries are not installed (the checksums come from the same archive, so they prove nothing on their own): the installer prints one line saying why and goes on to the next source. `CTX_GUARD_ALLOW_UNVERIFIED=1` accepts the prebuilt binaries without that check. It never overrides a failed attestation. A release that fails a signed-in `gh attestation verify` is treated as suspect (a bad release or a tampered download): the installer stops there with a warning instead of quietly building from source, because a source build would hide the rejection. `CTX_GUARD_ALLOW_SOURCE_FALLBACK=1` lets the build from source happen anyway.
2. A local `cargo build --release --locked`.
3. Neither: the Python hooks run. Binaries already installed from the same sources stay.

Each binary is checked on a short sample before it is moved into place, and its checksum is recorded in `~/.claude/context-guard/rust-binaries.sha256`. Binaries that cannot be refreshed are moved aside to `~/.claude/scripts/bin/.stale/`, never deleted.

To pick the source:

```bash
CTX_GUARD_BUILD=prebuilt ./update.sh   # release binaries only
CTX_GUARD_BUILD=source ./update.sh     # cargo only, no download
CTX_GUARD_BUILD=off ./update.sh        # no compiled hooks, Python only
CTX_GUARD_ALLOW_UNVERIFIED=1 ./update.sh   # accept prebuilt binaries without gh attestation
CTX_GUARD_ALLOW_SOURCE_FALLBACK=1 ./update.sh   # build from source even when the release failed its attestation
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

## Upgrading

**Changed defaults after v0.600.11.** MCP results over 20 KB in the main thread are cut to their first 6 KB and last 2 KB (`OUTPUT_BUDGET=off` to keep them whole). Bash output is trimmed after the call instead of by rewriting the command, on Claude Code 2.1.339 and newer only; older versions keep the wrapper (`CONTEXT_GUARD_BASH_WRAP=on BASH_BUDGET=off` for the old behaviour in the main thread; subagent Bash is never wrapped). idle-compact keeps its ceiling 20K below Claude Code's own compact point, learned from past compacts, so it can only go down.

**The dashboard server restarts itself.** A running server keeps its old code, and the old menu bar app can leave it running on port 8765. So after the new files are in place, `install.sh` stops a dashboard server that listens on port 8765 and whose command line is the `server.py` or `ctx-guard-dashboard` under this HOME's `~/.claude/scripts`, before it starts the new tray app. The new tray app then starts a fresh server. With `--no-tray` or on Linux, `install.sh` starts it again in the background itself. `update.sh` does the same when `server.py` or the compiled server changed: it waits up to five seconds for the old server to exit, then the tray app starts the new copy within two minutes, or, without a tray, `update.sh` starts it itself in the background (it does not use the installed `ctx-guard`, which may be an old one that does not know `dashboard start`). Either way one `[OK]` line says what happened.

Nothing is started that was not running. If you stopped the server on purpose (`ctx-guard dashboard stop`, or Stop Dashboard in the menu bar), the file `~/.claude/context-guard/dashboard-stopped` exists, and the installers leave the server stopped and keep that file. A program that is not ours on the port, or a dashboard of another HOME, is never touched. Windows is skipped.

See [CHANGELOG.md](../CHANGELOG.md) for every release.
