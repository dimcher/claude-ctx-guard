# `irm | iex` inside another script ends that script

## Problem

`install.ps1` ends with `if ($PSCommandPath) { exit ... }`. When someone runs `irm .../install.ps1 | iex` from inside their own `.ps1`, `$PSCommandPath` is the caller's path, so `exit` ends the caller's script too.

## Where

- `install.ps1`: the last three lines

## Suggested fix

Only call `exit` when this file itself is the script being run, for example compare `$MyInvocation.MyCommand.Path` with `$PSCommandPath`, or check `$MyInvocation.InvocationName`. Otherwise set `$LASTEXITCODE` and throw on failure, as the `iex` path already does.

## How to check

Windows CI: a wrapper `.ps1` runs `irm | iex` and then prints a line; the line must still print.
