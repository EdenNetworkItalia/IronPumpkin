# vanilla-oracle

Records the vanilla data that the worldgen oracle tests of `pumpkin-world` and `pumpkin-core`
compare against. Re-record after every Minecraft version bump, from the new server jar, before you
change an expected value by hand.

## Requirements

- A JDK that runs the target server (26.4 runs on JDK 25 and later).
- The server bundler jar of the target version. Take `downloads.server.url` and its `sha1` from the
  version JSON of `https://piston-meta.mojang.com/mc/game/version_manifest_v2.json`, download it
  under `target/scratch/`, and check the sha1. The bundler carries the server jar
  (`META-INF/versions/`) and its libraries (`META-INF/libraries/`); the scripts take their class
  path from there.

Keep the jar and the work dir under `target/scratch/`: they are large and Mojang's licence does
not allow them in the repository.

## Feature captures

`FeatureOracle.java` loads the static registries, the block tags and the world registries from the
vanilla data pack of the jar, as `WorldLoader.load` does for a server. It runs a configured feature
with `new XoroshiroRandomSource(seed)` on a level whose every chunk is one vanilla `ProtoChunk` at
chunk (0, 0): the Pumpkin `ProtoChunk` of the tests wraps x and z with `& 15` too. Block writes
follow `WorldGenRegion.setBlock`. The biome is plains and the sea level is 63. A level method that a
feature needs and the harness does not provide throws, so a new feature fails loudly instead of
reading a made-up value.

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle feature|region <feature>[:<index>] <world> <seed> <x,y,z> <label>
```

The `region` mode runs the feature on the nine chunks around chunk (0, 0), each its own
`ProtoChunk`, as the `WorldGenRegion` of a feature step, and prints the blocks of all nine. Use it
for a feature that leaves its chunk on purpose, such as the sculk patches: the Pumpkin sculk
spreader treats a position outside a single `ProtoChunk` as an obstacle, so the single-chunk model
does not apply to it. The header then says `region=3x3`.

- `<feature>` is a `worldgen/feature` id. `<feature>:<index>` runs entry `<index>` of a simple
  random selector through `FeaturePlacer`.
- `<world>` is the start world, the same as `World` in `vanilla_feature_tests.rs`: `desert`,
  `cave`, `deep_dark`, `ocean`, `river` (dirt up to y 50, water up to y 62), or `water` (water from
  y 50 to 79, air elsewhere).
- The first line gives the result of `place` and the next `nextInt()` of the random. Each other line
  is a block that differs from the start world, sorted by x, y and z, with its vanilla block state
  id.

To re-record a file of `crates/pumpkin-world/src/generation/feature/testdata/`, take the mode
(`region` when the header has `region=3x3`), label, world, seed and origin from its first line:

```bash
f=crates/pumpkin-world/src/generation/feature/testdata/desert_well_seed_1.txt
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle feature minecraft:desert_well desert 1 8,63,8 desert_well > "$f"
```

The `positions` mode prints the positions that the placement modifiers of a selector entry give to
a feature that places a tube coral block. `warm_ocean_coral_mushroom_matches_vanilla` uses it:

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle positions minecraft:warm_ocean_vegetation:2 water 3 5,64,5 coral_mushroom
```

`the_sulfur_spring_matches_vanilla_after_the_post_processing` in `pumpkin-core` reads the
`sulfur_spring_seed_*.txt` captures.

## Post-processing marks

The `marks` and `region-marks` modes take the arguments of `feature` and `region`. They print the
`PostProcessing` marks of the feature, one position per line, with the same header. The files are in
`crates/pumpkin-world/src/generation/feature/testdata/marks/`:

```bash
d=crates/pumpkin-world/src/generation/feature/testdata/marks
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle marks minecraft:disk_gravel river 1 8,50,8 disk_gravel > "$d/disk_gravel_seed_1.txt"
```

The `terrain-marks` mode runs `NoiseBasedChunkGenerator.buildTerrain` (noise, aquifers, surface rules
and carvers) without structures, and prints the sorted marks of one chunk per line:

```bash
d=crates/pumpkin-world/src/generation/testdata
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle terrain-marks overworld 0 50,-32 0,0 -152,-171 -76,-152 > "$d/terrain_marks_overworld.txt"
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle terrain-marks nether 0 45,-4 -25,24 -46,3 > "$d/terrain_marks_nether.txt"
```

## Ocean ruins

The `ocean-ruin` mode runs `StructureTemplate.processBlockInfos` with the settings of
`OceanRuinPiece.makeSettings` in water, and prints one JSON line: the number of blocks that stay and
the suspicious blocks with their loot seeds. Each line of
`structure/template/testdata/capped_oracle/ocean_ruin_oracle.jsonl` holds its own arguments. The
rotation is a name of the vanilla `Rotation` enum:

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle ocean-ruin minecraft:underwater_ruin/warm_3 warm 0.8 clockwise_180 7 -5,51,9
```

## Whole structures

The `structure-loot` mode runs `Structure.generate` in a world without noise, then
`StructureStart.placeInChunk` for each chunk of the start (x, then z) with the random of
`ChunkGenerator.applyBiomeDecoration`. It prints one JSON line per seed: every block entity and chest
minecart with a loot table, as `[x, y, z, table, loot seed]`, and the number of allays of each marker
of a mansion. One missing or extra draw of a piece changes every later seed of that chunk. The
`structure-blocks` mode adds every block that differs from the start world: a box, a palette of
vanilla block state ids, and one character per cell by y, then z, then x (a dot is an unchanged
block). It fails for a structure with more than 92 states.

`ocean`, `beach` (stone up to y 60, sand up to y 63) and `hills` (the ground of `beach` with an uneven
top, where every second chunk is higher) are the worlds that `loot_oracle_tests.rs` knows. The
generator reports min y -64, as a noise world.

Each line of `structure/structures/testdata/loot_oracle/*.jsonl` holds its own arguments, and needs
`structure-blocks` when it has `blocks`:

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle structure-loot minecraft:igloo beach 5,5 5 6 7
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle structure-blocks minecraft:jungle_pyramid hills 5,5 1
```

The `noise-starts` mode prints the box of every start of a structure on the noise terrain of the
overworld, before the placement, for the placement regions `-n` to `n` on both axes.
`structure/structures/testdata/mansion_starts.jsonl` holds some lines of:

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle noise-starts minecraft:mansion 1782124772053846960 12
```

## Structure starts

`record-starts.sh` starts the vanilla server with the seed of `structure_saves.rs`, force-loads
the fixture chunks until they are full, saves, stops, and writes
`village_plains_start_36_-126.nbt` and `template_structure_starts.nbt` with `StructureStarts.java`,
which reads the starts from the region files. Run `run.sh` once first: it extracts the jar into the
work dir.

```bash
tools/vanilla-oracle/record-starts.sh <bundler jar> target/scratch/oracle assets/tests
```

The chunk list in the script must match the entries of `template_start_tags_match_vanilla` and
`structure_starts_survive_a_save_and_a_cleared_cache`.

## Feature order

`record-feature-order.sh` records the result of `FeatureSorter.buildFeaturesPerStep` on a NeoForge
server for each dimension, one line per feature: dimension, step, index and name. It builds a small
mod from `FeatureOrderMod.java`, which writes the order after the server start and stops the server.
The first run has only this mod and gives `vanilla_feature_order.txt`. In the second run the mod also
adds the placed feature `oracle:marker` to `minecraft:plains` in `vegetal_decoration` with
`neoforge:add_features`, and gives `neoforge_feature_order.txt`. The script fails when the marker
moves no vanilla feature, because the tests of `feature_order.rs` would then prove nothing.

Take the installer from
`https://maven.neoforged.net/releases/net/neoforged/neoforge/<version>/neoforge-<version>-installer.jar`
and set `JAVA_HOME` to the JDK of the server when it is not the default one:

```bash
java -jar neoforge-<version>-installer.jar --installServer target/scratch/neoforge
tools/vanilla-oracle/record-feature-order.sh target/scratch/neoforge target/scratch/feature-order \
    crates/pumpkin-world/src/generation/feature/testdata
```

## Saved data files

`SavedDataOracle.java` reads the scoreboard, custom boss events, scheduled events, stopwatches,
random sequences, command storage, weather, world clocks and world border files of a world with the
vanilla codecs. Run it after a change of one of these formats, on a world that the server saved.

```bash
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle check <world> <out>
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle equal <world> <world>
tools/vanilla-oracle/run.sh <bundler jar> target/scratch/oracle fix <old world> <out>
```

`check` reports a decode error or a difference to what vanilla would write, and puts the vanilla
encoding into `<out>`. `equal` compares two worlds. Both ignore the order of the lists that vanilla
keeps in a map or a set. `fix` converts the scoreboard of an older version with the data fixer of
vanilla. To compare it with the server, run `check` on the world that the server saved, then `equal`
on the `<out>` of `fix` and the `<out>` of `check`. The server keeps the default values that the old
file wrote, so a direct `equal` differs.
