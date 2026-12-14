# Releasing turnwise

A maintainer runbook. Do the one-time setup once, then each release is: update
version, tag, push.

## One-time setup

### 1. GitHub repository
1. Create `johuniq/turnwise` (public, no README/license, since they exist locally).
2. Push the code (commands in the *First push* section below).
3. Settings > General: add a description and topics (`ai-agents`, `claude-code`,
   `cli`, `rust`, `tokens`, `llm`).
4. Settings > Branches: protect `main` and require the CI checks
   (`fmt + clippy`, the three `test` jobs, `minimum supported Rust`).
5. Settings > Code security: enable Dependabot alerts and
   *Private vulnerability reporting* (SECURITY.md relies on it).

### 2. crates.io (optional but recommended)
1. Create an API token at <https://crates.io/settings/tokens> scoped to
   `publish-new` and `publish-update`.
2. Repository Settings > Secrets and variables > Actions:
   - Secret `CARGO_REGISTRY_TOKEN` = the token
   - Variable `PUBLISH_CRATE` = `true`

### 3. Homebrew tap (optional but recommended)
1. Create a public repo `johuniq/homebrew-tap` with a `Formula/` directory
   (an initial README commit is enough).
2. Create a fine-grained personal access token limited to that repo with
   *Contents: Read and write*.
3. Repository secret `HOMEBREW_TAP_TOKEN` = the token; variable
   `PUBLISH_HOMEBREW` = `true`.
4. Users then install with `brew install johuniq/tap/turnwise`.

### 4. winget (manual, after the first stable release)
Windows users get a zip from the release page. For `winget install`, submit a
manifest to <https://github.com/microsoft/winget-pkgs> with `wingetcreate`
pointing at the `x86_64-pc-windows-msvc.zip` asset. Optional; do it once there
is demand.

## First push

```sh
cd turnwise
git add -A
git commit -m "Initial release of turnwise 0.1.0"
git branch -M main
git remote add origin git@github.com:johuniq/turnwise.git
git push -u origin main
```

Wait for CI to go green. Fix anything it finds (macOS, Windows and the MSRV
check have not been run before).

## Cutting a release

1. Update `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` follows,
   and move the *Unreleased* notes in `CHANGELOG.md` under the new version.
2. Commit: `git commit -am "Release 0.1.0"` and push to `main`.
3. **Dry run with a pre-release tag first** (the very first time especially):
   ```sh
   # temporarily set version = "0.1.0-rc.1" in Cargo.toml, commit, then:
   git tag v0.1.0-rc.1 && git push origin v0.1.0-rc.1
   ```
   Tags containing `-` publish a GitHub *pre-release* and skip crates.io and
   Homebrew. Check that all five binaries built, then try the installer:
   `TURNWISE_VERSION=v0.1.0-rc.1 sh scripts/install.sh`.
   Delete the pre-release and tag when satisfied.
4. Real release: set the final version, commit, then
   ```sh
   git tag v0.1.0 && git push origin v0.1.0
   ```
5. The workflow verifies the tag matches `Cargo.toml`, builds five targets
   (Linux x86_64/aarch64 musl, macOS Intel/Apple Silicon, Windows), attaches
   archives with `.sha256` files, publishes the GitHub release, then (if enabled)
   publishes to crates.io and updates the Homebrew tap.

Publishing to crates.io is permanent: a bad version can only be yanked
(`cargo yank --version X`), never deleted. Use the pre-release step.

## After the release: verify like a user

```sh
curl -fsSL https://raw.githubusercontent.com/johuniq/turnwise/main/scripts/install.sh | sh
turnwise --version && turnwise doctor
brew install johuniq/tap/turnwise      # after the tap job ran
cargo install turnwise                 # after the crates.io job ran
cargo binstall turnwise                # fetches the release binary
```

## Known unknowns from the first release

These were written without being able to run GitHub Actions. Expect to adjust:
- The `ubuntu-24.04-arm` runner (free for public repos) for the aarch64 build.
- The x86_64 macOS binary is cross-built on an Apple Silicon runner.
- The MSRV (`rust-version = "1.89"`) is unverified; if the check fails, raise it.
- Windows test runs for the shell-based end-to-end tests (they are `cfg(unix)`).

## Announcing

Lead with the `turnwise gain` output from a real agent session and a short GIF
(failing test, before and after). Post to Hacker News (Show HN), r/rust,
r/ClaudeAI and the Claude Code community channels. State the limitations up
front: small failures can get larger, savings are estimates, and only Claude
Code has a native hook so far.
