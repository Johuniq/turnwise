# Contributing

Thanks for helping. The most valuable contributions are **new or improved
filters** and **bug reports with a real command output attached** (redact
secrets first).

## Setup

```sh
git clone https://github.com/johuniq/turnwise && cd turnwise
cargo test            # unit + end-to-end tests
cargo clippy --all-targets -- -D warnings
cargo fmt
```

CI runs formatting, clippy with warnings denied, the tests on Linux, macOS and
Windows, a minimum-Rust-version check and a dependency audit. Please make sure
the first three pass locally.

## Rules for filters

A filter turns the lines of one command's output into fewer lines. Read
[docs/FILTERS.md](docs/FILTERS.md) first. The rules that matter:

1. Remove only **known noise**. Keep unknown lines; the budget cap handles size.
2. **Never drop** errors, failures, panics, stack traces or summaries.
3. Mark the result `lossy` only if information the agent might need was removed.
4. Include tests built from **real output** of the tool, including a failing run.
5. Do not collapse lists of file names or identifiers.

## Pull requests

- One logical change per PR, with tests.
- Update `CHANGELOG.md` under *Unreleased*.
- Security-sensitive areas (hook output, config trust, context excerpts, stored
  output) need extra care and a test for the negative case. See `SECURITY.md`.

By contributing you agree your work is licensed under the project's
MIT OR Apache-2.0 license.
