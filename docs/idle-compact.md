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
  └─ screen safe? (empty prompt, no dialog, no background work of
     this session: running tools, shells or subagents)
       └─ yes ──► type /compact into the iTerm2 tab
       └─ no  ──► skip (screen-not-safe)
```

The cache-ratio skip is the money-saver: prompt caching means a heavy-but-hot context is *cheap to keep* and *expensive to compact*, since a compact invalidates the cache. Of 432 recorded decisions on one machine, 123 were skipped purely for this reason.

## Outcome records (learning loop)

Every decision appends a record to `~/.claude/context-guard/session-outcomes.jsonl`: tokens, the threshold/ceiling active at decision time, `would_compact`, cwd, session id. The file is cut to its newest lines once it passes 1 MB, so only recent sessions are kept. After the worker runs, the authoritative `compacted=True/False` label is appended. These records are what [calibrate-thresholds.md](calibrate-thresholds.md) learns from. If the hook or worker dies before the worker writes its outcome, the next idle prompt closes the stale pending record with `compacted=False` and decision `worker-lost` once no worker could still be running (longest idle wait with backoff, plus the confirm window, plus 10 minutes). calibrate-thresholds ignores `worker-lost`. The close is best effort: a worker that was only slow can still write its outcome later, which is harmless. A queue that finds the idle period already claimed writes `already-handled` at once, since no worker will answer.

## Regret scoring

After a compact fires, the session's post-compact re-accumulation is measured into a **regret** value in [0,1]: high regret means the compact fired too early and context rebuilt itself — evidence the threshold should move *up*. These regret labels feed the calibration loop.

## Mechanics

- `queue_compact` → `spawn_worker`: the actual typing happens in a detached worker so the hook returns fast (hook execution budgets are monitored).
- iTerm2 required for auto-typing; without it the hook logs `no-tty`.
- The screen check reads the last lines of the tab. The footer's `← N agents` pill counts other sessions on the machine, so it is ignored. The session's own subagents still block, through the `↓ to manage` hint and the `◯ name` rows.
- When a new screen fools the check, add it to `tests/fixtures/idle-compact-screens.json` (name, the screen as a list of lines, and the verdict: `safe`, `prompt-not-empty`, `dialog` or `background-work`). The Python and Rust tests both read that file, so one sample covers both.
- The worker remembers which process owned the terminal (Claude Code itself). If that process has quit or moved to another tty by the time the wait ends, nothing is typed and the result is `session-gone`.
- Concurrency is guarded by locks (`idle-compact.lock`) and one-release-at-a-time state.
