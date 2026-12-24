# Non-ASCII user folders in PowerShell 5.1 calls

## Problem

Windows PowerShell 5.1 reads a script from stdin in the ANSI code page. A user folder with letters outside that page (for example Cyrillic or Chinese names) can come through garbled, so path checks may not match.

## Where

- `scripts/windows-user-path.ps1` (run with `-File`, probably fine)
- tray branch: the stdin PowerShell script in `desktop/src-tauri/src/owned.rs`

## Suggested fix

Pass paths as arguments or through `-EncodedCommand` (UTF-16), not through stdin. Or run `pwsh` when present.

## How to check

Windows CI job with `USERPROFILE` set to a folder with a non-ASCII name; install, start and stop must work.
