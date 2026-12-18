# Restart a hand-started dashboard on upgrade (Windows)

## Problem

On macOS and Linux an upgrade restarts a running dashboard so it serves the new code. On Windows `scripts/dashboard-restart.sh` is skipped, so a dashboard started by hand keeps running the old version until the user stops it in Task Manager.

## Where

- `install.sh`: the block that sources `scripts/dashboard-restart.sh`
- `scripts/dashboard-restart.sh`

## Suggested fix

Depends on [windows-dashboard-stop](windows-dashboard-stop.md). Once stop works on Windows, let the restart script run there too.

## How to check

Windows CI: start the dashboard, reinstall from a newer commit, check `/api/stats` answers from the new version.
