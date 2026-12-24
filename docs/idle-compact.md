# idle-compact — the janitor

**Role:** a `Notification` hook (matcher `idle_prompt`). When Claude Code signals you've been idle and the context is heavy, idle-compact decides whether to type `/compact` into the iTerm2 tab — and, crucially, when *not* to.

## The decision ladder

```
tokens < threshold?            ──► skip (nothing to gain)
tokens ≥ absolute ceiling?     ──► compact regardless of cache
  (ceiling = max(configured, threshold + 20K). Claude Code's own
   compact point, learned from this machine's automatic compacts or
   window − ~32K when CLAUDE_CODE_AUTO_COMPACT_WINDOW is set, never
   lowers it, so with a high ceiling Claude Code can compact first)
cache hit ratio ≥ 85%?         ──► skip (cache makes the next turn cheap — compacting would PAY to rebuild it)
otherwise                      ──► queue a background compact worker
  └─ wait for continued idle (scaled by this session's recent compacts — backoff)
     (IDLE_COMPACT_CACHE_WAIT=on, no IDLE_COMPACT_WAIT and a 1-hour
      prompt cache: 3000s, not scaled; the default, log, only records it)
  └─ screen safe? (empty prompt, no dialog, no background work of
     this session: running tools, shells or subagents)
       └─ yes ──► type /compact into the iTerm2 tab
       └─ no  ──► skip (screen-not-safe)
```

The cache-ratio skip is the money-saver: prompt caching means a heavy-but-hot context is *cheap to keep* and *expensive to compact*, since a compact invalidates the cache. Of 432 recorded decisions on one machine, 123 were skipped purely for this reason.

## Ceiling versus Claude Code's own compact point

The effective ceiling is `max(configured ceiling, threshold + 20K)`. A learned or window compact point never lowers it: a point measured on short sessions would otherwise collapse the safety net of long ones (commit 11c58e7, "Floor added to effective_ceiling"). The cost is that a configured ceiling above Claude Code's own compact point is never reached first. Lower `IDLE_COMPACT_CEILING` to about 20K under that point if you want idle-compact to win the race.

## The session base and the gain check

Before it compacts below the ceiling, idle-compact checks that the session grew enough since its base. The base is the first main-thread usage after the last compact anywhere in the transcript (a `compact_boundary` line, then optional attachments, then an `isCompactSummary` line, counted as one compact), or the first usage of the file when there was none. The hook finds it by scanning back from the end of the file in 2 MB chunks and then reading forward from the marker, so a long session is not mistaken for a fresh one.

## How the screen is checked and typed

The worker reads the iTerm2 screen, judges it, and sends `/compact` only if the live screen is still identical to the one it judged. The tty goes to `osascript` as an argument; the screen text goes through a temporary file (mode 0600, removed right after the call) whose path is the argument, so a long scrollback cannot overflow the argument limit. The terminal is never written to except for the single `/compact`; the before and after token counts appear in the confirm-time macOS notification and in `log.jsonl`.

Right before typing, the worker checks again that the terminal still runs this session. After `/clear` or `/resume` another session is in its place, so nothing is typed and `session-gone` is logged. A draft of several lines counts as text in the prompt, even when its first line is empty or one of its lines looks like an empty prompt.

## Automatic calibration

At most once a day idle-compact starts `calibrate-thresholds` in the background when 5 or more outcomes are new since the last calibration. The day is counted from a `calibrate-attempt` stamp file next to `calibrated_thresholds.json`, written when the run starts, so a calibration that finds too little data and writes nothing does not make every later idle event start another one. It starts the compiled `calibrate-thresholds` from `~/.claude/scripts/bin` when that is installed (unless `CTX_GUARD_COMPILED=off`), and the Python script otherwise.

## Compacting one session on request

`idle-compact --compact-session <session_id>` is what `ctx-guard compact-session` and the tray's per-session Compact button run. It finds the session's terminal, runs the same screen checks as above with no wait, types `/compact` if they pass, logs a `panel-compact` row and prints one plain sentence. It exits 0 only when it sent. `IDLE_COMPACT=off` does not stop it. It needs iTerm2, so it is macOS only; `ctx-guard` runs the compiled `idle-compact` when installed and the Python hook otherwise.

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
