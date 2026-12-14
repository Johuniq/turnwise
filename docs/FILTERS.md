# Writing filters

A filter is a function from the lines of one command's output to fewer lines.
Built-in filters live in `src/filters/`; users can add their own in TOML.

## Anatomy

```rust
// src/filters/mytool.rs
use super::{Ctx, Filtered};

lazy_re!(NOISE_RE, r"^\s*(Downloading|Resolving)\b");

pub fn mytool(lines: Vec<String>, ctx: &Ctx) -> Filtered {
    let cap = ctx.by_level([80, 40, 20]);   // [conservative, standard, aggressive]
    let out: Vec<String> = lines.into_iter().filter(|l| !NOISE_RE.is_match(l)).collect();
    Filtered::new(out)                       // not lossy: only noise was removed
}
```

Then register it:

1. Add a `Kind` variant and classification rule in `src/classify.rs`
   (`classify()` maps a command's argv to a `Kind` and a statistics key).
2. Add `pub mod mytool;` and a match arm in `src/filters/mod.rs`.

Everything after your filter (run collapsing, long-line truncation and the
token budget) is applied for you in `src/pipeline.rs`.

## Rules

1. **Remove only known noise.** Unknown lines are kept. The budget cap
   (`generic::cap_by_budget`) decides what survives when output is still large,
   and it prefers the tail, error lines, the head and context around errors.
2. **Never drop errors, failures, panics, traces or summaries.**
3. **`lossy` means information was removed.** Pure noise removal is not lossy
   and produces no footer. A lossy result stores the raw output so the agent can
   recover it with `turnwise show`.
4. **Do not collapse file names or identifiers.** Near-duplicate collapsing only
   applies to prose-like runs of at least 8 lines.
5. **Be deterministic and cheap.** No I/O, no clocks, no randomness.
6. **Test with real output**, including a failing run and an empty run.

## Helpers (`src/filters/generic.rs`)

| helper | use |
|---|---|
| `is_error_line`, `is_warn_line` | shared severity detection |
| `trim_block(block, cap, lead)` | cap one block, keeping its head and tail |
| `head_tail(lines, head, tail)` | cap a list with an omission marker |
| `collapse_runs(lines)` | exact repeats `(xN)`; prose-like near-repeats |
| `cap_by_budget(lines, budget, bpt)` | priority-aware size cap |

## User filters (TOML)

For a command without a built-in filter, add it to `wrap` and describe the
noise:

```toml
wrap = ["terraform"]

[[filter]]
name = "terraform"
match = "^terraform (plan|apply)"
strip = ["Refreshing state", "^\\s*$"]
max_lines = 120
on_empty = "no changes"
```

Test it on saved output without running anything:

```sh
terraform plan > plan.txt
turnwise filter --cmd 'terraform plan' --stats < plan.txt
```

Error lines (anything containing error/fail/panic/exception/traceback...) are
exempt from `strip`, `keep` and `replace`. Filters in a repository's
`.turnwise.toml` apply only after `turnwise trust`.
