# Design

## Context

IronPumpkin is a fork of the Pumpkin Minecraft server. It merges upstream Pumpkin often, so each change to an upstream file costs merge work. This change is the milestone M5 "Modded gameplay parity". The roadmap of the pinned status issue #29 calls it phase 6.

Terms:
- A native mod is a Rust crate that links against `ironpumpkin-mods`. A modpack includes it.
- A ported mod is a NeoForge mod. A native mod replaces its server half.
- The client half of a ported mod is the original NeoForge jar on a NeoForge 26.4.1 client.
- The target is Minecraft 26.4.1 (protocol 779, data version 5141, data pack format 129) and NeoForge `26.4.1.5-beta`. A Java class name without a tree name in this file means that version.
- A Wasm plugin is a v0.2 Pumpkin plugin. It is not a mod.
- The freeze is the one point at startup where the mod tables close and get their ids. It runs after the startup hook in which mods register their content, and before the first world loads (`crates/pumpkin-core/src/server/mod.rs:545`). A data pack reload does not freeze again.
- The inventory is the set of tables in `docs/neoforge-inventory/inventory.md`. Its section "How the generator classifies a row" defines the statuses `supported`, `planned`, `not supported` and `client-only`.
- The demand of a row is the number of mods of the reference modpack scan that use it on the server. The scan reads jars for Minecraft 21.1. When a member has a new name in 26.4.1, `tools/modpack-scan/extension_moves.tsv` maps the names, so the demand stays with the row. The scan is `docs/neoforge-inventory/modpack-usage.md`, and the Mods column of `mapping-table.md` in the same folder gives the demand per row.
- Group (a): a static registry whose entries hold an id and data, with no server behaviour.
- Group (b): a static registry whose entries hold an id and a server behaviour in a Rust trait object.
- Group (c): a static registry that needs an engine change (`research/generic-registries.md` sections 1.1 to 1.3).
- Registry sync sends the ids of a registry to the client in the configuration phase. Recipe content sync sends recipes to the client in the play phase.
- The performance guardrail is the rule of `openspec/config.yaml`. The benches that it names must not report a regression that Criterion marks as significant.

M4 gives native mods the NeoForge events and APIs over the content kinds that the M2 content registry backs. These kinds are blocks, items, entity types, tags, data component types, sound events, mob effects and attributes. The inventory for NeoForge 26.3 marks 140 rows `planned` with the prefix `M5 engine extension:`. Task 6.42 regenerates it for 26.4.1, and task 6.1 then applies the scope rule and recounts. Each of these rows needs an extension point that the engine lacks. Task 2.41 of M4 (#184) adds one row per extension interface hook. The hooks with no engine call site get the same prefix. They are in addition to the 140 rows.

M4 wave 10 landed four vanilla parity fixes that parts of this change build on (M4 tasks.md, tasks 2.48 to 2.51):
- #189 adds the vanilla placement modifiers `cuboid`, `random_chance` and `randomly_selected` to world generation.
- #190 saves the vanilla forced chunks, and it fixes the positions and the block of the fluid spread event.
- #191 sends the vanilla recipe sync, cooks data pack cooking recipes, and reads `"#tag"` ingredient strings.
- #192 sends the vanilla update tag of each block entity in the chunk packet, not its saved NBT.

The research for this change is in `research/` of this folder, one file per area. Its text and its `path:line` pointers describe master `db6227715` and Minecraft 26.3. Where a research file and this design differ, this design is right. The `path:line` pointers of this design and of tasks.md are valid at commit `a21655223`, the merged 26.4.1 tree. A later commit can move a line, so an implementer searches the named function. The labels "option A", "K1", "T1" and "S1" name the options of the research file that a decision cites.

| File | Area |
|:--|:--|
| `research/block-entities-menus.md` | block entity types, menu types, data slots |
| `research/generic-registries.md` | the static registries, item abilities, mod-defined registries |
| `research/recipes-conditions.md` | recipes, ingredients, `neoforge:conditions`, game rules |
| `research/fluids.md` | the 26.3 fluid model; only its sections on the Pumpkin flow code, buckets and cauldrons still help |
| `research/worldgen-tickets.md` | world generation, biome modifiers, chunk tickets, #135 |

The table maps the 140 rows of the 26.3 inventory to the decisions below. On 26.4.1 the row `neoforge:fluid_type` of the fluids goes away, and the rows `dispense_behavior_type` and `command_suggestion_type` are new. The `fluid` and `game_rule` rows of the static registry table belong to the Fluids and Game rules decisions.

| Decision | Rows |
|:--|--:|
| Shapes of the static registries | 76 |
| Data conditions | 17 |
| Mod-defined registries and holder sets | 9 |
| Fluids | 7 |
| Item abilities, special plantables, farmland water, minecart collision | 6 |
| World generation | 6 |
| Chunk tickets | 4 |
| Recipes | 2 |
| The remaining rows | 13 |
| Total | 140 |

## Goals / Non-Goals

**Goals:**
- Each `M5 engine extension:` row of the inventory ends `supported`, with a test, or `not supported`, with the reason.
- A NeoForge 26.4.1 client with the client half of a ported mod sees the mod content of each new kind. The registry sync carries the ids, and the payloads have the NeoForge 26.4.1 wire shape.
- A vanilla client gets a defined result for each new kind. A NeoForge client needs the client half of every mod with synced content, as on NeoForge.
- A world keeps the data of a mod that the pack no longer has: block entities, POI records, stats and game rules, fluid ticks and chunk tickets, as M2 does for blocks, items and entities. The fail-safe data rule of the owner (2026-12-23) decides this against NeoForge, which drops some of them: saved data stays, inactive, until its mod returns.
- A server with no mod content runs at most one compare or one empty check at each call site that this change adds to an upstream file, and at most two at a hook call site. The performance guardrail holds.

**Non-Goals:**
- Client rendering, client-only registries and display-only data.
- Java mod jars (phase 5 of the roadmap, an optional spike with no milestone).
- Bedrock clients (`openspec/config.yaml`).

## Decisions

### Scope follows the modpack demand

This change implements a row when its demand is at least one. It also implements a row that a mod of `examples/modpack` needs. For a registry, a mod uses it when it registers an entry into it, through the registry or through a helper (for example `GameRules.register`). Every other row becomes `not supported` with the reason "no mod of the reference modpack uses it". The row returns to `planned` when a ported mod needs it.

The rule has no exception. A fluid method that changes the flow algorithm is in scope as soon as one mod overrides it on the server (owner, 2026-12-23). The section "Fluid methods in scope" lists them.

Reason: a row with no demand costs code, tests and upstream merge work, and no mod gets a feature from it. The owner chose this rule in the decision log of #29.

Rejected alternatives:
- Full NeoForge parity: about 30 to 40 percent more work in this change, for rows that no mod of the scan uses.
- A threshold of 5 mods: it leaves out rows that 1 to 4 mods need, for example `FarmlandWaterManager`.

Task 6.1 applies the rule to the inventory before the first implementation task. Under the rule, 37 of the 78 static registries become `not supported`. The other 41 are 5 in group (a), 15 in group (b) and 21 in group (c): 16 for world generation and 5 others.

The rule gives these results for the parts that 26.4.1 adds or changes. The counts come from a scan of the 414 jars of the reference modpack (Minecraft 21.1) for calls and overrides of the old member.

| Part | Demand | Result |
|:--|:--|:--|
| Dispense behaviours | `DispenserBlock.registerBehavior` 23 mods, `registerProjectileBehavior` 5 | task 6.43 |
| Block sound sets | `DeferredSoundType` 12 mods, `SoundType` constructor 8 | task 6.44 |
| Fluid contact rules | `FluidInteractionRegistry.addInteraction` 9 mods | task 6.19 |
| Milk fluid | `NeoForgeMod.enableMilkFluid` 10 mods | task 6.18 |
| Cauldron content | `RegisterCauldronFluidContentEvent` 1 mod | task 6.22 |
| Context number providers | `loot_number_provider_type` 3 mods; 26.4.1 splits it into `context_int_provider_type` and `context_float_provider_type` | tasks 6.3 and 6.14 |
| Mod datapack registries | `DataPackRegistryEvent.NewRegistry` 15 mods; the 26.4.1 name is `NewDatapackRegistryEvent` | task 6.45 |
| Biome modifier types | `biome_modifier_serializer` 10 mods | task 6.28 |
| Fluid ingredient types | `fluid_ingredient_type` 1 mod | task 6.11 |
| Structure modifiers | `structure_modifier_serializer` 1 mod | task 6.31, with mod structures |
| Command suggestion types | `SuggestionProviders.register` 1 mod (Custom Machinery) | no task: both providers list server data, and the server already sends such a provider as `minecraft:ask_server` |
| Data map `neoforge:fluid_temperatures` | not measurable: new in 26.4.1 | no task: no server code reads it |
| `context_key_set` | not measurable: no mod registers into it in 21.1 | no task |

### Extensions stay in bounded modules

A mod registers each entry before the freeze. Its id is the generated count plus its position in name order. The generated lookups fall through to the frozen mod table. No generated file changes by hand. The extension code lives in new IronPumpkin modules. An upstream file gets only the call sites that the table "Files each decision touches" lists.

Rejected alternative: data-driven tables in place of the generated enums. They touch every upstream file that changes often, on each merge (`research/block-entities-menus.md` option C, `research/recipes-conditions.md` option C).

### Each registry has a policy for vanilla clients

M2 maps every mod entry to a vanilla display entry for a connection in the `ContentIds::Display` mode (`ContentIds`, `crates/pumpkin-data/src/dynamic.rs:212`, `crates/pumpkin-core/src/net/java/configuration_tasks.rs:647`). A connection is in the `Display` mode unless it completed the NeoForge registry sync of M3. A NeoForge client completes that sync only when it has every mod whose entries are in the rows, as on NeoForge (`ClientPayloadHandler.java:103-108`). The Pumpkin client-required check (`crates/pumpkin-core/src/net/java/neoforge.rs:862-873`) disconnects a client without NeoForge when a client-required mod exists.

Each registry spec of this change states one policy for a `Display` connection. The policies are:
- map to a vanilla display entry. A particle maps to an option-less vanilla particle, so the client never decodes foreign option bytes. Fluids and potions map to a vanilla entry.
- replace the data. A dispense behaviour of a mod type becomes `minecraft:drop_item` in the registry data.
- leave the data out. The chunk packet and the block entity data component leave out the data of a mod block entity type. The tags packet leaves out the mod ids of a tag. The statistics packet leaves out the mod custom stats. The command tree leaves out the nodes of a mod argument type, as the NeoForge `CommandTreeCleaner` does.
- refuse the action with a defined error. Opening a mod menu type fails with the error of the menu spec.

The encoders apply the policy. The code that builds a packet does not decide it. The encoders are: the registry data of the configuration phase, the particle, potion and map decoration packets, the chunk packet, the block entity data packet, the `block_entity_data` item component, the tags packet, the statistics packet, the command tree, the open screen packets and the game rule values packet.

Rejected alternatives:
- Refuse a vanilla client when a pack has mod content. M2 and M3 already serve vanilla clients with display entries, and many server-only mods need no client half.
- Keep the entries of a client-optional mod out of the rows. It does not match the M2 rows, and a NeoForge client with the client half then loses the content.

### Shapes of the static registries

A synced registry gets an entry in one runtime id table, keyed by registry id. The table holds the group (a) registries, the synced group (b) registries, `command_argument_type`, the menu type registry, `neoforge:ingredient_serializer`, `neoforge:fluid_ingredient_type` and `neoforge:holder_set_type`. It lives in `pumpkin-data` next to the M2 content tables, because `pumpkin-world` (`PoiRecord`) and `pumpkin-core` both read it. Each registry has one spec with its vanilla count and its vanilla names, and a count test against the generated lookups. The generated types (`Particle`, `PoiType`, `Potion`, `MapDecorationType`) stay. An id-based function next to each type accepts a mod id. A mod names the display entry of each entry at registration, as the M2 builders do, for a registry whose policy maps to a display entry. `PoiRecord` stores the POI type as an id of the id table, and the POI save keeps the name, so a mod POI type travels through the POI storage and queries.

A group (b) registry that NeoForge does not sync needs no numeric id. It gets a decoder registry next to its use site: a map from a name to a decode function that returns a trait object. The map rejects a duplicate name and the `minecraft` namespace, and it closes at the freeze. `LootModifierTypes` (`crates/pumpkin-core/src/world/loot/modifiers.rs:98-162`) already has this shape. A generic `DecoderRegistry<T>` in `pumpkin-util` serves the loot, trigger, predicate, condition, world generation and holder set type registries; `pumpkin-core` and `pumpkin-world` both depend on `pumpkin-util`. `LootModifierTypes` moves onto it. The registries themselves live in `pumpkin-core` next to their use sites, with the traits that mods implement. Each trait takes the full `pumpkin-core` context: the loot context of a roll, the `ItemStack`, the entity and the world. The loot use-site enums live in `pumpkin-util` (`loot_table.rs`), which cannot name these types. So a `Custom` arm of `DynamicLootCondition`, `LootFunctionKind` or `DynamicLootEntryKind` holds a type-erased value: the type name and an `Arc<dyn Any + Send + Sync>`, with a manual `PartialEq` (the same name and the same `Arc`). The `pumpkin-util` parser gets a decode hook from `pumpkin-core` for a type that it does not know. The use site downcasts the value to the trait object of its registry. `AdvancementTrigger` and the predicates live in `pumpkin-core` and hold the trait object directly. Pumpkin has one enum for both context number registries, `LootNumberProvider` (`crates/pumpkin-util/src/loot_table.rs:97`). It gets one `Custom` arm, and both registries share one trait that returns an `f64`. An integer use site rounds that value as it rounds the vanilla arms. The enum loses `Copy`, because the arm holds an `Arc`.

Rejected alternatives:
- One `ContentKind` variant per registry: about 44 new variants in `pumpkin-data`, with ids that no packet uses (`research/generic-registries.md` section 2.2).
- A change to the generator for each registry: it conflicts with each upstream change of the generator.
- Server-only registries in the numeric id table: a count spec and a count test for each, for ids that never reach the wire.
- The trait of a loot `Custom` arm in `pumpkin-util`, with a context trait that `pumpkin-core` implements: `pumpkin-util` cannot name `ItemStack` or the entities, so a mod loot function cannot change a stack through it, and `Any` cannot carry the borrowed loot context.

Under the scope rule, these registries remain:
- group (a): `particle_type` (41 mods), `point_of_interest_type` (9), `potion` (5), `custom_stat` (5), `map_decoration_type` (2);
- group (b), synced: `recipe_serializer` (74), `recipe_type` (49);
- group (b), not synced: `trigger_type` (19), `loot_function_type` (16), `loot_pool_entry_type` (7), `loot_condition_type` (7), `data_component_predicate_type` (5), `dispense_behavior_type` (23, from `registerBehavior`), `context_int_provider_type` and `context_float_provider_type` (3 together, from `loot_number_provider_type`), `enchantment_effect_component_type` (3), `height_provider_type` (2), `int_provider_type` (1), `entity_sub_predicate_type` (1), `enchantment_entity_effect_type` (1).

`point_of_interest_type` builds on the POI extension of M4 (`ExtendPoiTypesEvent`, fired at `crates/ironpumpkin-mods/src/lifecycle.rs:110`). The two enchantment registries wait for wave 7. Today a data pack enchantment loads as a raw registry entry and its effects do not run, because generated code holds the vanilla effects (`crates/pumpkin-core/src/data/datapack/dynamic_registry_loader.rs:30`). Task 6.36 first makes data pack enchantment effects run, as vanilla does. Task 6.37 then adds the mod effect types. `height_provider_type` and `int_provider_type` decode inside placements, so their use site is the runtime JSON reader of the World generation decision.

Under the scope rule, the group (c) registries outside world generation are `command_argument_type` (21 mods), `fluid` (16), `villager_profession` (6), `memory_module_type` (2) and `sensor_type` (2). `fluid` belongs to the Fluids decision. The others get one task each, in descending order of demand. `command_argument_type` goes in wave 2, because the client parses the command tree. NeoForge syncs it for the command tree packet (`NeoForgeRegistriesSetup.VANILLA_SYNC_REGISTRIES`), and that packet carries argument type ids, so it gets a registry sync row. In 26.4.1 the contract of an entry is `SerializableArgument.Type`: a stream codec for the packet and a map codec for JSON. The registry `command_suggestion_type` gets no entries, as the scope table says. The 16 world generation registries belong to the World generation decision.

### The registry sync rows are the ones of NeoForge

The sync has one row for each registry that NeoForge syncs (`RegistryManager.snapshotSyncedRegistries`), also when no mod adds an entry:
- the 32 vanilla registries of `NeoForgeRegistriesSetup.VANILLA_SYNC_REGISTRIES`;
- `neoforge:entity_data_serializers`, `neoforge:holder_set_type`, `neoforge:ingredient_serializer`, `neoforge:fluid_ingredient_type` and `neoforge:synced_attachment_types`;
- each mod-defined registry with `sync(true)`.

The rows go to a connection that runs the NeoForge registry sync. A `Display` connection gets none. A row lists the built-in names, then the mod names in name order. So a mod sound event, a mod point of interest type and a mod fluid are in the rows too, and a NeoForge client without such an entry disconnects, as on a NeoForge server.

Order. NeoForge puts the snapshots in a Java `HashMap` with the registry name as key, and `SyncRegistries.run` iterates that map for the start payload and for the row payloads. The iteration goes through the buckets in ascending index:
- the hash of a name is `31 * hash(namespace) + hash(path)` (`Identifier.hashCode`), with the Java hash of a string;
- the bucket is `(h ^ (h >>> 16)) & (n - 1)`;
- `n` is the smallest power of two from 16 up with `entries <= 0.75 * n`: 64 for 37 entries, 128 from 49 entries;
- names of one bucket keep their insertion order, which is the order of the root registry: the vanilla registries in the order of `BuiltInRegistries`, then the registries of NeoForge in the order of `NeoForgeRegistriesSetup.registerRegistries`, then the mod registries in registration order.

One function in `dynamic_ids.rs` computes this order at the freeze. The formula gives the exact order of the 35 row payloads in the 26.3 capture `run-b-neoforge.jsonl.gz`. The start payload of 26.3 has another order, because 26.3 built that list from another map. In 26.4.1 both come from the same map. For a 26.4.1 server without mods the order is:

```
 1  minecraft:command_argument_type
 2  minecraft:recipe_book_category
 3  minecraft:villager_profession
 4  minecraft:item
 5  minecraft:potion
 6  minecraft:recipe_type
 7  minecraft:block_entity_type
 8  minecraft:custom_stat
 9  minecraft:consume_effect_type
10  minecraft:number_format_type
11  minecraft:stat_type
12  neoforge:ingredient_serializer
13  minecraft:menu
14  minecraft:attribute
15  minecraft:position_source_type
16  minecraft:recipe_display
17  minecraft:data_component_type
18  neoforge:fluid_ingredient_type
19  minecraft:fluid
20  minecraft:slot_display
21  minecraft:debug_subscription
22  minecraft:game_rule
23  minecraft:context_key_set
24  minecraft:recipe_serializer
25  minecraft:sound_event
26  minecraft:particle_type
27  minecraft:game_event
28  neoforge:entity_data_serializers
29  neoforge:holder_set_type
30  minecraft:villager_type
31  minecraft:block
32  neoforge:synced_attachment_types
33  minecraft:point_of_interest_type
34  minecraft:mob_effect
35  minecraft:map_decoration_type
36  minecraft:command_suggestion_type
37  minecraft:entity_type
```

The client keeps the snapshots in a map and applies them by name, so a wrong order breaks nothing. A wrong name or id does.

Names. A registry with a generated lookup takes its vanilla names from that lookup. The others have no list in Pumpkin, for example `minecraft:recipe_display`, `minecraft:slot_display`, `minecraft:context_key_set` and `minecraft:command_suggestion_type`. The file `assets/neoforge/synced_registries.json` holds their names in id order, and the names that NeoForge adds to a vanilla registry, for example `neoforge:modid` in `minecraft:command_argument_type`. It comes from the NeoForge `26.4.1.5-beta` capture that issue #272 records. The codegen turns it into a generated table.

Test. `sync_rows_match_the_neoforge_26_4_1_capture` in `tools/pumpkin-neoforge-client/tests/capture.rs` encodes the rows of a server without mods with `pumpkin-data`. It compares them with the capture: the start list, the order of the payloads, and each id and name.

A row and the packet encoders use the same id function. Reason: the client takes the ids from the row (`RegistryManager.applySnapshot`), so a row whose ids differ from the ids that the encoders write breaks the client without an error. A NeoForge 26.4.1 client also throws when a codec reads an id of a registry that NeoForge does not sync (`RegistryManager.assertIsSyncedBuiltInRegistry`), so a row outside this list never helps.

Rejected alternative: a row only for a registry whose ids a packet of the server carries. The payloads of mods carry ids too, and the server cannot know which.

### Mod block entity types

The `block_entity_type` and `menu` registries are separate rows of the inventory, outside the 76. A mod block entity type is a new content kind in `pumpkin-data` with a factory in `pumpkin-core`, as `EntityFactory` does for entity types (`research/block-entities-menus.md` option A). The registration takes:
- the type name;
- the blocks that create the type;
- the blocks for which the type is valid;
- a factory that makes a new block entity from a position and a block state;
- a loader that makes a saved block entity from a position, a block state and its NBT.

The `BlockEntity` trait of upstream does not change. A mod type that does not tick does not override `tick`. The tick loop then makes one virtual call, the same as for a vanilla type. The `u16` type index of a mod type is the generated count plus its position, so the block state field and `u16::MAX` as "none" stay.

Each site that resolves a type through the generated list calls one helper (`research/block-entities-menus.md` section 1). #192 adds the helper for the chunk packet: it matches the full name, and the generated list answers only for the `minecraft` namespace. This change extends it to the other sites and to the mod table. Today `get_id` drops the namespace, so `examplemod:chest` resolves to the vanilla chest. A test with that name checks the helper. A name that resolves to no type stays out of every packet. The NBT load path has no block state. This change adds a block state parameter to it and to its callers.

The creation set fills the block state field of mod blocks at the freeze. It uses the store of the M4 `BlockEntityTypeAddBlocksEvent` (`dynamic_types::add_block_entity_block`), and the same rule: when two types claim one mod block, the first wins with a warning. The event adds a block to the valid set of a type. For a mod block with no creation type, it also sets the creation type, as M4 does today, so an addon block can create the block entity of its base mod. The valid set only answers the validity check, as on NeoForge. A vanilla block in a valid set does not change what the vanilla block creates. The capability registration and `BlockEntityTypeAddBlocksEvent` accept mod type names.

Rejected alternatives:
- A freeze error for two claims on one block: it changes the M4 event, and NeoForge has no such conflict.
- A per-type `ticks` flag: it needs a flag read or a second tick set in the tick loop, for a cost that no bench showed.
- A change of the `BlockEntity` trait for the type id: it touches every vanilla block entity file.

### Mod menu types

A menu type is a name only. It is an entry of the id table with the shape of a group (a) entry, synced as `minecraft:menu` after the 26 vanilla types. `ScreenHandlerBehaviour` keeps `window_type` for the vanilla types. It gets a second field for a mod menu type id.

26.4.1 has no `openMenu` overload with a data writer. The menu provider writes the extra data (`IMenuProviderExtension.writeClientSideData(ServerPlayer, AbstractContainerMenu, buf)`). In `ironpumpkin-mods` the trait `MenuLogic` has the role of the provider, so it gets the method `write_client_side_data(&self, player, menu, out)`, whose default writes nothing. `open_menu(player, definition, logic)` keeps its signature (`crates/ironpumpkin-mods/src/menus/mod.rs:533`).

The open path follows the patched `ServerPlayer.openMenu`: close the open menu, create the new menu, call `write_client_side_data`, send the open packet, initialise the slots, set the open menu, fire the open event. The packet is `neoforge:advanced_open_screen` when the method wrote at least one byte. Otherwise it is the vanilla open packet, also for a mod menu type. The payload has the window id as a VarInt, the menu type id as a VarInt, the title, and the bytes with a VarInt length. A `Display` connection gets the vanilla open packet without the extra data for a vanilla menu type. For a mod menu type it gets a new `MenuError` variant that names the menu type; today a missing `window_type` in `open_handled_screen` (`crates/pumpkin-core/src/entity/player.rs:8366`) turns it into `MenuError::Cancelled`. The check runs before the open menu closes. This replaces the planned requirement of the M4 menus spec for opening a mod menu type.

The data slot path carries the `i32` value from the sync handler (`crates/pumpkin-inventory/src/sync_handler.rs:136` and `:201`), which today cuts it to `i16`, to the send (`enqueue_property_packet`, `player.rs:10942`). A data slot value goes out as `neoforge:advanced_container_set_data` to a client that has that channel, for every value. It goes out as the vanilla 16-bit packet to the other clients. The NeoForge patch of `ServerPlayer.broadcastDataValue` does the same. The payload has the container id as a byte, the slot as a short and the value as a VarInt. M4 checks that a menu keeps the slot layout of its vanilla menu type. That check applies to vanilla menu types only.

Rejected alternatives:
- An extra data argument of `open_menu`: 26.4.1 has no such call, and a ported provider then needs a second place for the data.
- A new content kind for menu types: a second mechanism for a name-only registry.
- The vanilla data slot packet when the value fits in 16 bits: it differs from NeoForge, and a client mod that listens for the payload misses values.
- A change of the type of `window_type`: about 220 lines in upstream screen handlers.

### Item abilities, special plantables and farmland water

`ItemAbility` is a named value. A mod can add new values. One function `can_perform_action(stack, ability)` replaces the identity and tag checks of the vanilla abilities at their call sites (`research/generic-registries.md` section 3.1). The function carries the vanilla answers. An item behaviour can answer for a mod item. `SpecialPlantable` (8 mods) is a trait object on the item. The villager farming code and the villager pickup check call it (the patches of `HarvestFarmland` and `Villager`), with the `neoforge:villager_farmlands` tag of M4 #183. NeoForge shears a sheep or a snow golem from `ShearsItem.interactLivingEntity`, so only a shears item shears them, not an item with a shears ability. So these two entities keep their item check. `FarmlandWaterManager` (2 mods) is a ticket store that `is_water_nearby` reads. `IMinecartCollisionHandler` (no mod) is `not supported` under the scope rule.

Rejected alternative: an ability check inside each item behaviour. The vanilla checks stay spread over about 12 sites, and a mod item cannot answer for a vanilla ability.

### Mod-defined registries and holder sets

`NewRegistryEvent#create(RegistryBuilder)` maps to a `CustomRegistry<T>` in `ironpumpkin-mods` (`research/generic-registries.md` section 4, option B). It freezes with the other mod registries. Its entries stay in `ironpumpkin-mods`. 25 mods of the scan call `sync(true)`. Such a registry gets a sync row: the freeze gives its names in id order to the row list of `dynamic_ids.rs`, also when it is empty. `CustomRegistry::id_of` gives the id for the payloads of the mod. A registry without `sync(true)` has no row, and an id of it must not go into a payload.

Custom holder set types (`neoforge:holder_set_type`, 1 mod) are entries of the id table, with a decoder for data files next to the tag reader and a stream codec. The four NeoForge types `neoforge:any`, `neoforge:and`, `neoforge:or` and `neoforge:not` are built-in entries with the ids 0 to 3, because the data files of ported mods can name them.

A custom holder set goes to a `Real` connection in the NeoForge form (the patch of `ByteBufCodecs`): the VarInt `-1 - id` of the type, then the data of the type. `any` has no data, `and` and `or` have a list of holder sets, and `not` has one holder set. A `Display` connection gets the direct list of the members, which NeoForge also sends to a client without NeoForge. In Rust the enum `IDSet` (`crates/pumpkin-data/src/data_component_impl/mod.rs:325`) gets the variant `Custom` with an `Arc` of the type and its data. `serialize_idset` and `deserialize_idset` (`crates/pumpkin-protocol/src/codec/data_component.rs:92` and `:63`) write and read it. Each match on `IDSet` asks one function `contains`.

`ModifyRegistriesEvent` (2 mods) and the registry callbacks (7 mods) attach to the mod tables: an add callback runs per entry at registration, and a bake callback runs once after the freeze. A clear callback never runs, because the tables never clear.

`NewDatapackRegistryEvent` is in scope with 15 mods. A mod defines a datapack registry with a name, a decoder and an optional network encoder. Its files are in the pack folder `data/<namespace>/<registry namespace>/<registry path>/`, as for each NeoForge registry. They load at startup with the conditions, after the vanilla dynamic registries, and a reload does not load them again. The entries of a registry with a network encoder go out in the configuration phase next to the vanilla registry data, to a `Real` connection only, because a vanilla client disconnects on an unknown registry. A file that does not decode is skipped with a log line, as in each other loader. This does not make the sync wrong. The client takes the entry list and the ids from the registry data packet, and the server sends the entries that it loaded, with their full content. So a skipped entry is absent on both sides. The server never leaves the content out in favour of a known pack of the client, because then the client could load a file that the server skipped.

Rejected alternatives:
- A generic registry in `pumpkin-data`: a change in a crate that every upstream merge touches, for registries that only mods read.

### Data pack tags

Vanilla loads the tags of every static registry from the data packs (`TagLoader`), in pack order: each file adds its entries to the tag, `replace` clears the entries of the earlier packs, an entry `{"id": .., "required": false}` is optional, and a tag that names a missing required entry does not load and is logged (`TagLoader.build`). `DependencySorter` leaves out the reference that closes a cycle when it orders the tags. That reference then names a tag that is not built yet, so it is a missing reference: a required one stops its tag, and an optional one is skipped. NeoForge adds the `remove` list (the patches of `TagFile` and `TagLoader`). The bound tags answer every tag check, and the server sends them in the tags packet at the join and after a `/reload` (`PlayerList.reloadResources`). Pumpkin loads the tag files into `DatapackManager` (`data/datapack/tag_loader.rs`), but `Taggable::has_tag` reads the generated tags and the tags that mods register in code, and the tags packet sends the same (`update_tags.rs`). Only the item tags reach the recipes (`dynamic::set_data_pack_item_tags`, #191). So a data pack, or the data folder of a mod, that adds a block to `minecraft:mineable/pickaxe` changes nothing.

At each data pack load and reload, `pumpkin-data` builds one effective tag table for each static registry, in the vanilla order: the generated tags (the vanilla pack), the mod tags registered in code (the mod packs sit after the vanilla pack, as NeoForge places `mod_data`), then the tag files of the enabled packs with the vanilla merge rules and the NeoForge `remove` list. The table holds the tags that a data pack changed or added, and every generated tag that reaches one of them through `#` references, rebuilt in dependency order as `TagLoader.build` does; the codegen emits the direct `#` references of each generated tag for this, because the generated members are flattened. The table swaps in one atomic step.

A tag has no name at a check: `Tag` is a pair of slices, and `has_tag` reads the id slice. So the codegen adds a third field to `Tag`, a dense `u16` index per registry. The effective table is an array by that index, so the check needs no name lookup. The address of a constant is not a safe key, because the compiler can merge equal values. `BlockId::has_tag` (`crates/pumpkin-data/src/blocks.rs:531`) and each direct read of the slices that answers a gameplay question for a static registry go through the same accessor. The direct reads in the `ids()` functions of `BlockMetadata` and `ItemMetadata` keep the generated list: they name the vanilla members of a Java class, for example `AxeItem`, and vanilla does not bind a class to a tag.

`Taggable::has_tag` keeps the generated lookup when the table has no entry for the tag, so a server whose packs change no tag pays one load of an atomic pointer per check. The tags packet sends the effective members to a `Real` connection and the vanilla ids of the same tags to a `Display` connection, by the policy for vanilla clients. `TagsUpdatedEvent.ServerDataLoad` fires after the swap. Tags of the dynamic registries (biomes, structures and the other worldgen rows) load at startup with their registry, as in vanilla.

Rejected alternatives:
- Runtime maps for every generated tag: every tag check pays a hash lookup, and every upstream call site of the generated statics changes.
- Data pack tags for items only (today): blocks, entity types, fluids and the other registries ignore the packs.

### Data conditions

One module evaluates `neoforge:conditions` (`research/recipes-conditions.md` section 2.4, option A). Each loader for which NeoForge evaluates conditions calls it once after the JSON parse. The covered loaders are the ones that NeoForge patches:
- `RegistryLoadTask`. In 26.4.1 it loads the dynamic registries, and also the recipes, advancements, loot tables, predicates, item modifiers, slot sources and context number providers (`RegistryDataLoader.RELOADABLE_REGISTRIES`). Pumpkin has one loader file for each. The loaders that this change adds for features, biome modifiers and mod datapack registries belong here too;
- the data maps (`DataMapLoader`);
- the global loot modifiers (`SimpleJsonResourceReloadListener`).

NeoForge also evaluates conditions on the pack overlays of `pack.mcmeta` (`OverlayMetadataSection`). That is out of scope, because the data pack loaders of Pumpkin read no overlays. A file that does not decode, or that names an unknown type or a missing entry, is skipped with the text `Failed to parse <id> from pack <pack>` (`crates/pumpkin-core/src/data/datapack/load_error.rs`). The start and `/reload` do not fail. Vanilla refuses the whole load. The owner chose the skip (2026-11-24, issue #201), because a modpack with one broken file must still start. Each loader of this change uses `load_error.rs`.

The loaders run in two passes: tags first, so `tag_empty` sees the tags of every pack. The condition types are the NeoForge 26.4.1 set: `always`, `never`, `registered`, `mod_loaded`, `tag_empty`, `feature_flags_enabled`, `and`, `or`, `not`. `mod_loaded` reads the native mod list (`crates/pumpkin-core/src/plugin/startup.rs:46`) and does not see Wasm plugins, because the NeoForge `ModList` holds mods only. `registered` answers from the Pumpkin lookup of the named registry; for a registry without a lookup it is false, with a warning. `feature_flags_enabled` reads the enabled feature flags of the server in every loader, because Pumpkin has one fixed flag set. A file whose condition fails does not load. The data map and loot modifier loaders call the same function. A mod condition type registers in a decoder registry.

Rejected alternatives:
- A condition check inside each loader: about 15 copies of the same logic.
- One pass: `tag_empty` then depends on the pack order.

### Recipes

The tag ingredient string fix of #191 lands before the mod recipe types. The other #191 fixes do not block them. One immutable recipe snapshot holds the data pack recipes and a per-type index of the mod recipes. The single `set_recipes` call swaps the snapshot, so a reload replaces the vanilla and the mod recipes in one step. `RecipeManager` (`crates/pumpkin-core/src/server/recipe.rs`) reads through the snapshot and keeps its public API. `DynamicRecipe` does not change. A mod recipe type and its serializer are entries of the id table, because NeoForge has a registry sync for both registries.

A serializer registers a JSON decoder and a stream encoder. The stream encoder must write the bytes that the `StreamCodec` of the client half reads. A custom ingredient is a `Custom` arm of the ingredient type with a trait object and a stream encoder. Its flattened item list is the display form for every client.

The recipes of a mod recipe type get no recipe content sync by default. At registration, a mod lists the mod recipe types to send with `neoforge:recipe_content`, as `OnDatapackSyncEvent.sendRecipes` does. A vanilla recipe type cannot be listed, because Pumpkin has no stream encoders for vanilla recipes. The rows of `recipe_type`, `recipe_serializer` and `neoforge:ingredient_serializer` list each entry that is registered at the freeze. A reload does not change them.

Rejected alternatives:
- A separate `ModRecipeRegistry` next to `RecipeManager` (research option B): two stores with two writes, so a reload is not one step.
- An extension of `DynamicRecipe` for mod types: it changes an upstream enum and every match on it.
- Rows from the loaded recipes: a reload that adds a serializer would send an id that the client cannot map.

### Game rules

A hand-written side table holds the mod rules next to the generated vanilla rules (`research/recipes-conditions.md` section 3.3, option A). The registration returns a typed handle. The rules save under `modid:rule` keys in the vanilla file `game_rules.dat`. `LevelData` owns the values: a map from the name to the saved value next to `game_rules`. `read_game_rules` and `write_game_rules` of `data_files.rs` read and write both. The worlds of one root folder share one `LevelData`. A world with another root folder has its own (`level_info_for_root`, `crates/pumpkin-core/src/server/mod.rs:876`), so its rules are its own. The server writes unknown keys back unchanged, so a world keeps the rule values of a removed mod. A vanilla server accepts the file: `GameRuleMap.CODEC` is a dispatched map, whose decode error carries the known rules as a partial result, and `SavedDataStorage.readSavedData` logs the error and takes the partial result. The `/gamerule` command and the client values packet include the mod rules. A `Display` connection gets no mod rule in the values packet. The native `GameRuleChangedEvent` gets the mod rule id next to the vanilla rule. The v0.2 host does not send a mod rule change to Wasm plugins, because the WIT `game-rule` enum is positional and no plugin needs mod rules.

Rejected alternatives:
- Mod rules in the generated enum: the Wasm hosts convert the enum by position, and 65 sites read its fields.
- A new variant of the WIT `game-rule` enum per mod rule: the enum is fixed at build time.
- A new WIT event record for mod rule changes: a permanent public interface that no plugin needs.
- A separate key for the rules of an absent mod: the vanilla loader already keeps the known rules, and a second key needs a move back when the mod returns.

### Fluids

The model is the one of 26.4.1: one fluid per liquid with the state properties `source` and `level` (`FlowingFluid.java:53-60`). `FluidType` and the still and flowing pair do not exist in this version. The report in `research/fluids.md` describes the 26.3 model, so this section replaces its sections on the pair, `FluidType` and ids.

#### Registration

A fluid registration of `ironpumpkin-mods` has three parts:
- a definition: the full name, an optional liquid block name, a display fluid (water or lava);
- the properties: the vanilla `Fluid.Properties` and the NeoForge `ExtendedFluidProperties`, as one plain struct with the defaults of the fluid spec;
- the behaviour: a trait `FluidLogic` whose methods have the defaults of `BaseFlowingFluid`, `Fluid` and `IFluidExtension`.

The section "Fluid methods in scope" gives the methods. The numbers of the scan come from 21.1 jars, where a mod overrides these members on `Fluid`, `FlowingFluid`, `BaseFlowingFluid`, `FluidType` or `LiquidBlock`. In 26.4.1 they are members of `Fluid`, `FlowingFluid` and `IFluidExtension`.

#### Fluid methods in scope

The scan of the 414 jars gives the mods per method. Three kinds of member exist: a method of `FluidLogic`, a function of the state that the freeze evaluates, and a property.

Methods of `FluidLogic`. `S` is `FlowingFluidProperties`. Each method also gets `&self` and `fluid: &ModFlowingFluid`. The handle `fluid` has one function per flow step with the vanilla body, for example `fluid.vanilla_tick(..)`. A mod calls it where the Java code calls `super`. The vanilla body calls the nested steps through `FluidLogic`, as Java does through `this`. Task 6.19 writes the whole trait with the defaults. The last column names the task that calls the method. A member that gets a `FluidStack` in Java gets a `&FluidResource` here, with the fluid and its components.

| 26.4.1 member | Mods | Method of `FluidLogic` | Caller in task |
|:--|:--|:--|:--|
| `getSlopeFindDistance(LevelReader)` | 5 | `slope_find_distance(world) -> u8` | 6.19 |
| `getDropOff(LevelReader)` | 5 | `drop_off(world) -> u8` | 6.19 |
| `getTickDelay(LevelReader)` | 6 | `tick_delay(world) -> u8` | 6.19 |
| `canConvertToSource(FluidState, ServerLevel, BlockPos)` | 8 | `can_convert_to_source(state: S, world, pos) -> bool` | 6.19 |
| `canBeReplacedWith(FluidState, BlockGetter, BlockPos, FluidState, Direction)` | 7 | `can_be_replaced_with(state: S, world, pos, other: (&'static Fluid, S), direction) -> bool` | 6.19 |
| `beforeDestroyingBlock(LevelAccessor, BlockPos, BlockState)` | 6 | `before_destroying_block(world, pos, block_state)` | 6.19 |
| `randomTick(ServerLevel, BlockPos, FluidState, RandomSource)` | 1 | `random_tick(world, pos, state: S)` | 6.19 |
| `tick(ServerLevel, BlockPos, BlockState, FluidState)` | 2 | `tick(world, pos, block_state, state: S)` | 6.19 |
| `getNewLiquid(ServerLevel, BlockPos, BlockState)` | 1 | `new_liquid(world, pos, block_state) -> Option<S>` | 6.19 |
| `spreadTo(LevelAccessor, BlockPos, BlockState, Direction, FluidState)` | 1 | `spread_to(world, pos, block_state, direction, target: S)` | 6.19 |
| `getHeight(FluidState, BlockGetter, BlockPos)` | 2 | `height(state: S, world, pos) -> f32` | 6.46 |
| `getFlow(BlockGetter, BlockPos, FluidState)` | 2 | `flow(world, pos, state: S) -> Vector3<f64>` | 6.46 |
| `getShape(FluidState, BlockGetter, BlockPos)` | 2 | `shape(state: S, world, pos) -> Vec<BoundingBox>` | 6.46 |
| `getFlowScale(Level)` | 8, as the 21.1 property `motionScale` | `flow_scale(world) -> f64` | 6.21 |
| `entityInside(Level, BlockPos, Entity, InsideBlockEffectApplier)` | 7, on `LiquidBlock` | `entity_inside(world, pos, entity, effects)` | 6.21 |
| `move(LivingEntity, Vec3, double)` | 2 | `move_entity(entity, movement, gravity) -> bool` | 6.21 |
| `setItemMovement(ItemEntity)` | 2 | `set_item_movement(item)` | 6.38 |
| `canHydrate(FluidState, BlockGetter, BlockState, BlockPos)` | 1 | `can_hydrate(state: S, world, source, source_pos) -> bool` | 6.38 |
| `getBlockPathType(FluidState, BlockGetter, BlockPos, Mob, boolean)` | 1 | `path_type(state: S, world, pos, mob, can_fluid_log) -> Option<PathType>` | 6.38 |
| `getBucket(FluidStack)` | 4 | `bucket(resource: &FluidResource) -> ItemStack` | 6.20 |
| `isVaporizedOnPlacement(Level, BlockPos, FluidStack)` | 5 | `is_vaporized_on_placement(world, pos, resource: &FluidResource) -> bool` | 6.20 |
| `onVaporize(LivingEntity, Level, BlockPos, FluidStack)` | 4 | `on_vaporize(entity, world, pos, resource: &FluidResource)` | 6.20 |
| `getSound(SoundAction)` | 2 | `sound(action) -> Option<u16>` | 6.20 |
| `getDescription(FluidStack)`, `getDescriptionId(FluidStack)` | 4 each | `description(resource: &FluidResource) -> TextComponent`, `description_id(resource: &FluidResource) -> String` | 6.20 |
| `getLightEmission(FluidState, BlockAndLightGetter, BlockPos)` | 1 | `light_emission(state: S, world, pos) -> u8` | none: no server code of NeoForge calls it, so only mods do |

Functions of the state. In 26.4.1 these members get a `FluidState` and no level, so their result is fixed per state. The freeze calls each once per state and writes the rows of `Fluid::states`. The readers of these rows do not change.

| 26.4.1 member | Mods | Function at the registration | Task |
|:--|:--|:--|:--|
| `createFluidStateDefinition(StateDefinition.Builder)` | 9 | `state_property(name, values)`: a property next to `source` and `level` | 6.46 |
| `isSource(FluidState)` | 11 | `is_source(state: S) -> bool` | 6.46 |
| `getAmount(FluidState)` | 11 | `amount(state: S) -> u8` | 6.46 |
| `getOwnHeight(FluidState)` | 2 | `own_height(state: S) -> f32` | 6.46 |
| `createLegacyBlock(FluidState)` | 9 | `legacy_block(state: S) -> BlockStateId` | 6.46 |
| `LiquidBlock.getFluidState(BlockState)`, `createBlockStateDefinition` | 1 each | `fluid_state(block_state) -> Option<S>`, with a block of the mod | 6.46 |

Most of these overrides are the still and flowing pair of 21.1, and a port to 26.4.1 deletes them. Two mods have an own state: `ConcreteFluid` of Immersive Engineering has one more property, and `FiniteFluid` of Supplementaries has own layers.

Properties. `getExplosionResistance` (6), `getPickupSound` (2), `isRandomlyTicking` (2), `getRarity()` (1), `getDripInfo` (1), `getDescriptionId()` (1) and the bucket item (10) get no argument, so the property has the same result.

These 21.1 members have no 26.4.1 member: `getSource` and `getFlowing` as fluids, `isSame`, `getFluidType`, `FluidType.canConvertToSource(FluidStack)`, `getDensity`, `getTemperature` and `getViscosity`. `animateTick`, `initializeClient`, the textures and the tints run on the client only.

`FlowingFluidProperties` gets a third field `extra: u16`, the index of the combination of the extra property values. It is 0 for a fluid without extra properties. So the state goes through the flow code of upstream with one more field. The automatic liquid block has the extra properties too. Its states are then not consecutive from the source state, so the fluid holds a table from the state to the block state and a table for the way back. A fluid with an own block gives the two functions `legacy_block` and `fluid_state` in place of the automatic block. A fluid with no block has air as the block of each state.

`World::get_fluid_height` (`crates/pumpkin-core/src/world/mod.rs:9751`) and `World::get_fluid_velocity` (`:4044`) compare the fluid id with the generated count, and ask the behaviour of a mod fluid. `clip.rs` is in `pumpkin-world` and cannot name `FluidLogic`. So the trait `BlockAccessor` (`crates/pumpkin-world/src/world.rs:88`) gets one method `fluid_shape(pos, state_id)` with the default `None`, and `World` answers it for a mod fluid. `None` keeps the full block that `clip_fluid` uses today.

`effects` of `entity_inside` collects the values of `InsideBlockEffectType`: freeze, clear freeze, fire ignite, lava ignite and extinguish, each with optional functions before and after. The collector applies them after the block scan, in the order of that enum, as vanilla does. The default of `entity_inside` adds extinguish when `can_extinguish` is true, as the NeoForge patch of `Fluid.entityInside` does. The call goes next to `on_entity_collision_fluid`, whose signature has no position, so `FluidBehaviour` gets a second method with the world and the position. Water and lava do not change.

#### Content kind

`ContentKind::Fluid` is a new kind in `crates/pumpkin-data/src/dynamic.rs:174`. A new module `dynamic_fluids.rs` of `pumpkin-data` holds the leaked `Fluid` values and three lookups: by full name, by id and by block state. The generated lookups `from_registry_key`, `from_id` and `from_state_id` (`tools/pumpkin-codegen/src/fluid.rs`) call them in the arm that returns `None` today. The hand-written `crates/pumpkin-data/src/fluid.rs` changes at these places:
- `Fluid` gets a reference to the property struct. The generated constants fill it with the vanilla values.
- `FlowingFluidProperties::to_state_id` uses `BlockStateId::new_vanilla`, which refuses a mod state. It uses the checked constructor `BlockStateId::new` for a mod fluid.
- `Fluid::of_block_state` answers water for each liquid state that `from_state_id` does not know. This stays correct only when the mod lookup runs first, so the lookup order is: generated, mod, water.
- `to_resource_location` adds the `minecraft:` prefix to each name. It adds the prefix only to a name without a namespace.

The registration also registers the liquid block through `dynamic::register_block`, with the one property `level` (0 to 15) and the liquid flag. Without extra properties the 16 states are consecutive, so `liquid_block_source` plus the level gives the state, as for water. The freeze takes the display state of level n from level n of the display fluid.

Ids: `empty` 0, `water` 1, `lava` 2, then the mod fluids in name order. `Fluid` gets a function that maps an id for `ContentIds::Real` and `ContentIds::Display`. The tags packet uses it. A fluid state on the wire is a block state, so the chunk packet needs no fluid code. Mod payloads that carry a fluid stack use the same function.

#### Flow

`FluidRegistry` entries come from `BlockRegistry::register_fluid`, which reads fixed ids from `FluidMetadata::ids()` (`crates/pumpkin-core/src/block/registry.rs:617`). The server builds the registry before the freeze and then shares it, so a mod fluid cannot enter it. `BlockRegistry::get_pumpkin_fluid` falls through to `content::behaviour::fluid_behaviour(id)` for an id that is not generated, as `get_pumpkin_block` does for a block. `content::behaviour` holds one `ModFlowingFluid` per mod fluid, in a third `Behaviours` table next to the blocks and the items. One type `ModFlowingFluid` implements `FluidBehaviour` and `FlowingFluid` (`crates/pumpkin-core/src/block/fluid/flowing_trait.rs:31`) and calls the `FluidLogic` of its fluid. The trait `FluidLogic` lives next to it in `pumpkin-core`, because `pumpkin-core` cannot depend on `ironpumpkin-mods`; `ironpumpkin-mods` re-exports it. The methods `flow`, `get_level_decrease_per_block`, `get_flow_speed` and `get_max_flow_distance` already take the world, so the mod values need no change of their callers.

Vanilla asks the fluid in the target position whether another fluid can replace it (`Fluid.canBeReplacedWith` with the `FluidState` of the target). Pumpkin has no such call: `can_be_replaced` in `physics.rs` reads block tags only, and `apply_spread` compares levels. Task 6.17 adds the method to `FluidBehaviour` with the water and lava rules, and calls it before the spread.

#### Fluid resources

`FluidResource` of M4 is a fluid only (`crates/ironpumpkin-mods/src/transfer/mod.rs:150`). It gets the component fields of `ItemStack`: `patch` and `custom_components` (`crates/pumpkin-data/src/item_stack/mod.rs:52`). It keeps no amount, as in NeoForge, where `toStack(amount)` adds it. The default components of a fluid are empty, because `ModifyDefaultComponentsEvent` changes items only.

The type moves to `crates/pumpkin-data/src/fluid_resource.rs`, because `FluidLogic` in `pumpkin-core` names it and `pumpkin-core` cannot depend on `ironpumpkin-mods`. `ironpumpkin-mods` re-exports it at the same path. The functions that read, write and compare the patch of an `ItemStack` become functions over the two fields, and both types call them. `FluidResource` loses `Copy`. `FluidResource::EMPTY`, `of(fluid)` and `fluid()` keep their signatures. New are `with_components`, `components_patch`, `with`, `without`, `matches`, `hover_name` and the NBT form with `id` and `components`.

The users of the type today:
- `crates/ironpumpkin-mods/src/transfer/mod.rs:148-190` (the type) and `:416` (`FluidStacksResourceHandler`, whose save gets the components);
- `crates/ironpumpkin-mods/src/transfer/handlers.rs:472` and `:563` (tests);
- `crates/ironpumpkin-mods/src/capabilities/mod.rs:62`, `:785` and `:790` (the fluid capability and its tests).

The Wasm contract does not change: no WIT file names a fluid resource. A later WIT record for it is an addition.

Task 6.47 does this work. The stream form (the fluid id, then the component patch, and for a stack the amount first) comes with its first sender, the recipe content payload of task 6.11.

#### Contact rules

9 mods of the scan call `FluidInteractionRegistry.addInteraction`, so the rules are in scope. The registry is a frozen map from a fluid id to one list of rules. The lists of water and lava start with the three rules of NeoForge (the static block of `FluidInteractionRegistry`), and the mod rules follow in registration order.

One function `contact_rules::can_interact(world, pos)` does the check, as `FluidInteractionRegistry.canInteract` does. It goes through the neighbours above, north, south, west, east, and for each neighbour through the list. The first match runs and ends the check. `placed` and `on_neighbor_update` of `ModFlowingFluid`, `water.rs` and `lava.rs` call it. It takes the place of `receive_neighbor_fluids` in `water.rs:23` and `lava.rs:97`, and the vanilla rules move from these two files to `contact_rules.rs`. They keep `form_from_fluid`, which fires the block form event.

One result differs from vanilla, as on NeoForge: the lava rule compares the neighbour with the fluid `minecraft:water`, where vanilla asks the tag `minecraft:water`. So a mod fluid in that tag does not harden lava without an own rule. The stone that lava makes when it flows down into water stays in `lava.rs:270`, because it is a part of `spread_to` and not a contact rule.

#### Buckets

`bucket.rs` compares item ids. Three sites need one helper call after their vanilla arms:
- the pickup of a source (`identify_fluid_pickup`): the helper returns the stack of `FluidLogic::bucket`;
- the fluid of a filled bucket (`bucket_content`): the helper reads the fluid of the mod bucket item;
- the placement (`try_place_liquid`): it writes `Block::LAVA` or `Block::WATER` today. It writes the source state of the fluid instead, for vanilla fluids too.

`bucket_evaporates` asks `is_vaporized_on_placement` for a mod fluid. The dispenser uses `dispense_filled_bucket_at` and the pickup function of `bucket.rs`, so it gets the mod fluids with no edit of its own for these two calls. The mod bucket item needs the vanilla dispense behaviour of a filled bucket: see the decision "Dispense behaviours".

#### Entities

Vanilla 26.4.1 keeps one tracker per fluid (`EntityFluidInteraction.java`). Pumpkin does not have this class. `Entity::update_fluid_interaction` (`crates/pumpkin-core/src/entity/mod.rs:3573`) keeps two slots, and it puts each fluid that is not lava into the water slot. Without a change, each mod fluid is water: it splashes, extinguishes, and resets the fall distance.

The change keeps the two slots for the vanilla fluids and adds a small list of trackers for mod fluids. The loop of the scan selects the slot by fluid id: water, lava, or a mod tracker. An empty list allocates nothing. The trackers and all rules on them live in a new IronPumpkin file `crates/pumpkin-core/src/entity/mod_fluid.rs`. The upstream files get call sites:

| Site at `a21655223` | Call |
|:--|:--|
| `entity/mod.rs:3573` scan and push | select the slot, push with `flow_scale`, apply `fall_distance_multiplier` |
| `entity/mod.rs:3567`, `:5643`, `:5655` inside a fluid | `entity_inside` with the world, the position and the effects |
| `entity/mod.rs:4869` `is_submerged_in` | eyes in a mod fluid |
| `entity/living.rs:2463-2510` jump | jump in a mod fluid |
| `entity/living.rs:2628`, `:2831` travel | `move_entity`, then the water movement; `drag` for a flying entity |
| `entity/living.rs:4510-4546` air | `can_drown` |
| `entity/player.rs:2825` swim, mining speed | the tags `minecraft:swimmable` and `minecraft:water` |

`Entity::is_in_water` stays true only for the fluid `minecraft:water`, as `Entity.isInWater` of 26.4.1 (`Entity.java:1647`). The rules read tags where vanilla reads tags. This gives a ported mod the vanilla way to make its fluid swimmable: it adds the fluid to `minecraft:swimmable`.

The consumers outside the living entities are a second task, because they touch other files: `vehicle/boat.rs:195` and `:509`, the boat dispense behaviour, `item.rs:491`, the arrow that stops burning, `farmland.rs:257`, the sugar cane survival check, concrete powder as a block and as a falling block, coral blocks, the sponge and the path type of `ai/pathfinder/pathfinding_context.rs:121`. These are the sites of the NeoForge patches that ask `canBeHydrated`, `supportsBoating` and `canFluidExtinguish`.

#### Cauldrons and transfer

The cauldron content table maps a block to a fluid, a volume and an optional level property, as `CauldronFluidContent` does. 1 mod of the scan registers content (`RegisterCauldronFluidContentEvent`), and mods with pipes read the table through the fluid handler. The table is in `ironpumpkin-mods`. `cauldron.rs` reads it through one hook function that `pumpkin-core` owns, because `pumpkin-core` cannot depend on `ironpumpkin-mods`. The bucket and cauldron handlers of the `transfer.fluid` package use the same table.

The stalactite drip has the two vanilla fluids in an enum (`CauldronDripFluid`, `crates/pumpkin-core/src/block/blocks/speleothem.rs:57`). It gets a third variant for a mod fluid. 1 mod of the scan sets the drip information.

#### Milk

10 mods of the scan call `NeoForgeMod.enableMilkFluid()`. The call `fluids::enable_milk()` of `ironpumpkin-mods` registers the fluid `minecraft:milk` with no liquid block and with the vanilla milk bucket as its bucket item. NeoForge owns this name in the `minecraft` namespace, so an internal function registers it and the public registration still refuses that namespace. The lookup by name accepts a name with and without the prefix `minecraft:`, because the save code strips it (`crates/pumpkin-world/src/chunk/format/mod.rs:551`). A second call does nothing.

#### Out of scope

- The data map `neoforge:fluid_temperatures`: it is new in 26.4.1, so the scan cannot show a use, and no Pumpkin code reads a temperature.
- Viscosity, density and temperature: the server of NeoForge 26.4.1 has no such property.

Rejected alternatives:
- A pair of fluids, still and flowing: 26.4.1 has no flowing id, so the client drops the entry and the tag ids do not match.
- A fluid whose liquid block is an M2 typed block of type `minecraft:water`: each check for the water block type then takes it for water.
- Mod fluids in the water slot of the entity scan (the state of the code without a change): a default NeoForge fluid does not extinguish, push or splash.
- A port of the whole `EntityFluidInteraction` class in place of the two slots: more than 40 files read `touching_water` and `water_height`, so each upstream merge would conflict.
- The full `IFluidExtension` surface: methods that no server code calls or that no mod overrides.

### Dispense behaviours

26.4.1 has no `DispenserBlock.registerBehavior`. An item has the component `dispense_behavior`, which names an entry of the synced datapack registry `minecraft:dispense_behavior`. An entry is a list of behaviours, and each has a `type` of the static registry `minecraft:dispense_behavior_type` (`DispenseBehavior.java:14-16`, 24 vanilla types). The dispenser runs the list until one behaviour succeeds or stops (`DispenserBlock.java:77-88`). The scan shows 23 mods that call `registerBehavior` and 5 that call `registerProjectileBehavior`, so the replacement is in scope.

Pumpkin has the vanilla lists as generated code: `behavior_kinds` maps a registry key to a list of `DispenseBehaviorKind` (`crates/pumpkin-data/src/generated/dispense_behavior.rs`), and `run_behaviors` walks it (`crates/pumpkin-core/src/block/blocks/redstone/dispenser.rs:351`). The change has three parts:
- `dispense_behavior_type` becomes a decoder registry in `pumpkin-core`. An entry is a name, a JSON decoder and a trait object with the methods `execute`, `play_success_sound`, `play_failure_sound` and `play_animation`. The last three have the vanilla defaults. `neoforge:fluid_container` is a built-in entry, because `DispenseFluidContainer` is now such a type.
- The directory `dispense_behavior` of the data packs loads at startup. An entry of a pack replaces the generated list of the same key. A list can mix vanilla types and mod types. A vanilla type decodes to its `DispenseBehaviorKind`; `shoot_projectile` and `transform_block` take their values from the JSON.
- `run_behaviors` asks the loaded table first and the generated table second. A server with no pack entry pays one check of an empty table.

A mod item names its behaviour in its default components, as each other component. An item with no component gets `minecraft:default`, as vanilla `Item` gives it.

The registry entries go to the client in the configuration phase as NBT with the `type` names. A `Real` client has the types of its mods. A `Display` client disconnects on an unknown type, so the encoder replaces each behaviour of a mod type by `minecraft:drop_item` for that connection. The client does not run dispensers, so nothing visible changes.

Rejected alternatives:
- A Rust call `register_behavior(item, behaviour)` as in 26.3: the client half of the ported mod ships the 26.4.1 data files, and a second source for the same fact can differ from them.
- A sync row for `dispense_behavior_type`: NeoForge does not sync it, because the registry data carries names.

### Block sound sets

26.4.1 replaces `SoundType` objects with the synced datapack registry `minecraft:block_sound_set`, and a block names a key (`BlockBehaviour.Properties.sound`). In the scan 12 mods construct a `DeferredSoundType` and 8 construct a `SoundType`. Pumpkin loads the files of the registry (`crates/pumpkin-core/src/data/datapack/dynamic_registry_loader.rs:105`), but a block state holds a `u8` index into the generated table `SOUND_TYPES` (`crates/pumpkin-data/src/block_state.rs:32`), and a mod block copies the index of its display state (`crates/pumpkin-data/src/dynamic.rs:973`).

`BlockDefinition` gets an optional sound set key. `None` keeps the copy from the display state. A key of a vanilla set gives its index. A key of a mod gets an index after the generated table at the freeze, and the loaded registry fills the entry at startup. `BlockState::get_sound_type` reads the mod table when the index is above the generated count. The index stays a `u8`, and the value 255 means silent, so the freeze fails with `RegistryError::RangeExceeded` when the vanilla and the mod sets exceed 255. Vanilla has 138 sets, so 117 remain for mods.

A set of a mod normally names mod sounds, and the five sounds of `SoundType` are values of the generated enum `Sound` (`crates/pumpkin-data/src/block_state.rs:43`), which has no mod sound. The five fields become `Option<IdOr<SoundEvent>>`, the holder type that the data components use (`crates/pumpkin-data/src/data_component_impl/mod.rs:630`). The codegen writes the vanilla table with `IdOr::Id`. A mod sound and an inline sound (`{"sound_id": .., "range": ..}`) are an `IdOr::Value` with the name and the range. The readers play through `World::play_sound_event_fine` and `play_sound_event_expect`, which take that type. A set that names a sound with no registry entry does not decode, so the loader skips it. The packs load after the freeze (`crates/pumpkin-core/src/server/mod.rs:545` and `:558`), so the check that a pack defines each key runs after the pack load. A block whose set is missing is silent and the server logs it, as vanilla takes `BlockSoundSet.EMPTY` for a missing key (`BlockBehaviour.BlockStateBase.getSounds`). A `Display` client plays the sounds of the display block for its own actions, and it gets the sound packets of the server by name.

Rejected alternative: the key as a string in each block state. The step sound reads it for each moving entity.

### World generation

The vanilla placement modifiers of #189 land first. Mod features and placed features get keys in an overlay table next to the generated enums (`research/worldgen-tickets.md` section 3.1, K1). The codegen adds one variant to the generated enum `PlacedFeature`: `Mod(u16)`, an index into the frozen overlay in name order. This index is an identity only. It has no part in the generation order or in a seed. `from_name` and `to_name` read the overlay for a name outside the `minecraft` namespace and for this variant. `PLACED_FEATURES` lookups fall through to the overlay. So a mod feature travels through the 63 files that name the type, and no signature changes.

The overlay holds one effective feature list per modified biome: the lists of all steps after the biome modifiers. One accessor returns the effective list of a biome, or the generated list when no modifier changed the biome. Four sites read the feature lists of a biome, and each goes through the accessor:
- `sort_features_per_step` in `generation/feature_order.rs`, which computes the order of the features of a dimension;
- `select_features_for_dimension` in the same file, which the feature step of `generation/proto_chunk.rs` calls;
- `BiomePlacementModifier` in `generation/feature/placed_features.rs`;
- the bone meal flowers in `block/blocks/grass_block.rs`.

Order: vanilla and mod features of a step are sorted together, as on NeoForge. NeoForge applies the biome modifiers at the server start and then clears the memoized order of each generator (`ServerLifecycleHooks.runModifiers`, `ChunkGenerator.refreshFeaturesPerStep`). The next use runs the vanilla `FeatureSorter.buildFeaturesPerStep` on the modified biomes:
1. The sources are the possible biomes of the dimension, in the order of the biome source. `feature_order.rs` has this order in its three biome lists.
2. A feature gets an encounter number the first time that a source names it. The walk goes through the biomes in order, through the steps of a biome and through the list of a step. One counter serves all steps.
3. Each feature of a biome points to the next feature of that biome, across the steps.
4. A depth-first search visits the nodes in the order (step, encounter number), and the reverse of its finish order is the sorted list. The features of one step, in that list, get the indices 0, 1, 2 and so on.

`sort_features_per_step` already is this algorithm. It does not change, except that it reads the effective lists. The three `LazyLock` orders of the dimensions compute at the first use, which is after the freeze of the overlay.

`add_features` appends its features to the end of the step list of each named biome, in the order of its holder set. A missing step list is created. `remove_features` removes them from the lists. So the order of the modifiers changes the list. The modifiers run in their registry order, which `ResourceManagerRegistryLoadTask` takes from the identifiers of the files: the file path with the ending `.json` first, then the namespace. So `a-b.json` comes before `a.json`.

Seed: `ChunkGenerator.applyBiomeDecoration` runs the features of a step in ascending index. Before each feature it calls `WorldgenRandom.setFeatureSeed(decorationSeed, index, step)`, which seeds the random with `decorationSeed + index + 10000 * step`. The index is the one of the sorted list of the dimension, not a position in the biome.

The owner chose this order on 2026-12-23. Two consequences follow:
- A mod feature or a removed feature can move the index of a vanilla feature. That vanilla feature then has another seed, so its positions change in new chunks, in every biome of the dimension that has it. Chunks that exist do not change. A world that gets a new mod can show a border between old and new chunks.
- With no change of a biome list, each index is the vanilla index. So a world without mod features and without biome modifiers has the vanilla terrain.

A cycle in the feature order is an error, as in vanilla: `Feature order cycle found, involved sources: ` and the biomes. Two biomes that name two features in opposite order make a cycle, and so does a feature that is twice in one biome. The order computes at the first decorated chunk of the dimension, and the error stops the server there.

An oracle test holds this order against a NeoForge `26.4.1.5-beta` server. The server has one added placed feature, `oracle:marker`, which `neoforge:add_features` adds to `minecraft:plains` in `vegetal_decoration`. A small NeoForge mod in `tools/vanilla-oracle/` prints the result of `FeatureSorter.buildFeaturesPerStep` for each dimension after the server start: step, index and name. The script records the capture with the feature and once without it. It fails when no vanilla index differs between the two captures, because the test then proves nothing.

The data packs already load before the worlds: `load_datapacks` runs before the world loop (`crates/pumpkin-core/src/server/mod.rs:558`, loop at `:570`), and the content freeze runs before both. The loader of `worldgen/feature` and `worldgen/placed_feature` fills the overlay in that first load, from the enabled packs and from the JSON values that mods register in code. The overlay then freezes. A reload skips the mod features and the biome modifiers. The template pools and processor lists of upstream reload as they do today.

The public registration contract is the 26.4.1 JSON of features and placed features (`worldgen/feature/` and `worldgen/placed_feature/`), in mod data packs or as JSON values in code. Reason: ported mods ship this JSON, and the internal feature structs of `pumpkin-world` change with upstream. They stay out of the public API of `ironpumpkin-mods`.

A feature file has its fields next to `type`, with no `config` object. The runtime JSON reader covers 12 feature types, with their placements: `ore`, `scattered_ore`, `tree`, `simple_block`, `random_selector`, `weighted_random_selector`, `simple_random_selector` (2 mods), `geode` (2), `random_boolean_selector` (1), `block_column` (1), `root_system` (1) and `waterlogged_vegetation_patch` (1). These are the vanilla types that the files of the scanned jars use, and a structure exists for each of them in `generation/feature/features/`. The type `random_patch` does not exist: a patch is a placed `simple_block` with the modifiers `count` and `offset`. The vanilla 26.4.1 pack has 165 files of these 12 types. The reader lives in an IronPumpkin module of `pumpkin-world` and extends the runtime parsers that exist there (`register_dynamic_template_pool_json` in `structures/jigsaw.rs:64`, `convert_raw_processor` in `template/processor.rs:1049`). A differential test parses every vanilla feature of the supported types and every vanilla placed feature that names one, from `assets/datapack` at run time. The pack must be the one of 26.4.1: the file `worldgen/feature/ice_crevasse.json` does not exist in the 26.3 pack. The test compares each result with the generated values. The feature structs derive `PartialEq` and `Debug` for it, one line per struct in the upstream feature files. A codegen arm that does not match the runtime reader then fails the test before it changes the terrain.

A mod type of these registries gets one enum arm that calls a trait object. The traits see the world through an object-safe facade over `GenerationCache`, not the internal structs. The registries are: `feature_type`, `placement_modifier_type`, `block_state_provider_type`, `trunk_placer_type`, `foliage_placer_type`, `tree_decorator_type`, `rule_test_type`, `height_provider_type` and `int_provider_type`. NeoForge biome modifiers (`add_features`, `remove_features`, `add_spawns`, `remove_spawns`) apply as an overlay per biome, frozen before the first chunk.

10 mods register an own biome modifier type, so the types are a decoder registry too. One trait serves the four built-in types and the mod types. Its method receives the biome, the phase and a builder of the biome. The server calls it for each phase of `BiomeModifier.Phase` in order, and in each phase for each modifier in the order that the feature order needs: the file path with `.json` first, then the namespace.

The builder has the parts of `ModifiableBiomeInfo.BiomeInfo.Builder`: climate, environment attributes, special effects, generation settings (features and carvers) and spawn settings. `biome_modifiers.rs` holds the result per biome, with one accessor per part that returns the generated value when no modifier changed the part. The readers call the accessor:

| Part | Readers |
|:--|:--|
| climate (`Weather`) | `crates/pumpkin-core/src/world/mod.rs:4610`, `:4638`, `:4666` and `:4888`; in `crates/pumpkin-world/src/generation/`: `feature/features/freeze_top_layer.rs:50`, `feature/features/lake.rs:156`, `surface/mod.rs:322`, `surface/terrain.rs:239` |
| attributes | the `get_value_*` functions of `crates/pumpkin-core/src/world/environment/mod.rs` that take a position: they ask the overlay before the dimension |
| carvers | `generation/generator/mod.rs:1025` (`uniform_carvers`) and `generation/carver/mod.rs:253` |
| spawns | `crates/pumpkin-core/src/world/spawner/natural_spawner.rs:669` and `:682`, `environment/mod.rs:244` and `:284` |
| special effects | none on the server |

The client needs the changed climate, attributes and effects. NeoForge removes the known pack mark of a biome whose network form changed, so the client gets the full entry (`ServerLifecycleHooks.ensureProperSync`). Pumpkin writes the changed fields into the entry of `minecraft:worldgen/biome` in the registry data, for each connection, because these fields hold vanilla values only.

The carver list accepts the vanilla carvers. The built-in types `add_carvers` and `remove_carvers` and mod carvers come with the carver work of the last design pass.

`add_carvers`, `carver_type`, `chunk_generator`, `biome_source`, `density_function_type`, mod biomes, mod structures and structure modifiers come last, in one design pass. The generator computes one carver list per dimension (`uniform_carvers`), the biome id is `u8`, and the structure keys and their save keys are generated. That pass decides between two routes. Option S1 of `research/worldgen-tickets.md` section 3.4 is an engine change: an overlay of the structure keys across about 8 files. The other route is the source patch route of M4 task 2.1.2. A modpack then patches the server source itself.

The structure template palette keeps the custom properties of mod blocks (#135). A palette entry of a mod block resolves its strings through `Block::from_string_properties` once and holds the state id, which saves back with every property. An entry that does not resolve keeps its saved form (`research/worldgen-tickets.md` section 5).

Rejected alternatives:
- Native Rust feature values as the public contract (research F1): an upstream change to a feature struct breaks every mod.
- Replacing the generated enum keys in about 25 files (research K2): a conflict with every upstream change to features.
- A wrapper type `Vanilla(PlacedFeature)` or `Mod(u16)`: the feature functions take the enum as a parameter, so the wrapper changes a signature in each of the 63 files.
- Mod structures in the first wave: the overlay of the structure keys touches the structure hot path before any ported mod needs a mod structure.

### Chunk tickets

#190 saves the vanilla forced chunks first. Then an owner store records the mod that owns each forced chunk of a world. A ticket with the NeoForge `forceNaturalSpawning` flag also makes its chunk count for natural spawning: `count_natural_spawn_chunks` (`crates/pumpkin-core/src/world/mod.rs:1405`) adds those chunks to the player chunks (`research/worldgen-tickets.md` section 4.4, T1). The owners save in the vanilla ticket file under the NeoForge key `neo_ticket_data`, in the NeoForge form `OwnedChunks`, which the spec gives. `RegisterTicketControllersEvent` registers a controller per mod.

The load has the order of `ForcedChunkManager`:
1. `readStoredTickets` decodes the list of the world. An entry of a controller that is not registered goes to a separate list of raw entries, with one warning. It loads no chunk. The other tickets are held inactive.
2. `activateAllDeactivatedTickets` calls the validation callback of each controller that has a ticket in the world. A callback sees only the tickets of its controller.
3. The tickets that remain become active, first the block owners and then the entity owners.

Each write of the ticket file adds the raw entries again, unchanged. When the mod returns, its entries take the normal path, and its validation callback decides about them. NeoForge removes them at the load: this is a deliberate difference (owner, fail-safe data rule, 2026-12-23).

Rejected alternative: replace the forced chunk set with the owner store (research T2). It needs more edits in `world/mod.rs`, an upstream file that changes often.

### Extension interface hooks

NeoForge adds each hook as a method with a default implementation to a vanilla class. It overrides the method in some vanilla subclasses (for example `TntBlock.onCaughtFire`). Pumpkin hard-codes those vanilla answers at the call sites.

26.4.1 renames hooks with high demand: `getSoundType` is `getSounds` and returns a block sound set key, `getFlammability` is `getBurnOdds`, `getFireSpreadSpeed` is `getIgniteOdds`, `getRailDirection` is `getRailShape`, and `onNeighborChange` with `getWeakChanges` is `handlesAnalogSignal` with `neighborChanged`. The Mods column carries the demand of the old name to the new row through `extension_moves.tsv`.

A mod registers a hook implementation per hook and per target with the builder of the target. The targets are blocks, items, entity types, block entity types and mob effects, as the rows of #184 need. The hooks of a fluid are the methods of `FluidLogic` in the Fluids decision, so `IFluidExtension` needs no slot table. The registration itself says which target overrides the hook, so no separate declaration exists. At the freeze, each hook that at least one mod implements gets a table indexed by the target id, with an empty slot for a target without an implementation. This change adds no method to the upstream behaviour traits.

The hard-coded vanilla answer of a hook moves into a function, as `can_perform_action` does. The function first resolves the vanilla type of an M2 typed mod block (`dynamic_types::block_type`), so a mod block of type `minecraft:tnt` gets the TNT answer. The call site reads the slot. A filled slot calls the mod implementation, and an empty slot calls the vanilla function. Each hook has a test with a mod target, a typed mod block and a vanilla target. The hooks land in descending order of demand, one task per group of related hooks.

Rejected alternatives:
- Default methods on the upstream behaviour traits: each hook adds a method to an upstream trait, and each call is a virtual call for every target.
- A bitset with a separate declaration per mod: a missing declaration silently disables an override.

### The remaining rows

These rows have no decision above: `ChunkDataEvent.Load` and `.Save`, `EntityEvent.Size`, `ModifyDefaultComponentsEvent`, `DefaultDataComponentsBoundEvent`, the three `RegisterCauldronInteractionEvent` rows (item interactions with a cauldron, not the fluid content of the Fluids decision), `neoforge:auxiliary_light_data`, `neoforge:entity_data_serializers`, `NeoForgeLootContextParams`, `common.advancements.critereon` and `common.command`. Each row gets a task after the scope rule, or becomes `not supported` with the reason in the inventory.

## Files each decision touches

Each task of tasks.md names the files that it changes. An upstream file gets call sites only. New code goes into new IronPumpkin files.

Several tasks need the same large files. This table gives the owner of each such file per wave, so tasks of one wave do not edit the same function.

| File | Tasks |
|:--|:--|
| `crates/pumpkin-data/src/dynamic_ids.rs` | 6.2 creates it with every sync row and the order function. Each later task adds the mod names of its registry to one row: 6.4, 6.5, 6.12 and 6.15 in one wave, then 6.13 (the mod-defined registries), 6.18 and 6.48 in one wave, then 6.10, then 6.11 |
| `crates/pumpkin-data/src/dynamic.rs` | 6.2, then 6.4 (the content kind) and 6.41 (the tag functions) in one wave, then 6.18, then 6.44 |
| `crates/pumpkin-core/src/net/java/configuration_tasks.rs` | 6.2 only: it reads the row list of `dynamic_ids.rs` |
| `crates/ironpumpkin-mods/src/registry.rs` | 6.4 (the match arms of `ContentKind`), then 6.18 (the match arms of `ContentKind`) and 6.13 (the freeze of the custom registries) in one wave |
| `crates/ironpumpkin-mods/src/registration.rs` | 6.4, then 6.13, then 6.44, then 6.29 |
| `crates/pumpkin-core/src/plugin/api/events/registries.rs` | 6.4, then 6.18 (the match arm of `ContentKind`) |
| `crates/pumpkin-data/src/item_stack/mod.rs` | 6.47 (the patch functions) and 6.48 (the matches on `IDSet`) in one wave |
| `crates/pumpkin-data/src/data_component_impl/hash_ops.rs` | 6.47 (the patch hash) and 6.48 (the hash of `IDSet`) in one wave |
| `crates/ironpumpkin-mods/src/transfer/mod.rs` | 6.47, then 6.20 (the hover name) |
| `crates/pumpkin-core/src/world/environment/mod.rs` | 6.28 only |
| `crates/pumpkin-core/src/content/behaviour.rs` | 6.17 (the fluid table), then 6.19 |
| `crates/pumpkin-core/src/server/mod.rs` | 6.25 only (`load_datapacks`) |
| `crates/pumpkin-core/src/net/java/login/known_packs.rs` | 6.41 (the tags), then 6.43 (the registry data per connection), then 6.45 |
| `crates/pumpkin-wasm-host/src/world.rs` | 6.4 (the caller of `block_entity_from_nbt`) and 6.41 (the two tag queries) in one wave |
| `crates/pumpkin-core/src/entity/mod.rs` | 6.6 (the shears of a leash), then 6.44 (the step sound), then 6.21 |
| `crates/pumpkin-core/src/entity/living.rs` | 6.48 (the matches on `IDSet`), then 6.44 (the fall sound), then 6.21 |
| `crates/pumpkin-core/src/entity/player.rs` | 6.5 (open and property packets) and 6.6 (the item ability call sites) in one wave, different functions; then 6.44 (the muffled step sound), then 6.21 |
| `crates/pumpkin-core/src/world/mod.rs` | 6.4 (block entity load), then 6.16 (forced chunks), then 6.46 (fluid height, flow and shape), then 6.28 (the climate reads) |
| `crates/pumpkin-data/src/fluid.rs` | 6.18, then 6.46 (the extra state index) |
| `crates/pumpkin-core/src/block/fluid/flowing_trait.rs` | 6.17, then 6.19 (the nested steps), then 6.46 (source and amount) |
| `crates/pumpkin-core/src/block/fluid/mod_flowing.rs` | 6.19 creates it, then 6.46 |
| `crates/pumpkin-core/src/block/registry.rs` | 6.17, then 6.21 (the call inside a fluid) |
| `crates/pumpkin-core/src/block/fluid/mod.rs` | 6.17, then 6.19, then 6.21 (the method with a position) |
| `crates/pumpkin-core/src/block/blocks/farmland.rs` | 6.7, then 6.38 |
| `crates/pumpkin-core/src/item/items/bucket.rs` | 6.20 only |
| `crates/pumpkin-core/src/block/blocks/redstone/dispenser.rs` | 6.48 (a match on `IDSet`), then 6.43, then 6.38 (the boat behaviour) |
| the loaders in `crates/pumpkin-core/src/data/datapack/` | 6.41 (tags), then 6.9 (all loaders), then 6.14 (five loaders), 6.10 (`recipe_loader.rs`) and 6.43 (`dynamic_registry_loader.rs`), then 6.36 (`dynamic_registry_loader.rs`) |
| `crates/pumpkin-core/src/data/datapack/mod.rs` | 6.41, then 6.9, then 6.45, then 6.26, then 6.28: each adds the call of its loader |
| `crates/pumpkin-core/src/data/datapack/dynamic_registry_manager.rs` | 6.43, then 6.44, then 6.45, in one wave in this order; then 6.28 (the biome entries) |
| `crates/pumpkin-world/src/generation/structure/template/processor.rs` | 6.8, then 6.41 (`BlockTagFilter`), then 6.26 |

Each task puts its test mod entry in a new file of `crates/ironpumpkin-test-mod/src/` and adds one `mod` line and one call to `lib.rs`. The parent module of a new file gets its `mod` line in alphabetical order. Tasks of one wave can add such lines to the same file; the later merge resolves the conflict. Each task puts its API in a new module of `crates/ironpumpkin-mods/src/`, except 6.5 (`menus/`).

## Order of work

tasks.md gives the tasks that each task needs. A task starts when they are done, so a task can start before the rest of its wave.

Four waves have serial steps:
- wave 1: 6.42, then 6.1, then 6.2 and 6.3;
- wave 4: 6.43, then 6.44, then 6.45;
- wave 7: 6.31, then 6.32;
- wave 8: 6.39, then 6.40.

| Wave | Content | Main needs |
|:--|:--|:--|
| 1 | The inventory on 26.4.1 and the scope rule; the id table and the sync rows; decoder registries; #135; the entity tick bench | M4 closed, the 26.4.1 tree compiles |
| 2 | Block entity types; menu types and data slots; item abilities; plantables and farmland water; command argument types; game rules; the shared flow code; data pack tags | the id table |
| 3 | Data conditions; mod-defined registries; chunk tickets; the fluid content kind; fluid resources with components; custom holder sets | the decoder registries, data pack tags, the shared flow code |
| 4 | Recipes; decoder registry use sites; mod fluid flow and contact rules; the feature overlay; dispense behaviours; block sound sets; mod datapack registries | data conditions, the fluid kind |
| 5 | Ingredients and recipe sync; buckets; mod fluids and entities; own fluid states, heights and shapes; the runtime JSON reader; data pack enchantment effects | wave 4 |
| 6 | Cauldrons and transfer; boats, items, plants and paths; world generation types; biome modifiers; the first group of extension hooks | wave 5 |
| 7 | The next hook groups; the last world generation design pass; the remaining rows; the other group (c) registries; the enchantment registries | the tasks that tasks.md names |
| 8 | The ported mod; the close | all |

## Migration

This change adds save data. It writes no new data into a world without mod content, so a vanilla world stays a vanilla world.
- Mod block entities save under the full type name. A world that loses the mod keeps the NBT and writes it back.
- Mod POI records and mod custom stats save under their names. A world that loses the mod keeps a POI record of an unknown type: the store keeps the name of each record, and a query skips a name that it does not know (`crates/pumpkin-world/src/poi/mod.rs:471`). The stats file keeps unknown stat keys.
- Mod game rules save under `modid:rule` keys in the game rule data. Unknown keys stay.
- Mod fluids save under the full fluid name in the scheduled fluid ticks. A world that loses the mod keeps those ticks: the chunk holds the saved form of a tick of an unknown fluid (`read_pump_v4_fluid_table`, `crates/pumpkin-world/src/chunk/format/mod.rs:535`) and writes it back, and the tick does not run. Vanilla drops it. The liquid block of an absent mod becomes an M2 placeholder with the liquid flag. It shows the display fluid, it does not flow, and it keeps its name and level in the save. `Fluid::of_block_state` answers water for it, so an entity in it is in water.
- Forced chunks with owners save the NeoForge `neo_ticket_data` key next to the vanilla forced chunk data. The tickets of an absent mod stay in the file, inactive, as the decision "Chunk tickets" says.

## Wave planning

When a wave is planned, the orchestrator writes one issue per task. The issue fixes the public API of the task in `ironpumpkin-mods` (names, signatures, error variants), the files the task creates or changes, and the acceptance criteria from the specs. The design and the research are its sources. An agent reports `question` on a contract that its issue does not fix. Tasks 6.30 to 6.35 get a design note in their issue first, because they have no decision here.

## Verification

- Each kind has a test mod entry in `crates/ironpumpkin-test-mod`. Its test registers, uses, saves and reloads the entry.
- The captures of NeoForge 26.3 in `tools/pumpkin-neoforge-client/captures/` do not fit 26.4.1. Task 6.42 records new ones from NeoForge `26.4.1.5-beta`.
- Each new registry sync row has a test through the headless client `tools/pumpkin-neoforge-client`, and a capture from a NeoForge `26.4.1.5-beta` dedicated server checks its names and order (`sync_rows_match_the_neoforge_26_4_1_capture`).
- Each new play-phase payload and the chunk packet have an in-process byte test against the stream codec of the decompiled NeoForge or vanilla source. The headless client does not decode chunk data or open menus.
- Each new kind has a test with a `Display` connection.
- Task 6.39 ports one mod of the reference modpack into `examples/modpack`. It is the mod with the fewest server classes whose kinds this change supports. The pack builds and boots from the modpack blueprint, the template crate that the unit CI builds.
- The performance guardrail runs in every wave that touches a tick, generation or lookup path. Task 6.10 adds a recipe lookup bench in `pumpkin-core`, and task 6.23 adds an entity tick bench. Each first records a baseline on master with the vanilla content, then runs again with the mod content of the test mod.
- The reviews follow `openspec/config.yaml`. The change closes with all levels of the CLAUDE.md section "Test levels" and `openspec archive modded-gameplay-parity`.

## Risks / Trade-offs

- [The ids of a new sync row differ from the ids that the encoders write.] -> The row and the encoders use one id function. The capture test checks the built-in names and their order.
- [Entity fluid interaction sits in upstream files that change often (`entity/mod.rs`, `living.rs`).] -> The fluid logic lives in a new file. These files get call sites only, and the two vanilla slots stay.
- [World generation has the largest upstream merge cost.] -> The overlay keeps the generated enums. The last design pass handles carvers, biomes and structures.
- [The runtime JSON reader and the codegen convert the same JSON twice and can drift.] -> The differential test compares both results for every vanilla feature of the supported types.
- [A mod removed from a pack leaves block entities, fluids and rules in the world.] -> Saves use names, and the server writes unknown data back unchanged. This holds for the scheduled ticks and the chunk tickets of an absent mod too, which vanilla and NeoForge drop. They cost a few lines in the save and do nothing.
- [A hook table costs memory over the whole id range.] -> A slot is one trait object reference (16 bytes on 64-bit targets). A table exists only for a hook that at least one mod implements.
- [A mod decoder parses data pack JSON, and open screen extra data comes from mod code.] -> Data packs are trusted server content, as in vanilla. Decoders return errors, not panics, and a decode error skips the file with a log line. The decoder registries reject the `minecraft` namespace.
- [The `u16` block entity type index (`u16::MAX - 1` types, because `u16::MAX` means none) and the `u8` biome id limit the number of mod entries.] -> The freeze fails with `RegistryError::RangeExceeded` when a kind exceeds its range. The last world generation design pass handles the biome id.
- [The freeze rejects a wrong fluid link or a duplicate block entity creation set, so the server does not start.] -> This is the choice of the owner for the bucket and the cauldron links (2026-12-23). The error names the mod and the entry. A test checks each error.
- [The demand comes from a scan of 21.1 jars, and 26.4.1 renames members.] -> `extension_moves.tsv` maps the old names. Task 6.42 fails when a row loses its demand through a rename.
- [A mod dispense behaviour in the registry data disconnects a vanilla client.] -> The encoder replaces it for a `Display` connection. A test decodes the registry data of that connection against the 24 vanilla types.
- [A ported mod outside the reference modpack meets a `not supported` row.] -> The row returns to `planned` when a ported mod needs it, and the scope rule implements it.

## Open Questions

None blocks wave 1. Each question names the task that closes it.
- Whether an unknown structure start survives a save (task 6.25).
- Whether a world with only a forced chunk ticks with no player (task 6.16).
- The last world generation design pass decides between option S1 and the source patch route (task 6.31).
