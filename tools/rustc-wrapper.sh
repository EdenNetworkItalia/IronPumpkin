#!/usr/bin/env bash
# The rustc wrapper of tools/cargo-slot.sh. The largest crates use the parallel front end: a check
# of pumpkin-core takes 56 s with 8 threads and 157 s with one. The option is not stable, so
# RUSTC_BOOTSTRAP is set for these crates only, and CI builds without this script. cargo's
# jobserver still limits the threads. IRONPUMPKIN_RUSTC_THREADS=1 turns it off.
threads="${IRONPUMPKIN_RUSTC_THREADS:-8}"
if [ "$threads" -gt 1 ]; then
    previous=
    for arg in "$@"; do
        if [ "$previous" = --crate-name ]; then
            case "$arg" in
                pumpkin_core | pumpkin_world | pumpkin_data | pumpkin_wasm_host)
                    RUSTC_BOOTSTRAP=1 exec "$@" "-Zthreads=$threads"
                    ;;
            esac
            break
        fi
        previous="$arg"
    done
fi
exec sccache "$@"
