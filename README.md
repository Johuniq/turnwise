# turnwise

[![CI](https://github.com/johuniq/turnwise/actions/workflows/ci.yml/badge.svg)](https://github.com/johuniq/turnwise/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

**An outcome-aware output layer for AI coding agents.** turnwise sits between
your agent and the shell. It condenses noisy command output, attaches the
source lines a failure points at, keeps the raw output recoverable, and
measures **net** token savings, including the cost of anything the agent had
to fetch back.

Every agent turn re-sends the whole conversation, so tokens spent on a 200 KB
build log are paid again on every later turn, and every extra "let me look at
that file" turn costs more than the file. Most tools in this space only make
output smaller. turnwise also tries to remove turns, and tells you honestly
whether it worked.

```text
$ turnwise run -- cargo test
error[E0425]: cannot find value `total` in this scope
 --> src/lib.rs:7:5
...
[context]
src/lib.rs:1-13
 1: pub fn add(a: i32, b: i32) -> i32 {
 ...
 7>     total
 ...
```

## What makes it different

| | Typical output compressors | turnwise |
|---|---|---|
| Shrink noisy output | yes | yes |
| Attach the code a failure points at (saves a follow-up turn) | no | **yes** |
| Detect when compression hurt (agent fetched the raw output anyway) | no | **yes**, and it backs off automatically |
| Report savings | estimated | **net** of re-fetch cost |
| Safe by construction | varies | sandboxed excerpts, fail-open hook, no permission grants by default, trust-gated project filters |

## Install

```sh
# macOS / Linux: Homebrew
brew install johuniq/tap/turnwise

# macOS / Linux / WSL: prebuilt binary (verifies SHA-256)
curl -fsSL https://raw.githubusercontent.com/johuniq/turnwise/main/scripts/install.sh | sh

# Rust toolchain (1.89+)
cargo install turnwise            # build from crates.io
cargo binstall turnwise           # or fetch the prebuilt binary
```

Windows: download the `.zip` from the
[releases page](https://github.com/johuniq/turnwise/releases) and put
`turnwise.exe` on your `PATH`.

Then:

```sh
turnwise init claude      # installs the Claude Code PreToolUse hook (a backup is kept)
turnwise init rules       # optional: tells any agent how to recover omitted output (AGENTS.md)
turnwise doctor           # verifies the setup
```

Restart Claude Code (or run `/hooks`) afterwards. Remove everything with
`turnwise uninstall claude` and `turnwise uninstall rules`.

Other agents: anything that can run `turnwise run -- <command>` works today.
Native hook support is currently Claude Code only.

## How it works

1. **Wrap.** The hook rewrites supported simple commands
   (`cargo test` becomes `turnwise run -- cargo test`). Pipes, redirects,
   subshells, background jobs, `sudo` and anything it does not recognize are
   never touched.
2. **Condense.** ANSI codes and progress redraws are removed, then a
   command-specific filter drops known noise (passing tests, `Compiling`
   lines, layer downloads, git hints). Errors, failures, panics and summaries
   are never dropped. A priority-aware token budget caps whatever is left.
3. **Enrich.** When a command fails, turnwise reads a few lines around each
   `file:line` it reports and appends them as a `[context]` block.
4. **Keep it recoverable.** If anything was cut, the raw output is stored
   (owner-only permissions) and the footer says how to get details:
   `turnwise show <id> --grep '<regex>'`.
5. **Learn.** Fetching raw output back is recorded as *regret*. Commands with
   high regret are automatically processed less aggressively.

## Measured results

Fixtures are small synthetic projects run with the release build, so treat them as
illustrative. Run `turnwise gain` for your own numbers.

| fixture | raw bytes | turnwise bytes | saved |
|---|---:|---:|---:|
| noisy build log (4,000 lines + error) | 202,926 | 235 | 99% |
| git log (30 commits) | 3,946 | 1,281 | 67% |
| pytest (1 failure) | 877 | 487 | 44% |
| git status (38 modified, 30 untracked) | 1,383 | 849 | 38% |
| git diff (40 files, 1 changed line each) | 6,166 | 4,040 | 34% |
| cargo test (1 failure) | 1,159 | 1,215 | -4% |
| go test -v (1 failure) | 138 | 288 | -108% |

Two things to read from that table:

- Savings concentrate in **large, noisy** output. Small outputs are left alone.
- **Small failures can get bigger**, because the source excerpt is added. That is
  the deliberate trade: a few hundred bytes now to avoid a whole extra turn
  later. Whether it pays off for you is exactly what `turnwise gain` reports
  (see "later opened those files anyway"). If it does not, set `enrich = false`.

Overhead: about 2.5 ms per wrapped command and about 1.3 ms per hook call
(Linux, release build). A 400 MB output is processed in under a second with a
bounded memory cap.

Token figures are estimates (bytes / 4), not a real tokenizer, and are labelled
as such.

## Commands

| command | purpose |
|---|---|
| `turnwise run [--level 0-3] [--raw] [--no-enrich] -- <cmd>` | run and condense |
| `turnwise show <id> [--grep RE] [-C N] [--head N] [--tail N] [--all]` | recover stored raw output |
| `turnwise gain [--days N] [--json]` | net savings, regret, per-command table |
| `turnwise init claude\|rules [--project] [--dry-run]` | install integrations |
| `turnwise uninstall claude\|rules` | remove them |
| `turnwise doctor` | check install, config, storage |
| `turnwise trust [--show] [--revoke]` | trust this project's `.turnwise.toml` filters |
| `turnwise filter --cmd '<cmd>' [--stats] < output.txt` | test filters on saved text |
| `turnwise gc` | prune stored output (also runs automatically once a day) |
| `turnwise completions <shell>` | shell completions |

Levels: `0` raw, `1` conservative, `2` standard (default), `3` aggressive.

## Configuration

User config: `~/.config/turnwise/config.toml` (`$TURNWISE_CONFIG_DIR`). Every
key is optional.

```toml
level = 2               # default level
min_tokens = 150        # never compress output smaller than this
budget_tokens = 2500    # size cap at level 2 (level 1: 2.4x, level 3: 0.4x)
adaptive = true         # back off for commands whose output you keep re-fetching
tee = true              # keep raw output for `turnwise show`
enrich = true           # attach source context to failures
enrich_max_snippets = 3
enrich_context_lines = 6
max_capture_mb = 16
wrap = ["terraform", "./scripts/build.sh"]   # extra commands for the hook to wrap
passthrough = ["git diff"]                   # never process these

[hook]
decision = "none"       # "none" (default), "ask", or "allow"; see Security

[[filter]]              # custom filter, first match wins
name = "terraform"
match = "^terraform (plan|apply)"
strip = ["^.*: Refreshing state", "^\\s*$"]
keep = []               # if set, only matching lines survive (errors always do)
replace = [{ pattern = "\\d{4}-\\d\\d-\\d\\dT\\S+", with = "<ts>" }]
dedupe = true
max_lines = 120
on_empty = "no changes"
```

A repository can add `.turnwise.toml` with presentation settings (`level`,
budgets, `enrich`, `passthrough`) and `[[filter]]` entries. **Its filters only
apply after you review the file and run `turnwise trust`**, and editing the file
revokes trust. Run `turnwise filter` against saved output to test a filter
before relying on it.

Built-in filters: git (status, diff, log, push/pull/fetch), cargo
(build/check/clippy/test), pytest, go test, jest/vitest/mocha, tsc/eslint/ruff/
mypy-style diagnostics, pip/npm/pnpm/yarn/uv/cargo/go installers, docker build,
and grep/rg. Anything else can be wrapped with `wrap` and a `[[filter]]`.

## Security model

- **The hook never grants permission by default.** It rewrites the command and
  leaves the decision to Claude Code's normal permission flow. `decision = "allow"`
  auto-approves every rewritten command and is opt-in, user-config only.
  Because the rewritten command string differs, a rule like `Bash(cargo test:*)`
  will not match it; you may be prompted for commands you had allowed before.
  Do **not** add a blanket `Bash(turnwise run:*)` allow rule: it would approve
  any command wrapped in `turnwise run`.
- **Fail-open.** Malformed input, missing config or a bug in the hook produces
  no output and exit 0, so the agent's command runs unchanged.
- **Source excerpts are sandboxed**: only files inside the project root (after
  symlink resolution), no `node_modules`/`.git`/`target`/virtualenvs, no
  `.env`/key/credential-looking files, no binaries, no files over 1 MiB.
- **Stored output is private**: directory `0700`, files `0600` (Unix). Stored
  raw output and the command line can contain secrets your commands printed or
  were given. Files are pruned after 14 days or 256 MiB. On Windows, rely on
  your profile directory's default ACLs.
- **Project config is untrusted by default** (see Configuration).
- Report vulnerabilities as described in [SECURITY.md](SECURITY.md).

## Limitations

- Tested on Linux. macOS and Windows are built and tested in CI; treat them as
  less proven until you have run them. The shell-rewriting logic targets POSIX
  shells.
- The Claude Code integration follows the documented hook contract. Verify it on
  your version with `turnwise doctor` and a real session.
- Commands run to completion before any output appears (output is captured).
  Streaming/long-running dev servers are not wrapped by default.
- "Later opened those files anyway" is a heuristic: a read of an excerpted file
  within 10 minutes. It is a signal, not proof.
- Token counts are estimates.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). New filters are the easiest way in:
each one is a small function plus tests, see [docs/FILTERS.md](docs/FILTERS.md).
Design notes are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
