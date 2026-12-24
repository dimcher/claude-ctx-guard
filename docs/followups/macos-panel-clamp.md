# Check the macOS panel position after the Windows change

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

The panel placement code changed so the panel opens above the icon on Windows. The vertical clamp on macOS moved slightly with it.

## Where

- `desktop/src-tauri/src/tray.rs`: `panel_origin`

## Suggested fix

Compare the panel spot on macOS with the version before the change, on a single screen and with a second screen above or below.

## How to check

Open the panel on macOS on each screen setup; it sits right under the menu bar icon and stays on screen.
