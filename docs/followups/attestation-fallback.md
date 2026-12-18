# A failed attestation should not quietly build from source

## Problem

When the downloaded binary fails the attestation check and `cargo` is installed, the installer builds from source instead. The user is not told clearly that the release binary was rejected, which hides a real problem (a bad release, or a tampered download).

## Where

- `install.sh`: the download, verify and source-build fallback for the compiled binaries

## Suggested fix

Print a clear warning that names the asset and the reason when the check fails. Consider failing unless the user opts in to the source build with a flag or env var.

## How to check

Unit test with a stubbed `gh attestation verify` that fails: the warning prints, and the fallback only runs when opted in.
