# Remove the WebView2 data folder on uninstall

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

The tray app's WebView2 keeps data in `%LOCALAPPDATA%\com.dimcher.ctx-guard`. Uninstall leaves it behind.

## Where

- `install.sh`: Windows tray uninstall

## Suggested fix

Remove that folder on uninstall, but only when it holds the files WebView2 makes (an `EBWebView` folder), so we never delete something that is not ours.

## How to check

Windows CI: install, start the tray, uninstall, check the folder is gone.
