#!/usr/bin/env bash
# Check that a dry run leaves the caller's repository alone and checks the release notes.
# Run scripts/semantic-release/dry-run.test.sh from the repository root.
set -euo pipefail

unset $(git rev-parse --local-env-vars)
tmp="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/release-test.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
dry_run="$(dirname "${BASH_SOURCE[0]}")/dry-run.sh"

fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }

mkdir -p "$tmp/node_modules/.bin"
fake_release() {
  cat > "$tmp/node_modules/.bin/semantic-release" <<EOF
#!/usr/bin/env bash
echo 'The next release version is 5.1.3'
echo '${2-}'
echo 'Release note for version 5.1.3:'
echo '$1'
EOF
  chmod +x "$tmp/node_modules/.bin/semantic-release"
}

bullet='    * release toolchain dry run ([1234567](https://example.invalid))'
fake_release "$bullet"
git clone -q --bare . "$tmp/origin.git"
git clone -q "$tmp/origin.git" "$tmp/caller"
head="$(git -C "$tmp/caller" rev-parse HEAD)"
refs="$(git -C "$tmp/caller" for-each-ref)"
origin_refs="$(git -C "$tmp/origin.git" for-each-ref)"

status=0
GIT_DIR="$tmp/caller/.git" "$dry_run" "$tmp" > "$tmp/out" 2>&1 || status=$?
[ "$(git -C "$tmp/caller" rev-parse HEAD)" = "$head" ] || fail "caller HEAD changed"
[ "$(git -C "$tmp/caller" for-each-ref)" = "$refs" ] || fail "caller refs changed"
[ "$(git -C "$tmp/origin.git" for-each-ref)" = "$origin_refs" ] || fail "origin refs changed"
[ "$status" -eq 0 ] || fail "dry run exited $status: $(cat "$tmp/out")"
echo "ok  inherited GIT_DIR leaves the caller and origin unchanged"

reject_notes() {
  local reason="$1"
  if "$dry_run" "$tmp" > "$tmp/out" 2>&1; then
    fail "dry run passed with $reason"
  fi
  grep -qF 'dry-run: the release notes do not list the scratch commit' "$tmp/out" \
    || fail "unexpected dry-run error: $(cat "$tmp/out")"
  echo "ok  dry run rejects $reason"
}

fake_release ''
reject_notes 'empty release notes'

fake_release '' "$bullet"
reject_notes 'the scratch commit only before the release notes heading'
