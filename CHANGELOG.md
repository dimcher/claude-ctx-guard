# Changelog

All notable changes to claude-ctx-guard are documented here.

## [v0.2.0] — 2026-12-05

### Install & Distribution
- **Homebrew one-click install**: `brew install dimcher/tap/claude-ctx-guard` now produces a fully working system with no follow-up commands
- Formula filename collision bug fixed (all 7 hooks now install correctly)
- Self-contained `post_install`: merges hook entries into `settings.json` automatically with backup
- Portable Python path detection (`HOMEBREW_PREFIX/bin/python3` vs `/usr/bin/python3`)
- `post_upgrade` reconciles `settings.json` on version changes
- `install.sh` defaults to non-interactive mode; `--interactive` is opt-in
- Redundant `sync.sh` removed; consolidated to single `update.sh`
- Versioned releases with SHA256 checksums; `release.sh` automates tag + formula update

### Smart Scoring & Signals
- Growth rate wired into smart scorer (was computed but unused)
- Per-source signal files (`signals/idle_compact.json`, `signals/ctxwarn.json`, `signals/mlx.json`) eliminate cross-writer lock contention
- Hook execution time budgets with self-monitoring
- MLX signal integration with 5-minute staleness guard
- Session outcome tracking for cross-session learning
- Context relevance decay signal (stale reference detection)
- Pre-compact annotation generation for observability
- Per-project profile learning (`SMART_COMPACT=on`)

### Warnings & Calibration
- Phase 2 adaptive warnings: diagnostic messages for growth, cache degradation, latency trends with per-category cooldowns
- Cross-session threshold calibration script (`calibrate-thresholds`)
- Health dashboard (`health-dashboard`) with timing, score distribution, anomaly detection

### Bug Fixes
- Fixed `content_breakdown()` byte double-counting (stale `sz` variable from previous iteration)
- Added shrink failure logging in `context-guard` (previously silent failures)
- MLX collector lock safety (`os.makedirs` for lock directory)

### Testing & CI
- 44 tests (16 unit + 28 integration) covering all phases
- GitHub Actions CI across Python 3.10–3.13 on macOS
- Integration tests for signal isolation, MLX staleness, adaptive warnings, calibration, health dashboard, session tracking, relevance decay, annotations, profiles

## [v0.1.0] — 2026-12-04

Initial release. Core auto-compaction hooks with fixed-threshold logic, cache ratio guard, context-guard output capping, ctxwarn size warnings, and idle-compact notification-based compaction.

[v0.2.0]: https://github.com/dimcher/claude-ctx-guard/releases/tag/v0.2.0
[v0.1.0]: https://github.com/dimcher/claude-ctx-guard/releases/tag/v0.1.0