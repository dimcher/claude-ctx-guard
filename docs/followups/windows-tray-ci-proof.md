# Prove the Windows tray on CI

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

Parts of the Windows tray code have only been checked on macOS so far.

## Where

- `desktop/src-tauri/src/tray.rs`, `main.rs` (Windows `cfg` blocks)
- `owned.rs`: the PowerShell match on long paths, `taskkill /T /F`
- the single-instance plugin
- `icons/icon.ico` read by tauri-build
- `auto-release.yml`: the tray-windows job (runs on master only)

## Suggested fix

Watch the windows-tray smoke job on the tray PR and fix what fails. After merge, watch the first release run.

## How to check

Smoke job green; `taskkill` ends the dashboard child too; a second launch exits at once; the release has `ctx-guard-tray-windows.zip`.
