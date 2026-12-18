# `ctx-guard tray install` and `uninstall` on Windows

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

On Windows these two commands print a message and exit 1. Only `status`, `start` and `stop` work, so the user has to rerun the whole installer to add or remove the tray.

## Where

- `bin/ctx-guard`: tray commands
- `install.sh`: Windows tray section

## Suggested fix

Make both call the same steps the installer uses: place the exe, write or delete the HKCU Run value.

## How to check

Windows CI: `tray uninstall` removes the exe and the Run value; `tray install` brings them back.
