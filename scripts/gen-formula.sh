#!/bin/sh
# Print a Homebrew formula for a turnwise release.
#
#   scripts/gen-formula.sh v0.1.0 dist > Formula/turnwise.rb
#
# `dist` holds the release's `turnwise-<tag>-<target>.tar.gz.sha256` files.
set -eu

tag="${1:?usage: gen-formula.sh <tag, e.g. v0.1.0> <dir with .sha256 files>}"
dir="${2:?usage: gen-formula.sh <tag> <dir with .sha256 files>}"
version="${tag#v}"
repo="${TURNWISE_REPO:-johuniq/turnwise}"

sum() {
  f="$dir/turnwise-${tag}-$1.tar.gz.sha256"
  [ -f "$f" ] || { echo "gen-formula: missing $f" >&2; exit 1; }
  s="$(cut -d' ' -f1 "$f")"
  case "$s" in
    [0-9a-f][0-9a-f][0-9a-f][0-9a-f]*) ;;
    *) echo "gen-formula: bad checksum in $f" >&2; exit 1 ;;
  esac
  [ "${#s}" -eq 64 ] || { echo "gen-formula: checksum in $f is not 64 hex chars" >&2; exit 1; }
  printf '%s' "$s"
}

url() { printf 'https://github.com/%s/releases/download/%s/turnwise-%s-%s.tar.gz' "$repo" "$tag" "$tag" "$1"; }

mac_arm="aarch64-apple-darwin"
mac_x86="x86_64-apple-darwin"
lin_arm="aarch64-unknown-linux-musl"
lin_x86="x86_64-unknown-linux-musl"

# Resolve every checksum before printing anything: a failure inside a command
# substitution used in the heredoc below would not stop the script.
sum_mac_arm="$(sum $mac_arm)"
sum_mac_x86="$(sum $mac_x86)"
sum_lin_arm="$(sum $lin_arm)"
sum_lin_x86="$(sum $lin_x86)"

cat <<EOF
class Turnwise < Formula
  desc "Outcome-aware output layer for AI coding agents"
  homepage "https://github.com/${repo}"
  version "${version}"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "$(url $mac_arm)"
      sha256 "${sum_mac_arm}"
    end
    on_intel do
      url "$(url $mac_x86)"
      sha256 "${sum_mac_x86}"
    end
  end

  on_linux do
    on_arm do
      url "$(url $lin_arm)"
      sha256 "${sum_lin_arm}"
    end
    on_intel do
      url "$(url $lin_x86)"
      sha256 "${sum_lin_x86}"
    end
  end

  def install
    bin.install "turnwise"
    generate_completions_from_executable(bin/"turnwise", "completions", shells: [:bash, :zsh, :fish])
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/turnwise --version")
    assert_match "No runs recorded yet", shell_output("#{bin}/turnwise gain", 0)
  end
end
EOF
