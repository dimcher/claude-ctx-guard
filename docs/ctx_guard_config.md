# ctx_guard_config.py — the shared config spine

**Role:** a small Python module (not a hook) imported by every component — context-guard, ctxwarn, idle-compact, the `claude-ctx-guard-config` CLI — so all of them resolve thresholds the *same* way and can never disagree.

## The resolution chain

For each setting (e.g. `idle_compact_tokens`):

```
1. environment variable        (IDLE_COMPACT_TOKENS)      — explicit override
2. ~/.claude/context-guard/config.json                    — your global choices
3. calibrated_thresholds.json for this project's cwd      — learned per-project defaults
4. DEFAULTS                                                — sane constants
```

A `config.json` value must be a number (not a bool or a string) inside the key's range; otherwise it is skipped and the next source is used. The same goes for an env var: a value outside the key's range, `nan`, or text that is not a plain ASCII number is skipped, so `IDLE_COMPACT_TOKENS=4000` falls through to config.json and then the default. The resolved value is clamped to validation bounds (`validate`), and pairs of values that must agree are checked together (`cross_validate` — e.g. the ceiling invariant: ceiling ≥ max(threshold × 2, threshold × 1.25)).

## Who writes what

| File | Writer |
|---|---|
| `config.json` | `claude-ctx-guard-config set/wizard`, or `install.sh` presets |
| `calibrated_thresholds.json` | `calibrate-thresholds` (the learning loop) |
| env vars | you / your shell profile |

## The CLI

`claude-ctx-guard-config`:

- `show` — effective values **with source attribution** (each line tagged `[default]` / `[config]` / `[calibrated]` / `[env]`), so you can always see *why* a threshold is what it is;
- `set <key> <value>` — one validated setting;
- `wizard` — interactive walkthrough with presets (Conservative / Balanced / Aggressive).
- `recall purge` — delete the recall index (`recall.db` and its side files) and `recall-state/`.
- `recall search "<query>" [--all] [--limit N]` — look in the recall index from the shell, over all sessions. The compiled tool has it too, with the same output.
- `recall report [--days N]` — recall usage from `log.jsonl` for the last N days (default 7): index runs, chunks, redactions, injections, misses, errors, hit rate, average and estimated tokens injected, and counts per session. The compiled tool has it too.
- `recall_tokenizer` (`unicode61` or `trigram`) and `recall_scope` (`session` or `project`) take a word, not a number. `set` refuses any other word.
- `recall_vectors` (0 or 1) turns on meaning search for recall, and `recall_vector_model` (default `minishlab/potion-base-8M`) is the model name. `set` accepts letters, digits and `. _ / -` only. `recall vectors fetch` downloads the model (Python only; needs `pip install model2vec`).

## Presets

| Preset | tokens | ceiling | cache_ratio | wait |
|---|---|---|---|---|
| Conservative | 80000 | 150000 | 0.90 | 600 |
| Balanced (default) | 60000 | 120000 | 0.85 | 300 |
| Aggressive | 40000 | 80000 | 0.75 | 120 |

## Shared by everything

Because one module resolves every value:

- ctxwarn warns at the *same* threshold idle-compact acts on;
- calibrated values learned per-project automatically apply wherever you cd;
- `show` is always a truthful picture of the live system, not a guess.
