# context-guard

[![License](https://img.shields.io/github/license/dimcher/context-guard)](LICENSE)
[![Tests](https://github.com/dimcher/context-guard/actions/workflows/test.yml/badge.svg)](https://github.com/dimcher/context-guard/actions/workflows/test.yml)

Smart auto-compaction hooks for [Claude Code](https://claude.com/claude-code) that keep context windows small without harming active sessions.

They cap big tool output before it enters your context, warn you when the window is filling up, and compact for you when you are idle and it is safe and worth it.

> **Changed defaults after v0.600.11:** MCP results are trimmed, Bash output is trimmed after the call, and idle-compact keeps a lower ceiling. Details in [Upgrading](docs/install.md#upgrading).

## Install

macOS and Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/dimcher/context-guard/master/install.sh | bash
```

Windows (CMD, PowerShell or Windows Terminal):

```
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/dimcher/context-guard/master/install.ps1 | iex"
```

If `claude` then fails in PowerShell with "running scripts is disabled", run `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned` once, or use `claude.cmd`. More in [Windows troubleshooting](docs/install.md#windows-troubleshooting).

Homebrew:

```bash
brew install dimcher/tap/context-guard
```

The installer copies the hooks under `~/.claude` and wires them into `~/.claude/settings.json` (it backs the file up first). Python 3 is optional on macOS, Linux and Windows: without it the compiled hooks and tools (including the health dashboard and calibration) are installed. Only the test suite needs Python.

Then run `/ctx-status` in Claude Code to check it works. The footer also shows a live `ctx NN% · used/total` statusline, and the installer prints a summary of what it changed (hooks, PATH, settings backup).

Update or uninstall — one command each, from any terminal:

| | Update | Uninstall |
|---|---|---|
| macOS, Linux, Windows | `ctx-guard update` | `ctx-guard uninstall` (add `--purge` to delete state too) |
| Homebrew | `brew update && brew upgrade context-guard` | `ctx-guard uninstall`, then `brew uninstall context-guard` |

The tray app's Update button only swaps the tray app; `ctx-guard update` refreshes hooks, dashboard and tray together.

For options, manual setup, Without Python and Windows details, see [docs/install.md](docs/install.md).

## Requirements

Claude Code, installed and configured. Python 3.10+ is optional (see above). Auto-compaction types `/compact` into the terminal (iTerm2, Terminal.app, Ghostty, WezTerm, VS Code, …); on Windows Claude Code's own idle compaction runs instead.

The hooks are Claude Code hook events, so they run inside Claude Code only. Copilot users get the same guidance through `.github/copilot-instructions.md` (Copilot CLI and VS Code Copilot read it automatically); the hooks themselves do not fire in Copilot.

## What you get

| Feature | What it does | More |
|---|---|---|
| `context-guard` | Caps big file reads and shrinks big images before they enter context | [context-guard.md](docs/context-guard.md) |
| `bash-budget`, `output-budget` | Trim long Bash output and big MCP results after the call, keep head, tail and errors | [budgets.md](docs/budgets.md) |
| `ctxwarn` | Warns when the context passes a size or after several compacts | [ctxwarn.md](docs/ctxwarn.md) |
| `idle-compact` | Types `/compact` for you when you are idle and it is safe and worth it | [idle-compact.md](docs/idle-compact.md) |
| `recall` | Brings back excerpts from before a compact (off by default) | [recall.md](docs/recall.md) |
| `calibrate-thresholds` | Learns per-project thresholds from past outcomes | [calibrate-thresholds.md](docs/calibrate-thresholds.md) |
| `context-base` | Report: what fills the context at start and after a compact | [context-base.md](docs/context-base.md) |
| Web dashboard and menu bar app | Token timelines, hook health, idle-compact funnel, config editor; start, stop and restart it from the CLI or the menu bar | [dashboard.md](docs/dashboard.md) |

## Platform support

| | macOS | Linux | Windows |
|---|---|---|---|
| Context warnings, Read and output budgets, stats, web dashboard | Yes | Yes | Yes |
| Auto-compaction (`idle-compact`) | Yes | Yes | No (Claude Code's own) |
| Menu bar app | Yes | No | No |
| Compiled hooks (no Python needed) | Yes | Yes | Yes, except idle-compact |

On Windows, Claude Code needs Git Bash. See [docs/install.md](docs/install.md#windows).

## Safety

All hooks fail open: a missing or broken hook exits 0 and never blocks a tool call or a prompt. See [Safety Design](docs/how-it-works.md#safety-design).

## Configure

Environment variables win over `~/.claude/context-guard/config.json`. The config tool edits it for you:

```bash
context-guard-config show
context-guard-config set idle_compact_tokens 80000
context-guard-config preset conservative
context-guard-config wizard
```

All keys, presets and environment variables are in [docs/configuration.md](docs/configuration.md).

## Commands

- `/ctx-status`: one-line health check (context size, version, compactions, hook health). Add `--verbose` for details.
- `/ctxGuard`: one entry point for status, health, calibrate, base, compact and config.

More in [docs/observability.md](docs/observability.md#user-commands).

## Docs

- [Getting started](docs/getting-started.md): install, first check and daily use, with screenshots
- [Install](docs/install.md): options, manual setup, Without Python, Windows, upgrading
- [How it works](docs/how-it-works.md): architecture, the three layers, measured savings, safety
- [Configuration](docs/configuration.md): config file, presets, environment variables
- [Observability](docs/observability.md): logs, health check, dashboard, menu bar app, commands
- [Development](docs/development.md): tests, versioning, releasing, repo layout
- [All component pages](docs/README.md)
- [CHANGELOG.md](CHANGELOG.md)
- [LICENSE](LICENSE)
