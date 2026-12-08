# idle-compact — the janitor

**Role:** a `Notification` hook (matcher `idle_prompt`). When Claude Code signals you've been idle and the context is heavy, idle-compact decides whether to type `/compact` into the iTerm2 tab — and, crucially, when *not* to.

## The decision ladder

```
tokens < threshold?            ──► skip (nothing to gain)
tokens ≥ absolute ceiling?     ──► compact regardless of cache
  (ceiling kept 20K below Claude Code's own compact point: learned
   from this machine's automatic compacts, else window − ~32K when
   CLAUDE_CODE_AUTO_COMPACT_WINDOW is set)
cache hit ratio ≥ 85%?         ──► skip (cache makes the next turn cheap — compacting would PAY to rebuild it)
otherwise                      ──► queue a background compact worker
  └─ wait for continued idle (scaled by recent compacts — backoff)
     (IDLE_COMPACT_CACHE_WAIT=on, no IDLE_COMPACT_WAIT and a 1-hour
      prompt cache: 3000s, not scaled; the default, log, only records it)
  └─ screen safe? (no dialogs/prompts on screen)
       └─ yes ──► type /compact into the iTerm2 tab
       └─ no  ──► skip (screen-not-safe)
```

The cache-ratio skip is the money-saver: prompt caching means a heavy-but-hot context is *cheap to keep* and *expensive to compact*, since a compact invalidates the cache. Of 432 recorded decisions on one machine, 123 were skipped purely for this reason.

## Outcome records (learning loop)

Every decision appends a record to `~/.claude/context-guard/session-outcomes.jsonl`: tokens, the threshold/ceiling active at decision time, `would_compact`, cwd, session id. After the worker runs, the authoritative `compacted=True/False` label is appended. These records are what [calibrate-thresholds.md](calibrate-thresholds.md) learns from.

## Smart scoring (optional)

With `SMART_COMPACT=observe` the hook computes a context-quality score (content breakdown, growth rate, MLX GPU signal with staleness guard) and logs it without acting. With `=on` it additionally updates per-project profiles.

## Regret scoring

After a compact fires, the session's post-compact re-accumulation is measured into a **regret** value in [0,1]: high regret means the compact fired too early and context rebuilt itself — evidence the threshold should move *up*. These regret labels feed the calibration loop.

## Mechanics

- `queue_compact` → `spawn_worker`: the actual typing happens in a detached worker so the hook returns fast (hook execution budgets are monitored).
- iTerm2 required for auto-typing; without it the hook logs `no-tty`.
- Concurrency is guarded by locks (`idle-compact.lock`) and one-release-at-a-time state.
