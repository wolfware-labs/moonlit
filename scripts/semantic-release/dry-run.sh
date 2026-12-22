#!/usr/bin/env bash
# Dry run of the release toolchain, with no secrets and no network write.
#
#   dry-run.sh [toolchain-dir]      (run from the repository root)
#
# Pushes one scratch `fix:` commit to a local bare copy of the checkout, so a
# release is always due, and runs the locked semantic-release against it in a
# clean environment. Fails unless it prints "The next release version is"
# and the release notes list the scratch commit.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
toolchain="$(cd "${1:-$here}" && pwd)"
# Git hooks export GIT_DIR, which takes precedence over git -C.
unset $(git rev-parse --local-env-vars)
repo="$(git rev-parse --show-toplevel)"
bin="$toolchain/node_modules/.bin/semantic-release"
[ -x "$bin" ] || { echo "dry-run: $bin is missing; run npm ci first" >&2; exit 1; }

tmp="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/release-dry-run.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/home"

# Sign the scratch commit with a throwaway key.
ssh-keygen -q -t ed25519 -N '' -C dry-run -f "$tmp/key"
cat > "$tmp/gitconfig" <<CFG
[user]
	name = release dry run
	email = dry-run@invalid
	signingkey = $tmp/key
[gpg]
	format = ssh
[commit]
	gpgsign = true
CFG
export GIT_CONFIG_GLOBAL="$tmp/gitconfig" GIT_CONFIG_NOSYSTEM=1

git clone -q --bare "$repo" "$tmp/remote.git"
git -C "$tmp/remote.git" update-ref refs/heads/main "$(git -C "$repo" rev-parse HEAD)"
git -C "$tmp/remote.git" symbolic-ref HEAD refs/heads/main
git clone -q "file://$tmp/remote.git" "$tmp/work"
git -C "$tmp/work" commit -q --allow-empty -m 'fix: release toolchain dry run'
git -C "$tmp/work" push -q origin main

# env -i keeps GITHUB_ACTIONS, GITHUB_EVENT_NAME, GITHUB_REF, CI and any token
# out: on a pull request env-ci would otherwise report the PR branch, and
# semantic-release would skip the release.
cd "$tmp/work"
status=0
env -i PATH="$PATH" HOME="$tmp/home" \
  GIT_CONFIG_GLOBAL="$GIT_CONFIG_GLOBAL" GIT_CONFIG_NOSYSTEM=1 \
  "$bin" --dry-run --no-ci --repository-url "file://$tmp/remote.git" \
  > "$tmp/out.log" 2>&1 || status=$?
cat "$tmp/out.log"

[ "$status" -eq 0 ] || { echo "dry-run: semantic-release exited $status" >&2; exit 1; }
grep -q 'The next release version is' "$tmp/out.log" \
  || { echo "dry-run: no 'The next release version is' line; no release was due" >&2; exit 1; }
awk '
  /Release note for version [^[:space:]]+:[[:space:]]*$/ { in_notes = 1 }
  in_notes && /^[[:space:]]*\* release toolchain dry run \(/ { found = 1 }
  END { exit !found }
' "$tmp/out.log" \
  || { echo "dry-run: the release notes do not list the scratch commit" >&2; exit 1; }
