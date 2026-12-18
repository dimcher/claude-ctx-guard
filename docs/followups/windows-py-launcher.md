# Find Python through the `py` launcher

## Problem

Many Windows machines have Python from python.org without "Add python.exe to PATH" ticked. Then only `py` is on PATH, and the installer says Python is missing.

## Where

- `install.sh`: `PYTHON_CANDIDATES`, `newest_python`

## Suggested fix

On Windows, when no candidate is found, try `py -3 -c 'import sys; print(sys.executable)'` and use the path it prints. `real_interpreter` already turns it into a mixed path.

## How to check

Unit test with a stubbed `py` that prints a path. Windows CI job with Python only reachable through `py`.
