# Tell the user the tray icon may sit in the overflow

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

Windows puts new tray icons behind the `^` arrow by default. Users think the app did not start.

## Where

- `install.sh`: Windows tray section, the final message
- `docs/dashboard.md`

## Suggested fix

After install, print one line: the icon may be under the `^` arrow, drag it to the taskbar to keep it shown.

## How to check

Run the installer on Windows and read the last lines.
