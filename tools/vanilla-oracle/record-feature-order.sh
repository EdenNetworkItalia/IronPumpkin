#!/usr/bin/env bash
# Records the feature order of a NeoForge server with one added placed feature and without it.
# See README.md.
#
#   tools/vanilla-oracle/record-feature-order.sh <NeoForge server dir> <work dir> <testdata dir>
set -euo pipefail
server=$(realpath "$1") work=$(realpath -m "$2") testdata=$(realpath "$3")
here=$(cd "$(dirname "$0")" && pwd)
bin=${JAVA_HOME:+$JAVA_HOME/bin/}
args=("$server"/libraries/net/neoforged/neoforge/*/unix_args.txt)
[ -f "${args[0]}" ] && [ "${#args[@]}" = 1 ] || { echo "$server is not one NeoForge server" >&2; exit 1; }

rm -rf "$work"
mkdir -p "$work/mod/META-INF" "$work/tmp"
cp="$(find "$server/libraries" -name '*.jar' | sort | paste -sd:)"
"${bin}javac" -nowarn -proc:none -cp "$cp" -d "$work/mod" "$here/FeatureOrderMod.java"
cat > "$work/mod/META-INF/neoforge.mods.toml" <<'TOML'
modLoader="javafml"
loaderVersion="[1,)"
license="GPL-3.0"
[[mods]]
modId="oracle"
version="1"
TOML

record() { # <name of the run> <jar root>
    local run="$work/$1"
    mkdir -p "$run/mods"
    ln -s "$server/libraries" "$run/libraries"
    "${bin}jar" --create --file "$run/mods/oracle.jar" -C "$2" .
    echo "eula=true" > "$run/eula.txt"
    printf '%s\n' server-ip=127.0.0.1 server-port=25598 online-mode=false > "$run/server.properties"
    (cd "$run" && timeout 600 "${bin}java" -Xmx3G -Djava.io.tmpdir="$work/tmp" \
        -Doracle.out="$run/order.txt" "@${args[0]}" nogui < /dev/null > console.log 2>&1) || true
    [ -s "$run/order.txt" ] || { tail -n 30 "$run/console.log" >&2; exit 1; }
}

record vanilla "$work/mod"

data="$work/mod/data/oracle"
mkdir -p "$data/worldgen/placed_feature" "$data/neoforge/biome_modifier"
echo '{"feature": {"type": "minecraft:no_op"}, "placement": []}' > "$data/worldgen/placed_feature/marker.json"
cat > "$data/neoforge/biome_modifier/marker.json" <<'JSON'
{
  "type": "neoforge:add_features",
  "biomes": "minecraft:plains",
  "features": "oracle:marker",
  "step": "vegetal_decoration"
}
JSON
record neoforge "$work/mod"

grep -q ' oracle:marker$' "$work/neoforge/order.txt" || { echo "the marker is missing" >&2; exit 1; }
# Without a vanilla feature that moves, the test on the captures proves nothing.
if diff -q "$work/vanilla/order.txt" <(grep -v ' oracle:marker$' "$work/neoforge/order.txt") > /dev/null; then
    echo "the marker moves no vanilla feature" >&2
    exit 1
fi
cp "$work/vanilla/order.txt" "$testdata/vanilla_feature_order.txt"
cp "$work/neoforge/order.txt" "$testdata/neoforge_feature_order.txt"
