# Stop and restart the dashboard on Windows

## Problem

`ctx-guard dashboard stop` prints "not supported on Windows" and exits 1. The Rust CLI has the same gap. Both find the server pid with `lsof`, which Windows does not have.

## Where

- `bin/ctx-guard`: `stop_dashboard`, `listening_pid`, `process_cwd`
- `rust/ctx-guard-cli`: the dashboard stop path

## Suggested fix

Find the pid with `netstat -ano -p TCP` (LISTENING on the port), check it is our `server.py` through `Win32_Process.CommandLine`, then end it with `taskkill /PID <pid> /T /F`. The tray branch already has this logic in `desktop/src-tauri/src/owned.rs`; reuse the same rules.

## How to check

On Windows CI: start the dashboard, run `ctx-guard dashboard stop`, check the port is free and the exit code is 0. Then start a foreign listener on the port and check stop refuses it.
