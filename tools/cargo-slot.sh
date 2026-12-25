#!/usr/bin/env bash
# Runs cargo in one of two build slots that every checkout and worktree of this repository
# shares, so parallel agents never run more than two cargo commands at once. The workstation has
# 62 GB of RAM, and 32 parallel linkers at 2-3 GB each ran it out of memory.
#
#   tools/cargo-slot.sh nextest run -p ironpumpkin-mods --lib --test-threads 4
set -u
tools=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
common=$(git rev-parse --path-format=absolute --git-common-dir) || exit 1
locks="$(dirname "$common")/target/cargo-slots"
# Read-only opens: a sandboxed agent in a worktree may not write to the main checkout.
[ -e "$locks/slot2" ] || { mkdir -p "$locks" && touch "$locks/slot1" "$locks/slot2"; } || exit 1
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
start=$SECONDS
while :; do
    for slot in 1 2; do
        exec 9<"$locks/slot$slot"
        # The script holds the slot and cargo runs without fd 9: a test process that outlives
        # its run (a leaked thread, an orphan server) must not keep the slot for hours.
        if flock -n 9; then
            # Alone on the machine: more jobs. The check is a snapshot, so the gain stays small
            # enough for two commands at 8 jobs to link within the memory limit.
            other=$(( 3 - slot ))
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
    # The lock files are read-only for sandboxed agents, so there is no queue file. A command that
    # waits longer polls more often and so takes a free slot first: every 2 s, every 1 s after 5
    # minutes, every 0.2 s after 10 minutes.
    waited=$(( SECONDS - start ))
    sleep "$(( waited >= 600 ? 0 : 2 - waited / 300 )).$(( waited >= 600 ? 2 : 0 ))"
done
