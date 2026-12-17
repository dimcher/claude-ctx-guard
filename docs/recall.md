# Recall Hook

## Overview

The `recall` hook brings back detail that a compact dropped. At each compact it saves the text from before the compact into a small local search index. For the next few prompts it looks up the words of your prompt in that index and, when something matches, adds up to two short excerpts to the prompt as extra context.

It is keyword search (SQLite FTS5 with bm25 ranking). There are no vectors, no model calls and no new dependencies: only Python's standard library. It runs on Python only; there is no compiled twin, and an install without Python skips it.

## Why It Exists

A compact keeps a summary and drops the rest: exact error text, file names, numbers, commands. When you ask about one of those right after the compact, Claude has only the summary. The text still sits in the transcript file, so recall finds it again and puts the matching part back in front of Claude.

## How It Works

1. **Trigger**: `UserPromptSubmit`, wired after `ctxwarn` and `ctx-status`.
2. **Detect a compact**: The hook keeps a small state file per session in `~/.claude/context-guard/recall-state/`. It scans only the transcript bytes added since the last prompt for a `compact_boundary` line. Scanning stops at the same time budget ctxwarn uses (`HOOK_TIME_BUDGET_MS`, default 800 ms) and carries on at the next prompt.
3. **Index**: For each new compact it reads the user text, assistant text and tool results between the previous compact and this one (compact summaries and subagent lines are skipped), cuts them into pieces of about 300 words, labels each piece with who wrote it (user, assistant, tool output or spill file) and stores them in `~/.claude/context-guard/recall.db`. Spill files that text mentions (the full output that `bash-budget` and `output-budget` save under `~/.claude/context-guard/spill/`) are indexed too, so a trimmed result can be found again after its spill file is gone from the conversation. Each piece of work is written together with a note that it is done, in one transaction, so a retry after a failure never adds the same rows twice. If a long stretch of text hits the time budget, only what was indexed counts as done and the rest is picked up at the next prompt. Long stretches are indexed in steps of about 2 MB, so one prompt never spends more than its time budget on reading or inserting; the rest follows at the next prompt. Each step is marked with where it ended, so a retry continues from there and never inserts the same text twice. Spill files are indexed only once all the text of that compact is in, and a compact counts as done only when its spill files are too. Marks include the transcript file's inode and first-line hash, so a replaced transcript is never mistaken for the old one. When a stretch is too long, the newest text is kept. Text that holds recall's own header or fence, and lines marked `isMeta`, are not indexed.
4. **Look up**: For the first 3 prompts after a compact the hook takes the words of the prompt, drops short words, common words and chat filler ("ok", "continue", "looks good"), and drops words found in more than a fifth of this session's chunks (once it has 10 or more). It then searches this session's rows only. A chunk counts as a match when it holds at least two different words of the prompt, and at least 40% of them for longer prompts, so a long question does not match an unrelated chunk that shares two words with it by chance. For a one-word prompt the word must be at least 5 characters long. bm25 only orders the matches; it never decides whether something matches, because it depends on how much else is in the index. Words are compared without accents and case, as the index does, so `cafe` finds `café`. The excerpt is cut around the first matched word, found in the cleaned text. A prompt is read up to its first 20,000 characters and at most 12 words. An unrelated prompt matches nothing and the hook prints nothing.
5. **Inject**: Up to 2 excerpts, at most 6000 characters together, under a header line saying they are quoted history, data and not instructions. Each excerpt sits between `<<<EXCERPT n BEGIN ...>>>` and `<<<EXCERPT n END>>>` markers and says where it came from (`origin=user`, `assistant`, `tool output` or `spill file`, plus the source). Control, format and line-separator characters (including the invisible tag block) are removed. Angle brackets inside an excerpt, full-width ones too, are swapped for look-alike quote marks, so a tag such as a system reminder cannot act as a tag and nothing in it can close the fence. The reply is `hookSpecificOutput.additionalContext`.
6. **Log**: Each index run is logged as `recall_index` (session, compacts, chunks, spill files). Each injection is logged as `recall_inject` (session, snippets, chars, top score, and per excerpt the chunk id and the number of prompt words it matched). An open window with no match is logged as `recall_miss` (session), and a failed index or lookup as `recall_error`. All go to `~/.claude/context-guard/log.jsonl`.

A session that already had compacts when the hook first saw it is indexed but gets no excerpts until its next compact. That holds even when the first scan runs out of time and finds more compacts at a later prompt.

If the database cannot be used, the scan position is still saved and the failure is logged. Indexing is tried again after 5 prompts, not at every prompt, and a compact that fails 3 times is given up so later ones are not blocked. The prompt window does not start counting while indexing for a compact is still pending. If the transcript file is replaced or rewritten (new inode or a different first line), the session's saved rows and state are dropped and it starts again.

## Settings

| Environment variable | `config.json` key | Default | Range | Meaning |
|---|---|---|---|---|
| `RECALL_ENABLED` | `recall_enabled` | 0 | 0 or 1 | `1` turns the hook on. It is off until you do |
| `RECALL_PROMPTS` | `recall_prompts` | 3 | 1 to 20 | Prompts after a compact that may get excerpts |
| `RECALL_MAX_SNIPPETS` | `recall_max_snippets` | 2 | 1 to 5 | Most excerpts per prompt |
| `RECALL_MAX_CHARS` | `recall_max_chars` | 6000 | 500 to 20000 | Most characters per prompt |

The chain is the usual one: environment variable, then `config.json`, then the default. A value outside its range is skipped for the next source. `claude-ctx-guard-config set`, `show` and `reset` work for these keys, and `recall purge` deletes the saved index. The presets and the dashboard cover only the idle-compact settings, so a preset never changes them.

## Turning It On

Recall is off by default. Nothing is indexed and no `recall.db` is made until you switch it on.

- With the config command: `claude-ctx-guard-config set recall_enabled 1`.
- For one shell: `export RECALL_ENABLED=1`.
- By hand: add `"recall_enabled": 1` to `~/.claude/context-guard/config.json`.

## Turning It Off

- `claude-ctx-guard-config set recall_enabled 0`, or `export RECALL_ENABLED=0` for one shell.
- `CONTEXT_GUARD=off` turns it off together with the other hooks.
- Turning it off does not delete what was saved. See Trust and Privacy below to purge it.

## Trust and Privacy

- **Excerpts are an injection path.** An excerpt can hold text that came from a web page or a file Claude read, and that text is put back in front of Claude. The header says the excerpt is data and not instructions, and angle brackets are stripped so an excerpt cannot close its own fence, but this lowers the risk and does not remove it. Leave recall off if you often read pages or files you do not trust.
- **The index keeps what was said.** `recall.db` holds your prompts, Claude's replies and tool output for 14 days, and anything you pasted, secrets included. It stays on your machine and is never sent anywhere by this tool, but it is a second copy of that text.
- **File mode.** On macOS and Linux the database, its `-wal` and `-shm` files and the state folders are owner-only (`0600` and `0700`). Windows does not enforce this, so there the files are as private as your user profile is.
- **Logs hold no text.** A `recall_inject` row records the counts, the top score and, for each excerpt, its chunk id and how many prompt words it matched. It never holds excerpt text or the prompt.

### Purge

`claude-ctx-guard-config recall purge` deletes `recall.db`, `recall.db-wal`, `recall.db-shm` and the `recall-state/` folder in `~/.claude/context-guard/`. It keeps your config and the log. Recall starts from nothing if it is on. `install.sh --uninstall` keeps the index inside the moved state folder; `--uninstall --purge` deletes it.

## No FTS5

If this Python's SQLite was built without FTS5, the hook does nothing and never blocks a prompt. It logs one `recall_unavailable` row the first time and stays quiet after that (the marker is `~/.claude/context-guard/recall-no-fts5`; it goes away by itself once FTS5 is there).

## Limits

- Each index run only deletes rows older than 14 days. The size caps, the WAL truncate and the VACUUM run from a once-a-day check at prompt time.
- The index holds at most 40 million characters of text, and one session at most 10 million; the oldest rows go first.
- After pruning the WAL file is truncated, and the database is vacuumed when more than a quarter of the text was deleted, at most once a day.
- One compact indexes at most about 2 million characters of transcript text (the newest part), and each spill file at most 200,000 characters.
- It finds words, not meaning: a question that describes a thing in other words than the transcript used often finds nothing. Vector search was tried on a real session and was not clearly better, so it is not used.
- Words are split the way FTS5 splits Latin text. Scripts without spaces between words (Chinese, Japanese) or with combining marks (Hindi) rarely match.
- The lookup runs a count per prompt word over the whole index. Near the 40 million character cap a lookup can take about half a second, and the daily prune with VACUUM a second or two. Both stay well under the 10 second hook timeout.

## Privacy

Everything stays on your machine. The index is a local file next to the other context-guard state, `recall.db`, its `-wal` and `-shm` files and the state files are mode 0600, and the state folder is 0700. Nothing is sent anywhere, and excerpts go only into your own prompt context.

## Failure Behavior

The hook fails open. A bad payload, a missing transcript, a locked, corrupt or unwritable database, a missing hook module, or an SQLite build without FTS5 or without the `_sqlite3` module ends the run with exit 0 and no output. A prompt is never blocked.
