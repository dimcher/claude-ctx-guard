# calibrate-thresholds — the self-tuning brain

**Role:** batch learner. It reads the accumulated (kept to at most about 1 MB of the newest lines) `session-outcomes.jsonl` written by idle-compact and computes **per-project optimal thresholds**, written to `calibrated_thresholds.json`, which slots into the config resolution chain as a per-project tier.

## When it runs

- **Automatically**: idle-compact triggers it in the background once 5+ new outcomes accumulate (at most once per day, counted from the last attempt even when it wrote nothing). `IDLE_COMPACT_AUTO_CALIBRATE=off` turns this off; manual runs still work.
- **Manually**: `calibrate-thresholds` (writes) or `calibrate-thresholds --dry-run` (prints the JSON it would write).

## The algorithm

For each project (cwd) with at least `MIN_SESSIONS_PER_PROJECT` (5) records:

1. **Token median** — weighted median of tokens among sessions that were genuinely at threshold and **not** compacted (i.e. correctly skipped). Sessions that never reached their own decision-time threshold say nothing about where it should sit — the per-record comparison (`tokens ≥ record's own threshold`) prevents mixing in far-below-threshold sessions. Fallthrough pools: non-compact sessions → all sessions.
2. **Compact threshold** = max(30000, 85% of the median) — trigger slightly *before* the pain point.
3. **Regret adjustment** — median decay-weighted regret over recent compacts (gated at `MIN_REGRET_SAMPLES` = 3). High regret (> 0.6) pulls the threshold **up** (compacts fired too early), capped at +15%. Regret records are labels, never token samples — they must not enter the token pools or one post-compact record would drag the ceiling down and spiral compacts.
4. **Ceiling** = max(threshold × 2, p90 of all tokens × 1.2, threshold × 1.25) — the invariant mirrors `cross_validate()` for config.json.
5. **Damping** — a move larger than 25% is applied at 50% of the delta, preventing oscillation (low threshold → more compacts → lower median → lower threshold …).
6. **Decay weighting** — every record is weighted by exponential decay with a 30-day half-life (`DECAY_HALF_LIFE_DAYS`); stale history has less say.

## Label integrity rules

- Records the calibrator cannot learn from are dropped before anything is counted: records tagged `source: "session-snapshot"` (or the older `"stop-hook"`) and records without a numeric `tokens` field. Snapshots carry no decision context and would skew the percentile and the fallback pool.
- `compacted=True/False` are authoritative **worker-appended** labels; `compacted=None` means the decision-time record is still pending a worker result — pending records enter neither pool. A pending record whose worker died is closed later by idle-compact as `worker-lost`; like `worker-error`, that decision is ignored.
- The median sorts by **regret value**, not by `(weight, regret)` tuple — sorting by the tuple would order by weight first (the bug fixed in this repo's history).

## How results take effect

`calibrated_thresholds.json` is wired into the shared resolution chain (see [ctx_guard_config.md](ctx_guard_config.md)):

```
env var  >  config.json  >  calibrated[cwd]  >  default
```

so calibrated values act as per-project defaults, still overridable by env vars and clamped to validation bounds. Damping and the ceiling invariant keep the loop stable; `claude-ctx-guard-config show` shows which source each active threshold came from.

Each write that moves a project's `compact_threshold` or `ceiling` adds a `calibrated` line to `~/.claude/context-guard/log.jsonl` with the old and new values, so you can see when the thresholds changed. Counts and medians move on every run and are not logged.
