# NeoForge 26.4.1.5-beta captures

Recordings of the configuration phase against a real NeoForge 26.4.1.5-beta dedicated server
(Minecraft 26.4.1). The server ran from the official installer, with no mods except for run (d),
`online-mode=false`, `white-list=false`, `server-ip=127.0.0.1` and `server-port=25599`. These files are the reference for the NeoForge wire
format: the codec tests in `crates/pumpkin-protocol/src/java/neoforge/` use payload bodies from
run (b).

| File | Client | Result |
|:--|:--|:--|
| `run-a-vanilla.jsonl.gz` | vanilla, no channel map | finishes the configuration |
| `run-b-neoforge.jsonl.gz` | `channels/neoforge-26.4.toml` | finishes the configuration |
| `run-c-required.jsonl.gz` | `run-c-channels.toml`: the NeoForge channels plus the required channel `mymod:sync` | disconnected with `multiplayer.disconnect.incompatible` |
| `run-d-test-mod.jsonl.gz` | `channels/neoforge-26.4.toml` plus `channels/test-mod.toml`, against a server with the mod of `test-mod/` | finishes the configuration after the licence and greeting tasks |
| `play-slice2.jsonl.gz` | `channels/neoforge-26.4.toml`, `play` mode with `scripts/slice2.toml` | runs join, chat, break, hold, place and leave |

Each file is gzipped JSONL in the format of the `--out` option, with one line per packet. The
`decode` and `summary` fields come from the client at the time of the recording, so a channel
that had no codec then shows `no_codec`. The `data` field holds the body bytes.

Record commands, run from the repository root:

```bash
cargo run -p pumpkin-neoforge-client -- record --port 25599 --username VanillaA \
    --out run-a-vanilla.jsonl
cargo run -p pumpkin-neoforge-client -- record --port 25599 --username NeoB \
    --channels tools/pumpkin-neoforge-client/channels/neoforge-26.4.toml --out run-b-neoforge.jsonl
cargo run -p pumpkin-neoforge-client -- record --port 25599 --username NeoC \
    --channels tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/run-c-channels.toml \
    --out run-c-required.jsonl
gzip -n -9 run-a-vanilla.jsonl run-b-neoforge.jsonl run-c-required.jsonl
```

`play-slice2.jsonl.gz` was recorded on a new world with these extra lines in
`server.properties`: `gamemode=creative`, `spawn-protection=0`, `view-distance=4`,
`simulation-distance=4` and `level-seed=parity`. The player entered play at block -2 119 -9.
`captures/ironpumpkin/play-slice2.jsonl.gz` is the same script on IronPumpkin.

```bash
cargo run -p pumpkin-neoforge-client -- play --port 25599 --username NeoSlice2 \
    --channels tools/pumpkin-neoforge-client/channels/neoforge-26.4.toml \
    --script tools/pumpkin-neoforge-client/scripts/slice2.toml --out play-slice2.jsonl
gzip -n -9 play-slice2.jsonl
```

`run-d-test-mod.jsonl.gz` comes from the same server with the reference test mod in `mods/`. The mod
in `test-mod/` is the NeoForge counterpart of `crates/ironpumpkin-test-mod` for the registry entries,
the configs, the payload channels and the two configuration tasks. NeoForge takes no hyphen in a mod
id, so the mod id is `test_mod` and the namespace is `test-mod`. Build it with JDK 25 against the jars
that the installer put under `libraries/` of the server, without the unpatched
`server-26.4.1.jar`. `$server` is the server directory:

```bash
cp=$(find "$server/libraries" -name '*.jar' ! -name 'server-26.4.1.jar' | tr '\n' ':')
mkdir -p target/scratch/test-mod "$server/mods"
javac --release 25 -proc:none -cp "$cp" -d target/scratch/test-mod \
    tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/test-mod/TestMod.java
cp -r tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/test-mod/META-INF target/scratch/test-mod/
jar --create --file "$server/mods/test-mod.jar" -C target/scratch/test-mod .
cat tools/pumpkin-neoforge-client/channels/neoforge-26.4.toml \
    tools/pumpkin-neoforge-client/channels/test-mod.toml > channels.toml
cargo run -p pumpkin-neoforge-client -- record --port 25599 --username NeoD \
    --channels channels.toml --out run-d-test-mod.jsonl
gzip -n -9 run-d-test-mod.jsonl
```

Read a capture with `zcat run-b-neoforge.jsonl.gz | jq -c '{seq, direction, packet, channel}'`.
