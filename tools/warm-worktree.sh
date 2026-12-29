#!/usr/bin/env bash
# Gives a new worktree the build folder of another one, so that its first build compiles only the
# files that differ. Run it in the new worktree, before the first cargo command:
#
#   tools/warm-worktree.sh /path/to/the/built/worktree
#
# The copy shares its blocks on disk (reflink) and is independent from then on. cargo compares the
# time stamps of the sources with those of the build, so each file with the same content gets the
# time stamp that it has in the other worktree.
set -eu
source=$(git -C "${1:?the worktree to copy from}" rev-parse --show-toplevel)
target=$(git rev-parse --show-toplevel)
[ "$source" != "$target" ] || { echo "run it in the new worktree" >&2; exit 1; }
[ -d "$source/target/debug" ] || { echo "$source has no build" >&2; exit 1; }
[ ! -e "$target/target/debug" ] || { echo "$target has a build already" >&2; exit 1; }
mkdir -p "$target/target"
# cargo holds these locks while it builds: a copy during a build would be torn.
for lock in "$source"/target/debug/.cargo-*lock; do
    [ -e "$lock" ] || continue
    exec {fd}<"$lock"
    flock -s "$fd"
done
# A test that runs in the other worktree can remove its temporary files during the copy.
if ! errors=$(LC_ALL=C cp -a --reflink=auto "$source/target/debug" "$target/target/debug" 2>&1) &&
    grep -v 'No such file or directory$' <<<"$errors" >&2; then
    exit 1
fi
[ -d "$target/assets/datapack" ] || cp -a --reflink=auto "$source/assets/datapack" "$target/assets/"
python3 -I - "$source" "$target" <<'PY'
import filecmp, os, subprocess, sys

source, target = map(os.fsencode, sys.argv[1:])
files = subprocess.run(["git", "-C", target, "ls-files", "-z"], capture_output=True, check=True).stdout
same = 0
for name in filter(None, files.split(b"\0")):
    old, new = os.path.join(source, name), os.path.join(target, name)
    if os.path.isfile(old) and os.path.isfile(new) and filecmp.cmp(old, new, shallow=False):
        stamp = os.stat(old).st_mtime_ns
        os.utime(new, ns=(stamp, stamp))
        same += 1
print(f"{same} files have the time stamp of the build")
PY
