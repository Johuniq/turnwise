# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0]

First release.

### Added
- `turnwise run`: runs a command with merged stdout/stderr, condenses the output
  and propagates the exit code (signals map to `128 + n`).
- Built-in filters for git, cargo, pytest, go test, jest/vitest/mocha,
  tsc/eslint/ruff/mypy-style diagnostics, package installers, docker build and
  grep/rg; custom filters via TOML.
- Failure enrichment: sandboxed source excerpts around reported `file:line`
  locations, deduplicated per session.
- Raw-output recovery (`turnwise show`) with `--grep`, context, head and tail.
- Regret tracking and automatic back-off per command; `turnwise gain` reports
  net savings after subtracting what was fetched back.
- Claude Code `PreToolUse` hook, `init`/`uninstall` for hook settings and an
  AGENTS.md instruction block, `doctor`, `gc`, shell completions.
- Trust gate for project-level filters (`turnwise trust`).
