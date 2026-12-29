# Tasks

Each task mirrors one GitHub issue of this repository. A task gets its issue number before it starts. The issue fixes the public API of the task in `ironpumpkin-mods` (names, signatures, error variants) and the acceptance criteria from the specs. An agent reports `question` on a contract that its issue does not fix. The task 6.30 gets a design note in its issue first.

Milestone: M5 Modded gameplay parity. Task numbers start with 6, the phase number. A number is only a name: the table "Tasks and lanes" gives the order. No task has the number 6.24.

The code of the M4 issues #189, #190 and #192 is on master. A task that names one of them builds on that code.

The target is Minecraft 26.4.1 and NeoForge `26.4.1.5-beta`. The reference sources are `~/.cache/ironpumpkin-ref/vanilla-26.4.1/` and `~/.cache/ironpumpkin-ref/NeoForge-26.4.1/`.

Paths in a "Files" line: `core/` is `crates/pumpkin-core/src/`, `data/` is `crates/pumpkin-data/src/`, `world/` is `crates/pumpkin-world/src/`, `mods/` is `crates/ironpumpkin-mods/src/`, `inventory/` is `crates/pumpkin-inventory/src/`. A file name without a folder is in the folder of the file before it. "new" marks a new file. A task may add tests next to its files.

Rules for every task:
- Add a test mod entry in a new file of `crates/ironpumpkin-test-mod/src/`, with one `mod` line and one call in its `lib.rs`. Its test registers, uses, saves and reloads the entry.
- Test each new play-phase payload and the chunk packet with a byte test against the decompiled stream codec.
- Test each new registry sync row with the headless client `tools/pumpkin-neoforge-client` and the NeoForge `26.4.1.5-beta` capture of task 6.42.
- Test each new kind with a `Display` connection.
- Run the performance guardrail when the task touches a tick, generation or lookup path.
- Check the section "Migration" of design.md when the task adds save data.
- Change only the files of the "Files" line, plus these without a question: the `mod` and `pub use` lines in the parent module of a new file, `crates/ironpumpkin-test-mod/src/lib.rs`, the tests that a changed signature breaks, and the generated files that the codegen writes. Report `question` when another file needs a change.
- A data pack file that does not decode never stops the start or a reload. Each loader skips it through `core/data/datapack/load_error.rs`, with the vanilla text.
- Add a `mod` line in alphabetical order. The later merge resolves a conflict.
- Two tasks that share a file run at once only when they edit different functions. The table "Files each decision touches" of design.md names the functions. The task that lands later merges.
- Follow `openspec/config.yaml` for reviews.

## Tasks and lanes

At most four lanes build at once. The three long chains start first, each in its own lane: 6.2 in lane 1, 6.41 in lane 2 and 6.25 in lane 3. Lane 4 takes the tasks outside the chains.

A task starts when its start condition is true and a lane is free. "Needs done" means that each task in the column "Needs" is on master. A lane whose next task waits takes the next task of lane 4, or a small task.

The column "Shares a file with" lists the tasks that edit an equal file and that can run at the same time. The table "Files each decision touches" of design.md gives the functions. The column leaves out `data/dynamic_ids.rs`, where each task adds its own entry. The issues of 6.18 and 6.29 list more call sites, and the files of 6.30 are open. Compare the files of these tasks with the running tasks before the start.

| Task | Needs | Shares a file with | Start condition |
|:--|:--|:--|:--|
| 6.2 Id table and run-time sync rows | nothing | 6.61, 6.67, 6.69 | now, first in lane 1 |
| 6.4 Mod block entity types | 6.2 | 6.7, 6.13, 6.16, 6.25, 6.32, 6.41, 6.44, 6.47, 6.48, 6.49, 6.55, 6.56, 6.60, 6.61, 6.64, 6.65, 6.67, 6.69 | needs done |
| 6.18 Fluid content kind | 6.2, 6.4, 6.41 | 6.13, 6.34, 6.44, 6.60, 6.61, 6.69 | needs done |
| 6.19 Mod fluid flow and contact rules | 6.17, 6.18, 6.47 | none | needs done |
| 6.21 Entities in mod fluids | 6.19, 6.23 | 6.5, 6.6, 6.36, 6.44, 6.48, 6.61, 6.62, 6.66 | needs done |
| 6.38 Boats, items, plants and paths in mod fluids | 6.21 | 6.7, 6.43, 6.48 | needs done, and 6.7 is not in work (both edit `is_water_nearby`) |
| 6.46 Own fluid states, heights, flow and shapes | 6.18, 6.19 | 6.7, 6.16, 6.49, 6.64, 6.65 | needs done |
| 6.20 Buckets and the link check | 6.19, 6.43 | none | needs done |
| 6.22 Cauldron content and transfer handlers | 6.20 | none | needs done |
| 6.41 Data pack tags | nothing | 6.4, 6.6, 6.7, 6.8, 6.16, 6.43, 6.44, 6.60, 6.61, 6.62 | now, first in lane 2 |
| 6.9 Data conditions | 6.3, 6.41 | 6.6, 6.36, 6.37, 6.43, 6.81 | needs done |
| 6.10 Mod recipe types and the recipe snapshot | 6.2, 6.9 | 6.23 | needs done; the bench can land before |
| 6.11 Custom ingredients, recipe sync and recipe rows | 6.10, 6.47 | none | needs done |
| 6.36 Data pack enchantment effects | 6.23, 6.41 | 6.5, 6.6, 6.7, 6.9, 6.14, 6.15, 6.21, 6.26, 6.28, 6.32, 6.34, 6.43, 6.44, 6.45, 6.47, 6.48, 6.49, 6.52, 6.55, 6.62, 6.66, 6.67, 6.80, 6.81 | needs done, and 6.15 is not in work (both edit `handle_dyn`) |
| 6.14 Decoder registry use sites | 6.3, 6.9 | 6.6, 6.36 | needs done; the part in `pumpkin-util` needs only 6.3 |
| 6.37 Enchantment effect registries | 6.3, 6.36 | 6.9 | needs done |
| 6.25 Feature overlay | nothing | 6.4, 6.69 | now, first in lane 3 |
| 6.26 Runtime JSON reader and differential test | 6.8, 6.9, 6.25 | 6.36, 6.43, 6.45, 6.81 | needs done; the reader and its test need only 6.8 and 6.25 |
| 6.28 Biome modifiers | 6.3, 6.26 | 6.36, 6.43, 6.44, 6.45, 6.49, 6.69, 6.81 | needs done |
| 6.31 The last world generation design pass | nothing | 6.1 | done, on paper |
| 6.32 Mod biomes at run time | 6.28, 6.31, 6.41, 6.45 | 6.4, 6.34, 6.36, 6.43, 6.44, 6.49, 6.62, 6.69, 6.81 | needs done |
| 6.55 Mod structures and structure sets | 6.26, 6.32 | 6.4, 6.36, 6.49, 6.51, 6.52, 6.53, 6.54, 6.69 | needs done |
| 6.56 Mod structure types, pieces and placements | 6.27, 6.55 | 6.4, 6.69 | needs done |
| 6.51 Carver lists per biome and mod carver types | 6.3, 6.28, 6.32 | 6.52, 6.53, 6.54, 6.55, 6.58 | needs done |
| 6.52 Mod dimensions | 6.32 | 6.15, 6.16, 6.36, 6.43, 6.51, 6.55, 6.58, 6.65, 6.81 | needs done |
| 6.53 Mod chunk generators and biome sources | 6.3, 6.45, 6.52 | 6.15, 6.51, 6.55 | needs done |
| 6.54 Noise settings and density functions at run time | 6.3, 6.45, 6.53 | 6.51, 6.55, 6.58 | needs done; the reader and its differential test can start now |
| 6.57 Mod structure processors and pool elements | 6.27, 6.55 | none | needs done |
| 6.58 Structure modifiers | 6.28, 6.55 | 6.51, 6.52, 6.54, 6.69 | needs done |
| 6.59 Replaced vanilla features | 6.26 | 6.27 | needs done |
| 6.27 Mod world generation types | 6.3, 6.26 | 6.59 | needs done |
| 6.17 Shared flow code | nothing | none | now, first in lane 4 |
| 6.3 Decoder registries | nothing | 6.6 | now; 6.9 waits for it |
| 6.47 Fluid resources with components | nothing | 6.4, 6.36, 6.48, 6.67 | now; 6.19 waits for it |
| 6.16 Chunk tickets per mod | nothing | 6.4, 6.7, 6.15, 6.41, 6.46, 6.49, 6.52, 6.64, 6.65 | now |
| 6.6 Item abilities | nothing | 6.3, 6.9, 6.14, 6.15, 6.21, 6.36, 6.41, 6.44, 6.61, 6.62, 6.64, 6.65, 6.66 | now |
| 6.7 Special plantables and farmland water | nothing | 6.4, 6.16, 6.34, 6.36, 6.38, 6.41, 6.46, 6.49, 6.64, 6.65, 6.80, 6.81 | now, and 6.38 is not in work (both edit `is_water_nearby`) |
| 6.5 Mod menu types and data slots | 6.2 | 6.21, 6.36, 6.44, 6.48 | needs done |
| 6.15 Mod game rules | 6.2 | 6.6, 6.16, 6.36, 6.52, 6.53, 6.64, 6.65 | needs done, and 6.36 is not in work (both edit `handle_dyn`) |
| 6.43 Dispense behaviours | 6.3 | 6.9, 6.26, 6.28, 6.32, 6.36, 6.38, 6.41, 6.44, 6.45, 6.48, 6.52, 6.62, 6.81 | needs done |
| 6.12 `command_argument_type` | 6.2 | none | needs done |
| 6.44 Block sound sets of mod blocks | nothing | 6.4, 6.5, 6.6, 6.13, 6.18, 6.21, 6.28, 6.32, 6.36, 6.41, 6.43, 6.45, 6.48, 6.49, 6.60, 6.61, 6.62, 6.66 | now |
| 6.13 Mod-defined registries | 6.2, 6.3 | 6.4, 6.18, 6.29, 6.44, 6.49, 6.60 | needs done |
| 6.48 Custom holder sets | 6.2, 6.41 | 6.4, 6.5, 6.21, 6.36, 6.38, 6.43, 6.44, 6.47, 6.62, 6.66, 6.67 | needs done |
| 6.49 Mod point of interest types and the tags of id table registries | 6.2, 6.41 | 6.4, 6.7, 6.13, 6.16, 6.28, 6.29, 6.32, 6.36, 6.44, 6.46, 6.55, 6.64, 6.65 | needs done, and 6.80 is not in work (both edit the job site behaviours) |
| 6.45 Mod datapack registries | 6.9, 6.13 | 6.26, 6.28, 6.36, 6.43, 6.44, 6.62, 6.81 | needs done |
| 6.29 Extension interface hooks, first group | 6.1, 6.4, 6.44 | 6.13, 6.49 | needs done |
| 6.30 Extension interface hooks, next groups | 6.29 | open | needs done; one task per group |
| 6.80 Keep the villager data of an absent mod | nothing | 6.7, 6.36, 6.81 | now, and 6.49 is not in work (both edit the job site behaviours) |
| 6.81 Trade sets and trade tags of packs | 6.41 | 6.7, 6.9, 6.26, 6.28, 6.32, 6.36, 6.43, 6.45, 6.52, 6.80 | needs done |
| 6.34 Mod villager professions | 6.2, 6.49, 6.80, 6.81 | 6.7, 6.18, 6.32, 6.35, 6.36 | needs done |
| 6.82 Keep the brain memories of an absent mod | nothing | none | now |
| 6.35 Mod memory types and sensor types | 6.82 | 6.34 | needs done |
| 6.83 Mod activities | 6.35 | none | needs done |
| 6.33 Remaining rows | 6.1 | 6.1, 6.31 | done, on paper |
| 6.60 Registry aliases | 6.2 | 6.4, 6.13, 6.18, 6.41, 6.44, 6.61, 6.62, 6.67, 6.68, 6.69, 6.70 | needs done |
| 6.61 Part entities | nothing | 6.2, 6.4, 6.6, 6.18, 6.21, 6.41, 6.44, 6.60, 6.63, 6.66, 6.67, 6.69 | now |
| 6.62 Death message types and damage effects of mods | nothing | 6.6, 6.21, 6.32, 6.36, 6.41, 6.43, 6.44, 6.45, 6.48, 6.60, 6.66, 6.67, 6.68, 6.70 | now |
| 6.63 Shear functions for mods | nothing | 6.61, 6.69 | now |
| 6.64 Chunk ticket level event | nothing | 6.4, 6.6, 6.7, 6.15, 6.16, 6.46, 6.49, 6.50, 6.65 | now, and 6.65 is not in work (both edit the drain of the chunk changes) |
| 6.65 Chunk data events | nothing | 6.4, 6.6, 6.7, 6.15, 6.16, 6.46, 6.49, 6.50, 6.52, 6.64 | now, and 6.64 is not in work (both edit the drain of the chunk changes) |
| 6.66 Entity size event | nothing | 6.6, 6.21, 6.36, 6.44, 6.48, 6.61, 6.62 | now |
| 6.67 Default components of items | nothing | 6.2, 6.4, 6.36, 6.47, 6.48, 6.60, 6.61, 6.62, 6.68, 6.69, 6.70 | now |
| 6.68 Cauldron interactions | 6.22 | 6.60, 6.62, 6.67, 6.70 | needs done |
| 6.69 Auxiliary light and emission by position | nothing | 6.2, 6.4, 6.18, 6.25, 6.28, 6.32, 6.55, 6.56, 6.58, 6.60, 6.61, 6.63, 6.67 | now |
| 6.70 Entity data serializers of mods | 6.2 | 6.60, 6.62, 6.67, 6.68 | needs done |
| 6.71 Extended enums of mods | 6.62 | 6.32, 6.47, 6.48, 6.67 | needs done |
| 6.42 Finish the inventory on 26.4.1 | nothing | none | now |
| 6.1 Apply the scope rule to the inventory | 6.42 | 6.31 | needs done |
| 6.8 Structure template palette keeps mod block properties (#135) | nothing | 6.41 | done with M4 as #135 |
| 6.50 Attribute command and the return from the End | nothing | 6.6, 6.7, 6.16, 6.64, 6.65 | now |
| 6.23 Entity tick bench | nothing | 6.10 | now; 6.21 and 6.36 compare with its baseline |
| 6.39 Port one mod of the reference modpack | every task except 6.40 | none | needs done |
| 6.40 Close the change | 6.39 | none | needs done; the M4 change is archived |

## 6. Modded gameplay parity

### Lane 1: id table, block entities, fluids and entities

The chain 6.2, 6.4, 6.18, 6.19, 6.21, 6.38 comes first. 6.46, 6.20 and 6.22 follow 6.19 and can go to a free lane.

- [ ] 6.2 Id table and run-time sync rows
  - Needs: nothing.
  - Files: `data/dynamic_ids.rs` (new), `core/net/java/configuration_tasks.rs`, `core/plugin/attachments.rs` (`synced_types_snapshot`), `core/content/mod.rs` (the freeze), `assets/neoforge/synced_registries.json` (new), `tools/pumpkin-codegen/src/synced_registries.rs` (new), `tools/pumpkin-codegen/src/main.rs`, `data/generated/synced_registries.rs` (new, by codegen), `tools/pumpkin-neoforge-client/src/compare.rs` (`SYNCED_REGISTRIES`), `tools/pumpkin-neoforge-client/tests/capture.rs`, `tools/pumpkin-neoforge-client/tests/live_server.rs`, `tools/pumpkin-neoforge-client/expected/pumpkin-neoforge-registries.toml`, `tools/pumpkin-neoforge-client/expected/pumpkin-neoforge-test-mod-registries.toml`, `tools/pumpkin-neoforge-client/expected/pumpkin-neoforge.txt`, `tools/pumpkin-neoforge-client/expected/pumpkin-neoforge-test-mod.txt`, `crates/ironpumpkin-test-mod/tests/neoforge_registry_sync.rs`, `crates/pumpkin-protocol/src/java/client/play/particle.rs`, `explode.rs`, `entity_metadata.rs`, `map_item_data.rs` and `award_stats.rs` of the same folder, `crates/pumpkin-protocol/src/codec/data_component.rs` (potions, map decorations), `core/entity/player/statistics.rs` (`is_sent_to_client`), `mods/id_entries.rs` (new).
  - Build one id table in `pumpkin-data`, keyed by registry id, for `particle_type`, `potion`, `custom_stat` and `map_decoration_type`. Give it the error `IdTableError` with the registry id and the entry name.
  - Add one id function next to `Particle`, `Potion` and `MapDecorationType`.
  - Let a mod name the display entry of each particle type, potion and map decoration type at registration.
  - Build the 37 sync rows of NeoForge at the freeze, as the section "The registry sync rows are the ones of NeoForge" of design.md describes. Put the row list in `data/dynamic_ids.rs`: a later task gives the mod names of its registry to one row, and `configuration_tasks.rs` only reads the list.
  - Give the list one slot for the row `neoforge:synced_attachment_types`. `pumpkin-core` fills it at the freeze from `synced_types_snapshot`, in registration order.
  - Take the names that have no generated lookup from `assets/neoforge/synced_registries.json`. Write that file from the capture `captures/neoforge-26.4.1.5-beta/`.
  - Compute the order of the rows with the Java `HashMap` formula of design.md. Test the formula with the 37 names of design.md and with 49 names.
  - Apply the policy in the particle, potion, map decoration and statistics encoders. `is_sent_to_client` answers true for each custom stat today.
  - Verify: requirements "Ids of id table entries", "Display entry at registration", "Sync rows" and "Order of the sync rows" of `neoforge-static-registries`.
  - Verify: requirements "Rows list every mod", "One id function" and "Policy of id table registries" of `neoforge-static-registries`, the last one without its tag scenario.
  - Verify: scenario "A removed mod" of requirement "Saves keep mod entries by name" of `neoforge-static-registries`. `parse_statistics` already keeps an unknown stat key, so this is a test only.
  - Verify: a count test per registry against the generated lookups.
  - Verify: the test `sync_rows_match_the_neoforge_26_4_1_capture` of `tests/capture.rs` compares the names, the ids and the order of all rows with the capture.
- [ ] 6.4 Mod block entity types
  - Needs: 6.2.
  - Files: `data/dynamic_types.rs`, `data/dynamic.rs`, `data/dynamic_ids.rs` (one entry), `core/plugin/api/events/registries.rs` and `mods/registry.rs` (the matches on `ContentKind`), `mods/lifecycle.rs` (the list `REGISTRIES`), `core/block/entities/mod.rs`, `core/block/registry.rs` (the read of the type list), `core/block/placement.rs`, `core/command/commands/clone.rs`, `core/entity/falling.rs`, `core/net/java/chunk_data/level_chunk.rs`, `core/server/server_test_manager.rs`, `core/world/block_placer.rs`, `core/world/chunks/generation_cache.rs`, `core/world/mod.rs`, `crates/pumpkin-plugin-host/src/world.rs`, `crates/pumpkin-protocol/src/codec/data_component.rs`, `data/data_component_impl/block_entity.rs`, `data/data_component_impl/client_data.rs`, `world/generation/proto_chunk.rs`, `mods/capabilities/mod.rs`, `mods/registration.rs`, `mods/block_entities.rs` (new).
  - Add the new kind to each match on `ContentKind`: one in `registries.rs` and six in `mods/registry.rs`.
  - Add a content kind with a creation set, a valid set, a factory, a loader that can fail, and the flag `onlyOpCanSetNbt`.
  - Add a block state parameter to `block_entity_from_nbt` and to each of its callers. Give `take_data` and `take_content` the state that the block entity had. Their callers read it before they replace the block, because the state at the position is wrong afterwards.
  - On an error of the loader, keep the NBT in the pending block entities of the chunk. Let `take_data` and `take_content` close the old block entity also in this case, as design.md says.
  - State in the registration documentation of `mods/block_entities.rs` that a type with content outside `get_inventory()` implements `close` and `move_content` for all of it.
  - Export `sync_read_items_from_nbt` and `UnreadSlots` from `mods/block_entities.rs`.
  - Answer `Own` in `update_tag_source` for a mod type, and the flag in `only_op_can_set_nbt`.
  - Extend the full-name helper of #192 to the other sites and to the mod table.
  - Fill the creation set through the M4 store `add_block_entity_block`.
  - Let `BlockEntityTypeAddBlocksEvent` set the creation type of a mod block that has none.
  - Accept mod type names in `BlockEntityTypeAddBlocksEvent` and in the capability registration.
  - Give the mod types to the `minecraft:block_entity_type` row.
  - Leave mod types out of the chunk packet, the block entity data packet and the `block_entity_data` component for a `Display` connection.
  - Verify: requirements "Register a block entity type", "Type ids", "Creation set and valid set", "Full name lookup" and "Save and load" of `neoforge-block-entity-types`.
  - Verify: requirement "A move takes the content" of `neoforge-block-entity-types`, with a type that has two inventories and a tank. The test holds the old handler, runs `/clone ... move` and an NBT swap, and extracts through the old handler. A second type has a loader that fails.
  - Verify: requirements "Ticking", "Client sync on a Real connection", "Policy for Display connections" and "Cost of a type that does not tick" of `neoforge-block-entity-types`.
  - Verify: requirements "Add blocks to a type" and "Capability registration for a mod type" of `neoforge-block-entity-types`.
  - Verify: a test with the name `examplemod:chest`, and a byte test of the chunk packet.
  - Verify: the section "Migration" of design.md (block entities).
- [ ] 6.18 Fluid content kind
  - Needs: 6.2, 6.4 (the matches on `ContentKind`), 6.41.
  - Files: `data/dynamic_fluids.rs` (new), `data/dynamic.rs`, `data/dynamic_ids.rs` (one entry), `data/fluid.rs`, `core/content/behaviour.rs`, `core/block/registry.rs` (`get_pumpkin_fluid`), `core/plugin/api/events/registries.rs` and `mods/registry.rs` (the matches on `ContentKind`), `world/chunk/palette.rs`, the callers of `Fluid::from_state_id` and `Fluid::of_block_state` that the issue lists by file and function, `tools/pumpkin-codegen/src/fluid.rs`, `data/generated/fluid.rs` (by codegen), `mods/data_maps/registries.rs`, `mods/fluids/mod.rs` and `mods/fluids/properties.rs` (new).
  - Add `ContentKind::Fluid`, one fluid per liquid, and the property struct with the defaults of the spec.
  - Add a `Behaviours` table for fluids to `content/behaviour.rs`, with `register_fluid` and `fluid_behaviour(id)`, next to the tables for blocks and items.
  - Let `get_pumpkin_fluid` fall through to `content::behaviour::fluid_behaviour` for an id that is not generated. Keep `BlockRegistry::register_fluid` and `FluidMetadata::ids()` for water and lava.
  - Register the liquid block with the property `level` (0 to 15) in the same call. Take its display states from the display fluid.
  - Add the mod lookup to `from_registry_key`, `from_id` and `from_state_id`. Accept mod states in `to_state_id`. Add the `minecraft:` prefix only to a name without a namespace.
  - Add the fluid tags. Build the `fluid` row with one table entry.
  - Add `fluids::enable_milk()` for `minecraft:milk`.
  - Check each caller of `Fluid::from_state_id` and `Fluid::of_block_state` in the list of the issue: with a mod fluid the answer is the mod fluid. The task is done with that step when the issue has a result per caller. `has_random_ticking_fluid` in `world/chunk/palette.rs` reads the property `random_ticks`.
  - Verify: requirements "Register a fluid", "Liquid block", "Liquid block levels", "Fluid properties", "Registry sync", "Milk", "Policy for Display connections" and "Saves keep mod fluids" of `neoforge-fluids`.
  - Verify: requirement "Behaviour lookup of a mod fluid" of `neoforge-fluids`.
  - Verify: the section "Migration" of design.md (fluids). Codegen on a clean checkout changes nothing.
- [ ] 6.19 Mod fluid flow and contact rules
  - Needs: 6.17, 6.18, 6.47.
  - Files: `core/content/behaviour.rs`, `core/block/fluid/flowing_trait.rs`, `core/block/fluid/mod_flowing.rs` (new), `core/block/fluid/inside_effects.rs` (new), `core/block/fluid/contact_rules.rs` (new), `core/block/fluid/mod.rs`, `core/block/fluid/water.rs`, `core/block/fluid/lava.rs`, `mods/fluids/logic.rs` and `mods/fluids/interactions.rs` (new).
  - Add the trait `FluidLogic` with the methods and the defaults of the spec, and `ModFlowingFluid`, which runs `FlowingFluid` with it, in `mod_flowing.rs`. Re-export the trait in `mods/fluids/logic.rs`.
  - Give `FluidLogic` every method of the table "Methods of `FluidLogic`" in design.md, with the defaults of the spec. A method that a later task calls has no caller until then. Put the effect collector of `entity_inside` in `inside_effects.rs`. Give `ModFlowingFluid` one function per flow step with the vanilla body, so `tick`, `new_liquid` and `spread_to` of a mod can call it. Each body calls the nested steps through `FluidLogic`.
  - Test the replace rule of 6.17 and fire the spread event before `spread_to`, in `try_flow` and in `flow_to_sides`.
  - Register one `ModFlowingFluid` per mod fluid with `content::behaviour::register_fluid`, in the call that registers the fluid. The freeze fills the table, and `get_pumpkin_fluid` reads it.
  - Add the contact rule map and `can_interact` to `contact_rules.rs`, with one list per fluid. Test the list neighbour by neighbour on placement and on a neighbour update, for mod fluids, water and lava.
  - Move the vanilla rules of `receive_neighbor_fluids` in `water.rs` and `lava.rs` to the start of the lists of water and lava. Compare the neighbour with the fluid `minecraft:water`. The tag can hold mod fluids. Leave the stone rule of `spread_to` in `lava.rs`.
  - Verify: requirements "Fluid behaviour", "Flow", "Own flow steps", "Fluid contact rules", "Contact rule checks" and "Fluid spread event" of `neoforge-fluids`.
  - Verify: the water and lava flow tests give the vanilla results.
- [ ] 6.21 Entities in mod fluids
  - Needs: 6.19, 6.23.
  - Files: `core/entity/mod_fluid.rs` (new), `core/block/fluid/mod.rs` and `core/block/registry.rs` (the call inside a fluid), and call sites in `core/entity/mod.rs`, `core/entity/living.rs` and `core/entity/player.rs`, as the table in design.md lists.
  - Select the slot by fluid id in `update_fluid_interaction`: water, lava or a mod tracker.
  - Add the push, the fall distance, the air, the fire, the travel with `drag` for a flying entity, the jump, the swim and the mining speed rules of the spec.
  - Call `flow_scale` in the push and `move_entity` in the travel. Call `entity_inside` with the world and the position at the three sites of `on_entity_collision_fluid`. Run the collected effects after the scan.
  - Run the entity tick bench on the branch, with the test mod content.
  - Verify: requirements "Entity fluid trackers", "Movement in a mod fluid", "Entity effects of a mod fluid" and "Inside a mod fluid" of `neoforge-fluids`.
- [ ] 6.38 Boats, items, plants and paths in mod fluids
  - Needs: 6.21.
  - Files: `core/entity/vehicle/boat.rs`, `core/entity/item.rs`, `core/block/blocks/farmland.rs`, `core/block/blocks/plant/sugar_cane.rs`, `core/entity/ai/pathfinder/pathfinding_context.rs`, `core/entity/ai/pathfinder/walk_node_evaluator.rs`, `core/block/blocks/redstone/dispenser.rs` (`dispense_boat`), `core/block/blocks/falling.rs`, `core/entity/falling.rs`, `core/block/blocks/coral/coral_block.rs`, `core/block/blocks/sponge.rs`, `core/entity/projectile/abstract_arrow.rs`.
  - Call `set_item_movement`, `can_hydrate` and `path_type` of `FluidLogic`. Pass the block state and the position of the asking block to `can_hydrate`.
  - Read the fluid properties at the sites that check `MINECRAFT_WATER` or `touching_water` today.
  - Ask `can_hydrate` at concrete powder, falling concrete, coral blocks and the sponge, `supports_boating` at the boat dispense behaviour, and `can_extinguish` at the arrow.
  - Verify: requirements "Boats, items, plants and paths" and "Dispensed boats, arrows and wet blocks" of `neoforge-fluids`.
- [ ] 6.46 Own fluid states, heights, flow and shapes
  - Needs: 6.18, 6.19.
  - Files: `data/fluid.rs`, `data/dynamic_fluids.rs`, `core/block/fluid/flowing_trait.rs`, `core/block/fluid/mod_flowing.rs`, `core/block/blocks/bubble_column.rs` and `core/server/builtin_test_functions/fluids_and_sponge.rs` (they build `FlowingFluidProperties`), `core/world/mod.rs` (`get_fluid_height`, `fluid_shape`), `core/world/collision.rs` (`get_fluid_velocity`), `world/world.rs` (`BlockAccessor`), `world/clip.rs`, `mods/fluids/mod.rs`, `mods/fluids/states.rs` (new).
  - Add the field `extra` to `FlowingFluidProperties`, with 0 for a fluid without extra properties. Add the tables between fluid states and block states.
  - Add the extra state properties, the functions of the state and the own block to the registration. Evaluate the functions at the freeze and write the rows of `Fluid::states`. Fail the freeze when the two directions do not agree.
  - Read the source flag and the amount from the rows in the flow code of a mod fluid.
  - Ask `height`, `flow` and `shape` of `FluidLogic` in `get_fluid_height`, `get_fluid_velocity` and `BlockAccessor::fluid_shape`, after one compare of the fluid id.
  - Verify: requirements "Own fluid states", "Functions of a fluid state" and "Own height, flow and shape" of `neoforge-fluids`.
  - Verify: the water and lava flow tests give the vanilla results.
- [ ] 6.20 Buckets and the link check
  - Needs: 6.19, 6.43.
  - Files: `core/item/items/bucket.rs`, `core/item/items/mod_bucket.rs` (new), `mods/fluids/bucket.rs` (new), `mods/transfer/mod.rs` (the hover name of a fluid resource).
  - Add the helper calls in `identify_fluid_pickup`, `bucket_content`, `bucket_evaporates` and `try_place_liquid`. Add a filled mod bucket as an item behaviour.
  - Call `bucket`, `is_vaporized_on_placement` and `on_vaporize` in the helpers, with the fluid resource. Use `sound` for the empty and the vaporize sound, and `description` for the hover name of a fluid resource.
  - Give a filled mod bucket the dispense behaviour `minecraft:filled_bucket` by default.
  - Fail the freeze for a declared bucket item with a missing or wrong target.
  - Verify: requirements "Buckets", "Filled buckets", "Names and sounds of a fluid" and "Bucket and cauldron links" of `neoforge-fluids`.
- [ ] 6.22 Cauldron content and transfer handlers
  - Needs: 6.20.
  - Files: `core/block/blocks/cauldron.rs`, `core/block/blocks/speleothem.rs`, `core/block/cauldron_content.rs` (new), `mods/fluids/cauldron.rs` (new), `mods/transfer/fluid_blocks.rs` (new), `mods/transfer/mod.rs`, `mods/capabilities/mod.rs`.
  - Add the cauldron content table with the three vanilla rows, and one helper call in `cauldron.rs`.
  - Add the fluid handler of a cauldron block to the M4 capabilities if they have none.
  - Add the bucket and cauldron transfer handlers of the `transfer.fluid` package.
  - Add the drip of a mod fluid to `CauldronDripFluid` in `speleothem.rs`.
  - Fail the freeze for a declared cauldron link whose target is missing.
  - Verify: requirements "Cauldron content and transfer", "Cauldron drip" and "Bucket and cauldron links" of `neoforge-fluids`.
  - Verify: a test of the freeze error for a missing cauldron target.

### Lane 2: tags, conditions, recipes and enchantments

The chain 6.41, 6.9, 6.10, 6.11 comes first. 6.36 needs 6.41 and 6.23, so a free lane can take it early.

- [ ] 6.41 Data pack tags
  - Needs: nothing.
  - Files: `core/data/datapack/tag_loader.rs`, `data/loaded_tags.rs`, `data/dynamic.rs`, `data/tag.rs`, `tools/pumpkin-codegen/src/tag.rs`, `data/generated/tag.rs` (by codegen), `assets/neoforge/data/` (tag files), `crates/pumpkin-data/benches/`, `core/net/java/login/known_packs.rs`.
  - The upstream tag system (`tag_loader.rs`, `loaded_tags.rs`) with the fork parts already resolves the packs, the mod tags, the `remove` list and the tags packet per client kind. This task closes what is open.
  - Add the vanilla tags that NeoForge extends to `assets/neoforge/data/`, with the `neoforge:` tags that they reference: the six block tags `incorrect_for_*_tool` and the damage type tags `always_triggers_silverfish`, `avoids_guardian_thorns`, `bypasses_armor`, `bypasses_wolf_armor`, `no_knockback`, `panic_causes` and `witch_resistant_to`. The source is `src/generated/resources/data/` of NeoForge.
  - Give ids to the tags of the registries that the loader reads by name only and that a tag check or the tags packet needs: `villager_trade`, configured features, flat presets, structures, world presets, and the synced registries without generated tags, such as `mob_effect`.
  - Read `tags/<namespace>/<registry>/` for a registry that a mod defines.
  - Add a `has_tag` bench with an unchanged tag, a changed tag and a mod entry.
  - Verify: requirements "Data pack tags apply to tag checks", "Merge rules", "Missing references", "The tags packet" and "Cost of tag checks" of `neoforge-data-tags`.
  - Verify: a `has_tag` bench with and without a changed tag, on master and the branch.
- [ ] 6.9 Data conditions
  - Needs: 6.3, 6.41.
  - Files: `core/data/datapack/conditions.rs` (new), `core/data/datapack/` (one call in each loader), `mods/data_maps/loader.rs`, `mods/data_maps/tests.rs`, `core/world/loot/modifiers.rs` (its tests), `mods/conditions.rs` (new).
  - Add one module that evaluates `neoforge:conditions` after the JSON parse of each covered loader.
  - Run the loaders in two passes, tags first. Cover the loaders of the tasks that landed before this one.
  - Skip a file that does not decode, in each covered loader, through `load_error.rs`. Test it at the start and at a `/reload`.
  - Read the mod list from `core/plugin/startup.rs` (`native_mods`). Answer `registered` from the Pumpkin lookups, false with a warning when none exists.
  - Update the two Pumpkin tests that use the 21.1 names: `mods/data_maps/tests.rs` and the tests of the loot modifiers.
  - Verify: requirements "Evaluate conditions on load", "Condition types", "Registered without a lookup", "Feature flags", "Old condition names", "Mod loaded", "Tags load first", "Covered loaders", "Mod condition types", "Conditions are server-only" and "Files that do not decode" of `neoforge-data-conditions`.
- [ ] 6.10 Mod recipe types and the recipe snapshot
  - Needs: 6.2, 6.9.
  - Files: `data/dynamic_ids.rs` (one entry per registry), `core/server/recipe.rs`, `inventory/recipe_index.rs`, `core/data/datapack/recipe_loader.rs`, `crates/pumpkin-core/benches/recipe_lookup.rs` (new), `crates/pumpkin-core/Cargo.toml`, `mods/recipes.rs` (new).
  - Add the recipe lookup bench first, in its own commit. It can land before the needs are done. Record its baseline on master with the vanilla recipes. Run it again with the test mod recipes.
  - Register recipe type and serializer as id table entries, with a JSON decoder and a stream encoder.
  - Add the mod recipes and their per-type index to the struct `Recipes`. Install them in the same call as `recipe_index::install`, under the same write lock. Keep the plugin recipes and the placeholders of ignored recipes, so the ids do not move.
  - Skip a recipe that does not decode and log it with the vanilla text and the recipe id.
  - Verify: requirements "Register a recipe type and a serializer", "Serializer codecs", "One recipe snapshot", "Query recipes by type" and "Recipe conditions" of `neoforge-recipes`.
  - Verify: requirement "Tag ingredient strings" of `neoforge-recipes`.
  - Verify: the recipe lookup bench shows no significant regression.
- [ ] 6.11 Custom ingredients, recipe sync and recipe rows
  - Needs: 6.10, 6.47.
  - Files: `data/dynamic_ids.rs` (one entry per registry), `core/server/recipe.rs`, `core/data/datapack/recipe_loader.rs`, `core/net/java/recipe_content.rs` (new), `mods/recipes.rs`, `mods/ingredients.rs` (new), `mods/fluid_ingredients.rs` (new), `crates/pumpkin-protocol/src/codec/fluid_stack.rs` (new).
  - Add a `Custom` arm to the ingredient type, with a trait object and a stream encoder.
  - Register `neoforge:ingredient_serializer` as an id table entry. Support the six built-in types.
  - Register `neoforge:fluid_ingredient_type` the same way, with its six built-in types. Only the recipes of mods use it.
  - Send `neoforge:recipe_content` for the types that a mod lists at registration. Refuse a vanilla type.
  - Give the mod names to the rows of `recipe_type`, `recipe_serializer`, `neoforge:ingredient_serializer` and `neoforge:fluid_ingredient_type`.
  - Add the stream form of a fluid resource and of a fluid stack in `fluid_stack.rs`, with the id function of the fluid registry. Let a fluid ingredient test the components of a stack.
  - Verify: requirements "Custom ingredient types", "Fluid ingredient types", "Ingredient wire form", "Recipe sync", "Recipe registry rows" and "Policy for Display connections" of `neoforge-recipes`.
  - Verify: a byte test of `neoforge:recipe_content` against the NeoForge stream codec.
- [ ] 6.36 Data pack enchantment effects
  - Needs: 6.23, 6.41.
  - Files: `data/dynamic_enchantments.rs` (new), `tools/pumpkin-codegen/src/enchantments.rs`, `data/generated/enchantment.rs` (by codegen), `data/data_component_impl/combat.rs`, `data/item_stack/mod.rs` (`should_apply_durability_damage_with`), `data/loaded_tags.rs`, `crates/pumpkin-util/src/loot_table.rs` (`LootCondition`), `core/data/datapack/enchantment_loader.rs` (new), `core/data/datapack/dynamic_registry_loader.rs` (the enchantment row), `core/data/datapack/dynamic_registry_manager.rs`, `core/data/datapack/mod.rs`, `core/data/datapack/pack_tags.rs`, `core/net/java/login/known_packs.rs`, `core/enchantment/`, `core/world/loot/mod.rs`, `core/world/loot/generation.rs`, `core/entity/living.rs`, `core/entity/player.rs`, `core/entity/combat.rs`, `core/entity/mob/equipment.rs`, `core/entity/passive/villager/mod.rs`, `core/entity/projectile/trident.rs`, `core/item/items/spear.rs`, `core/item/items/trident.rs`, `core/item/items/bow.rs`, `core/item/items/crossbow.rs`, `core/block/blocks/magma.rs`, `core/block/blocks/campfire.rs`, `inventory/enchanting/enchanting_screen_handler.rs`, `crates/pumpkin-command/src/argument_types/resource.rs`, `crates/pumpkin-plugin-host/src/enchantments.rs`, `crates/pumpkin-wasm-host/src/item_stack.rs`, `crates/pumpkin-wasm-host/src/events/neoforge_support.rs`, `crates/pumpkin-wasm-host/src/events/neoforge_item.rs`, `crates/pumpkin-wasm-host/src/events/neoforge_player.rs`, `crates/pumpkin-wasm-host/src/events/mod.rs` (`handle_dyn`).
  - First make the Wasm conversion of an enchantment id checked, as design.md says. An id above 42 is undefined behaviour in the present `transmute`.
  - Add the field `loaded`, the missing components, the missing value effects and the arm of `LootCondition`.
  - Decode the files of the packs into the frozen table, after the tags and before the recipes. Skip a file that does not decode through `load_error.rs`, before the merge of the registry entries. When 6.9 is done, evaluate the conditions first.
  - Let `from_name`, `from_id` and `all()` ask the table. Replace the direct reads of `Enchantment::ALL` by `all()`.
  - Keep the table and the entries of the registry data on each later data pack load.
  - Add the enchantment registry to the effective tag table, at the start and at each reload. Read `can_enchant`, `is_primary_item`, `are_compatible`, the villager trades and the enchanting table through the accessor.
  - Run the components of a `loaded` enchantment at each site of the table in design.md, with the `requirements` and the loot context of vanilla. Keep the present path of a generated enchantment.
  - Compute the form for a `Display` connection once in the loader, and pick it in `known_packs.rs`.
  - Verify: requirement "Enchantment effect registries" of `neoforge-static-registries`, except the two scenarios on mod effects, which 6.37 adds.
  - Verify: a test per effect component with a loaded enchantment, and the enchantment tests of master pass without a change.
  - Verify: the entity tick bench of 6.23 shows no significant regression.
- [ ] 6.14 Decoder registry use sites
  - Needs: 6.3, 6.9.
  - Files: `crates/pumpkin-util/src/loot_table.rs`, `crates/pumpkin-util/src/loot_table/`, `core/world/loot/`, `core/entity/player/advancement/trigger.rs`, `core/entity/player/advancement/predicate.rs`, `core/data/datapack/advancement_loader.rs`, `loot_table_loader.rs`, `predicate_loader.rs`, `item_modifier_loader.rs` and `slot_source_loader.rs` of the same folder, `core/data/datapack/context_provider_eval.rs`, `core/data/datapack/context_provider_loader.rs`, `core/block/entities/furnace_like_block_entity.rs`.
  - Do the `pumpkin-util` part first: it needs only 6.3. The data pack loaders wait for 6.9, which edits the same files.
  - Add the `Custom` arm at `DynamicLootCondition`, `LootFunctionKind`, `DynamicLootEntryKind`, `LootNumberProvider`, `AdvancementTrigger` and the predicates. `LootNumberProvider` loses `Copy`.
  - Give each `pumpkin-util` arm a type-erased value with a manual `PartialEq`, and the parser a decode hook from `pumpkin-core`.
  - Cover `trigger_type`, `loot_function_type`, `loot_pool_entry_type`, `loot_condition_type`, `data_component_predicate_type`, `entity_sub_predicate_type`, `context_int_provider_type` and `context_float_provider_type`. The last two share the arm of `LootNumberProvider` and one trait.
  - Expose a trigger fire call to mods.
  - Run each decoder inside `guarded_call`, as the loot modifiers do: `DecoderRegistry::decode` lets a panic through. Read a number provider with `finite_value`.
  - Let the data pack loaders accept the mod types: the advancement loader checks a trigger against the vanilla names and `TRIGGER_TYPES`; the loot table, predicate, item modifier and slot source loaders check a `type` against the vanilla names and the decoder registry of the type.
  - Verify: requirement "Use sites call the decoded behaviour" of `neoforge-static-registries`.
- [ ] 6.37 Enchantment effect registries
  - Needs: 6.3, 6.36.
  - Files: `core/data/decoder_types.rs`, `core/data/datapack/enchantment_loader.rs`, `core/enchantment/`, `data/dynamic_enchantments.rs`, `tools/pumpkin-codegen/src/enchantments.rs`, `data/generated/enchantment.rs` (by codegen), `mods/enchantment_effects.rs` (new).
  - Add the decode path for `enchantment_effect_component_type` and `enchantment_entity_effect_type` next to the vanilla path. A file that names an unregistered type is skipped with a log line.
  - Leave each effect component that names a mod entry out of the `Display` form of the enchantment.
  - Verify: scenarios "A mod enchantment effect" and "A mod effect on a Display connection" of requirement "Enchantment effect registries" of `neoforge-static-registries`.

### Lane 3: world generation

The chain 6.25, 6.26, 6.28, 6.32, 6.55, 6.56 comes first. The section "The last world generation design pass" of design.md gives the decisions for 6.32 and 6.51 to 6.59. A line "Size" estimates the changed lines without generated files: S is up to 500, M up to 1500, L more. The commit of a task with a codegen change holds the generated files.

- [x] 6.25 Feature overlay
  - Needs: nothing.
  - Files: `core/server/mod.rs` (`load_datapacks`), `tools/pumpkin-codegen/src/placed_feature.rs`, `data/generated/placed_feature.rs` (by codegen), `data/dynamic_features.rs` (new), `world/generation/feature/mod_features.rs` (new), `world/generation/feature_order.rs`, `world/generation/feature/placed_features.rs`, `world/generation/proto_chunk.rs`, `world/generation/structure/structures/jigsaw.rs`, `core/block/blocks/grass_block.rs`, `tools/vanilla-oracle/FeatureOrderMod.java` (new), `tools/vanilla-oracle/record-feature-order.sh` (new), `tools/vanilla-oracle/README.md`, `world/generation/feature/testdata/neoforge_feature_order.txt` (new), `world/generation/feature/testdata/vanilla_feature_order.txt` (new).
  - First check that `cuboid`, `random_chance` and `randomly_selected` of #189 work on the 26.4.1 tree.
  - Record the `cargo bench -p pumpkin-world` baseline on master before the first edit.
  - Add the variant `Mod(u16)` to the generated enum `PlacedFeature` in the codegen. The frozen name list is in `data/dynamic_features.rs`, and `from_name` and `to_name` read it. `all_names` keeps the vanilla names.
  - Hold the mod features, the mod placed features and the per-biome feature lists in `mod_features.rs`. Let the lookups of `PLACED_FEATURES` fall through to it.
  - Hold one effective list per modified biome, with all its steps. Read it through one accessor at the four reader sites: `sort_features_per_step` and `select_features_for_dimension` of `feature_order.rs`, `BiomePlacementModifier` of `placed_features.rs`, and the bone meal flowers of `grass_block.rs`.
  - Keep the sort algorithm: it is the one of `FeatureSorter`. Sort the vanilla and the mod features together. Replace the `assert!` of a cycle with the vanilla error text and the biomes, found as `FeatureSorter` reduces its sources.
  - Add the oracle mod and its script `record-feature-order.sh`. Install the NeoForge `26.4.1.5-beta` server under `target/scratch/`. Record the order with `oracle:marker` and without it.
  - Add the test `feature_order_matches_neoforge_with_one_added_feature` to `feature_order.rs`. It sorts the vanilla biomes plus the added feature and compares each step, index and name with the capture. A second test compares the order without the feature.
  - Write the full name of a mod feature in the jigsaw piece save, where `jigsaw.rs` adds the prefix `minecraft:` today.
  - Freeze the overlay after the first `load_datapacks` call, which already runs before the world loop. Tasks 6.26 and 6.28 fill it from the packs.
  - Verify: requirement "Vanilla placement modifiers" of `neoforge-worldgen`.
  - Verify: requirements "Feature order", "Feature seed" and "Feature order cycle" of `neoforge-worldgen`.
  - Verify: scenario "A vanilla feature" of requirement "JSON is the registration contract" of `neoforge-worldgen`, with overlay entries built in code.
  - Verify: `cargo bench -p pumpkin-world` shows no significant regression against the baseline.
- [ ] 6.26 Runtime JSON reader and differential test
  - Needs: 6.8, 6.9, 6.25.
  - Files: `world/generation/feature/json_reader.rs` (new), `world/generation/structure/structures/jigsaw.rs`, `world/generation/structure/template/processor.rs`, the derives in `world/generation/feature/configured_features.rs`, `world/generation/feature/placed_features.rs` and `world/generation/feature/features/`, `core/data/datapack/worldgen_feature_loader.rs` (new), `core/data/datapack/mod.rs`, `mods/worldgen.rs` (new).
  - Start with the reader and the differential test: they need 6.8 and 6.25. The loader with its conditions waits for 6.9.
  - Add the reader in an IronPumpkin module of `pumpkin-world`, for the 12 feature types of design.md. Extend the parsers of `jigsaw.rs` and `processor.rs`.
  - Load `worldgen/feature` and `worldgen/placed_feature` of the enabled packs in `worldgen_feature_loader.rs`. Evaluate the conditions, collect the names of all files, then decode with the reader, because a selector names other placed features. Skip a file that does not decode or that names a skipped feature, and log it with the vanilla text. Fill the overlay of 6.25 before it freezes. Skip the files on a reload.
  - Freeze the names of the placed features first, then decode, then register the features and set the biome lists.
  - Add the variant `Feature::Mod` with the name of a feature of the overlay, and its arm in the `/place feature` command. A placed feature that names a mod feature keeps the name, because `BiomeGenerationSettings.getBoneMealFeatures` compares the feature with a tag.
  - Take the JSON values of mod code through `mods/worldgen.rs`, before the freeze of the content registry.
  - Derive `PartialEq` and `Debug` on the feature structs, one line per struct.
  - Copy the 26.4.1 datapack to the gitignored `assets/datapack/` of the worktree before the differential test. Check that `assets/datapack/data/minecraft/worldgen/feature/ice_crevasse.json` exists: only a 26.4 pack has it.
  - Verify: requirements "Startup load", "Runtime JSON reader", "Feature types of the reader" and "Differential test" of `neoforge-worldgen`.
  - Verify: a test registers a feature and a placed feature as JSON values in code, for the requirement "JSON is the registration contract" of `neoforge-worldgen`.
- [ ] 6.28 Biome modifiers
  - Needs: 6.3, 6.26.
  - Files: `world/generation/biome_modifiers.rs` (new), `core/data/datapack/biome_modifier_loader.rs` (new), `core/data/datapack/mod.rs`, `core/data/datapack/dynamic_registry_manager.rs` (the biome entries), `core/world/spawner/natural_spawner.rs`, `core/world/environment/mod.rs`, `core/world/environment/weather.rs` (the climate reads), `crates/pumpkin-util/src/biome.rs` (getters of `Weather`), `world/generation/generator/mod.rs` (`uniform_carvers`), `world/generation/carver/mod.rs`, `world/generation/surface/mod.rs`, `world/generation/surface/terrain.rs`, `world/generation/feature/features/freeze_top_layer.rs`, `world/generation/feature/features/lake.rs`, `mods/biome_modifiers.rs` (new).
  - Apply `add_features`, `remove_features`, `add_spawns` and `remove_spawns` as an overlay per biome. Freeze it before the first chunk.
  - Run the modifiers in the order of their file path with the ending `.json`, then of the namespace. `add_features` appends to the end of the step list.
  - Verify: the oracle capture of 6.25 matches when `oracle:marker` comes from a `neoforge:add_features` file.
  - Resolve a biome tag of a holder set from the generated members and the tag files of the enabled packs (`DatapackManager::get_tag_values`), with the merge rules of 6.41.
  - Add a decoder registry for the biome modifier types of mods. Use one trait for the four built-in types and the mod types: it receives the biome, the phase and the builder.
  - Give the builder the climate, the environment attributes, the special effects, the features, the carvers and the spawns. Hold the result per biome with one accessor per part. Use the accessors at the readers that design.md lists.
  - Write the changed climate, attributes and effects into the biome entry of the registry data, with the full content, for each connection.
  - Verify: requirements "Startup load", "Biome modifiers", "Biome modifier types", "Biome builder", "Changed biomes on the client" and "Order of biome modifiers" of `neoforge-worldgen`.
  - Verify: scenario "A mod ore" of requirement "JSON is the registration contract" of `neoforge-worldgen`.
  - Verify: requirement "Server-only content and cost" of `neoforge-worldgen`.
  - Verify: `cargo bench -p pumpkin-world` shows no significant regression without a biome modifier.
- [x] 6.31 The last world generation design pass
  - Needs: nothing.
  - Files: `openspec/changes/modded-gameplay-parity/design.md`, `tasks.md` and `specs/neoforge-worldgen/spec.md` of the same folder, `docs/neoforge-inventory/inventory.md`, `docs/neoforge-inventory/mapping-table.md`.
  - The section "The last world generation design pass" of design.md has the result: the engine change for every row, and the tasks 6.32 and 6.51 to 6.59.
  - Verify: requirement "The last design pass" of `neoforge-worldgen`.
- [ ] 6.32 Mod biomes at run time
  - Size: L.
  - Needs: 6.28, 6.31, 6.41, 6.45.
  - Files: `data/dynamic_biomes.rs` (new), `data/loaded_tags.rs`, `tools/pumpkin-codegen/src/biome.rs`, `data/generated/biome.rs` (by codegen), `world/biome/custom.rs`, `world/biome/mod.rs`, `world/chunk/format/mod.rs`, `world/generation/biome_reader.rs` (new), `world/generation/biome_modifiers.rs`, `world/generation/feature_order.rs`, `world/generation/generator/mod.rs`, `world/generation/generator/biome_finder.rs`, `world/generation/generator/flat.rs`, `world/generation/proto_chunk.rs` (the feature step), `core/data/datapack/worldgen_registry_loader.rs` (new), `core/data/datapack/mod.rs`, `core/data/datapack/dynamic_registry_manager.rs`, `core/net/java/login/known_packs.rs`, `core/command/argument_types/resource_key.rs`, `core/command/commands/locate.rs`, `crates/pumpkin-command/src/argument_types/resource_or_tag.rs`, `mods/data_maps/consumers.rs`, `crates/pumpkin-plugin-host/src/world.rs`, `mods/worldgen_biomes.rs` (new).
  - Create `worldgen_registry_loader.rs` with the name pass, the order of the kinds and the freeze of design.md. Call it once from `load_all_hooked_with_dimensions`, after the mod data pack registries and before the feature overlay freezes. Log each ignored `minecraft` file once.
  - Read the biome files of mods with the full content of the 26.4.1 form. Take the JSON values of mod code through `mods/worldgen_biomes.rs`. Leak the values at the freeze.
  - Let `Biome::from_id` and `Biome::from_name` fall through to the table in the codegen. Give the table and `apply_custom_registries` one list, so the ids agree. Fail the freeze above 256 biomes with `RegistryError::RangeExceeded`. Keep the ids on a reload.
  - Add `Biome::full_name()`. Use it at each site that writes `minecraft:` in front of `registry_id`. Pass the full name at each site that looks a biome up by `id.path()`.
  - Resolve a mod biome in a biome tag. Read the spawn costs of a mod biome through the accessor of 6.28.
  - Take the feature order from the generator. Compute it from the possible biomes for a biome source with other biomes than the three vanilla lists.
  - Leave an attribute that names a mod sound event or a mod particle out of the biome and the dimension type entries for a `Display` connection.
  - Verify: requirements "Mod biomes", "Biome ids", "Mod biomes on the client" and "Biomes of an absent mod" of `neoforge-worldgen`.
  - Verify: scenario "A replaced biome file" of requirement "Vanilla content of a data pack" of `neoforge-worldgen`.
  - Verify: a differential test reads each vanilla biome file and compares it with the generated biome.
  - Verify: requirement "Generation without mods" of `neoforge-worldgen`.
- [ ] 6.51 Carver lists per biome and mod carver types
  - Size: M.
  - Needs: 6.3, 6.28, 6.32.
  - Files: `world/generation/carver/mod.rs`, `world/generation/carver/mod_carver.rs` (new), `world/generation/carver/json_reader.rs` (new), `world/generation/carver/biome_cache.rs` (new), `world/generation/generator/mod.rs` (`uniform_carvers`), `world/generation/biome_modifiers.rs`, `data/dynamic_carvers.rs` (new), `tools/pumpkin-codegen/src/carver.rs`, `data/generated/carver.rs` (by codegen), `core/data/datapack/worldgen_registry_loader.rs`, `crates/pumpkin-world/benches/chunk_gen.rs`, `mods/carvers.rs` (new).
  - Compare the effective carver lists of the possible biomes by content. Keep `uniform_carvers` when all are equal.
  - Add the cache of 4096 `AtomicU64` slots for a generator with different lists only. Test it against the sampled biome with two positions that share a slot.
  - Add the variant `Mod(u16)` to `CarverAdditionalConfig` and the trait `ModCarver` with `is_start_chunk` and `carve`. Register the types in a decoder registry.
  - Read carver files of the types `minecraft:cave` and `minecraft:canyon` and of the mod types.
  - Add `neoforge:add_carvers` and `neoforge:remove_carvers` to the built-in biome modifier types.
  - Verify: requirements "Carver lists per biome" and "Mod carvers" of `neoforge-worldgen`.
  - Verify: a differential test compares each vanilla carver file with the generated carver.
  - Verify: the bench `carvers_generation_two_lists` exists, and requirement "Generation without mods" of `neoforge-worldgen` holds.
- [ ] 6.52 Mod dimensions
  - Size: L.
  - Needs: 6.32.
  - Files: `tools/pumpkin-codegen/src/dimension.rs`, `data/generated/dimension.rs` (by codegen), `data/dynamic_dimensions.rs` (new), `crates/pumpkin-protocol/src/java/client/play/login.rs`, `player_spawn_data.rs` of the same folder, `core/data/datapack/dimension_type.rs`, `core/data/datapack/mod.rs` (`resolve_dimensions`), `core/data/datapack/worldgen_registry_loader.rs`, `core/server/mod.rs`, `core/server/mod_dimensions.rs` (new), `core/block/blocks/fire/fire.rs` (the infiniburn tag), `world/level.rs` (`configured_generator`), `world/world_info/data_files.rs`, `mods/dimensions.rs` (new).
  - Split the network id of the type from the identity: `id` (`u16`), `type_id` and `type_name`. Write `type_id` in the login and the respawn packets. Test two dimensions of one type: they are not equal.
  - Let `Dimension::from_name` fall through to the table of the mod dimensions.
  - Load the dimension files and the dimension types of mods. Open each mod dimension at the start with the generators `minecraft:flat` and `minecraft:noise`. The pack wins over `world_gen_settings.dat`.
  - Treat an unknown generator type, biome source, biome or noise settings name as an error. Log it and do not open the dimension.
  - Add the function that creates a dimension at run time. Save it in `world_gen_settings.dat` before its first chunk generates.
  - Verify: requirements "Mod dimensions", "Dimension identity", "Dimensions at run time" and "Dimensions of an absent mod" of `neoforge-worldgen`.
  - Verify: the section "Migration" of design.md (dimensions).
- [ ] 6.53 Mod chunk generators and biome sources
  - Size: M.
  - Needs: 6.3, 6.45, 6.52.
  - Files: `world/generation/mod_generators.rs` (new), `world/biome/mod.rs` (`ActiveBiomeSupplier`), `world/world_info/mod.rs` (`BiomeSource`), `world/generation/generator/mod.rs`, `core/server/mod_dimensions.rs`, `mods/chunk_generators.rs` (new).
  - Add a decoder registry for the chunk generators. A decoder returns an `Arc<dyn CustomChunkGenerator>`.
  - Add a decoder registry for the biome sources, with the trait `ModBiomeSource`, and the arm `Mod` of `ActiveBiomeSupplier`.
  - Keep the fields of an unknown generator or biome source type when the settings are saved.
  - Verify: requirements "Mod chunk generators" and "Mod biome sources" of `neoforge-worldgen`.
- [ ] 6.54 Noise settings and density functions at run time
  - Size: L.
  - Needs: 6.3, 6.45, 6.53.
  - Files: `world/generation/noise/router/json_reader.rs` (new), `world/generation/noise/router/mod_function.rs` (new), `world/generation/noise/router/proto_noise_router.rs`, `chunk_noise_router.rs` of the same folder, `world/generation/surface/json_reader.rs` (new), `world/generation/generator/mod.rs` (`new_with_all_settings`), `tools/pumpkin-codegen/src/noise_router.rs`, `data/generated/noise_router.rs` (by codegen), the derives in the codegen of `noise_settings.rs` and `material_rule.rs` with their generated files, `data/dynamic_noise.rs` (new), `core/data/datapack/worldgen_registry_loader.rs`, `mods/density_functions.rs` (new).
  - Start with the reader and its differential test: they need only the generated values.
  - Build `BaseNoiseRouters`, `NoiseSettings` and `MaterialRule` from the JSON, in the component order of the codegen.
  - Add the component `Mod` with the trait `ModDensityFunction` and a decoder registry.
  - Reject an unknown noise name and an unknown material rule type.
  - Verify: requirements "Noise settings and density functions" and "Mod density functions" of `neoforge-worldgen`.
  - Verify: the differential test compares each vanilla noise settings file with the generated values, and the samples at 1000 positions bit for bit.
  - Verify: requirement "Generation without mods" of `neoforge-worldgen`.
- [ ] 6.55 Mod structures and structure sets
  - Size: L.
  - Needs: 6.26, 6.32.
  - Files: `tools/pumpkin-codegen/src/structures.rs`, `data/generated/structures.rs` (by codegen), `data/dynamic_structures.rs` (new), `data/loaded_tags.rs`, `world/generation/structure/json_reader.rs` (new), `world/generation/structure/mod.rs`, `start.rs`, `placement.rs` and `structures/jigsaw.rs` of the same folder, `world/generation/proto_chunk.rs`, `world/generation/proto_chunk_ironpumpkin.rs`, `world/generation/proto_chunk_test/structure_saves.rs`, `world/generation/generator/mod.rs`, `world/generation/generator/structure_finder.rs`, `core/command/commands/locate.rs`, `core/command/commands/place.rs`, `core/entity/passive/dolphin/goals.rs`, `core/world/map.rs`, `crates/pumpkin-command/src/argument_types/registry_id.rs`, `resource_or_tag.rs` of the same folder, `core/data/datapack/worldgen_registry_loader.rs`, `mods/structures.rs` (new).
  - Add the variant `Mod(u16)` to `StructureKeys` and `full_name()`, and let `from_name`, `to_name` and `Structure::get` fall through to the overlay.
  - Add `StructureSet::all()` and use it at each site that reads `ALL` or `NAMES`. Keep the indices of the vanilla sets.
  - Read structures of the type `minecraft:jigsaw` and sets with `minecraft:random_spread`. Accept a biome id, a list and a tag in `biomes`.
  - Sort the structures of a step by the file path with `.json`, then by the namespace.
  - Write the full name in `starts` and `References`.
  - Accept mod names in `/locate`, `/place`, the structure tags and the suggestions. Compare the full name, so `examplemod:igloo` is not the igloo.
  - Verify: requirements "Mod structures", "Structure order" and "Structure save keys" of `neoforge-worldgen`.
  - Verify: scenario "Unknown structure data" of requirement "The last design pass" of `neoforge-worldgen`, in `structure_saves.rs`: save with the mod, load without it, save, load with it.
  - Verify: a differential test compares each vanilla jigsaw structure and each vanilla `random_spread` set with the generated values.
  - Verify: requirement "Generation without mods" of `neoforge-worldgen`.
- [ ] 6.56 Mod structure types, pieces and placements
  - Size: M.
  - Needs: 6.27, 6.55.
  - Files: `world/generation/structure/mod_types.rs` (new), `world/generation/structure/mod.rs`, `piece.rs`, `placement.rs` and `structures/mod.rs` of the same folder, `world/generation/proto_chunk.rs` (`structure_references_in_chunk`), `world/generation/generator/structure_finder.rs`, `core/command/commands/locate.rs`, `tools/pumpkin-codegen/src/structures.rs`, `data/generated/structures.rs` (by codegen), `mods/structure_types.rs` (new).
  - Add one enum arm that calls a trait object for `structure_type`, `structure_piece` and `structure_placement`, with one decoder registry for the types and one for the placements.
  - Show the world to a piece through the facade over `GenerationCache` of 6.27.
  - State in the documentation that a structure type gives the same pieces for the same seed, position and terrain.
  - Ask a mod placement for each of the 17 x 17 chunks around a chunk, only for a set with such a placement.
  - Verify: requirements "Mod structure types", "Mod structure pieces" and "Mod structure placements" of `neoforge-worldgen`.
- [ ] 6.57 Mod structure processors and pool elements
  - Size: S.
  - Needs: 6.27, 6.55.
  - Files: `world/generation/structure/template/processor.rs`, `world/generation/structure/template/mod_processor.rs` (new), `world/generation/structure/structures/jigsaw.rs`, `world/generation/structure/structures/mod_pool_element.rs` (new), `mods/structure_processors.rs` (new).
  - Add the arm `Mod` to `StructureProcessor` and to `PoolElementKind`, each with a decoder registry. Show the world to both through the facade of 6.27.
  - Verify: requirement "Mod processors and pool elements" of `neoforge-worldgen`.
- [ ] 6.58 Structure modifiers
  - Size: M.
  - Needs: 6.28, 6.55.
  - Files: `world/generation/structure_modifiers.rs` (new), `data/dynamic_structures.rs`, `core/data/datapack/worldgen_registry_loader.rs`, `core/world/spawner/natural_spawner.rs` (`structure_spawn_override_at`), `mods/structure_modifiers.rs` (new).
  - Add the trait, the builder and the decoder registry, with the built-in types `neoforge:add_spawns`, `neoforge:remove_spawns` and `neoforge:clear_spawns`.
  - Run the phases after the biome modifiers. Hold one effective structure per changed structure and return it from `Structure::get`.
  - Read the fortress override through `Structure::get`.
  - Verify: requirements "Structure modifiers" and "Structure modifier types" of `neoforge-worldgen`.
- [ ] 6.59 Replaced vanilla features
  - Size: S.
  - Needs: 6.26.
  - Files: `core/data/datapack/worldgen_feature_loader.rs`, `world/generation/feature/mod_features.rs`, `world/generation/feature/placed_features.rs`.
  - Load a `minecraft` file of `worldgen/feature` and `worldgen/placed_feature` that is not from the vanilla pack as the new value of that key. Replace the feature in each placed feature that names it. Keep the index of the placed feature.
  - Check one flag in the lookup when no file replaces a feature.
  - Verify: scenario "A replaced feature" of requirement "Vanilla content of a data pack" of `neoforge-worldgen`.
  - Verify: requirement "Generation without mods" of `neoforge-worldgen`.
- [ ] 6.27 Mod world generation types
  - Needs: 6.3, 6.26.
  - Files: `world/generation/mod_types.rs` (new), `world/generation/feature/configured_features.rs`, `world/generation/feature/placed_features.rs`, `world/generation/feature/json_reader.rs`, `world/generation/feature/features/tree/`, `world/generation/rule/mod.rs`, `world/generation/height_provider.rs`, `world/generation/block_state_provider.rs`, `crates/pumpkin-util/src/math/int_provider.rs`, `mods/worldgen_types.rs` (new).
  - Add one enum arm that calls a trait object for each of the nine registries of the requirement. The registry of rule tests has the name `rule_test_type`.
  - Pass the world to the traits through an object-safe facade over `GenerationCache`.
  - Verify: requirement "Mod types with a trait object" of `neoforge-worldgen`.

### Lane 4: tasks outside the chains

The order is the start order. 6.3 comes early, because 6.9 needs it.

- [x] 6.17 Shared flow code
  - Needs: nothing.
  - Files: `core/block/fluid/mod.rs`, `core/block/fluid/flowing_trait.rs`, `core/block/fluid/water.rs`, `core/block/fluid/lava.rs`.
  - Add `can_be_replaced_with` to `FluidBehaviour`. It receives the state of the fluid in the target position, the world, the position, the incoming fluid and the direction. The state is an `Option<FlowingFluidProperties>`, and `None` is the empty fluid, which each fluid can replace. Give water and lava the vanilla rules of `WaterFluid` and `LavaFluid`.
  - Call it in `try_flow` as a part of the condition for the downward flow, and in `flow_to_sides` before `spread_to`. A refusal downward continues with the sides, as in vanilla.
  - Verify: requirement "Shared flow code" of `neoforge-fluids`, with a `FluidBehaviour` of the test module that is not water.
  - Verify: the water and lava flow tests give the vanilla results.
- [x] 6.3 Decoder registries
  - Needs: nothing.
  - Files: `crates/pumpkin-util/src/decoder_registry.rs` (new), `crates/pumpkin-util/src/lib.rs`, `core/world/loot/modifiers.rs` (`LootModifierTypes`), `core/data/decoder_types.rs` (new), `mods/decoders.rs` (new).
  - The issue fixes the method, the context type and the result type of the eight traits before the start.
  - Add a generic `DecoderRegistry<T>` in `pumpkin-util`. Move `LootModifierTypes` onto it.
  - Reject a duplicate name and the `minecraft` namespace. Close the registry at the freeze. A later call fails with `RegistrationClosed`, the frozen-registry error of the specs, which `LootModifierError` has today.
  - Add the eight registries of task 6.14 in `core/data/decoder_types.rs`, with the traits that mods implement. Each trait takes the full `pumpkin-core` context. Do not change a use site.
  - Verify: requirements "Decoder registries" and "Decoder registries are server-only" of `neoforge-static-registries`.
- [ ] 6.47 Fluid resources with components
  - Needs: nothing.
  - Files: `data/fluid_resource.rs` (new), `data/item_stack/mod.rs` (the patch functions), `data/data_component_impl/hash_ops.rs` (the patch hash), `mods/transfer/mod.rs`, `mods/transfer/handlers.rs`, `mods/capabilities/mod.rs`.
  - Move `FluidResource` to `pumpkin-data` and re-export it from `mods/transfer/mod.rs`. Add the two component fields of `ItemStack`, the functions of design.md and the NBT form with `id` and `components`.
  - Turn the read, write, compare and hash code of an `ItemStack` patch into functions over the two fields. Use them for both types. Do not change the behaviour of `ItemStack`.
  - Keep the components in `FluidStacksResourceHandler`. It has no save today, so add `write_nbt` and `read_nbt` with `id`, `amount` and `components`.
  - Read a stack with an unknown fluid id as an inactive record, and write it back unchanged. Keep a component that does not read in the `Unread` part, as `ItemStack` does. The section "Fluid resources" of design.md gives the rules.
  - Adapt the users that design.md lists: `FluidResource` loses `Copy`.
  - Do not change a WIT file.
  - Verify: requirement "Fluid resources with components" of `neoforge-fluids`, except the calls of the behaviour methods, which 6.19 and 6.20 add.
  - Verify: requirement "Saved fluid stacks" of `neoforge-fluids`.
  - Verify: a test per case of an unknown fluid id, of `minecraft:milk` without `enable_milk()`, and of an unknown component.
  - Verify: the `ItemStack` tests of `pumpkin-data` and `pumpkin-protocol` pass without a change.
- [ ] 6.16 Chunk tickets per mod
  - Needs: nothing.
  - Files: `core/world/forced_chunk_owners.rs` (new), `core/world/mod.rs` (`count_natural_spawn_chunks`, `copy_forced_chunks`, the forced chunk functions), `core/world/chunks/active_chunks.rs`, `world/world_info/data_files.rs` (`write_forced_chunks`), `mods/tickets.rs` (new).
  - Add an owner store that records the mod owner of each forced chunk. Save it under `neo_ticket_data`, in the `OwnedChunks` form of the spec.
  - Copy the owners and the forced chunks in one `SaveJob`, so both come from one tick, and write them in one file write.
  - Follow the load order that design.md gives: set aside the raw entry of a controller that is not registered, with the warning of the spec, and write it back unchanged at each save; then the callbacks; then the activation.
  - Add `RegisterTicketControllersEvent`, the three owner kinds, the `forceNaturalSpawning` flag and the validation callback.
  - Fill `World::forced_natural_spawning_chunks` from the owner store. `collect_spawning_chunks` reads it already. Add its chunks to `count_natural_spawn_chunks`.
  - Keep a mod ticket out of `/forceload`: `remove` keeps it, and `query` does not list it.
  - Verify: requirement "Vanilla forced chunks save" of `neoforge-chunk-tickets` (#190).
  - Verify: requirements "Register a ticket controller", "Force a chunk", "Save and load", "Tickets of an absent mod", "Validation callback" and "Tickets are server-only" of `neoforge-chunk-tickets`.
  - Verify: the section "Migration" of design.md (tickets).
- [ ] 6.6 Item abilities
  - Needs: nothing.
  - Files: `core/item/abilities.rs` (new), `mods/abilities.rs` (new), `core/plugin/api/events/level/block.rs` (the ability names), and the call sites `core/world/loot/mod.rs`, `core/world/loot/generation.rs`, `core/world/loot/modifiers.rs`, `core/plugin/level_events.rs` (`tool_modification`), `core/entity/combat.rs` (the sweep), `core/entity/mod.rs`, `core/entity/passive/armadillo.rs`, `core/entity/decoration/leash_knot.rs`, `core/entity/projectile/fishing_bobber.rs`, `core/block/blocks/redstone/tripwire.rs`, `core/block/blocks/campfire.rs`, `core/block/blocks/beehive.rs`, `core/block/blocks/pumpkin.rs`.
  - Add one `can_perform_action` function with the vanilla answers. `ItemAbility` wraps the string constants of `block.rs`. `spyglass_scope` gets its answer and no caller.
  - Replace the vanilla item checks at the call sites. `ignition.rs` and `shears.rs` check no item: they call `tool_modification`, which asks the ability.
  - Ask `fishing_rod_cast` for the item of each hand in `fishing_bobber.rs`, where the code compares with `Item::FISHING_ROD`.
  - Keep `mooshroom.rs`, `copper_golem.rs`, `sheep.rs`, `snow_golem.rs`, `bogged.rs` and `sulfur_cube.rs` as they are.
  - Verify: requirement "Item abilities" of `neoforge-static-registries`.
  - Verify: a test per call site.
- [ ] 6.7 Special plantables and farmland water
  - Needs: nothing.
  - Files: `core/entity/ai/brain/behavior/work/harvest_farmland.rs`, `core/entity/passive/villager/mod.rs`, `core/block/blocks/farmland.rs` (`is_water_nearby`), `core/world/farmland_water.rs` (new), `core/world/mod.rs` (one field, one unload call), `mods/farming.rs` (new).
  - Add a plantable trait object on the item. Ask it in the loop over the seeds of `plant_seed`, next to `Block::from_item_id`, and call `can_place_plant_at` before `spawn_plant`, as the patch of `HarvestFarmland` does.
  - Take one item from the inventory of the farmer, then call `spawn_plant`. Put the item back when the plantable refuses. Hold no inventory lock during the call.
  - Ask the plantable in the pickup check of the villager, for a profession with a secondary site in `neoforge:villager_farmlands`.
  - Add the water ticket store as a field of `World`, keyed by chunk. Put a box ticket in the list of each chunk it touches. Remove it when its master chunk unloads, next to `attachments.unload_chunk`. Read the store in `is_water_nearby`.
  - Verify: requirements "Special plantables", "Planting takes the item first" and "Farmland water tickets" of `neoforge-static-registries`.
  - Verify: a test that the number of plants and items stays correct when the plantable accepts and when it refuses.
- [ ] 6.5 Mod menu types and data slots
  - Needs: 6.2.
  - Files: `data/dynamic_ids.rs` (one entry), `inventory/screen_handler.rs`, `inventory/sync_handler.rs`, the test players in `inventory/anvil/anvil_screen_handler.rs`, `inventory/crafting/crafting_screen_handler.rs`, `inventory/merchant/merchant_screen_handler.rs`, `inventory/player/player_screen_handler.rs` and `inventory/crafter_screen_handler.rs`, `core/entity/player.rs` (`open_handled_screen`, `open_handled_screen_direct`, the click handler, `enqueue_property_packet`), `core/net/bedrock/play/item_stack_request.rs`, `core/plugin/api/gui.rs`, `core/plugin/api/events/inventory/inventory_open.rs`, `crates/pumpkin-protocol/src/java/neoforge/menus.rs` (new), `mods/menus/`.
  - Register a menu type as an id table entry and give it to the `minecraft:menu` row after the 26 vanilla types.
  - Add a second field for the mod menu type id to `ScreenHandlerBehaviour`.
  - Add `ScreenHandler::is_player_inventory()`, true when both type fields are `None`. Use it at each check of `window_type().is_none()`: seven in `screen_handler.rs`, one in the click handler of `player.rs`, three in `item_stack_request.rs`.
  - Add a `MenuError` variant that names the menu type, for a `Display` connection. Check it before the open menu closes.
  - Follow the open order of design.md. Add the field `menu_type: Option<u16>` to `InventoryOpenEvent`. The open of a mount screen passes `None` for both types.
  - Add `write_client_side_data` to `ScreenHandlerFactory` and to `MenuLogic`, both with an empty default. `Factory` in `mods/menus/mod.rs` keeps the logic after `create_screen_handler` and forwards the call. Call the method with no lock of the player or of the handler held. Keep the signature of `open_menu`.
  - Send `neoforge:advanced_open_screen` when the method wrote at least one byte, else the vanilla open packet.
  - Change `InventoryPlayer::enqueue_property_packet` to `enqueue_property(sync_id: u8, property: i16, value: i32, window_type: Option<WindowType>)`. The implementation in `player.rs` builds the packet and sends `neoforge:advanced_container_set_data` to a client with the channel.
  - Verify: requirements "Register a menu type", "Open a menu of a mod menu type", "A mod menu is not the player inventory", "No layout limit for mod menu types", "Extra data" and "Advanced open packet" of `neoforge-menu-types`.
  - Verify: requirements "Policy for Display connections", "32-bit data slots" and "Menu logic for a mod menu type" of `neoforge-menu-types`.
  - Verify: byte tests of `advanced_open_screen` and `advanced_container_set_data` against the decompiled stream codecs.
- [ ] 6.15 Mod game rules
  - Needs: 6.2.
  - Files: `data/dynamic_ids.rs` (one entry), `data/dynamic_game_rules.rs` (new), `world/world_info/mod.rs` (`LevelData`), `world/world_info/data_files.rs`, `world/world_info/anvil.rs` (the callers of the read and the write), `core/world/info.rs` (`get_game_rule`, `set_game_rule`), `core/command/commands/gamerule.rs`, `core/net/java/play/client_command.rs`, `core/net/java/play/set_game_rule.rs`, `crates/pumpkin-protocol/src/java/client/play/game_rule_values.rs`, `crates/pumpkin-protocol/src/java/server/play/set_game_rule.rs`, `core/plugin/api/events/level/game_rule.rs`, `core/plugin/level_events.rs`, `crates/pumpkin-wasm-host/src/events/mod.rs` (`handle_dyn`), `crates/pumpkin-wasm-host/src/events/neoforge.rs`, `mods/game_rules.rs` (new).
  - Add a side table of mod rules with a typed handle.
  - Hold the values in `LevelData`, as a map from the name to the saved value next to `game_rules`. `read_game_rules` returns the vanilla registry and this map.
  - Add only the registered mod rules to the read and the write, under `modid:rule` keys. `write_game_rules` already keeps a key with no registered rule. A mod value with a wrong type or out of its range takes the `rejected` path of `parse_game_rules`. That path copies the file before a write.
  - Extend the `/gamerule` command and the values packet. Leave mod rules out for a `Display` connection.
  - Give the mod rules to the `minecraft:game_rule` row. Accept the id of a mod rule in the packet `set_game_rule` from a `Real` connection. Each other id outside the vanilla rules fails the decode, as the test `rejects_unknown_registry_id` says today.
  - Change the field `rule` of `GameRuleChangedEvent` to `ChangedRule { Vanilla(GameRule), Mod(ModGameRuleId) }`. Return in `handle_dyn` before the guest call when the rule is `Mod`.
  - Verify: requirements "Register a mod game rule", "The gamerule command", "Save and load", "Client values", "Set a rule from the client", "Change event", "Scope rule" and "Vanilla rules keep their interface" of `neoforge-game-rules`.
  - Verify: the section "Migration" of design.md (game rules).
- [ ] 6.43 Dispense behaviours
  - Needs: 6.3.
  - Files: `core/block/blocks/redstone/dispenser.rs`, `core/block/dispense_types.rs` (new), `core/data/datapack/dispense_behavior_loader.rs` (new), `core/data/datapack/mod.rs`, `core/data/datapack/dynamic_registry_loader.rs` (one row), `core/data/datapack/dynamic_registry_manager.rs`, `core/net/java/login/known_packs.rs`, `mods/dispense.rs` (new).
  - Add the decoder registry `dispense_behavior_type` with the trait and the vanilla defaults of design.md. Add the built-in entry `neoforge:fluid_container` over the fluid item capability.
  - Load the directory `dispense_behavior` of the packs at startup. Decode the 24 vanilla types to `DispenseBehaviorKind` with their values.
  - Ask the loaded table before the generated table in `run_behaviors`.
  - Give `execute` of a mod type the one item that `dispense` took from the slot, and the inventory without it. Put the stack of a success into the slot, then into the inventory, then eject it. Put the item back unchanged when no behaviour uses it. Do not use the count compare of the vanilla path for a mod type.
  - Give a mod item with no component the behaviour `minecraft:default`.
  - Replace a behaviour of a mod type by `minecraft:drop_item` in the registry data of a `Display` connection. `known_packs.rs` sends the registry data, so it passes the connection mode to the encoder.
  - Skip a file that does not decode or that names an unknown type, and log it with the vanilla text. When 6.9 is done, evaluate the conditions first; else 6.9 adds that call.
  - Verify: a test with counts 1 and 2 that the total of items stays correct, for a behaviour that drops the item, one that returns another item, and one that returns continue.
  - Verify: a test decodes the registry data of a `Display` connection against the 24 vanilla types.
  - Verify: requirements "Dispense behaviour types", "Dispense behaviour contract", "Dispense behaviour results", "Dispense sounds and animation", "Dispense behaviour data" and "Dispense behaviours on a Display connection" of `neoforge-static-registries`.
- [ ] 6.12 `command_argument_type`
  - Needs: 6.2.
  - Files: `data/dynamic_ids.rs` (one entry), `crates/pumpkin-protocol/src/java/client/play/commands.rs`, `crates/pumpkin-command/src/argument_types/argument_type.rs`, `core/command/client_suggestions.rs`, `mods/command_arguments.rs` (new).
  - Register a mod argument type as an id table entry, with an encoder for its stream form. Give it to the `command_argument_type` row, after the built-in names that include `neoforge:modid`.
  - Add the arm `Mod { id: u16, data: Box<[u8]> }` to the protocol enum `ArgumentType`.
  - Leave its nodes and each node below them out of the command tree for a `Display` connection. Number the remaining nodes again for the children and the redirects. Drop a redirect to a node that is left out.
  - Send a suggestion provider of a mod as `minecraft:ask_server`, as the server does today, with a test. Add no `command_suggestion_type` entry. The test closes the inventory row of that registry.
  - Verify: requirements "Command argument types" and "Command argument type row" of `neoforge-extension-hooks`.
  - Verify: a NeoForge capture for the names and order of the row.
- [ ] 6.44 Block sound sets of mod blocks
  - Needs: nothing.
  - Files: `data/dynamic.rs` (`BlockDefinition`, the state loop), `data/block_state.rs` (`get_sound_type`), `data/dynamic_sounds.rs` (new), `tools/pumpkin-codegen/src/block.rs`, `data/generated/block.rs` (by codegen), `core/data/datapack/dynamic_registry_manager.rs`, `mods/registration.rs`, and the readers of `SoundType`: `core/block/blocks/honey.rs`, `core/entity/mod.rs`, `core/entity/living.rs`, `core/entity/player.rs`, `core/entity/passive/abstract_horse.rs`, `core/entity/passive/horse.rs`.
  - Add an optional sound set key to `BlockDefinition`. Keep the copy from the display state when it is absent.
  - Give each mod set an index after the generated table. Fill the table from the loaded registry before the first world loads.
  - Turn the five sound fields of `SoundType` into `Option<IdOr<SoundEvent>>`. Write `IdOr::Id` in the codegen for the vanilla table. Decode a mod sound and an inline sound with its range as `IdOr::Value`. Play through `play_sound_event_fine` and `play_sound_event_expect` at the readers.
  - Fail the freeze above 255 sets. Skip a set that does not decode or that names a sound with no registry entry. After the pack load, log each block whose set is missing and leave it silent.
  - Verify: requirements "Block sound sets" and "Sounds of a sound set" of `neoforge-static-registries`.
- [ ] 6.13 Mod-defined registries
  - Needs: 6.2, 6.3.
  - Files: `mods/custom_registry.rs` (new), `mods/registry.rs`, `mods/registration.rs`, `data/dynamic_ids.rs` (the rows of mod-defined registries).
  - Add `CustomRegistry<T>` to `ironpumpkin-mods` for `NewRegistryEvent#create(RegistryBuilder)`. Freeze it with the other mod registries.
  - Add a sync row for each registry with `sync(true)`, also for an empty one, in registration order after the rows of NeoForge. Let `CustomRegistry::id_of` give the id of the row.
  - Run an add callback per entry and a bake callback once after the freeze.
  - Verify: requirements "Mod-defined registries", "Synced mod-defined registries" and "Registry callbacks" of `neoforge-static-registries`.
  - Verify: the headless client reads the row of a test mod registry.
- [ ] 6.48 Custom holder sets
  - Needs: 6.2, 6.41.
  - Files: `core/data/datapack/holder_sets.rs` (new), `data/dynamic_ids.rs` (the row `neoforge:holder_set_type`), `data/holder_set_types.rs` (new), `data/data_component_impl/mod.rs` (`IDSet`), `data/data_component_impl/combat.rs`, `data/data_component_impl/hash_ops.rs`, `data/data_component_impl/basic.rs`, `data/data_component_impl/item_predicate.rs`, `data/data_component_impl/adventure_predicate.rs`, `data/data_component_impl/food.rs`, `inventory/player/player_screen_handler.rs`, `inventory/loom_screen_handler.rs`, `data/item_stack/mod.rs`, `crates/pumpkin-protocol/src/codec/data_component.rs`, `crates/pumpkin-protocol/tests/content_ids_network.rs`, `core/block/blocks/redstone/dispenser.rs`, `core/entity/living.rs`, `core/entity/mob/equipment.rs`, `core/block/entities/beacon.rs`, `mods/holder_sets.rs` (new).
  - Register a holder set type as an id table entry, with a decoder for data files and a stream codec. Add the built-in types `neoforge:any`, `neoforge:and`, `neoforge:or` and `neoforge:not` with the ids 0 to 3.
  - Add the variant `Custom` to `IDSet`. Let each match on `IDSet` call one `contains` function.
  - Write and read `-1 - id` and the data of the type on a `Real` connection. Write the direct member list on a `Display` connection.
  - Verify: requirements "Holder set types" and "Custom holder sets on the wire" of `neoforge-static-registries`.
  - Verify: a byte test of each built-in type against the stream codecs of NeoForge.
- [ ] 6.49 Mod point of interest types and the tags of id table registries
  - Needs: 6.2, 6.41.
  - Files: `data/dynamic_ids.rs` (one entry), `data/poi_type_id.rs` (new), `data/loaded_tags.rs`, `world/poi/record.rs`, `world/poi/mod.rs`, `world/poi/ironpumpkin_tests.rs`, `core/content/poi.rs`, `core/world/poi/poi_scan.rs`, `core/world/mod.rs`, `core/world/spawner/cat_spawner.rs`, `core/world/spawner/wandering_trader_spawner.rs`, `core/world/environment/weather.rs`, `core/entity/ai/brain/behavior/crisis/locate_hiding_place.rs`, `core/entity/ai/brain/behavior/interact/villager_make_love.rs`, `core/entity/ai/brain/behavior/job_site/acquire_poi.rs`, `poi_competitor_scan.rs`, `validate_nearby_poi.rs` and `yield_job_site.rs` of the same folder, `core/entity/ai/brain/behavior/poi_walk/release_poi.rs`, `core/entity/ai/brain/behavior/poi_walk/set_closest_home_as_walk_target.rs`, `core/entity/ai/brain/behavior/villager_effects_tests.rs`, `core/entity/ai/brain/sensing/nearest_bed.rs`, `core/entity/ai/goal/move_through_village.rs`, `core/entity/passive/villager/ai.rs`, `mods/registration.rs` (`ExtendPoiTypesEvent`), `mods/id_entries.rs`.
  - Add `PoiTypeId(u16)` with `From<PoiType>`, `max_tickets()` and `valid_range()`. `PoiRecord.poi_type` and the predicates of the queries take it.
  - Keep the store as it is: `PoiEntry` holds the name. `poi_type_string` adds the prefix `minecraft:` to each name today, so it takes the full name of a mod type.
  - Register a type with its block states, `max_tickets` and `valid_range`. `poi_type_for_state` returns a `PoiTypeId`, and `ExtendPoiTypesEvent` accepts a mod type.
  - Give the mod types to the `minecraft:point_of_interest_type` row.
  - Let the name lookup of the tag table accept the entries of the id table. Then the tags packet has the mod point of interest types and the mod potions for a `Real` connection only.
  - Verify: requirement "Point of interest types" of `neoforge-static-registries`.
  - Verify: scenario "A tag on a Display connection" of requirement "Policy of id table registries" of `neoforge-static-registries`.
  - Verify: scenario "An unknown POI type" of requirement "Saves keep mod entries by name" of `neoforge-static-registries`.
  - Verify: the section "Migration" of design.md (POI records).
- [ ] 6.45 Mod datapack registries
  - Needs: 6.9, 6.13.
  - Files: `core/data/datapack/mod_registry_loader.rs` (new), `core/data/datapack/mod.rs`, `core/data/datapack/dynamic_registry_manager.rs`, `core/net/java/login/known_packs.rs`, `mods/datapack_registry.rs` (new).
  - Let a mod define a datapack registry with a name, a decoder and an optional network encoder before the freeze, for `NewDatapackRegistryEvent`.
  - Load its files at startup after the vanilla dynamic registries, with the conditions of 6.9. Keep the entries on a reload. Skip a file that does not decode and log it with the vanilla text.
  - Send the entries of a registry with a network encoder in the registry data of a `Real` connection only. Send each loaded entry with its full content and no skipped entry.
  - Verify: requirements "Mod datapack registries" and "Sync of mod datapack registries" of `neoforge-static-registries`.
- [ ] 6.29 Extension interface hooks, first group
  - Needs: 6.1, 6.4, 6.44.
  - Files: `core/hooks/` (new), the call sites of the group, which the issue lists by file and function, `mods/registration.rs`.
  - Group the hooks by extension interface and target. Take the group with the highest demand in the Mods column of `mapping-table.md`.
  - Add hook registration to the builder of the target.
  - Build one slot table per implemented hook at the freeze.
  - Move the vanilla answer into a function that first resolves the M2 vanilla type.
  - Verify: requirements "Register a hook implementation", "Slot tables", "The vanilla answer in a function", "Hook tests" and "Cost of a hook" of `neoforge-extension-hooks`.
- [ ] 6.30 Extension interface hooks, next groups
  - Needs: 6.29.
  - Files: as task 6.29. Two groups run in parallel only when their call sites are in different files.
  - Open one task for each next group, in descending order of demand.
  - Verify: as task 6.29, for each group.
- [ ] 6.80 Keep the villager data of an absent mod
  - Needs: nothing. Size: medium.
  - Files: `data/villager_profession_id.rs` (new), `core/entity/unread.rs` (`KeptVillagerData`), `core/entity/passive/villager/data.rs`, `mod.rs`, `ai.rs` and `breeding.rs` of the same folder, `core/entity/mob/zombie/zombie_villager.rs`, `core/entity/mob/metadata.rs`, `core/entity/ai/brain/behavior/job_site/assign_profession_from_job_site.rs`, `reset_profession.rs`, `poi_competitor_scan.rs` and `yield_job_site.rs` of the same folder, `core/entity/ai/brain/behavior/poi_walk/release_poi.rs`, `core/entity/ai/brain/behavior/interact/trade_with_villager.rs` and `give_gift_to_hero.rs`, `core/entity/ai/brain/behavior/work/harvest_farmland.rs`, `core/entity/ai/brain/behavior/villager_effects_tests.rs`, `core/entity/ai/brain/sensing/secondary_pois.rs`, `crates/pumpkin-plugin-host/src/world_mob.rs`.
  - Add `VillagerProfessionId(u16)` with the accessors of the enum and the reserved id `UNREAD`. `VillagerData::profession_enum()` returns it.
  - Return `UNREAD` for a profession name without an entry. Keep the original tags of the profession, of an unknown villager type and of `Offers` in `KeptVillagerData`, and write them back.
  - Use `with_type` and `with_level` at each place that builds the data again from the enum. Compare ids in both `set_villager_data` functions.
  - Keep the profession, the job site and its ticket while the profession is unread. Generate no offers, and stop the gossip decay.
  - Carry the kept tags through the infection and the cure.
  - Keep each saved offer that does not read, with its position in the list.
  - Keep the profession in `world_mob.rs` when the plugin writes back the value that it read.
  - Verify: requirements "A profession of an absent mod" and "Offers that do not read" of `neoforge-extension-hooks`.
  - Verify: fails before: a villager with the profession `examplemod:engineer`, offers, gossip and 0 experience loads, ticks next to a free composter and saves. Today the save has another profession and no offers.
  - Verify: fails before: the same data goes through a zombie villager and a cure.
  - Verify: fails before: a plugin reads and writes the data of that villager.
  - Verify: the villager tests of vanilla professions pass without a change of an expected value.
- [ ] 6.81 Trade sets and trade tags of packs
  - Needs: 6.41. Size: medium.
  - Files: `core/data/datapack/trade_loader.rs`, `core/data/datapack/mod.rs` (`get_villager_trade_set`, `get_wandering_trader_trade_set`), `tools/pumpkin-codegen/src/villager.rs`, `data/generated/villager.rs` (by codegen), `core/entity/passive/villager/mod.rs` (`add_trades`), `core/entity/passive/wandering_trader.rs`.
  - Store and look up each trade, set and tag by its full name only.
  - Write the name of each vanilla trade and the tag of each vanilla set in the codegen.
  - Resolve a tag through the tag table of 6.41, and a member through the pack files and then the generated trades. Keep the generated path for a level that no pack changes.
  - Log a missing trade and a missing set once per name after the pack load.
  - Verify: requirement "Trades from data packs" of `neoforge-extension-hooks`.
  - Verify: fails before: a pack adds one trade to `#minecraft:farmer/level_1`, and the farmer can offer it and each vanilla trade.
  - Verify: fails before: a pack file `examplemod:farmer/level_1` leaves the vanilla set unchanged.
  - Verify: the generated trades have the same content as before. Codegen on a clean checkout changes nothing.
- [ ] 6.34 Mod villager professions
  - Needs: 6.2, 6.49, 6.80, 6.81. Size: medium.
  - Files: `data/dynamic_ids.rs` (one entry), `data/villager_profession_id.rs`, `core/content/mod.rs` (the freeze), `core/entity/passive/villager/data.rs` (`write_metadata`), `core/entity/passive/villager/mod.rs`, `core/entity/passive/villager/ai.rs`, `core/entity/mob/zombie/zombie_villager.rs` (the random profession), `core/entity/mob/metadata.rs`, `core/entity/ai/brain/behavior/job_site/assign_profession_from_job_site.rs`, `poi_competitor_scan.rs` and `validate_nearby_poi.rs` of the same folder, `core/entity/ai/brain/behavior/poi_walk/release_poi.rs`, `core/entity/ai/brain/behavior/interact/give_gift_to_hero.rs`, `core/plugin/data_maps/builtin.rs`, `mods/data_maps/consumers.rs`, `mods/data_maps/registries.rs`, `mods/id_entries.rs`, `crates/pumpkin-plugin-host/src/world_mob.rs`, `crates/ironpumpkin-test-mod/tests/neoforge_registry_sync.rs`.
  - Add `VillagerProfessionBuilder`, `JobSite`, the handle `ModVillagerProfession` and `ModInit::register_villager_profession`. Add `MissingReference` to `IdTableError`.
  - Resolve the names at the freeze, after the content tables and the point of interest types.
  - Replace the generated job site lists with `holds` and `acquires`. Read the tag `minecraft:acquirable_job_site` for the profession `none`.
  - Give the mod names to the row `minecraft:villager_profession`, and apply `network_id` in `write_metadata`.
  - Accept a mod profession in the data map `neoforge:raid_hero_gifts`.
  - Verify: requirements "Mod villager professions", "Job sites of a mod profession" and "Professions on a Display connection" of `neoforge-extension-hooks`.
  - Verify: fails before: a villager without a profession takes the job site of the test mod, works, trades to level 2, saves and loads.
  - Verify: a byte test of the villager data for both kinds of connection.
  - Verify: the row `villager_profession` of the inventory is `supported`, and `python3 -I tools/openspec-sync/mapping_status.py --check` passes.
- [ ] 6.82 Keep the brain memories of an absent mod
  - Needs: nothing. Size: small.
  - Files: `core/entity/ai/brain/memory/mod.rs`, `core/entity/ai/brain/mod.rs`, `core/entity/mob/mod.rs` (the default `make_brain`).
  - Add the list `unread` to `PackedMemories` and `MemoryStore`. Move each entry there that does not go into a slot.
  - Carry the list through the load, `refresh_brain`, `clear_memories` and the save, without a change.
  - Verify: requirement "A memory of an absent mod" of `neoforge-extension-hooks`.
  - Verify: fails before: a villager with the memory `examplemod:last_visit`, with a value and a ttl, loads, ticks, refreshes its brain and saves. The entry is equal.
  - Verify: the test `unknown_and_transient_entries_are_skipped_on_load` changes its expectation from "skipped" to "kept and inactive".
- [ ] 6.35 Mod memory types and sensor types
  - Needs: 6.82. Size: large.
  - Files: `core/entity/ai/brain/mod_types.rs` (new), `core/entity/ai/brain/memory/mod.rs`, `core/entity/ai/brain/memory/types.rs`, `core/entity/ai/brain/sensing/mod.rs`, `core/entity/ai/brain/mod.rs` (`make_brain`), `core/entity/mob/mod.rs` (`with_brain`, `refresh_brain`, `set_brain`, `process_brain_memory_clear`, `write_mob_nbt`), `core/entity/mob/warden/listener.rs`, `core/content/mod.rs` (the freeze), `mods/brains.rs` (new).
  - Move `make_brain` out of the brain lock first, in its own commit, with the brain tests of vanilla mobs unchanged.
  - Add the memory table, `ModMemory` and the codec calls outside the lock.
  - Add the arm `SensorType::Mod`, `ModSensor`, `SensorContext` and `MemoryWrites`.
  - Add `extend_brain`, the constant list of the entity types with a brain, and `get_memory`, `set_memory` and `erase_memory`.
  - Verify: requirements "Mod memory types", "Mod sensor types", "Brain extensions" and "No mod code under the brain lock" of `neoforge-extension-hooks`.
  - Verify: fails before: a mod extends the villager with a persistent memory and a sensor. The sensor sets the memory, and the value survives a save and a load.
  - Verify: the encoder, the decoder, the factory, `sense` and the `Drop` of the value each assert `!holds_brain_lock()` and read the brain of the mob.
  - Verify: the entity tick bench of 6.23 shows no significant regression without a mod type, when that bench is on master.
  - Verify: the rows `memory_module_type` and `sensor_type` of the inventory are `supported`, and `python3 -I tools/openspec-sync/mapping_status.py --check` passes.
- [ ] 6.83 Mod activities
  - Needs: 6.35. Size: small.
  - Files: `core/entity/ai/brain/activity.rs`, `core/entity/ai/brain/mod.rs`, `core/entity/ai/brain/mod_types.rs`, `mods/brains.rs`.
  - Add `ActivityId(u8)`, widen `ActivitySet` to 64 bits, and add the activity list to `BrainExtension`.
  - Verify: requirement "Mod activities" of `neoforge-extension-hooks`.
  - Verify: the brain tests of vanilla mobs pass unchanged.
  - Verify: the row `activity` of the inventory is `supported`, and `python3 -I tools/openspec-sync/mapping_status.py --check` passes.
- [x] 6.33 Remaining rows
  - Needs: 6.1.
  - Files: `docs/neoforge-inventory/inventory.md`, `docs/neoforge-inventory/mapping-table.md`, `openspec/changes/modded-gameplay-parity/design.md` (the section "The remaining rows"), `specs/neoforge-extension-hooks/spec.md` of this change.
  - Decide each row of the section on paper, and write one task per row or per group of rows with one mechanism: 6.60 to 6.70.
  - Close the five rows without demand in the inventory.
  - Verify: requirement "Remaining rows without demand" of `neoforge-extension-hooks`.
  - Verify: `python3 -I tools/openspec-sync/mapping_status.py --check` passes, and an open task of this change names each `M5 engine extension:` row that stays `planned`.

### The remaining rows

The section "The remaining rows" of design.md gives the decision, the signatures, the fire sites and the saved data of each task here. Each task sets its rows in `docs/neoforge-inventory/` to `supported`, with the name of its test, as requirement "Remaining rows" of `neoforge-extension-hooks` says. A free lane takes them in the order of the demand.

- [ ] 6.60 Registry aliases
  - Size: M.
  - Needs: 6.2.
  - Files: `data/aliases.rs` (new), `data/dynamic.rs` (`block_by_name`, `item_by_name`, `entity_type_by_name`, `RegistryError`), `data/dynamic_registries.rs` (the four `*_by_name` functions), `data/dynamic_ids.rs` (the lookup by name), `core/content/mod.rs` (`Manifest`, `manifest_of`, `register_placeholders`, `check_frozen_covers`), `core/net/java/configuration_tasks.rs`, `mods/registry.rs`, `mods/lib.rs`, `crates/ironpumpkin-test-mod/tests/neoforge_registry_sync.rs`, `crates/pumpkin-core/tests/registry_sync_payloads.rs`.
  - Add `ModInit::add_alias`, `Registry::resolve` and the errors `AliasConflict` and `AliasLoop`, with the rules of `BaseMappedRegistry.addAlias`.
  - Resolve after a miss in the cold lookup functions only. Leave `Registry::contains` as it is, and let `Registry::id_of` resolve.
  - Send the aliases of each synced registry to a `Real` connection. The two tests that expect an empty alias list change to a test with an alias.
  - Keep the entry and the alias of an old name in the content manifest. Register no placeholder for a name that resolves.
  - Verify: requirements "Registry aliases" and "Aliases in a save" of `neoforge-extension-hooks`.
  - Verify: a test that removes the mod, saves, and adds the mod again, for a block, an item in a chest and an entity.
- [ ] 6.61 Part entities
  - Size: M.
  - Needs: nothing.
  - Files: `data/dynamic.rs` (`EntityTypeDefinition`), `core/entity/part.rs` (new), `core/entity/mod.rs`, `core/entity/type.rs` (`entity_id_count`), `core/world/entities/entity_index.rs`, `core/world/entities/query.rs`, `core/content/mod.rs`, `mods/content.rs`, `core/net/java/play/interact.rs` (the spectator camera).
  - Add `parts` to the entity type registration, and reserve the ids of the parts with the id of the parent.
  - Add `EntityBase::collect_parts`, whose default calls `Mob::collect_sub_entities`, and call it for each entity in `Index::rebuild`.
  - Add `Entity::new_part`, `Entity::parent`, `Entity::is_part` and `World::get_parts_at_box`. Leave the code of the dragon as upstream has it.
  - Give the camera the parent of a part.
  - Verify: requirement "Part entities" of `neoforge-extension-hooks`.
  - Verify: the test `dragon_tail_outside_parent_box_tracks_parent_lifetime` passes unchanged.
  - Verify: the performance guardrail, with the entity tick bench when 6.23 is done.
- [ ] 6.62 Death message types and damage effects of mods
  - Size: M.
  - Needs: nothing.
  - Files: `data/damage_extensions.rs` (new), `core/data/datapack/damage_type_loader.rs`, `core/entity/combat.rs`, `core/entity/living.rs` (`get_death_message`), `core/net/java/configuration_payloads.rs`, `core/net/java/login/known_packs.rs`, `mods/damage.rs` (new), `mods/lib.rs`.
  - Add `ModInit::register_death_message_type` and `ModInit::register_damage_effects`.
  - Read both names in the damage type loader, and log a file that does not decode through `load_error.rs`.
  - Copy the two combat entries under the lock of the tracker, and call the provider after it is released.
  - Fill the extension data of the two enums, in the order mod id, then constant name.
  - Replace a mod effect by `hurt` and leave out a mod message type in the registry data of a `Display` connection.
  - Verify: requirements "Death message types and damage effects" and "Extended damage enums on the wire" of `neoforge-extension-hooks`.
  - Verify: a byte test of the payload against the stream codec of `ExtensibleEnumDataPayload`.
- [ ] 6.63 Shear functions for mods
  - Size: M.
  - Needs: nothing.
  - Files: `mods/shearing.rs` (new), `mods/content.rs` (`BlockBuilder`), `core/block/shearable.rs` (new), `core/entity/shearable.rs`, `core/entity/passive/sheep.rs`, `core/entity/passive/mooshroom.rs`, `core/entity/mob/skeleton/bogged.rs`, `core/entity/mob/sulfur_cube.rs`, `core/world/ironpumpkin.rs` (`capture_item_drops`).
  - Add the trait `ShearableBlock`, its registration and the functions of `mods/shearing.rs`.
  - Change the block with `set_block_state_if` before the drops exist.
  - Let the four mobs that call `World::spawn_entity` for their drops spawn through a captured function. Keep the position and the motion.
  - Open `capture_item_drops` for mods. It is the counterpart of `IEntityExtension#captureDrops`.
  - Leave the check of the shears item to 6.6.
  - Verify: requirement "Shear functions" of `neoforge-extension-hooks`.
  - Verify: a test for each vanilla `Shearable` that counts the drops in the result and in the world.
  - Verify: a test with two threads that shear one block and one sheep.
- [ ] 6.64 Chunk ticket level event
  - Size: S.
  - Needs: nothing.
  - Files: `core/plugin/api/events/level/chunk_ticket_level_updated.rs` (new), `core/plugin/level_events.rs`, `core/world/mod.rs` (the drain of the level changes).
  - Keep the list of `take_level_changes` when a handler listens. Fire after all guards of the tick step drop, before `chunk_changes`.
  - Give the event the vanilla levels, with 45 for a chunk without a ticket. Check 45 against `ChunkLevel.MAX_LEVEL + 1` of the vanilla source.
  - Verify: requirement "Chunk ticket level event" of `neoforge-extension-hooks`.
- [ ] 6.65 Chunk data events
  - Size: M.
  - Needs: nothing.
  - Files: `core/plugin/api/events/world/chunk_data.rs` (new), `core/plugin/level_events.rs` (`chunk_changes`), `core/world/mod.rs` (the drain of the chunk changes), `core/world/snapshot.rs` (`Saves::write` and its queue), `world/level.rs` (`LoadedChunkChange`), `world/level/saves.rs` (a reader of the copies), `world/chunk_system/schedule.rs` (`receive_chunk`), `world/chunk_system/worker_logic.rs` (`process_loaded_chunk`).
  - Add `LoadedChunkChange::Read` and push it before `Loaded`, only while a handler listens. A chunk that runs its light pass again pushes it when the pass publishes the chunk.
  - Fire the load event in the world tick, before `ChunkLoad` of the same chunk.
  - Add the gate to each entry of the save queue. Fire the save event in the task of the entry, before it takes the lock `writer`. Open the gate also after a panic.
  - Verify: requirements "Chunk data load event" and "Chunk data save event" of `neoforge-extension-hooks`.
  - Verify: a test with two saves in a row and a slow handler of the first one. The files hold the second state.
  - Verify: the tests of `world/tests/ride_save_tests/` in `pumpkin-core` pass unchanged.
- [ ] 6.66 Entity size event
  - Size: S.
  - Needs: nothing.
  - Files: `core/plugin/api/events/entity/entity_size.rs` (new), `core/plugin/entity_events.rs`, `core/entity/mod.rs` (`from_uuid_with_id`, `refresh_dimensions_into`). A caller of the refresh in `core/entity/living.rs`, `core/entity/mob/shulker.rs`, `core/entity/ageable.rs` or `core/entity/area_effect_cloud.rs` changes only when it holds a lock.
  - Fire the event in the constructor and before the swap of the dimensions.
  - Check each caller of the refresh for a held lock, and list the result in the issue.
  - Verify: requirement "Entity size event" of `neoforge-extension-hooks`.
  - Verify: the performance guardrail.
- [ ] 6.67 Default components of items
  - Size: M.
  - Needs: nothing.
  - Files: `data/default_components.rs` (new), `data/item_stack/mod.rs`, `data/item_stack/ironpumpkin.rs`, `data/item_stack/unread.rs`, `data/data_component_impl/hash_ops.rs`, `crates/pumpkin-protocol/src/codec/item_stack_seralizer.rs`, `crates/pumpkin-protocol/src/codec/data_component.rs`, `core/entity/decoration/cushion.rs`, `core/entity/passive/animal.rs`, `core/entity/passive/villager/data.rs`, `core/world/loot/predicates.rs`, `core/net/java/play/set_creative_slot.rs`, `core/content/mod.rs`, `mods/default_components.rs` (new), `mods/lib.rs`, and the tests that read `custom_components`.
  - Add `Item::default_components()` with the frozen table, and move each reader of `Item.components` to it.
  - Make an entry of `custom_components` a value or a removal. Read and write the removal in NBT and on the network.
  - Add the hook `modify_default_components` and run it once after the content freeze.
  - Give `client_form` the connection mode, and add the changed defaults for a `Display` connection in each encoder and in `HashedStack::matches`.
  - Verify: requirements "Changed default components" and "Changed defaults on a Display connection" of `neoforge-extension-hooks`.
  - Verify: a click test on a `Display` connection with a changed item. The server sends no correction.
  - Verify: the performance guardrail.
- [ ] 6.68 Cauldron interactions
  - Size: M.
  - Needs: 6.22.
  - Files: `core/block/cauldron_interactions.rs` (new), `core/block/blocks/cauldron.rs` (the top of `use_with_item`, `change_cauldron`), `mods/fluids/cauldron.rs`, `mods/lib.rs`.
  - Add the hook `register_cauldron_interactions`, with the dispatchers of all mods first and the interactions second.
  - Look up the vanilla tags, the mod tags, the mod items and then the vanilla chain.
  - Change the cauldron with `CauldronUse::change` before an item moves.
  - Verify: requirement "Cauldron interactions" of `neoforge-extension-hooks`.
  - Verify: a test with two players that use one cauldron at once. One of them gets the item.
- [ ] 6.69 Auxiliary light and emission by position
  - Size: L.
  - Needs: nothing.
  - Files: `data/dynamic_light.rs` (new), `world/chunk/aux_light.rs` (new), `world/chunk/mod.rs`, `world/chunk/format/mod.rs`, `world/chunk/palette.rs` (`max_luminance`), `world/lighting/provider.rs`, `world/lighting/section_flags.rs`, `world/lighting/runtime/mod.rs`, `world/lighting/runtime/block.rs`, `world/lighting/engine/mod.rs`, `world/lighting/engine/block.rs`, `world/generation/proto_chunk.rs`, `core/world/light.rs` (new), `core/world/spawner/natural_spawner.rs`, `core/net/chunk_sender.rs`, `crates/pumpkin-protocol/src/java/neoforge/auxiliary_light.rs` (new), `core/content/mod.rs`, `mods/content.rs`.
  - Record the `cargo bench -p pumpkin-world` baseline before the first edit.
  - Add the light map of a chunk, its save form and the four functions of `World`.
  - Evaluate the emission of each dynamic state at the freeze, and read the table through `emission_at` at each site that design.md names.
  - Send the payload in one bundle with the chunk packet to a `Real` connection.
  - Verify: requirements "Auxiliary light", "Auxiliary light in a save" and "Auxiliary light payload" of `neoforge-extension-hooks`.
  - Verify: a byte test of the payload against the stream codec of `AuxiliaryLightDataPayload`.
  - Verify: the performance guardrail.
- [ ] 6.70 Entity data serializers of mods
  - Size: S.
  - Needs: 6.2.
  - Files: `data/dynamic_ids.rs` (the row `neoforge:entity_data_serializers`), `crates/pumpkin-protocol/src/java/client/play/entity_metadata.rs`, `mods/entity_data.rs` (new), `mods/lib.rs`.
  - Add `ModInit::register_entity_data_serializer`, and give the names to the row of 6.2.
  - Leave out an entry with an id of 256 or more for a `Display` connection.
  - Verify: requirement "Entity data serializers" of `neoforge-extension-hooks`.
- [ ] 6.71 Extended enums of mods
  - Size: M.
  - Needs: 6.62.
  - Files: `data/damage_extensions.rs` (the shared table), `data/data_component_impl/mod.rs` (`RarityImpl`), `core/net/java/configuration_payloads.rs`, `core/net/java/login/known_packs.rs` (the biomes), `core/entity/decoration/` (the item display), `core/net/java/play/recipe_book_change_settings.rs`, `mods/lib.rs`.
  - Add `ExtensibleEnum` and `ModInit::extend_enum`, and fill the extension data of the four enums.
  - Read, save and send a mod constant at each use site that design.md names.
  - Verify: requirement "Extended enums of mods" of `neoforge-extension-hooks`.
  - Verify: a byte test of the item component for both kinds of connection.
  - Verify: the row `enumExtensions` of the inventory is `supported`, and `python3 -I tools/openspec-sync/mapping_status.py --check` passes.

### Small tasks between the lanes

They take little time and go into any gap between two builds.

- [x] 6.42 Finish the inventory on 26.4.1
  - Needs: nothing.
  - Files: `docs/neoforge-inventory/inventory.md`, `docs/neoforge-inventory/mapping-table.md`, `tools/modpack-scan/extension_moves.tsv`, `tools/pumpkin-neoforge-client/captures/`.
  - Write the demand of design.md into the Mods column of the seven rows that have 0 today: `dispense_behavior_type` (23), `data_component_predicate_type` (5), `game_rule` (5, through `GameRules.register`), `neoforge:ingredient_serializer` (43), `context_int_provider_type` and `context_float_provider_type` (3 together), and `NewDatapackRegistryEvent` (15). `extension_moves.tsv` holds extension methods only, so it cannot carry them.
  - Replace the version 26.3 by 26.4 in the header of `extension_moves.tsv` and in the section "How the generator classifies a row" of `inventory.md`.
  - Record the capture of a NeoForge `26.4.1.5-beta` dedicated server with the reference test mod, next to the captures without it.
  - Verify: requirement "Inventory of the target version" of `neoforge-extension-hooks`.
  - Verify: `python3 -I tools/openspec-sync/mapping_status.py --check` and the unit tests of `tools/openspec-sync/` pass.
- [x] 6.1 Apply the scope rule to the inventory
  - Needs: 6.42.
  - Files: `docs/neoforge-inventory/inventory.md`, `docs/neoforge-inventory/mapping-table.md`, `openspec/changes/modded-gameplay-parity/design.md` (the row map).
  - Recount the `M5 engine extension:` rows outside the extension interface tables, and update the row map to that count.
  - Mark each `M5 engine extension:` row without demand `not supported` with the reason "no mod of the reference modpack uses it". No row that a task of this change names becomes `not supported`.
  - Keep `ModifyRegistriesEvent` and the registry callbacks, because mods use them.
  - Count a registration through a helper such as `GameRules.register` as use.
  - Mark `context_key_set` with the reason of the scope table of design.md. Keep `command_suggestion_type` `planned` (1 mod, task 6.12).
  - Keep `neoforge:holder_set_type` (1 mod), `neoforge:fluid_ingredient_type` (1), `neoforge:biome_modifier_serializers` (10) and `neoforge:structure_modifier_serializers` (1) `planned`.
  - Keep each fluid method of the section "Fluid methods in scope" of design.md `planned`, with its number of mods.
  - Verify: requirements "Scope follows the modpack demand" and "Closed rows" of `neoforge-extension-hooks`.
  - Verify: requirements "Registries with demand", "Decoder registries with demand", "Registries without demand" and "Minecart collision handler" of `neoforge-static-registries`.
  - Verify: `python3 -I tools/openspec-sync/mapping_status.py --check` passes.
- [x] 6.8 Structure template palette keeps mod block properties (#135)
  - Needs: nothing.
  - Files: `world/generation/structure/template/structure_template.rs`, `world/generation/structure/template/block_state_resolver.rs`, `world/generation/structure/template/processor.rs`.
  - Add `custom_properties` to `PaletteEntry` and apply it in `block_state_resolver.rs`, as design.md says. `from_nbt_compound` fills the field, `to_nbt_compound` writes it, and `eq` and `hash` include it.
  - Keep mod properties in the processor rule outputs of `processor.rs` the same way.
  - Verify: requirement "Structure template palette keeps mod properties" of `neoforge-worldgen`.
- [x] 6.50 Attribute command and the return from the End
  - Needs: nothing.
  - Files: `core/command/commands/attribute.rs`, `crates/pumpkin-command/src/argument_types/` (the attribute argument), `core/world/mod.rs` (`respawn_player`).
  - Let `/attribute` take the attributes of NeoForge and of mods, in the argument and in its suggestions. `get`, `base` and `modifier` treat an attribute that NeoForge gives the entity as present, also before its first change.
  - Keep the health and the effects of a player that returns from the End, as vanilla `ServerPlayer.restoreFrom` with `restoreAll`.
  - Verify: a test per subcommand with `neoforge:swim_speed` and with a mod attribute, and an error for an attribute that the entity type lacks.
  - Verify: a test of the respawn after the credits with less than full health and one effect.
- [ ] 6.23 Entity tick bench
  - Needs: nothing.
  - Files: `crates/pumpkin-core/benches/entity_tick.rs` (new), `crates/pumpkin-core/Cargo.toml`.
  - Add a bench that ticks 1000 entities on land and 1000 entities in water.
  - Record its baseline on master with the vanilla content.
  - Verify: the bench runs and the baseline is in the issue.

### Close

- [ ] 6.39 Port one mod of the reference modpack
  - Needs: every other task except 6.40.
  - Files: `examples/modpack/`.
  - Pick the mod with the fewest server classes whose kinds this change supports.
  - Port it into `examples/modpack`. Build and boot the modpack from the modpack blueprint.
  - Verify: the modpack boots and the mod works on a `Real` connection.
- [ ] 6.40 Close the change
  - Needs: 6.39.
  - Files: `docs/neoforge-inventory/`, `docs/porting-from-neoforge/`, this change.
  - Update the inventory in `docs/neoforge-inventory/` and the porting guide `docs/porting-from-neoforge/`.
  - Run all levels of the section "Test levels" and the full CI.
  - After the M4 archive, turn requirement "Open a menu of a mod menu type" of `neoforge-menu-types` into a MODIFIED delta of `neoforge-menus`.
  - Run the `spec-review` skill in drift mode. Run `openspec archive modded-gameplay-parity`.
  - Verify: every command passes.
