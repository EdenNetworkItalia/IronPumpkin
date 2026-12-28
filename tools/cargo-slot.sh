#!/usr/bin/env bash
# Runs cargo in one of the build slots that every checkout and worktree of this repository shares:
# two, and a third one while the machine has room. The workstation has 62 GB of RAM, and 32 parallel
# linkers at 2-3 GB each ran it out of memory.
#
#   tools/cargo-slot.sh nextest run -p ironpumpkin-mods --lib --test-threads 4
set -u
tools=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
common=$(git rev-parse --path-format=absolute --git-common-dir) || exit 1
locks="$(dirname "$common")/target/cargo-slots"
# Read-only opens: a sandboxed agent in a worktree may not write to the main checkout.
[ -e "$locks/queue" ] || { mkdir -p "$locks" && touch "$locks/slot1" "$locks/slot2" "$locks/queue"; } || exit 1
[ -e "$locks/slot3" ] || touch "$locks/slot3" 2>/dev/null
# lld links a test binary of pumpkin-core in 3 s, the default linker in 25 s. gcc looks for `ld` in
# COMPILER_PATH first. A linker flag for cargo would rebuild every crate instead.
if lld=$(command -v ld.lld); then
    [ -e "$locks/bin/ld" ] || { mkdir -p "$locks/bin" && ln -s "$lld" "$locks/bin/ld"; } 2>/dev/null
    [ -e "$locks/bin/ld" ] && export COMPILER_PATH="$locks/bin${COMPILER_PATH:+:$COMPILER_PATH}"
fi
[ -n "${CARGO_BUILD_JOBS:-}" ] && CARGO_BUILD_JOBS_SET=1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-5}" RUST_MIN_STACK="${RUST_MIN_STACK:-268435456}"
# sccache shares the compiled dependencies between the checkouts and worktrees. It skips the
# workspace crates, which build incrementally. A sandbox that cannot write the cache builds
# without it.
cache="${SCCACHE_DIR:-$(dirname "$common")/target/sccache}"
if [ -z "${RUSTC_WRAPPER:-}" ] && command -v sccache >/dev/null && mkdir -p "$cache" 2>/dev/null && [ -w "$cache" ]; then
    export RUSTC_WRAPPER="$tools/rustc-wrapper.sh" SCCACHE_DIR="$cache" SCCACHE_CACHE_SIZE="${SCCACHE_CACHE_SIZE:-30G}" \
        SCCACHE_IGNORE_SERVER_IO_ERROR=1
    # The server keeps the TMPDIR of the command that starts it, and a worktree can be removed.
    mkdir -p "$cache/tmp" && TMPDIR="$cache/tmp" SCCACHE_IDLE_TIMEOUT=0 sccache --start-server >/dev/null 2>&1
fi
# rustfmt compiles nothing and needs little memory, so it does not wait for a slot.
[ "${1:-}" = fmt ] && exec cargo "$@"
has_room() {
    [ -e "$locks/slot3" ] && awk '/^MemAvailable:/ { exit !($2 >= 25 * 1024 * 1024) }' /proc/meminfo &&
        awk '{ exit !($1 < 20) }' /proc/loadavg
}
# Two builds in one target folder run one after another. The second one waits here, so that its slot
# goes to another worktree. Cargo takes its lock some time after the start, the marker covers that.
is_building() {
    [ -e target/debug/.cargo-build-lock ] || return 1
    ! flock -n target/debug/.cargo-build-lock true ||
        [ -n "$(find target/debug/.slot-start -newermt '-10 seconds' 2>/dev/null)" ]
}
# Only the first command of the queue looks for a free slot. The kernel gives this lock to the
# commands in the order in which they came.
join_queue() {
    while is_building; do sleep 1; done
    exec 8<"$locks/queue"
    flock 8
}
join_queue
while :; do
    if is_building; then
        exec 8<&-
        join_queue
        continue
    fi
    for slot in 1 2 3; do
        [ "$slot" = 3 ] && ! has_room && continue
        exec 9<"$locks/slot$slot"
        # The script holds the slot and cargo runs without fd 9: a test process that outlives
        # its run (a leaked thread, an orphan server) must not keep the slot for hours.
        if flock -n 9; then
            [ -d target/debug ] && touch target/debug/.slot-start 2>/dev/null
            exec 8<&-
            # Alone on the machine: more jobs. The check is a snapshot, so the gain stays small
            # enough for two commands at 8 jobs to link within the memory limit.
            other=$(( slot == 1 ? 2 : 1 ))
            if [ -z "${CARGO_BUILD_JOBS_SET:-}" ] && flock -n "$locks/slot$other" true; then
                export CARGO_BUILD_JOBS=8
            fi
            # rustc keeps one incremental cache per crate and feature set for ever: 60 GB of old ones
            # in one worktree. The lock keeps them while another cargo builds here.
            [ -d target/debug/incremental ] && flock -n target/debug/.cargo-build-lock \
                find target/debug/incremental -mindepth 1 -maxdepth 1 -type d -mtime +0 \
                -exec rm -rf {} + 2>/dev/null 9<&-
            cargo "$@" 9<&-
            exit $?
        fi
    done
    sleep 0.2
done
