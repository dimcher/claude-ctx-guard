# Check the Python version

## Problem

`newest_python` takes the first `python3` (or `python` on Windows) it finds, with no version check. An old Python (3.8 or older) passes the install and then fails later at run time with a syntax or import error.

## Where

- `install.sh`: `newest_python`, `real_interpreter`

## Suggested fix

Ask the candidate for `sys.version_info` and skip it when it is below the lowest version the hooks support. If nothing new enough is found, fail with the same hint `python_install_hint` gives.

## How to check

Unit test with a stubbed interpreter that reports 3.8: it is skipped and the message names the version needed.
