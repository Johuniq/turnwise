# Architecture

```
agent ──Bash tool──▶ PreToolUse hook ──▶ `turnwise run -- <cmd>`
                      (hook.rs)              │
                                             ▼
                                   runner.rs  merged stdout+stderr, bounded capture
                                             │
                                             ▼
   pipeline.rs: sanitize ▶ filter ▶ collapse ▶ truncate ▶ budget ▶ enrich ▶ footer
                   │          │                                       │
             sanitize.rs  filters/*, config [[filter]]            enrich.rs
                                             │
                                             ▼
                          store.rs: tee (raw output) · ledger · stats · sessions
                                             │
                    `turnwise show` (recover) ◀┘└▶ `turnwise gain` (report.rs)
```

## Modules

| module | responsibility |
|---|---|
| `classify.rs` | A small shell scanner (quotes, `&&`, `||`, `;`). Anything with pipes, redirects, substitutions, background jobs or comments is "complex" and never rewritten. Maps commands to a filter kind and a statistics key. |
| `hook.rs` | Pure `decide()` from hook JSON to hook output, plus a fail-open entry point. |
| `runner.rs` | Spawns the child with one pipe for both streams so ordering is preserved. Keeps the first and last half of a byte cap. |
| `sanitize.rs` | ANSI/OSC removal, carriage-return redraws, control characters, blank runs. |
| `filters/` | Command-specific noise removal plus generic helpers. |
| `enrich.rs` | `file:line` extraction and sandboxed excerpt building. |
| `pipeline.rs` | Orchestrates the stages and decides what is "lossy". |
| `store.rs` | Data directory, tee files, JSONL ledger, per-command stats, session state, pruning. Cross-process safe through an advisory file lock. |
| `report.rs` | Aggregates the ledger into net savings and regret. |
| `config.rs`, `trust.rs` | Layered config; project filters gated by content-hash trust. |
| `init.rs` | Idempotent edits of Claude Code `settings.json` and instruction files. |

## The outcome loop

The feature that separates turnwise from a plain compressor:

1. A run that was reduced stores its raw output and prints an id.
2. `turnwise show <id>` records a **recovery** event with the tokens it
   re-exposed. That is the *regret* signal.
3. `stats.json` keeps per-command counters. When a command has at least 5
   reduced runs and a regret rate of 30% or more, its level drops one step, at
   60% two steps, never below level 1. Level 0 would stop measurement, so it is
   only used when you ask for it.
4. For enrichment, the hook watches for reads (`cat`, `sed`, `head`, `rg`, ...)
   of files shown in a recent `[context]` block in the same session and records
   a follow-up read. If many excerpts are followed by reads, excerpts are
   widened (up to 2x).
5. `turnwise gain` reports **net** savings: raw tokens minus tokens delivered
   minus tokens fetched back.

## Invariants worth preserving

- The wrapped command's exit code is the process exit code.
- Failure output is never swallowed: if a filter empties a failing command's
  output, a budgeted view of the raw output is shown instead.
- Hook errors never block the command (fail-open).
- Nothing outside the data directory is written except by `init`/`uninstall`,
  which keep a backup and refuse to modify invalid JSON.
- Token numbers are estimates and always labelled as such.
