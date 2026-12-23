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
  `cave`, `deep_dark`, `ocean`, or `water` (water from y 50 to 79, air elsewhere).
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
