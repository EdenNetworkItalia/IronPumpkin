#!/usr/bin/env bash
# Generates the fixture chunks of the structure start tests with a vanilla server and writes the
# fixtures. See README.md.
#
#   tools/vanilla-oracle/record-starts.sh <server bundler jar> <work dir> <assets/tests dir>
set -euo pipefail
jar=$(realpath "$1") work=$(realpath -m "$2") tests=$(realpath "$3")
here=$(cd "$(dirname "$0")" && pwd)
seed=1782124772053846960
# dimension, chunk x, chunk z, structure: the fixture entries of structure_saves.rs.
entries=(
    "overworld 36 -126 minecraft:village_plains"
    "overworld 134 -224 minecraft:igloo"
    "overworld 0 -164 minecraft:shipwreck"
    "overworld 24 -142 minecraft:shipwreck_beached"
    "overworld 29 -135 minecraft:ocean_ruin_warm"
    "overworld 64 -199 minecraft:ocean_ruin_cold"
    "the_end 88 24 minecraft:end_city"
)

server="$work/server"
rm -rf "$server"
mkdir -p "$server"
echo "eula=true" > "$server/eula.txt"
cat > "$server/server.properties" <<EOF
level-seed=$seed
online-mode=false
server-port=25599
enable-query=false
enable-rcon=false
EOF

fifo="$server/stdin"
mkfifo "$fifo"
log="$server/console.log"
(cd "$server" && java -Xmx4G -jar "$jar" nogui < "$fifo" > "$log" 2>&1) &
pid=$!
# A failed step must not leave the server running on its port.
trap 'kill "$pid" 2>/dev/null || true' EXIT
exec 3> "$fifo"
send() { echo "$1" >&3; }
# Without pipefail: tail ends on SIGPIPE once grep has its line.
wait_for() { (set +o pipefail; timeout 600 tail -n +1 -f "$log" | grep -m1 -q -- "$1"); }

wait_for 'Done ('
for entry in "${entries[@]}"; do
    read -r dimension x z _ <<< "$entry"
    send "execute in minecraft:$dimension run forceload add $((x * 16)) $((z * 16))"
done
# A forceloaded chunk becomes entity ticking once it is generated; `execute if loaded` checks that.
for entry in "${entries[@]}"; do
    read -r dimension x z _ <<< "$entry"
    marker="loaded-$dimension-$x-$z"
    until grep -q -- "$marker" "$log"; do
        send "execute in minecraft:$dimension if loaded $((x * 16)) 0 $((z * 16)) run say $marker"
        (set +o pipefail; timeout 2 tail -n 0 -f "$log" | grep -m1 -q -- "$marker") || true
    done
done
send "save-all flush"
wait_for 'Saved the game'
send "stop"
exec 3>&-
wait "$pid"

region() {
    case $1 in
        overworld) echo "$server/world/region" ;;
        the_end) echo "$server/world/DIM1/region" ;;
    esac
}
if [ ! -d "$server/world/DIM1" ]; then
    # Worlds of 26.x keep dimensions under dimensions/<namespace>/<path>.
    region() {
        case $1 in
            overworld) echo "$server/world/dimensions/minecraft/overworld/region" ;;
            *) echo "$server/world/dimensions/minecraft/$1/region" ;;
        esac
    }
fi

cp="$(find "$work/x/META-INF/versions" "$work/x/META-INF/libraries" -name '*.jar' | sort | paste -sd:)"
mkdir -p "$work/classes"
javac -nowarn -cp "$cp" -d "$work/classes" "$here/StructureStarts.java"
run() { java -cp "$work/classes:$cp" StructureStarts "$@"; }

read -r dimension x z structure <<< "${entries[0]}"
run "$tests/village_plains_start_36_-126.nbt" --bare "$(region "$dimension"):$x:$z:$structure"
args=()
for entry in "${entries[@]:1}"; do
    read -r dimension x z structure <<< "$entry"
    args+=("$(region "$dimension"):$x:$z:$structure")
done
run "$tests/template_structure_starts.nbt" "${args[@]}"
