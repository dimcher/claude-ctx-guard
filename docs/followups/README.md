# Follow-ups

Known gaps to fix later, one file each. Delete a file in the PR that fixes it.

## Windows install and CLI

- [Stop and restart the dashboard on Windows](windows-dashboard-stop.md)
- [Restart a hand-started dashboard on upgrade (Windows)](windows-dashboard-restart-on-upgrade.md)
- [Find Python through the `py` launcher](windows-py-launcher.md)
- [Check the Python version](python-version-check.md)
- [`irm | iex` inside another script ends that script](install-ps1-exit-in-caller.md)
- [Non-ASCII user folders in PowerShell 5.1 calls](powershell-non-ascii-paths.md)
- [A failed attestation should not quietly build from source](attestation-fallback.md)

## Windows tray (after `feat/windows-tray`)

- [Prove the Windows tray on CI](windows-tray-ci-proof.md)
- [Tell the user the tray icon may sit in the overflow](windows-tray-overflow-hint.md)
- [Remove the WebView2 data folder on uninstall](windows-tray-webview-data.md)
- [A failed Windows tray build should not block the release](windows-tray-release-isolation.md)
- [`ctx-guard tray install` and `uninstall` on Windows](windows-tray-install-commands.md)
- [Check the process folder on Windows](windows-tray-process-cwd.md)
- [Check the macOS panel position after the Windows change](macos-panel-clamp.md)
