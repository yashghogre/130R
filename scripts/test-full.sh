#!/bin/sh
# Run the full workspace test suite under an exclusive lock so two agents cannot
# start concurrent suites and oversubscribe the machine.
set -eu

lock_dir="${TMPDIR:-/tmp}/130r-test-full.lock"

if ! mkdir "$lock_dir" 2>/dev/null; then
    holder=""
    if [ -f "$lock_dir/pid" ]; then
        holder=" (pid $(cat "$lock_dir/pid"))"
    fi
    echo "test-full: another full workspace test run holds $lock_dir$holder" >&2
    echo "test-full: wait for it to finish, or remove the directory if it is stale" >&2
    exit 1
fi

cleanup() {
    rm -rf "$lock_dir"
}
trap cleanup EXIT HUP INT TERM

echo $$ > "$lock_dir/pid"
cargo nextest run --workspace --no-fail-fast "$@"
