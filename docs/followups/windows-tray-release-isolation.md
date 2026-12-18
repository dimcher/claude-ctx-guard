# A failed Windows tray build should not block the release

Needs the Windows tray work (branch `feat/windows-tray`) merged first.

## Problem

The tray-windows job is a required step of the release. If it fails, no release is made, even though the CLI and hooks are fine.

## Where

- `.github/workflows/auto-release.yml`: plan, tray-windows and publish jobs

## Suggested fix

Let publish run when tray-windows failed, and leave that one asset out. The installer already skips the tray when the asset is missing.

## How to check

Make the tray job fail on a test branch run of the workflow; the release still publishes without the zip.
