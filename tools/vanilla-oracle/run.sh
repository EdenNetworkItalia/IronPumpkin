#!/usr/bin/env bash
# Compiles FeatureOracle against a vanilla server bundler jar and runs it.
#
#   tools/vanilla-oracle/run.sh <server bundler jar> <work dir> feature|positions <args...>
#   tools/vanilla-oracle/run.sh <server bundler jar> <work dir> check|equal|fix <world> <world>
#
# The work dir receives the extracted jars and the compiled classes; keep it under target/scratch.
set -euo pipefail
jar=$(realpath "$1") work=$(realpath -m "$2")
shift 2
here=$(cd "$(dirname "$0")" && pwd)
if [ ! -d "$work/x/META-INF/versions" ]; then
    mkdir -p "$work/x"
    (cd "$work/x" && unzip -q -o "$jar" 'META-INF/*')
fi
cp="$(find "$work/x/META-INF/versions" "$work/x/META-INF/libraries" -name '*.jar' | sort | paste -sd:)"
case "${1:-}" in
check | equal | fix) main=SavedDataOracle ;;
*) main=FeatureOracle ;;
esac
if [ ! -f "$work/classes/$main.class" ] || [ "$here/$main.java" -nt "$work/classes/$main.class" ]; then
    mkdir -p "$work/classes"
    javac -nowarn -cp "$cp" -d "$work/classes" "$here/$main.java"
fi
# The server classes log to stdout through log4j; the capture goes to stdout too, so the logger
# writes only errors, to stderr.
exec java -Doracle.work="$work" -Dlog4j2.level=ERROR -Dlog4j.configurationFile="$here/log4j2.xml" -cp "$work/classes:$cp" "$main" "$@"
