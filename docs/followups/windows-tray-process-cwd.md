# Check the process folder on Windows

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

On macOS the tray checks the server's working folder before it treats a process as ours. On Windows it only checks the command line, so a `server.py` with the same path but started for something else could match.

## Where

- `desktop/src-tauri/src/owned.rs`

## Suggested fix

Low risk, since the path check is already strict. If needed, read the folder through `Win32_Process` with a small native call, or record the pid when the tray starts the server and match on it.

## How to check

Unit test for the match rules; manual check on Windows.
