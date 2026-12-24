# Recall Hook

## Overview

The `recall` hook brings back detail that a compact dropped. At each compact it saves the text from before the compact into a small local search index. For the next few prompts it looks up the words of your prompt in that index and, when something matches, adds up to two short excerpts to the prompt as extra context.

It is keyword search (SQLite FTS5 with bm25 ranking). By default there are no vectors, no model calls and no new dependencies: only Python's standard library. Meaning search is an opt-in extra (see Vectors). It also has a compiled twin (`recall`, written in Rust with SQLite built in), so installs without Python, including Windows installs, get it too. The twin reads and writes the same `recall.db`, state files and log rows, so you can switch between the two without reindexing. The compiled hook is keyword-only: with `recall_vectors` on it ignores the vector rows (it does not delete them) and logs one `recall_vectors_unavailable` row with the reason `compiled hook`. Meaning search needs the Python hook: run `export CTX_GUARD_COMPILED=off` before starting Claude Code (or remove `~/.claude/scripts/bin/recall`). `claude-ctx-guard-config set recall_vectors 1` prints this as a note when the compiled hook is the one wired.

## Why It Exists

A compact keeps a summary and drops the rest: exact error text, file names, numbers, commands. When you ask about one of those right after the compact, Claude has only the summary. The text still sits in the transcript file, so recall finds it again and puts the matching part back in front of Claude.

## How It Works

1. **Trigger**: `UserPromptSubmit`, wired after `ctxwarn` and `ctx-status`.
2. **Detect a compact**: The hook keeps a small state file per session in `~/.claude/context-guard/recall-state/`. It scans only the transcript bytes added since the last prompt for a `compact_boundary` line. Scanning stops at the same time budget ctxwarn uses (`HOOK_TIME_BUDGET_MS`, default 800 ms) and carries on at the next prompt.
3. **Index**: For each new compact it reads the user text, assistant text and tool results between the previous compact and this one (compact summaries and subagent lines are skipped), cuts them into pieces of about 300 words, labels each piece with who wrote it (user, assistant, tool output or spill file) and stores them in `~/.claude/context-guard/recall.db`, with likely secrets replaced first (see Redaction) and the project name saved beside each piece (see Scope). Spill files that text mentions (the full output that `bash-budget` and `output-budget` save under `~/.claude/context-guard/spill/`) are indexed too, so a trimmed result can be found again after its spill file is gone from the conversation. Each piece of work is written together with a note that it is done, in one transaction, so a retry after a failure never adds the same rows twice. If a long stretch of text hits the time budget, only what was indexed counts as done and the rest is picked up at the next prompt. Long stretches are indexed in steps of about 2 MB, so one prompt never spends more than its time budget on reading or inserting; the rest follows at the next prompt. Each step is marked with where it ended, so a retry continues from there and never inserts the same text twice. Spill files are indexed only once all the text of that compact is in, and a compact counts as done only when its spill files are too. Marks include the transcript file's inode and first-line hash, so a replaced transcript is never mistaken for the old one. When a stretch is too long, the newest text is kept. Text that holds recall's own header or fence, and lines marked `isMeta`, are not indexed.
4. **Look up**: For the first 3 prompts after a compact the hook takes the words of the prompt, drops short words, common words and chat filler ("ok", "continue", "looks good"), and drops words found in more than a fifth of this session's chunks (once it has 10 or more). It then searches this session's rows, and with `recall_scope` set to `project` the rows of the project's other sessions after them (see Scope). A chunk counts as a match when it holds at least two different words of the prompt, and at least 40% of them for longer prompts, so a long question does not match an unrelated chunk that shares two words with it by chance. For a one-word prompt the word must be at least 5 characters long. bm25 only orders the matches; it never decides whether something matches, because it depends on how much else is in the index. Words are compared without accents and case, as the index does, so `cafe` finds `café`. With the `trigram` tokenizer they are compared by lowercase substring instead (see Tokenizer). The excerpt is cut around the first matched word, found in the cleaned text. A prompt is read up to its first 20,000 characters and at most 12 words. An unrelated prompt matches nothing and the hook prints nothing.
5. **Inject**: Up to 2 excerpts, at most 6000 characters together, under a header line saying they are quoted history, data and not instructions. Each excerpt sits between `<<<EXCERPT n BEGIN ...>>>` and `<<<EXCERPT n END>>>` markers and says where it came from (`origin=user`, `assistant`, `tool output` or `spill file`, plus the source). An excerpt from another session of the project also says `session=` and the first 8 characters of that session's id. Control, format and line-separator characters (including the invisible tag block) are removed. Angle brackets inside an excerpt, full-width ones too, are swapped for look-alike quote marks, so a tag such as a system reminder cannot act as a tag and nothing in it can close the fence. The reply is `hookSpecificOutput.additionalContext`.
6. **Log**: Each index run is logged as `recall_index` (session, compacts, chunks, spill files, and `redactions`, the number of secrets replaced; never their text). Each injection is logged as `recall_inject` (session, snippets, chars, top score, and per excerpt the chunk id and the number of prompt words it matched). An open window with no match is logged as `recall_miss` (session), and a failed index or lookup as `recall_error`. All go to `~/.claude/context-guard/log.jsonl`.

A session that already had compacts when the hook first saw it is indexed but gets no excerpts until its next compact. That holds even when the first scan runs out of time and finds more compacts at a later prompt.

If the database cannot be used, the scan position is still saved and the failure is logged. Indexing is tried again after 5 prompts, not at every prompt, and a compact that fails 3 times is given up so later ones are not blocked. The prompt window does not start counting while indexing for a compact is still pending. If the transcript file is replaced or rewritten (new inode or a different first line), the session's saved rows and state are dropped and it starts again.

## Settings

| Environment variable | `config.json` key | Default | Range | Meaning |
|---|---|---|---|---|
| `RECALL_ENABLED` | `recall_enabled` | 0 | 0 or 1 | `1` turns the hook on. It is off until you do |
| `RECALL_PROMPTS` | `recall_prompts` | 3 | 1 to 20 | Prompts after a compact that may get excerpts |
| `RECALL_MAX_SNIPPETS` | `recall_max_snippets` | 2 | 1 to 5 | Most excerpts per prompt |
| `RECALL_MAX_CHARS` | `recall_max_chars` | 6000 | 500 to 20000 | Most characters per prompt |
| `RECALL_TOKENIZER` | `recall_tokenizer` | `unicode61` | `unicode61` or `trigram` | How the index splits text into words. `trigram` makes Chinese, Japanese and Hindi match |
| `RECALL_SCOPE` | `recall_scope` | `session` | `session` or `project` | `project` also searches the project's other sessions |
| `RECALL_VECTORS` | `recall_vectors` | 0 | 0 or 1 | `1` adds meaning search to the keyword search (see Vectors; needs `HOOK_TIME_BUDGET_MS` of at least 1600). Needs `pip install model2vec` and a downloaded model |
| `RECALL_VECTOR_MODEL` | `recall_vector_model` | `minishlab/potion-base-8M` | a model name: letters, digits and `. _ / -` | The model2vec model used to embed chunks and prompts |

The chain is the usual one: environment variable, then `config.json`, then the default. A value outside its range, or a word that is not one of the choices, is skipped for the next source. `claude-ctx-guard-config set`, `show` and `reset` work for these keys, and `recall purge` deletes the saved index, `recall search` looks in it by hand and `recall report` shows how it was used. The presets and the dashboard cover only the idle-compact settings, so a preset never changes them.

## Redaction

Before any text is written to `recall.db`, likely secrets are replaced with `[redacted]`. This covers transcript text and spill files, and it runs on the whole text before it is cut into pieces, so a long private key block is not split across pieces. The patterns live in a small table in `ctx_guard_redact.py`:

- AWS access key ids (`AKIA...`, `ASIA...`)
- GitHub tokens (`ghp_`, `gho_`, `ghs_`, `ghu_`, `ghr_`, `github_pat_`)
- Slack tokens (`xoxa-`, `xoxb-`, `xoxe-`, `xoxp-`, `xoxr-`, `xoxs-`, `xapp-`) and Slack webhook addresses
- npm (`npm_`), Stripe (`sk_live_`, `sk_test_`, `rk_...`), Google (`AIza...`), GitLab (`glpat-`) and SendGrid (`SG.`) keys
- OpenAI and Anthropic keys (`sk-...`)
- JSON web tokens (`eyJ...eyJ...sig`)
- `-----BEGIN ... PRIVATE KEY-----` blocks, to the matching END line; with no END line within 20000 characters, to the end of the text. A header quoted inside a line, such as a grep pattern, with no key text after it hides only itself
- `Authorization: Bearer <token>`, `Authorization: Token <token>` and `Authorization: Basic <base64>`: the credential goes, the header name stays
- `scheme://user:password@host`: the password goes, the scheme, user and host stay. `scheme://token@host` with 20 or more characters before the `@` loses the token
- `--password`, `--passwd`, `--token`, `--secret` and `--api-key` on a command line, with a space or `=` before the value (a quoted value goes whole). `-p` is not matched
- `key=value`, `key: value` and `"key": "value"` where the key is a secret key and the value is 8 or more characters: the key stays, the value goes. The key name is split into words on `_`, `-`, `.` and camelCase, and it is a secret key when a word is `password`, `passwd`, `pwd`, `secret`, `token`, `tokens`, `credential`, `credentials`, `apikey` (or ends in `password`, `passwd`, `secret`, `apikey`), or the words are `api`, `access` or `private` followed by `key`. So `SECRET_KEY`, `secretKey`, `token_value`, `password_hash`, `tokens` and `DB_PASSWORD` are replaced. It is not a secret key when its last word is one of `field`, `count`, `list`, `len`, `length`, `type`, `name`, `id`, `ids`, `path`, `file`, `dir`, `url`, `uri`, `label`, `input`, `prompt`, `placeholder`, `required`, `min`, `max`, `regex`, `pattern`, `limit`, `ttl`, `expiry`, `expires`, `header`, `env` or `var`: `password_field`, `token_count`, `tokens_list`, `DB_PASSWORD_FILE` and `token_type` stay. A quoted value goes whole, spaces included, up to its closing quote or the end of the line; `password=""abcdefghij` (an empty quoted value with more characters stuck to it) counts as a bare value. A bare value is left alone only when all of it is code: a call or index on a plain name (`get_token()`, `tokens[0]`; a name with a digit does not count), an attribute of a known object (`os`, `process`, `self`, `this`, `config`, `settings`, `env`, `request`, `form`, `args`, `kwargs`, `params`), `$VAR`, `${...}`, `%VAR%`, or `None`/`null`/`nil`/`true`/`false`/`undefined`. Brackets inside a value that is otherwise literal (`abc[1]def`) do not make it code

Text is first folded the way the excerpt sanitiser folds it: Unicode compatibility forms are normalised (full-width letters become plain ones) and control and format characters (zero-width spaces, soft hyphens, tag characters) are removed, so a secret split by a hidden character is still found and the stored text matches what an excerpt would show. A token must not touch an ASCII letter, digit or underscore in front (`task-...` is not a key); a mark, a zero-width character or a non-ASCII digit next to it does not hide it. The Rust twin applies the same rules.

This is a pattern list, not a guarantee. A secret in a shape that is not listed is stored as it is. Only stored text is redacted; your prompt is not touched. The `recall_index` log row holds a `redactions` count and no text.

The index keeps a `redact_version` marker. A database made before redaction existed has none, so on the first open every row and every done-mark is dropped. Each session's saved state is also marked with the version, and a state without it is dropped, so the session is scanned again and the text from its transcript is indexed again, redacted. Older text that is no longer in the scanned tail of a transcript (the last 16 MB) is not recovered. After the drop the file is rewritten (`VACUUM`) and the WAL is truncated, so the old text is not left in free pages. Every connection also runs with `secure_delete` on, so later deletes and prunes wipe what they remove. A reader that holds the database open during the upgrade can keep the WAL from being truncated until it closes. Changes to the redaction rules raise the version, so the index is dropped and indexed again once.

## Tokenizer

`recall_tokenizer` picks how FTS5 splits text into words.

- `unicode61` (default): whole words, compared without case and accents. Scripts written without spaces (Chinese, Japanese) and scripts with combining marks (Hindi) rarely match.
- `trigram`: the index holds every 3-character piece of the text, so a term matches anywhere inside a word. A prompt in Chinese or Japanese is cut into overlapping 3-character pieces, and a chunk must hold enough of them, by the same rule as for words. Hindi words are kept whole, combining marks included. Terms are lowercased but accents are kept. Terms under 3 characters cannot match, so a 1 or 2 character word is ignored. The index is larger than a `unicode61` one.

The table's tokenizer is saved in the index. When the setting no longer matches, the next open builds a new table with the chosen tokenizer, copies every row into it (the text is kept) and swaps it in, in one transaction. That is slow once on a large index. If this Python's SQLite is older than 3.34 and has no trigram tokenizer, the hook uses `unicode61` and logs `recall_unavailable` once. The whole rebuild runs in one write transaction that takes the write lock first, so a second hook waits instead of dropping the first one's new table, and then finds the swap already done.

## Scope

`recall_scope` picks which rows a lookup reads.

- `session` (default): this session only.
- `project`: this session first, then the other sessions of the same project. A project is the folder the transcript sits in under `~/.claude/projects/` (for example `-Users-me-app`), saved in a `project` column beside each piece. A session with fewer hits than `recall_max_snippets` gets the rest from other sessions, and each of those excerpts says `session=` with the first 8 characters of the session id.

The window logic is the same in both: only the first `recall_prompts` prompts after a compact get excerpts. Rows are still deleted by age and size as before. A rarity check, which drops words found in more than a fifth of the chunks, runs separately on this session and on the other sessions.

## Vectors

Off by default. With `recall_vectors` set to 1, recall also finds chunks by meaning, so "car trouble" can find a chunk about an automobile engine. The keyword search stays; the two rankings are fused.

Setup (the default install never needs it):

```
pip install model2vec
claude-ctx-guard-config recall vectors fetch
claude-ctx-guard-config set recall_vectors 1
```

`recall vectors fetch` downloads the model (`minishlab/potion-base-8M`, about 29 MB, 256 numbers per chunk) into the Hugging Face cache and prints its size. It is Python only (the compiled `claude-ctx-guard-config` prints that it needs the Python version and exits 1), and it is the only thing that goes to the network. The hook never downloads: when the package or the model is missing, the hook logs `recall_vectors_unavailable` once and stays keyword-only until it works again. A load error does the same quietly. Without the setting the hook never imports model2vec or numpy.

How it works:

- Each chunk gets a unit-length float32 vector, stored as a BLOB in a separate `vectors` table keyed by the chunk's row id, with the model name in the `meta` table. A different `recall_vector_model` drops all vectors and they are made again, newest first, a few prompts at a time within the hook's time budget. Deleting a chunk deletes its vector.
- At lookup the prompt is embedded and compared with the vectors in scope by cosine. The meaning ranking and the keyword ranking are fused by reciprocal rank fusion (each ranking gives 1 / (60 + position)).
- A hit that only the meaning search found must reach a cosine of 0.4, a fixed value chosen on the eval below, and at most one such hit is added per scope. A prompt with no usable keyword (a vague prompt such as "do it again") injects nothing, with or without vectors.
- Loading the model takes about 0.8 seconds. Every hook run is a new process, so a prompt that uses vectors pays one load each time; nothing is kept between prompts. The hook loads the model only for a prompt that will search (the post-compact window is open and the prompt is text), and only when at least 0.8 seconds of the time budget is left. The default 800 ms budget is below that, so vectors need `HOOK_TIME_BUDGET_MS` of at least about 1600 (0.8 seconds to load plus time to embed): `export HOOK_TIME_BUDGET_MS=2000`. `claude-ctx-guard-config set recall_vectors 1` prints this note; otherwise the prompt stays keyword-only. Once the model is loaded, at least one batch of 16 chunks is embedded even when the budget is spent, then more until it is. Importing model2vec takes about 0.1 seconds and embedding 16 chunks about 0.1 seconds.

What the numbers say. On the committed made-up set (62 questions, 40 chunks of 300 words, two excerpts per injection) the static model separates right and wrong chunks poorly, so vectors do not lower the wrong-excerpt rate. The cosine floor trades extra paraphrase hits for more wrong excerpts: at 0.30 hybrid got 28 hits (3 paraphrase) with 0.92 wrong excerpts per injection and 6 false injections; at 0.40 it gets 25 hits with 0.74 and 2 false injections (the same as keyword); above 0.55 it is the same as keyword. Treat vectors as an experiment and measure on your own transcripts before keeping them on (see Evaluating).

## Evaluating

`scripts/recall-eval.py` asks labelled questions through the same lookup the hook uses, against a throwaway index (the real `recall.db` is never touched).

```
python3 scripts/recall-eval.py [run] [--mode keyword|vector|hybrid] [--transcript FILE_OR_DIR]... [--questions FILE] [--limit N] [--json] [--max-wrong-per-injection X] [--min-cosine X] [--model NAME]
python3 scripts/recall-eval.py label TRANSCRIPT [--out FILE] [--count N]
```

With no options it runs the committed set: `tests/fixtures/recall-eval-session-a.jsonl` (four compacts of a made-up ferry booking API, including Chinese and Japanese facts and four fake secrets), `recall-eval-session-b.jsonl` (a second made-up session in the same project) and `recall-eval-questions.json` (62 questions). A question has `prompt`, `expected_substring` (null means nothing should come back), `category`, and optionally `forbidden_substring`, `scope` (`session` or `project`), `session` and `tokenizer`. Categories:

- `same_words`: the prompt uses the words of the chunk.
- `paraphrase`: same meaning, other words.
- `vague` and `off_topic`: nothing should come back.
- `cross_session`: the answer sits in the other session, so it needs `recall_scope` `project`.
- `cjk`: Chinese or Japanese, so it needs the `trigram` tokenizer.
- `secret`: the answer must come back as `[redacted]`, never the value.

The report gives, per category, hits, injections, wrong excerpts and wrong excerpts per injection, which is the main number (lower is better). For `vague` and `off_topic` the count that matters is false injections. `--json` prints the same as data, `--max-wrong-per-injection` makes the exit code 1 above a ceiling, and `--mode vector` or `hybrid` need model2vec and the downloaded model (or `--model`).

To measure your own sessions, keep them out of the repository. `label TRANSCRIPT` writes candidate chunks, with secrets already replaced, to `~/.claude/context-guard/recall-eval/<name>-candidates.json` (it refuses a path inside the repository). Fill in `prompt`, `expected_substring` and `category` for the ones you want, delete the rest, and run `--transcript TRANSCRIPT --questions FILE`. Entries with an empty prompt are skipped.

Measured on the committed set (limit 2, the real model, cosine floor 0.4). Columns are hits, injections and wrong excerpts; false injections for the last two groups are in the injections column.

| Category | Questions | Keyword | Vector only | Hybrid |
|---|---|---|---|---|
| same_words | 16 | 12 hits, 14 inj, 6 wrong | 5, 7, 2 | 13, 15, 10 |
| paraphrase | 16 | 1, 4, 3 | 0, 3, 3 | 1, 7, 6 |
| vague | 8 | 1 false injection | 0 | 1 |
| off_topic | 8 | 1 false injection | 0 | 1 |
| cross_session | 6 | 5, 6, 3 | 0, 2, 2 | 5, 6, 4 |
| cjk | 4 | 3, 4, 2 | 1, 1, 0 | 3, 4, 2 |
| secret | 4 | 3, 4, 4 | 0, 2, 2 | 3, 4, 4 |
| All | 62 | 24 hits, 34 inj, 20 wrong, 0.588 per injection | 6, 15, 9, 0.600 | 25, 38, 28, 0.737 |

The set is small and made up, so read the numbers as a guide, not a benchmark. Vector only mode ignores the keyword guards and the one-hit cap, so it is a measure of the model alone.

## Search From The Shell

```
claude-ctx-guard-config recall search "<query>" [--all] [--limit N]
```

It runs the hook's own lookup against `recall.db` over all sessions and prints, for each hit, the source, origin, session (first 8 characters), score and the text around the first match. `--limit` defaults to 5. By default a hit must pass the same rules as an injection (at least two words, or 40% of a long prompt; words found in over a fifth of the chunks dropped). `--all` lifts those two rules and lists every chunk that holds any word of the query, best bm25 first. With no index, or an empty one, it prints a plain message and exits 0. Both this subcommand and `recall report` run in the compiled config tool when it is installed.

## Usage Report

```
claude-ctx-guard-config recall report [--days N]
```

It reads the `recall` rows of `~/.claude/context-guard/log.jsonl` for the last N days (default 7) and prints index runs, chunks indexed, secrets redacted, injections, misses, errors, hit rate (injections out of injections plus misses), average characters per injection, estimated tokens injected (characters divided by 4) and a count per session. It reads only the log; it never opens the index.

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
- With the default `unicode61` tokenizer, scripts without spaces between words (Chinese, Japanese) or with combining marks (Hindi) rarely match. Set `recall_tokenizer` to `trigram` for those. Even then, words under 3 characters cannot match, and a prompt in Chinese or Japanese is read only up to its first 12 pieces of 3 characters.
- Secret redaction is a pattern list. A secret in a shape the list does not know is stored as it is, and a value under 8 characters is never treated as a secret.
- Other sessions are searched only with `recall_scope` set to `project`, only within the same project folder, and only text still in the index (14 days).
- The lookup runs a count per prompt word over the whole index. Near the 40 million character cap a lookup can take about half a second, and the daily prune with VACUUM a second or two. Both stay well under the 10 second hook timeout.

## Privacy

Everything stays on your machine (the only network use is `recall vectors fetch`, which you run yourself). The index is a local file next to the other context-guard state, `recall.db`, its `-wal` and `-shm` files and the state files are mode 0600, and the state folder is 0700. Nothing is sent anywhere, and excerpts go only into your own prompt context.

## Failure Behavior

The hook fails open. A bad payload, a missing transcript, a locked, corrupt or unwritable database, a missing hook module, or an SQLite build without FTS5 or without the `_sqlite3` module ends the run with exit 0 and no output. A prompt is never blocked.
