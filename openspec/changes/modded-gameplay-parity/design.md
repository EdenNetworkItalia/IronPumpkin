# Design

## Context

IronPumpkin is a fork of the Pumpkin Minecraft server. It merges upstream Pumpkin often, so each change to an upstream file costs merge work. This change is the milestone M5 "Modded gameplay parity". The roadmap of the pinned status issue #29 calls it phase 6.

Terms:
- A native mod is a Rust crate that links against `ironpumpkin-mods`. A modpack includes it.
- A ported mod is a NeoForge mod. A native mod replaces its server half.
- The client half of a ported mod is the original NeoForge jar on a NeoForge 26.4.1 client.
- The target is Minecraft 26.4.1 (protocol 779, data version 5141, data pack format 129) and NeoForge `26.4.1.5-beta`. A Java class name without a tree name in this file means that version.
- A Wasm plugin is a v0.2 Pumpkin plugin. It is not a mod.
- The freeze is the one point at startup where the mod tables close and get their ids. It runs after the startup hook in which mods register their content, and before the first world loads (`Server::new` calls `content::run`). A data pack reload does not freeze again.
- The inventory is the set of tables in `docs/neoforge-inventory/inventory.md`. Its section "How the generator classifies a row" defines the statuses `supported`, `planned`, `not supported` and `client-only`.
- The demand of a row is the number of mods of the reference modpack scan that use it on the server. The scan reads jars for Minecraft 21.1. When a member has a new name in 26.4.1, `tools/modpack-scan/extension_moves.tsv` maps the names, so the demand stays with the row. The scan is `docs/neoforge-inventory/modpack-usage.md`, and the Mods column of `mapping-table.md` in the same folder gives the demand per row.
- Group (a): a static registry whose entries hold an id and data, with no server behaviour.
- Group (b): a static registry whose entries hold an id and a server behaviour in a Rust trait object.
- Group (c): a static registry that needs an engine change (`research/generic-registries.md` sections 1.1 to 1.3).
- Registry sync sends the ids of a registry to the client in the configuration phase. Recipe content sync sends recipes to the client in the play phase.
- The performance guardrail is the rule of `openspec/config.yaml`. The benches that it names must not report a regression that Criterion marks as significant.

M4 gives native mods the NeoForge events and APIs over the content kinds that the M2 content registry backs. These kinds are blocks, items, entity types, tags, data component types, sound events, mob effects and attributes. The inventory describes NeoForge 26.4.1. It marks a row `planned` with the prefix `M5 engine extension:` when the row needs an extension point that the engine lacks. The extension interface tables have one row per hook, and a hook with no engine call site has the same prefix. Task 6.1 applies the scope rule to all these rows and counts them.

Parts of this change build on four vanilla parity fixes of M4 (M4 tasks.md, tasks 2.48 to 2.51):
- #189 adds the vanilla placement modifiers `cuboid`, `random_chance` and `randomly_selected` to world generation.
- #190 saves the vanilla forced chunks, and it fixes the positions and the block of the fluid spread event.
- #191 sends the vanilla recipe sync, cooks data pack cooking recipes, and reads `"#tag"` ingredient strings.
- #192 sends the vanilla update tag of each block entity in the chunk packet.

The research for this change is in `research/` of this folder, one file per area. Its text and its `path:line` pointers describe master `db6227715` and Minecraft 26.3. Where a research file and this design differ, this design is right. This design names our code by file and function. A line number in it points into the vanilla or the NeoForge sources. The labels "option A", "K1", "T1" and "S1" name the options of the research file that a decision cites.

| File | Area |
|:--|:--|
| `research/block-entities-menus.md` | block entity types, menu types, data slots |
| `research/generic-registries.md` | the static registries, item abilities, mod-defined registries |
| `research/recipes-conditions.md` | recipes, ingredients, `neoforge:conditions`, game rules |
| `research/fluids.md` | the 26.3 fluid model; only its sections on the Pumpkin flow code, buckets and cauldrons still help |
| `research/worldgen-tickets.md` | world generation, biome modifiers, chunk tickets, #135 |

The table maps the 157 rows outside the extension interface tables to the decisions below. These are the rows with the prefix before the scope rule, and the last column gives the rows that stay `planned` after it. The `fluid` and `game_rule` rows of the static registry table belong to the Fluids and Game rules decisions.

| Decision | Rows | Planned |
|:--|--:|--:|
| Shapes of the static registries | 78 | 42 |
| Data conditions | 17 | 15 |
| Mod-defined registries and holder sets | 12 | 12 |
| Fluids | 8 | 8 |
| Item abilities, special plantables, farmland water, minecart collision | 7 | 6 |
| World generation | 5 | 5 |
| Chunk tickets | 4 | 4 |
| Mod menu types and data slots | 4 | 4 |
| Recipes | 2 | 2 |
| Mod block entity types | 1 | 1 |
| Game rules | 1 | 1 |
| The remaining rows | 18 | 12 |
| Total | 157 | 112 |

The section "The remaining rows" also decides four rows that the table counts under another decision: `DeferredRegister#addAlias`, `IRegistryExtension`, `IShearable` and `ChunkTicketLevelUpdatedEvent`.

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

Task 6.1 applies the rule to the inventory before the first implementation task. Under the rule, 36 of the 79 static registries become `not supported`. The other 43 are 5 in group (a), 15 in group (b) and 23 in group (c): 16 for world generation, `command_suggestion_type`, which needs no entry, and 6 others.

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
| Structure modifiers | `structure_modifier_serializer` 1 mod | task 6.58, with mod structures (6.55) |
| Command suggestion types | `SuggestionProviders.register` 1 mod (Custom Machinery) | task 6.12: both providers list server data, so the tree names `minecraft:ask_server` and the registry gets no entry |
| `context_key_set` | no mod of the reference modpack uses it | no task |

### Extensions stay in bounded modules

A mod registers each entry before the freeze. Its id is the generated count plus its position in name order. The generated lookups fall through to the frozen mod table. No generated file changes by hand. The extension code lives in new IronPumpkin modules. An upstream file gets only the call sites that the table "Files each decision touches" lists.

Rejected alternative: data-driven tables in place of the generated enums. They touch every upstream file that changes often, on each merge (`research/block-entities-menus.md` option C, `research/recipes-conditions.md` option C).

### Each registry has a policy for vanilla clients

M2 maps every mod entry to a vanilla display entry for a connection in the `ContentIds::Display` mode (the enum `ContentIds` in `crates/pumpkin-data/src/dynamic.rs`). A connection is in the `Display` mode unless it completed the NeoForge registry sync of M3 (`handle_task_reply` in `crates/pumpkin-core/src/net/java/configuration_tasks.rs`). A NeoForge client completes that sync only when it has every mod whose entries are in the rows, as on NeoForge (`ClientPayloadHandler.java:103-108`). The Pumpkin client-required check (`admit_client_without_neoforge` in `crates/pumpkin-core/src/net/java/neoforge.rs`) disconnects a client without NeoForge when a client-required mod exists.

Each registry spec of this change states one policy for a `Display` connection. The policies are:
- map to a vanilla display entry. A particle maps to an option-less vanilla particle, so the client never decodes foreign option bytes. Fluids, potions and villager professions map to a vanilla entry.
- replace the data. A dispense behaviour of a mod type becomes `minecraft:drop_item` in the registry data. An enchantment loses its parts that name mod entries, as the decision "Data pack enchantments" says.
- leave the data out. The chunk packet and the block entity data component leave out the data of a mod block entity type. The tags packet leaves out the mod ids of a tag. The statistics packet leaves out the mod custom stats. The command tree leaves out the nodes of a mod argument type, as the NeoForge `CommandTreeCleaner` does.
- refuse the action with a defined error. Opening a mod menu type fails with the error of the menu spec.

The encoders apply the policy. The code that builds a packet does not decide it. The encoders are: the registry data of the configuration phase, the particle, potion and map decoration packets, the villager data of the entity metadata, the chunk packet, the block entity data packet, the `block_entity_data` item component, the tags packet, the statistics packet, the command tree, the open screen packets and the game rule values packet.

Rejected alternatives:
- Refuse a vanilla client when a pack has mod content. M2 and M3 already serve vanilla clients with display entries, and many server-only mods need no client half.
- Keep the entries of a client-optional mod out of the rows. It does not match the M2 rows, and a NeoForge client with the client half then loses the content.

### Shapes of the static registries

A synced registry gets an entry in one runtime id table, keyed by registry id. The table holds the group (a) registries, the synced group (b) registries, `command_argument_type`, the menu type registry, `neoforge:ingredient_serializer`, `neoforge:fluid_ingredient_type` and `neoforge:holder_set_type`. It lives in `pumpkin-data` next to the M2 content tables, because `pumpkin-world` (the points of interest) and `pumpkin-core` both read it. Each registry has one spec with its vanilla count and its vanilla names, and a count test against the generated lookups. The generated types (`Particle`, `PoiType`, `Potion`, `MapDecorationType`) stay. An id-based function next to each type accepts a mod id. A mod names the display entry of each entry at registration, as the M2 builders do, for a registry whose policy maps to a display entry. The id table has its own `IdTableError` with the registry id and the entry name. `RegistryError` holds a `ContentKind`, which an id table registry does not have.

A group (b) registry that NeoForge does not sync needs no numeric id. It gets a decoder registry next to its use site: a map from a name to a decode function that returns a trait object. The map rejects a duplicate name and the `minecraft` namespace, and it closes at the freeze. `LootModifierTypes` in `crates/pumpkin-core/src/world/loot/modifiers.rs` already has this shape. A generic `DecoderRegistry<T>` in `pumpkin-util` serves the loot, trigger, predicate, condition, world generation and holder set type registries; `pumpkin-core` and `pumpkin-world` both depend on `pumpkin-util`. `LootModifierTypes` moves onto it. The registries themselves live in `pumpkin-core` next to their use sites, with the traits that mods implement. Each trait takes the full `pumpkin-core` context: the loot context of a roll, the `ItemStack`, the entity and the world. The loot use-site enums live in `pumpkin-util` (`loot_table.rs`), which cannot name these types. So a `Custom` arm of `DynamicLootCondition`, `LootFunctionKind` or `DynamicLootEntryKind` holds a type-erased value: the type name and an `Arc<dyn Any + Send + Sync>`, with a manual `PartialEq` (the same name and the same `Arc`). The `pumpkin-util` parser gets a decode hook from `pumpkin-core` for a type that it does not know. The use site downcasts the value to the trait object of its registry. `AdvancementTrigger` and the predicates live in `pumpkin-core` and hold the trait object directly. Pumpkin has one enum for both context number registries, `LootNumberProvider` (`crates/pumpkin-util/src/loot_table.rs`). It gets one `Custom` arm, and both registries share one trait that returns an `f64`. An integer use site rounds that value as it rounds the vanilla arms. The enum loses `Copy`, because the arm holds an `Arc`.

Rejected alternatives:
- One `ContentKind` variant per registry: about 44 new variants in `pumpkin-data`, with ids that no packet uses (`research/generic-registries.md` section 2.2).
- A change to the generator for each registry: it conflicts with each upstream change of the generator.
- Server-only registries in the numeric id table: a count spec and a count test for each, for ids that never reach the wire.
- The trait of a loot `Custom` arm in `pumpkin-util`, with a context trait that `pumpkin-core` implements: `pumpkin-util` cannot name `ItemStack` or the entities, so a mod loot function cannot change a stack through it, and `Any` cannot carry the borrowed loot context.

Under the scope rule, these registries remain:
- group (a): `particle_type` (41 mods), `point_of_interest_type` (9), `potion` (5), `custom_stat` (5), `map_decoration_type` (2);
- group (b), synced: `recipe_serializer` (74), `recipe_type` (49);
- group (b), not synced: `trigger_type` (19), `loot_function_type` (16), `loot_pool_entry_type` (7), `loot_condition_type` (7), `data_component_predicate_type` (5), `dispense_behavior_type` (23, from `registerBehavior`), `context_int_provider_type` and `context_float_provider_type` (3 together, from `loot_number_provider_type`), `enchantment_effect_component_type` (3), `height_provider_type` (2), `int_provider_type` (1), `entity_sub_predicate_type` (1), `enchantment_entity_effect_type` (1).

The point of interest store holds each record with the name of its type (`PoiEntry` in `crates/pumpkin-world/src/poi/mod.rs`). An unknown name already stays in the save. `PoiRecord` is the result of a query and holds the generated enum `PoiType`. The new type `PoiTypeId(u16)` in `pumpkin-data` replaces the enum in `PoiRecord` and in the predicates of the queries. It has `From<PoiType>`, `max_tickets()` and `valid_range()`. A mod registers a point of interest type with its block states, `max_tickets` and `valid_range`, as the vanilla record `PoiType` has them. The type works with `ExtendPoiTypesEvent` of M4, which `run` in `crates/ironpumpkin-mods/src/lifecycle.rs` fires. `poi_type_for_state` in `crates/pumpkin-core/src/content/poi.rs` returns a `PoiTypeId`.

The two enchantment registries build on the decision "Data pack enchantments": task 6.36 makes the effects of a data pack enchantment run, and task 6.37 adds the mod effect types. `height_provider_type` and `int_provider_type` decode inside placements, so their use site is the runtime JSON reader of the World generation decision.

Under the scope rule, the group (c) registries outside world generation are `command_argument_type` (21 mods), `fluid` (16), `villager_profession` (7), `memory_module_type` (3), `sensor_type` (2) and `activity` (1). `fluid` belongs to the Fluids decision. The sections "Villager professions" and "Brain memories and sensors" decide the last four. The client parses the command tree, so NeoForge syncs `command_argument_type` (`NeoForgeRegistriesSetup.VANILLA_SYNC_REGISTRIES`), and it gets a registry sync row. In 26.4.1 the contract of an entry is `SerializableArgument.Type`: a stream codec for the packet and a map codec for JSON. The registry `command_suggestion_type` gets no entries, as the scope table says.

The trait `ArgumentType` with `client_side_parser` is in `crates/pumpkin-command/src/argument_types/argument_type.rs`, and `pumpkin_core::command` re-exports it. `client_side_parser` returns the protocol enum `ArgumentType`. This enum gets the arm `Mod { id: u16, data: Box<[u8]> }`: the id comes from the id table, and the encoder of the mod fills `data`. The packet names a node by its index. For a `Display` connection, `send_c_commands_packet` leaves out each node of a mod argument type and each node below it. Then it numbers the remaining nodes again, and the children and the redirects use the new numbers. A node whose redirect target is left out loses the redirect, as in the NeoForge `CommandTreeCleaner`.

The 16 world generation registries belong to the World generation decision.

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

One function in `dynamic_ids.rs` computes this order at the freeze. For a server without mods the order is the one below. The capture `run-b-neoforge.jsonl.gz` in `tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/` has it too:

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

Names. A registry with a generated lookup takes its vanilla names from that lookup. The others have no list in Pumpkin, for example `minecraft:recipe_display`, `minecraft:slot_display`, `minecraft:context_key_set` and `minecraft:command_suggestion_type`. The file `assets/neoforge/synced_registries.json` holds their names in id order, and the names that NeoForge adds to a vanilla registry, for example `neoforge:modid` in `minecraft:command_argument_type`. It comes from the capture `captures/neoforge-26.4.1.5-beta/`. The codegen turns it into a generated table.

The names of `neoforge:synced_attachment_types` come from `plugin::attachments::synced_types_snapshot` in `pumpkin-core`, which `pumpkin-data` cannot call. So the row list has one slot for that row, and `pumpkin-core` fills it at the freeze. The order in this row is the registration order.

Test. `sync_rows_match_the_neoforge_26_4_1_capture` in `tools/pumpkin-neoforge-client/tests/capture.rs` encodes the rows of a server without mods with `pumpkin-data`. It compares them with the capture: the start list, the order of the payloads, and each id and name.

A row and the packet encoders use the same id function. Reason: the client takes the ids from the row (`RegistryManager.applySnapshot`), so a row whose ids differ from the ids that the encoders write breaks the client without an error. A NeoForge 26.4.1 client also throws when a codec reads an id of a registry that NeoForge does not sync (`RegistryManager.assertIsSyncedBuiltInRegistry`), so a row outside this list never helps.

Rejected alternative: a row only for a registry whose ids a packet of the server carries. The payloads of mods carry ids too, and the server cannot know which.

### Mod block entity types

The `block_entity_type` and `menu` registries are separate rows of the inventory, outside the 76. A mod block entity type is a new content kind in `pumpkin-data` with a factory in `pumpkin-core`, as `EntityFactory` does for entity types (`research/block-entities-menus.md` option A). The registration takes:
- the type name;
- the blocks that create the type;
- the blocks for which the type is valid;
- a factory that makes a new block entity from a position and a block state;
- a loader that returns the saved block entity for a position, a block state and its NBT, or an error;
- a flag that says whether only a game master sets the data from an item (`onlyOpCanSetNbt`), false by default.

On an error of the loader the server creates no block entity. It keeps the NBT in the pending block entities of the chunk, writes it back unchanged, and logs the type and the position once. An empty block entity in its place would overwrite the data at the next save.

The `BlockEntity` trait of upstream does not change. A block entity moves in three steps: `close` stops the old object, `move_content` empties it into the copy, and the copy takes its place. The defaults of both methods handle `get_inventory()` only. So a mod block entity with other content, for example a second inventory or a tank, implements both methods for all of it. After `close`, no handler, capability or menu of the old object gives content. Without this, a hopper that still holds the old object takes the content a second time.

A mod type that does not tick does not override `tick`. The tick loop then makes one virtual call, the same as for a vanilla type. The `u16` type index of a mod type is the generated count plus its position, so the block state field and `u16::MAX` as "none" stay.

Each site that resolves a type through the generated list calls one helper (`research/block-entities-menus.md` section 1). #192 adds the helper for the chunk packet: it matches the full name, and the generated list answers only for the `minecraft` namespace. This change extends it to the other sites and to the mod table. A test with the name `examplemod:chest` checks the helper. A name that resolves to no type stays out of every packet. The NBT load path has no block state. This change adds a block state parameter to `block_entity_from_nbt` and to its callers. `take_data` and `take_content` run when the block is already gone, so they get the state that the block entity had. Their callers read it before they replace the block. When the loader fails in one of these two functions, the function still calls `close` on the old block entity. `take_data` then writes the data of the old object again and returns it. An item can leave the object between the first write and the close.

The update tag source of a mod type is `Own`: a pending block entity becomes live before the server sends its tag. The public API exports `sync_read_items_from_nbt` and `UnreadSlots`, the reader of the vanilla containers. It keeps a slot whose item belongs to another absent mod.

The creation set fills the block state field of mod blocks at the freeze. It uses the store of the M4 `BlockEntityTypeAddBlocksEvent` (`dynamic_types::add_block_entity_block`), and the same rule: when two types claim one mod block, the first wins with a warning. The event adds a block to the valid set of a type. For a mod block with no creation type, it also sets the creation type, as M4 does today, so an addon block can create the block entity of its base mod. The valid set only answers the validity check, as on NeoForge. A vanilla block in a valid set does not change what the vanilla block creates. The capability registration and `BlockEntityTypeAddBlocksEvent` accept mod type names.

Rejected alternatives:
- A freeze error for two claims on one block: it changes the M4 event, and NeoForge has no such conflict.
- A per-type `ticks` flag: it needs a flag read or a second tick set in the tick loop, for a cost that no bench showed.
- A change of the `BlockEntity` trait for the type id: it touches every vanilla block entity file.

### Mod menu types

A menu type is a name only. It is an entry of the id table with the shape of a group (a) entry, synced as `minecraft:menu` after the 26 vanilla types. `ScreenHandlerBehaviour` keeps `window_type` for the vanilla types. It gets a second field for a mod menu type id. The function `is_player_inventory()` is true when both fields are `None`. It replaces each check `window_type().is_none()` that means the player inventory, because a mod menu has no `window_type` either.

26.4.1 has no `openMenu` overload with a data writer. The menu provider writes the extra data (`IMenuProviderExtension.writeClientSideData(ServerPlayer, AbstractContainerMenu, buf)`). In `ironpumpkin-mods` the trait `MenuLogic` has the role of the provider, so it gets the method `write_client_side_data(&self, player, menu, out)`, whose default writes nothing. `open_menu(player, definition, logic)` keeps its signature. The open code is in `pumpkin-core` and knows only `ScreenHandlerFactory`. So this trait gets the method `write_client_side_data(&self, player, handler, out)` with an empty default, and the `Factory` of `ironpumpkin-mods` forwards it to the `MenuLogic`.

The open path follows the patched `ServerPlayer.openMenu`, with the cancellable `InventoryOpenEvent` of Pumpkin before the packet: close the open menu, create the new menu, fire `InventoryOpenEvent`, call `write_client_side_data`, send the open packet, initialise the slots, set the open menu, fire the NeoForge open event. For a mod menu type, `InventoryOpenEvent` has `window_type: None` and the id in the new field `menu_type: Option<u16>`. A handler of the event can open its own menu, so the server closes the open menu again after the event, as `open_handled_screen` does today. The packet is `neoforge:advanced_open_screen` when the method wrote at least one byte. Otherwise it is the vanilla open packet, also for a mod menu type. The payload has the window id as a VarInt, the menu type id as a VarInt, the title, and the bytes with a VarInt length. A `Display` connection gets the vanilla open packet without the extra data for a vanilla menu type. For a mod menu type it gets a new `MenuError` variant that names the menu type; without it, a missing `window_type` in `open_handled_screen` gives `MenuError::Cancelled`. The check runs before the open menu closes. This replaces the planned requirement of the M4 menus spec for opening a mod menu type.

The sync handler (`update_state` and `update_property` in `crates/pumpkin-inventory/src/sync_handler.rs`) cuts a data slot value to `i16` today. The method `InventoryPlayer::enqueue_property_packet` becomes `enqueue_property(sync_id: u8, property: i16, value: i32, window_type: Option<WindowType>)`, so the value stays an `i32` up to the send. The implementation in `player.rs` builds the packet. A data slot value goes out as `neoforge:advanced_container_set_data` to a client that has that channel, for every value. It goes out as the vanilla 16-bit packet to the other clients. The NeoForge patch of `ServerPlayer.broadcastDataValue` does the same. The payload has the container id as a byte, the slot as a short and the value as a VarInt. M4 checks that a menu keeps the slot layout of its vanilla menu type. That check applies to vanilla menu types only.

Rejected alternatives:
- An extra data argument of `open_menu`: 26.4.1 has no such call, and a ported provider then needs a second place for the data.
- A new content kind for menu types: a second mechanism for a name-only registry.
- The vanilla data slot packet when the value fits in 16 bits: it differs from NeoForge, and a client mod that listens for the payload misses values.
- A change of the type of `window_type`: about 220 lines in upstream screen handlers.

### Item abilities, special plantables and farmland water

`ItemAbility` is a named value. A mod can add new values. One function `can_perform_action(stack, ability)` replaces the identity and tag checks of the vanilla abilities at their call sites (`research/generic-registries.md` section 3.1). The function carries the vanilla answers. An item behaviour can answer for a mod item. `ItemAbility` wraps the ability names that `crates/pumpkin-core/src/plugin/api/events/level/block.rs` has as string constants. The tool modification step (`level_events::tool_modification`) asks the ability, as `IBlockExtension.getToolModifiedState` does. `spyglass_scope` gets its answer and has no caller, because no Pumpkin code asks for it. `SpecialPlantable` (8 mods) is a trait object on the item. The villager farming code and the villager pickup check call it (the patches of `HarvestFarmland` and `Villager`), with the `neoforge:villager_farmlands` tag of M4 #183. The farmer takes one item from its inventory and then calls the plantable. The item goes back when the plantable refuses, so no step has the plant and the item at once. NeoForge shears a sheep, a snow golem, a mooshroom, a bogged, a copper golem or a sulfur cube from `ShearsItem.interactLivingEntity`. Only a shears item shears them. These entities keep their item check. `FarmlandWaterManager` (2 mods) is a ticket store that `is_water_nearby` reads. The store is one field of `World`. A box ticket is in the list of each chunk that the box touches. It leaves when its master chunk unloads, the chunk nearest to the centre (`FarmlandWaterManager.addAABBTicket`). `IMinecartCollisionHandler` (no mod) is `not supported` under the scope rule.

Rejected alternative: an ability check inside each item behaviour. The vanilla checks stay spread over about 12 sites, and a mod item cannot answer for a vanilla ability.

### Mod-defined registries and holder sets

`NewRegistryEvent#create(RegistryBuilder)` maps to a `CustomRegistry<T>` in `ironpumpkin-mods` (`research/generic-registries.md` section 4, option B). It freezes with the other mod registries. Its entries stay in `ironpumpkin-mods`. 25 mods of the scan call `sync(true)`. Such a registry gets a sync row: the freeze gives its names in id order to the row list of `dynamic_ids.rs`, also when it is empty. `CustomRegistry::id_of` gives the id for the payloads of the mod. A registry without `sync(true)` has no row, and an id of it must not go into a payload.

Custom holder set types (`neoforge:holder_set_type`, 1 mod) are entries of the id table, with a decoder for data files next to the tag reader and a stream codec. The four NeoForge types `neoforge:any`, `neoforge:and`, `neoforge:or` and `neoforge:not` are built-in entries with the ids 0 to 3, because the data files of ported mods can name them.

A custom holder set goes to a `Real` connection in the NeoForge form (the patch of `ByteBufCodecs`): the VarInt `-1 - id` of the type, then the data of the type. `any` has no data, `and` and `or` have a list of holder sets, and `not` has one holder set. A `Display` connection gets the direct list of the members, which NeoForge also sends to a client without NeoForge. In Rust the enum `IDSet` (`crates/pumpkin-data/src/data_component_impl/mod.rs`) gets the variant `Custom` with an `Arc` of the type and its data. `serialize_idset` and `deserialize_idset` (`crates/pumpkin-protocol/src/codec/data_component.rs`) write and read it. Each match on `IDSet` asks one function `contains`.

`ModifyRegistriesEvent` (2 mods) and the registry callbacks (7 mods) attach to the mod tables: an add callback runs per entry at registration, and a bake callback runs once after the freeze. A clear callback never runs, because the tables never clear.

`NewDatapackRegistryEvent` is in scope with 15 mods. A mod defines a datapack registry with a name, a decoder and an optional network encoder. Its files are in the pack folder `data/<namespace>/<registry namespace>/<registry path>/`, as for each NeoForge registry. They load at startup with the conditions, after the vanilla dynamic registries, and a reload does not load them again. The entries of a registry with a network encoder go out in the configuration phase next to the vanilla registry data, to a `Real` connection only, because a vanilla client disconnects on an unknown registry. A file that does not decode is skipped with a log line, as in each other loader. This does not make the sync wrong. The client takes the entry list and the ids from the registry data packet, and the server sends the entries that it loaded, with their full content. So a skipped entry is absent on both sides. The server never leaves the content out in favour of a known pack of the client, because then the client could load a file that the server skipped.

Rejected alternatives:
- A generic registry in `pumpkin-data`: a change in a crate that every upstream merge touches, for registries that only mods read.

### Data pack tags

Vanilla loads the tags of every static registry from the data packs (`TagLoader`), in pack order: each file adds its entries to the tag, `replace` clears the entries of the earlier packs, an entry `{"id": .., "required": false}` is optional, and a tag that names a missing required entry does not load and is logged (`TagLoader.build`). `DependencySorter` leaves out the reference that closes a cycle when it orders the tags. That reference then names a tag that is not built yet, so it is a missing reference: a required one stops its tag, and an optional one is skipped. NeoForge adds the `remove` list (the patches of `TagFile` and `TagLoader`). The bound tags answer every tag check, and the server sends them in the tags packet at the join and after a `/reload` (`PlayerList.reloadResources`).

`PackTags` in `crates/pumpkin-core/src/data/datapack/tag_loader.rs` reads the tag files of the enabled packs and resolves them with the vanilla merge rules and the NeoForge `remove` list. The order is the generated tags (the vanilla pack), the mod tags registered in code (the mod packs sit after the vanilla pack, as NeoForge places `mod_data`), then the packs in pack order. The codegen emits the entries of each vanilla tag file, so a change to a tag reaches every tag that references it. `loaded_tags::load` in `pumpkin-data` puts the result in use in one atomic step.

Each generated `Tag` has an index, and one bit per index tells whether its members differ from the generated ones. A check of an unchanged tag reads that bit and then the generated slice. A tag that only a pack or a mod defines is found by its name in `loaded_tags`. `Tag::built_in_ids` and `Taggable::has_built_in_tag` answer the questions that vanilla decides by Java class, for example `AxeItem`; a custom entry has the class of its block type or display entry.

The tags packet sends the members in use to a `Real` connection. A `Display` connection gets the vanilla ids of the same tags and no tag that a mod registers, by the policy for vanilla clients. `TagsUpdatedEvent.ServerDataLoad` fires after the swap.

Vanilla binds the tags of the dynamic registries too, at the start and at each reload (`TagLoader.loadTagsForExistingRegistries` in `MinecraftServer.reloadResources`). The loader resolves the tags of the dynamic registries that have ids and keeps the others by name. Two parts of this change need more: task 6.36 needs the enchantment tags with the ids of pack enchantments. The biome modifiers of task 6.28 resolve a biome tag from the generated members and the tag files of the packs.

Rejected alternatives:
- Runtime maps for every generated tag: every tag check pays a hash lookup, and every upstream call site of the generated statics changes.
- Data pack tags for items and blocks only: entity types, fluids and the other registries ignore the packs.

### Data conditions

One module evaluates `neoforge:conditions` (`research/recipes-conditions.md` section 2.4, option A). Each loader for which NeoForge evaluates conditions calls it once after the JSON parse. The covered loaders are the ones that NeoForge patches:
- `RegistryLoadTask`. In 26.4.1 it loads the dynamic registries, and also the recipes, advancements, loot tables, predicates, item modifiers, slot sources and context number providers (`RegistryDataLoader.RELOADABLE_REGISTRIES`). Pumpkin has one loader file for each. The loaders that this change adds for features, biome modifiers and mod datapack registries belong here too;
- the data maps (`DataMapLoader`);
- the global loot modifiers (`SimpleJsonResourceReloadListener`).

NeoForge also evaluates conditions on the pack overlays of `pack.mcmeta` (`OverlayMetadataSection`). That is out of scope, because the data pack loaders of Pumpkin read no overlays. A file that does not decode, or that names an unknown type or a missing entry, is skipped with the text `Failed to parse <id> from pack <pack>` (`load_error.rs` in `crates/pumpkin-core/src/data/datapack/`). The start and `/reload` do not fail. Vanilla refuses the whole load. The owner chose the skip (2026-11-24, issue #201), because a modpack with one broken file must still start. Each loader of this change uses `load_error.rs`.

The loaders run in two passes: tags first, so `tag_empty` sees the tags of every pack. The condition types are the NeoForge 26.4.1 set: `always`, `never`, `registered`, `mod_loaded`, `tag_empty`, `feature_flags_enabled`, `and`, `or`, `not`. `mod_loaded` reads the native mod list (`native_mods` in `crates/pumpkin-core/src/plugin/startup.rs`) and does not see Wasm plugins, because the NeoForge `ModList` holds mods only. `registered` answers from the Pumpkin lookup of the named registry; for a registry without a lookup it is false, with a warning. `feature_flags_enabled` reads the enabled feature flags of the server in every loader, because Pumpkin has one fixed flag set. A file whose condition fails does not load. The data map and loot modifier loaders call the same function. A mod condition type registers in a decoder registry.

Rejected alternatives:
- A condition check inside each loader: about 15 copies of the same logic.
- One pass: `tag_empty` then depends on the pack order.

### Recipes

`RecipeManager` (`crates/pumpkin-core/src/server/recipe.rs`) holds the plugin recipes and the data pack recipes in the struct `Recipes`, under one lock. Each change installs a new lookup index with `recipe_index::install` of `pumpkin-inventory`. The mod recipes and their per-type index join `Recipes`, and the same call under the same write lock installs them. So a reload replaces the vanilla and the mod recipes in one step. The plugin recipes stay, and an ignored recipe keeps its placeholder, so the recipe ids do not move. The public API of `RecipeManager` stays. `DynamicRecipe` does not change. A mod recipe type and its serializer are entries of the id table, because NeoForge has a registry sync for both registries.

A serializer registers a JSON decoder and a stream encoder. The stream encoder must write the bytes that the `StreamCodec` of the client half reads. A custom ingredient is a `Custom` arm of the ingredient type with a trait object and a stream encoder. Its flattened item list is the display form for every client.

The recipes of a mod recipe type get no recipe content sync by default. At registration, a mod lists the mod recipe types to send with `neoforge:recipe_content`, as `OnDatapackSyncEvent.sendRecipes` does. A vanilla recipe type cannot be listed, because Pumpkin has no stream encoders for vanilla recipes. The rows of `recipe_type`, `recipe_serializer` and `neoforge:ingredient_serializer` list each entry that is registered at the freeze. A reload does not change them.

Rejected alternatives:
- A separate `ModRecipeRegistry` next to `RecipeManager` (research option B): two stores with two writes, so a reload is not one step.
- An extension of `DynamicRecipe` for mod types: it changes an upstream enum and every match on it.
- Rows from the loaded recipes: a reload that adds a serializer would send an id that the client cannot map.

### Game rules

A hand-written side table holds the mod rules next to the generated vanilla rules (`research/recipes-conditions.md` section 3.3, option A). The registration returns a typed handle. The rules save under `modid:rule` keys in the vanilla file `game_rules.dat`. `LevelData` owns the values: a map from the name to the saved value next to `game_rules`. `read_game_rules` and `write_game_rules` of `data_files.rs` read and write both. The worlds of one root folder share one `LevelData`. A world with another root folder has its own (`level_info_for_root` in `crates/pumpkin-core/src/server/mod.rs`), so its rules are its own. `write_game_rules` already writes each unknown key of the file back unchanged, so a world keeps the rule values of a removed mod. A mod value with a wrong type or out of its range takes the path of an unreadable vanilla value: the server copies the file before it writes. `read_game_rules` returns the vanilla registry and the map of the mod rules. A vanilla server accepts the file: `GameRuleMap.CODEC` is a dispatched map, whose decode error carries the known rules as a partial result, and `SavedDataStorage.readSavedData` logs the error and takes the partial result. The `/gamerule` command and the client values packet include the mod rules. A `Display` connection gets no mod rule in the values packet. The packet that sets a rule fails to decode with an id outside the row, as in vanilla, and a mod id from a `Display` connection is such an id. The field `rule` of the native `GameRuleChangedEvent` becomes the enum `ChangedRule { Vanilla(GameRule), Mod(ModGameRuleId) }`. The v0.2 host sends no mod rule change to a Wasm plugin, because the WIT `game-rule` enum is positional and no plugin needs mod rules. The conversion of an event cannot skip it, so the Wasm event handler (`handle_dyn` in `crates/pumpkin-wasm-host/src/events/mod.rs`) returns before the guest call.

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
| `getLightEmission(FluidState, BlockAndLightGetter, BlockPos)` | 1 | `light_emission(state: S, world, pos) -> u8` | none: no server code of NeoForge calls it, so only mods do. It is in scope, as each fluid method with a demand (owner, 2026-12-23) |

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

`World::get_fluid_height` (`crates/pumpkin-core/src/world/mod.rs`) and `World::get_fluid_velocity` (`collision.rs` in the same folder) compare the fluid id with the generated count, and ask the behaviour of a mod fluid. `clip.rs` is in `pumpkin-world` and cannot name `FluidLogic`. So the trait `BlockAccessor` (`crates/pumpkin-world/src/world.rs`) gets one method `fluid_shape(pos, state_id)` with the default `None`, and `World` answers it for a mod fluid. `None` keeps the full block that `clip_fluid` uses today.

`effects` of `entity_inside` collects the values of `InsideBlockEffectType`: freeze, clear freeze, fire ignite, lava ignite and extinguish, each with optional functions before and after. The collector applies them after the block scan, in the order of that enum, as vanilla does. The default of `entity_inside` adds extinguish when `can_extinguish` is true, as the NeoForge patch of `Fluid.entityInside` does. The call goes next to `on_entity_collision_fluid`, whose signature has no position, so `FluidBehaviour` gets a second method with the world and the position. Water and lava do not change.

#### Content kind

`ContentKind::Fluid` is a new kind in `crates/pumpkin-data/src/dynamic.rs`. A new module `dynamic_fluids.rs` of `pumpkin-data` holds the leaked `Fluid` values and three lookups: by full name, by id and by block state. The generated lookups `from_registry_key`, `from_id` and `from_state_id` (`tools/pumpkin-codegen/src/fluid.rs`) call them in the arm that returns `None` today. The hand-written `crates/pumpkin-data/src/fluid.rs` changes at these places:
- `Fluid` gets a reference to the property struct. The generated constants fill it with the vanilla values.
- `FlowingFluidProperties::to_state_id` uses `BlockStateId::new_vanilla`, which refuses a mod state. It uses the checked constructor `BlockStateId::new` for a mod fluid.
- `Fluid::of_block_state` answers water for each liquid state that `from_state_id` does not know. This stays correct only when the mod lookup runs first, so the lookup order is: generated, mod, water.
- `to_resource_location` adds the `minecraft:` prefix to each name. It adds the prefix only to a name without a namespace.

The registration also registers the liquid block through `dynamic::register_block`, with the one property `level` (0 to 15) and the liquid flag. Without extra properties the 16 states are consecutive, so `liquid_block_source` plus the level gives the state, as for water. The freeze takes the display state of level n from level n of the display fluid.

Ids: `empty` 0, `water` 1, `lava` 2, then the mod fluids in name order. `Fluid` gets a function that maps an id for `ContentIds::Real` and `ContentIds::Display`. The tags packet uses it. A fluid state on the wire is a block state, so the chunk packet needs no fluid code. Mod payloads that carry a fluid stack use the same function.

#### Flow

`FluidRegistry` entries come from `BlockRegistry::register_fluid`, which reads fixed ids from `FluidMetadata::ids()`. The server builds the registry before the freeze and then shares it, so a mod fluid cannot enter it. `BlockRegistry::get_pumpkin_fluid` falls through to `content::behaviour::fluid_behaviour(id)` for an id that is not generated, as `get_pumpkin_block` does for a block. `content::behaviour` holds one `ModFlowingFluid` per mod fluid, in a third `Behaviours` table next to the blocks and the items. Task 6.18 adds this table with the content kind, because `Behaviours` needs the registered definition and the names of the custom fluids in id order. One type `ModFlowingFluid` implements `FluidBehaviour` and `FlowingFluid` (`crates/pumpkin-core/src/block/fluid/flowing_trait.rs`) and calls the `FluidLogic` of its fluid. The trait `FluidLogic` lives next to it in `pumpkin-core`, because `pumpkin-core` cannot depend on `ironpumpkin-mods`; `ironpumpkin-mods` re-exports it. The methods `flow`, `get_level_decrease_per_block`, `get_flow_speed` and `get_max_flow_distance` already take the world, so the mod values need no change of their callers.

Vanilla asks the fluid in the target position whether another fluid can replace it (`Fluid.canBeReplacedWith` with the `FluidState` of the target). Pumpkin has no such call: `can_be_replaced` in `physics.rs` reads block tags only, and `apply_spread` compares levels. Task 6.17 adds the method to `FluidBehaviour` with the water and lava rules. Vanilla tests it before `spreadTo` (`FlowingFluid.spread` and `getSpread`). So `try_flow` tests it as a part of the condition for the downward flow, and a refusal downward continues with the sides. `flow_to_sides` tests it before `spread_to`. The state of the target is an `Option<FlowingFluidProperties>`: `None` is the empty fluid, which each fluid can replace.

#### Fluid resources

`FluidResource` of M4 is a fluid only (`crates/ironpumpkin-mods/src/transfer/mod.rs`). It gets the component fields of `ItemStack`: `patch` and `custom_components` (`crates/pumpkin-data/src/item_stack/mod.rs`). It keeps no amount, as in NeoForge, where `toStack(amount)` adds it. The default components of a fluid are empty, because `ModifyDefaultComponentsEvent` changes items only.

The type moves to `crates/pumpkin-data/src/fluid_resource.rs`, because `FluidLogic` in `pumpkin-core` names it and `pumpkin-core` cannot depend on `ironpumpkin-mods`. `ironpumpkin-mods` re-exports it at the same path. The functions that read, write and compare the patch of an `ItemStack` become functions over the two fields, and both types call them. `FluidResource` loses `Copy`. `FluidResource::EMPTY`, `of(fluid)` and `fluid()` keep their signatures. New are `with_components`, `components_patch`, `with`, `without`, `matches`, `hover_name` and the NBT form.

The NBT form of a resource holds `id` and `components`, and the one of a fluid stack also holds `amount`. A stack with an unknown fluid id reads as an inactive record. This record is empty for an insert, an extract and a capacity check. Its index accepts no other fluid, and the save writes it back unchanged. `minecraft:milk` is such an id when no mod calls `enable_milk()`. A component that does not read stays in an `Unread` part, as in `ItemStack`. A read that gives `EMPTY` in these cases would delete the fluid at the next save.

The users of the type today:
- `crates/ironpumpkin-mods/src/transfer/mod.rs`: the type, and `FluidStacksResourceHandler`. The handler has no save, so this task adds `write_nbt` and `read_nbt`;
- the tests in `crates/ironpumpkin-mods/src/transfer/handlers.rs`;
- `crates/ironpumpkin-mods/src/capabilities/mod.rs`: the fluid capability and its tests.

The Wasm contract does not change: no WIT file names a fluid resource. A later WIT record for it is an addition.

Task 6.47 does this work. The stream form (the fluid id, then the component patch, and for a stack the amount first) comes with its first sender, the recipe content payload of task 6.11.

#### Contact rules

9 mods of the scan call `FluidInteractionRegistry.addInteraction`, so the rules are in scope. The registry is a frozen map from a fluid id to one list of rules. The lists of water and lava start with the three rules of NeoForge (the static block of `FluidInteractionRegistry`), and the mod rules follow in registration order.

One function `contact_rules::can_interact(world, pos)` does the check, as `FluidInteractionRegistry.canInteract` does. It goes through the neighbours above, north, south, west, east, and for each neighbour through the list. The first match runs and ends the check. `placed` and `on_neighbor_update` of `ModFlowingFluid`, `water.rs` and `lava.rs` call it. It takes the place of `receive_neighbor_fluids` in `water.rs` and `lava.rs`, and the vanilla rules move from these two files to `contact_rules.rs`. They keep `form_from_fluid`, which fires the block form event.

One result differs from vanilla, as on NeoForge: the lava rule compares the neighbour with the fluid `minecraft:water`, where vanilla asks the tag `minecraft:water`. So a mod fluid in that tag does not harden lava without an own rule. The stone that lava makes when it flows down into water stays in the `spread_to` of `lava.rs`, because vanilla has it in `LavaFluid.spreadTo`.

#### Buckets

`bucket.rs` compares item ids. Three sites need one helper call after their vanilla arms:
- the pickup of a source (`identify_fluid_pickup`): the helper returns the stack of `FluidLogic::bucket`;
- the fluid of a filled bucket (`bucket_content`): the helper reads the fluid of the mod bucket item;
- the placement (`try_place_liquid`): it writes `Block::LAVA` or `Block::WATER` today. It writes the source state of the fluid instead, for vanilla fluids too.

`bucket_evaporates` asks `is_vaporized_on_placement` for a mod fluid. The dispenser uses `dispense_filled_bucket_at` and the pickup function of `bucket.rs`, so it gets the mod fluids with no edit of its own for these two calls. The mod bucket item needs the vanilla dispense behaviour of a filled bucket: see the decision "Dispense behaviours".

#### Entities

Vanilla 26.4.1 keeps one tracker per fluid (`EntityFluidInteraction.java`). Pumpkin does not have this class. `Entity::update_fluid_interaction` (`crates/pumpkin-core/src/entity/mod.rs`) keeps two slots, and it puts each fluid that is not lava into the water slot. Without a change, each mod fluid is water: it splashes, extinguishes, and resets the fall distance.

The change keeps the two slots for the vanilla fluids and adds a small list of trackers for mod fluids. The loop of the scan selects the slot by fluid id: water, lava, or a mod tracker. An empty list allocates nothing. The trackers and all rules on them live in a new IronPumpkin file `crates/pumpkin-core/src/entity/mod_fluid.rs`. The upstream files get call sites:

| Site in `crates/pumpkin-core/src/entity/` | Call |
|:--|:--|
| `mod.rs`, `update_fluid_interaction` | select the slot, push with `flow_scale`, apply `fall_distance_multiplier` |
| `mod.rs`, `update_fluid_state` and the two calls in `check_block_collision` | `entity_inside` with the world, the position and the effects |
| `mod.rs`, `is_submerged_in` | eyes in a mod fluid |
| `living.rs`, `tick_movement` | jump in a mod fluid |
| `living.rs`, `travel` and `travel_in_fluid` | `move_entity`, then the water movement; `drag` for a flying entity |
| `living.rs`, `should_take_drowning_damage` and `tick_air_supply` | `can_drown` |
| `player.rs`, `update_swimming` and `get_mining_speed` | the tags `minecraft:swimmable` and `minecraft:water` |

`Entity::is_in_water` stays true only for the fluid `minecraft:water`, as `Entity.isInWater` of 26.4.1 (`Entity.java:1647`). The rules read tags where vanilla reads tags. This gives a ported mod the vanilla way to make its fluid swimmable: it adds the fluid to `minecraft:swimmable`.

The consumers outside the living entities are a second task, because they touch other files: `water_at` and `check_fall_damage` of the boat, the boat dispense behaviour, `apply_fluid_drag_or_gravity` of the item entity, the arrow that stops burning, `is_water_nearby` of the farmland, the sugar cane survival check, concrete powder as a block and as a falling block, coral blocks, the sponge and the path type (`compute_path_type_from_state`). These are the sites of the NeoForge patches that ask `canBeHydrated`, `supportsBoating` and `canFluidExtinguish`.

#### Cauldrons and transfer

The cauldron content table maps a block to a fluid, a volume and an optional level property, as `CauldronFluidContent` does. 1 mod of the scan registers content (`RegisterCauldronFluidContentEvent`), and mods with pipes read the table through the fluid handler. The table is in `ironpumpkin-mods`. `cauldron.rs` reads it through one hook function that `pumpkin-core` owns, because `pumpkin-core` cannot depend on `ironpumpkin-mods`. The bucket and cauldron handlers of the `transfer.fluid` package use the same table.

The stalactite drip has the two vanilla fluids in an enum (`CauldronDripFluid` in `crates/pumpkin-core/src/block/blocks/speleothem.rs`). It gets a third variant for a mod fluid. 1 mod of the scan sets the drip information.

#### Milk

10 mods of the scan call `NeoForgeMod.enableMilkFluid()`. The call `fluids::enable_milk()` of `ironpumpkin-mods` registers the fluid `minecraft:milk` with no liquid block and with the vanilla milk bucket as its bucket item. NeoForge owns this name in the `minecraft` namespace, so an internal function registers it and the public registration still refuses that namespace. The lookup by name accepts a name with and without the prefix `minecraft:`, because the save code strips it (`read_pump_v4_fluid_table` in `crates/pumpkin-world/src/chunk/format/mod.rs`). A second call does nothing.

#### Out of scope

Viscosity, density and temperature: the server of NeoForge 26.4.1 has no such property. The data map `neoforge:fluid_temperatures` is `supported` since M4.

Rejected alternatives:
- A pair of fluids, still and flowing: 26.4.1 has no flowing id, so the client drops the entry and the tag ids do not match.
- A fluid whose liquid block is an M2 typed block of type `minecraft:water`: each check for the water block type then takes it for water.
- Mod fluids in the water slot of the entity scan (the state of the code without a change): a default NeoForge fluid does not extinguish, push or splash.
- A port of the whole `EntityFluidInteraction` class in place of the two slots: more than 40 files read `touching_water` and `water_height`, so each upstream merge would conflict.
- The full `IFluidExtension` surface: methods that no server code calls or that no mod overrides.

### Dispense behaviours

26.4.1 has no `DispenserBlock.registerBehavior`. An item has the component `dispense_behavior`, which names an entry of the synced datapack registry `minecraft:dispense_behavior`. An entry is a list of behaviours, and each has a `type` of the static registry `minecraft:dispense_behavior_type` (`DispenseBehavior.java:14-16`, 24 vanilla types). The dispenser runs the list until one behaviour succeeds or stops (`DispenserBlock.java:77-88`). The scan shows 23 mods that call `registerBehavior` and 5 that call `registerProjectileBehavior`, so the replacement is in scope.

Pumpkin has the vanilla lists as generated code: `behavior_kinds` maps a registry key to a list of `DispenseBehaviorKind` (`crates/pumpkin-data/src/generated/dispense_behavior.rs`), and `run_behaviors` in `crates/pumpkin-core/src/block/blocks/redstone/dispenser.rs` walks it. The change has three parts:
- `dispense_behavior_type` becomes a decoder registry in `pumpkin-core`. An entry is a name, a JSON decoder and a trait object with the methods `execute`, `play_success_sound`, `play_failure_sound` and `play_animation`. The last three have the vanilla defaults. `neoforge:fluid_container` is a built-in entry, because `DispenseFluidContainer` is now such a type.
- The directory `dispense_behavior` of the data packs loads at startup. An entry of a pack replaces the generated list of the same key. A list can mix vanilla types and mod types. A vanilla type decodes to its `DispenseBehaviorKind`; `shoot_projectile` and `transform_block` take their values from the JSON.
- `run_behaviors` asks the loaded table first and the generated table second. A server with no pack entry pays one check of an empty table.

The dispenser takes one item from its slot before a behaviour runs. The item is never in the slot and in the world at once. `execute` of a mod type receives that one item and the inventory without it. The result is one of three:
- success with the stack that replaces the item: an empty stack, the same tool with damage, or a container item. The dispenser puts it into the slot, else into the inventory, else it ejects it;
- failure, which stops the list, or continue, which runs the next behaviour. Both leave the item unchanged, and it goes back to the slot when no behaviour uses it.

The vanilla behaviours keep their present path in `dispense`, which compares the count of the whole stack.

A mod item names its behaviour in its default components, as each other component. An item with no component gets `minecraft:default`, as vanilla `Item` gives it.

The registry entries go to the client in the configuration phase as NBT with the `type` names. A `Real` client has the types of its mods. A `Display` client disconnects on an unknown type, so the encoder replaces each behaviour of a mod type by `minecraft:drop_item` for that connection. The client does not run dispensers, so nothing visible changes.

Rejected alternatives:
- A Rust call `register_behavior(item, behaviour)` as in 26.3: the client half of the ported mod ships the 26.4.1 data files, and a second source for the same fact can differ from them.
- A sync row for `dispense_behavior_type`: NeoForge does not sync it, because the registry data carries names.

### Block sound sets

26.4.1 replaces `SoundType` objects with the synced datapack registry `minecraft:block_sound_set`, and a block names a key (`BlockBehaviour.Properties.sound`). In the scan 12 mods construct a `DeferredSoundType` and 8 construct a `SoundType`. Pumpkin loads the files of the registry (`DYNAMIC_REGISTRIES` in `dynamic_registry_loader.rs`), but a block state holds a `u8` index into the generated table `SOUND_TYPES`, and a mod block copies the index of its display state (`sound_type` in `crates/pumpkin-data/src/block_state.rs` and `dynamic.rs`).

`BlockDefinition` gets an optional sound set key. `None` keeps the copy from the display state. A key of a vanilla set gives its index. A key of a mod gets an index after the generated table at the freeze, and the loaded registry fills the entry at startup. `BlockState::get_sound_type` reads the mod table when the index is above the generated count. The index stays a `u8`, and the value 255 means silent, so the freeze fails with `RegistryError::RangeExceeded` when the vanilla and the mod sets exceed 255. Vanilla has 138 sets, so 117 remain for mods.

A set of a mod normally names mod sounds. The five sounds of `SoundType` are values of the generated enum `Sound`, which has no mod sound. The five fields become `Option<IdOr<SoundEvent>>`, the holder type that the data components use (`IdOr` in `crates/pumpkin-data/src/data_component_impl/mod.rs`). The codegen writes the vanilla table with `IdOr::Id`. A mod sound and an inline sound (`{"sound_id": .., "range": ..}`) are an `IdOr::Value` with the name and the range. The readers play through `World::play_sound_event_fine` and `play_sound_event_expect`, which take that type. A set that names a sound with no registry entry does not decode, so the loader skips it. The packs load after the freeze, so the check that a pack defines each key runs after the pack load. A block whose set is missing is silent and the server logs it, as vanilla takes `BlockSoundSet.EMPTY` for a missing key (`BlockBehaviour.BlockStateBase.getSounds`). A `Display` client plays the sounds of the display block for its own actions, and it gets the sound packets of the server by name.

Rejected alternative: the key as a string in each block state. The step sound reads it for each moving entity.

### Data pack enchantments

An item holds `&'static Enchantment`, and the generated constants hold the 43 vanilla enchantments with their effects. The entry of a data pack reaches the client as registry data, but no item can hold it as active data. Vanilla loads the registry `minecraft:enchantment` once, at the start, and a `/reload` does not load it again.

Runtime form. The struct `Enchantment` stays, and so does each signature with `&'static Enchantment`. The new file `enchantment_loader.rs` in `crates/pumpkin-core/src/data/datapack/` decodes each file of the packs into a leaked `&'static Enchantment`, as `dynamic_registries.rs` of `pumpkin-data` does for effects and attributes. The new module `dynamic_enchantments.rs` of `pumpkin-data` holds the frozen table, one slice in id order in a `OnceLock`. The codegen changes these parts:
- the field `loaded: bool`, false in each generated constant and true for an entry of a pack;
- the missing components `damage_immunity`, `crossbow_charging_sounds` and `trident_sound`, and the value effects `all_of` and `exponential`;
- one arm of `LootCondition` that holds a `&'static DynamicLootCondition`, for the `requirements` that a file can have. `check_dynamic_condition` of the loot code tests it.

Lookups. `from_name`, `from_id` and `all()` ask the table first and the generated list second. The direct readers of `Enchantment::ALL` call `all()`. A pack file with a vanilla name replaces the value of that name. A compare with a constant, for example `== Enchantment::PUNCH`, compares ids and still holds.

Ids. The id is the raw id of the registry data: the vanilla ids 0 to 42 stay, and the new entries follow in the order of their full names (`merge_dynamic_registry_entries`). It stays a `u8`, so the registry holds 256 entries. The loader leaves an entry above this limit out of the table and out of the registry data, with a log line.

Files. The table installs after the tags and before the recipes and loot tables, because these name enchantments. A file that does not decode is skipped through `load_error.rs` before the merge. So it is in neither the table nor the registry data, and the ids of both sides agree. A broken file with a vanilla name leaves the generated enchantment in place.

Tags. The fields `supported_items`, `primary_items` and `exclusive_set` hold a `Tag`. A generated tag name gives the generated constant. A tag of a pack gives a leaked `Tag` with its index, and a list of names gives a leaked `Tag` with the index `u16::MAX`. `can_enchant`, `is_primary_item` and `are_compatible` read the members through the accessor of the decision "Data pack tags". The tags of the enchantment registry join the effective tag table, so `minecraft:in_enchanting_table`, `minecraft:tradeable` and `minecraft:curse` accept the new entries. The enchanting table, the villager trades and the loot functions read these tags through the accessor.

Reload. The first data pack load installs the table and the entries. A later load keeps both, also when no client has joined, because items in memory hold references and ids. The tags load again, as in vanilla.

Sync. The registry data carries the full entry to each connection. For a `Display` connection the loader computes a second form of an entry once. This form has no mod item in a direct list and no effect component that names a mod entry. A vanilla client disconnects on an unknown name. The server still runs each of them. `handle_known_packs` in `known_packs.rs` picks the form by the connection mode.

Absent pack. `read_enchantment_levels` in `combat.rs` leaves an unknown enchantment out of the active component and keeps its name and level in the unread part of the item. The save writes it back unchanged. The known enchantments of the item stay active. The enchantment is active again when its pack returns.

Effects. `EnchantmentHelper` runs the components of a `loaded` enchantment. It tests the `requirements` of each effect with the loot context of vanilla (`damageContext`, `itemContext`, `locationContext`, `entityContext` and `blockHitContext` of `Enchantment`). So a helper function whose effect has a condition gets the victim, the source and the holder from its caller. A generated enchantment keeps its present path. A site that names a vanilla enchantment today asks the component for a `loaded` enchantment, also when the entry replaces a vanilla one:

| Site | Name today | Component |
|:--|:--|:--|
| `modify_damage_against`, and `spear.rs` | the vanilla damage enchantments | `damage` |
| `modify_damage_protection_against`, and `living.rs` | the vanilla protection enchantments | `damage_protection` |
| `modify_melee_knockback`, and `spear.rs` | `PUNCH`, `KNOCKBACK` | `knockback` |
| `on_hit_block` | `CHANNELING` | `hit_block` |
| `should_apply_durability_damage_with` in `item_stack/mod.rs` | `UNBREAKING` | `item_damage` |
| `bow.rs` | `INFINITY` | `ammo_use` |
| `crossbow.rs` | `QUICK_CHARGE` | `crossbow_charge_time`, `crossbow_charging_sounds` |
| `trident.rs` in `item/items/` | `RIPTIDE` | `trident_spin_attack_strength`, `trident_sound` |
| `equipment.rs` in `entity/mob/` | `BINDING_CURSE` | `prevent_armor_change` |
| `magma.rs`, `campfire.rs` | `FROST_WALKER` | `damage_immunity` |
| the equipment drops in `living.rs` | `LOOTING` | `equipment_drops` |

Wasm plugins. The WIT enum `enchantment` has the vanilla entries by position, and the host converts an id with a `transmute`. An id above 42 is undefined behaviour there. The conversion becomes a checked function that returns `None` for an id outside the enum. An event list for a plugin leaves such an enchantment out, and the write-back of the plugin keeps it. The host sends no event whose single enchantment has no WIT value.

Cost. An item with vanilla enchantments only pays one compare of `loaded` per enchantment at an effect site. A lookup by name or id pays one atomic load. The tick loop pays nothing more.

Rejected alternatives:
- `Arc<Enchantment>` or owned fields in the items: each signature with `&'static Enchantment` in about 50 files changes, most of them upstream files.
- A second type next to `Enchantment`, as an enum or a trait object: each reader then has two cases.
- Runtime data in place of the generated constants: upstream names the constants, and each merge would conflict.
- New entries at a `/reload`: vanilla does not load them, and the ids of clients and items would move.
- Ids with 16 bits: the item code, the location effect keys and the villager trades use `u8`, and no pack that we know needs more than 256 enchantments.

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

The data packs already load before the worlds: `Server::new` calls `load_datapacks` before the world loop, and the content freeze runs before both. The loader of `worldgen/feature` and `worldgen/placed_feature` fills the overlay in that first load, from the enabled packs and from the JSON values that mods register in code. The overlay then freezes. A reload skips the mod features and the biome modifiers. The template pools and processor lists of upstream reload as they do today.

The public registration contract is the 26.4.1 JSON of features and placed features (`worldgen/feature/` and `worldgen/placed_feature/`), in mod data packs or as JSON values in code. Reason: ported mods ship this JSON, and the internal feature structs of `pumpkin-world` change with upstream. They stay out of the public API of `ironpumpkin-mods`.

A feature file has its fields next to `type`, with no `config` object. The runtime JSON reader covers 12 feature types, with their placements: `ore`, `scattered_ore`, `tree`, `simple_block`, `random_selector`, `weighted_random_selector`, `simple_random_selector` (2 mods), `geode` (2), `random_boolean_selector` (1), `block_column` (1), `root_system` (1) and `waterlogged_vegetation_patch` (1). These are the vanilla types that the files of the scanned jars use, and a structure exists for each of them in `generation/feature/features/`. The type `random_patch` does not exist: a patch is a placed `simple_block` with the modifiers `count` and `offset`. The vanilla 26.4.1 pack has 165 files of these 12 types. The reader lives in an IronPumpkin module of `pumpkin-world` and extends the runtime parsers that exist there (`register_dynamic_template_pool_json` in `structures/jigsaw.rs`, `convert_raw_processor` in `template/processor.rs`). A differential test parses every vanilla feature of the supported types and every vanilla placed feature that names one, from `assets/datapack` at run time. The pack must be the one of 26.4.1: the file `worldgen/feature/ice_crevasse.json` does not exist in the 26.3 pack. The test compares each result with the generated values. The feature structs derive `PartialEq` and `Debug` for it, one line per struct in the upstream feature files. A codegen arm that does not match the runtime reader then fails the test before it changes the terrain.

A mod type of these registries gets one enum arm that calls a trait object. The traits see the world through an object-safe facade over `GenerationCache`, not the internal structs. The registries are: `feature_type`, `placement_modifier_type`, `block_state_provider_type`, `trunk_placer_type`, `foliage_placer_type`, `tree_decorator_type`, `rule_test_type`, `height_provider_type` and `int_provider_type`. NeoForge biome modifiers (`add_features`, `remove_features`, `add_spawns`, `remove_spawns`) apply as an overlay per biome, frozen before the first chunk.

10 mods register an own biome modifier type, so the types are a decoder registry too. One trait serves the four built-in types and the mod types. Its method receives the biome, the phase and a builder of the biome. The server calls it for each phase of `BiomeModifier.Phase` in order, and in each phase for each modifier in the order that the feature order needs: the file path with `.json` first, then the namespace.

The builder has the parts of `ModifiableBiomeInfo.BiomeInfo.Builder`: climate, environment attributes, special effects, generation settings (features and carvers) and spawn settings. `biome_modifiers.rs` holds the result per biome, with one accessor per part that returns the generated value when no modifier changed the part. The readers call the accessor:

| Part | Readers |
|:--|:--|
| climate (`Weather`) | each read of `biome.weather` in `crates/pumpkin-core/src/world/environment/weather.rs`; in `crates/pumpkin-world/src/generation/`: `generate` of `feature/features/freeze_top_layer.rs` and `lake.rs`, `test_condition` in `surface/mod.rs`, `place_iceberg` in `surface/terrain.rs` |
| attributes | the `get_value_*` functions of `crates/pumpkin-core/src/world/environment/mod.rs` that take a position: they ask the overlay before the dimension |
| carvers | `uniform_carvers` in `new_with_all_settings` of `generation/generator/mod.rs`, and `carve` in `generation/carver/mod.rs` |
| spawns | `spawn_mobs_for_chunk_generation` in `crates/pumpkin-core/src/world/spawner/natural_spawner.rs`; `get_value_f32`, `get_natural_mob_spawners` and `get_natural_mob_spawn_cost` in `environment/mod.rs` |
| special effects | none on the server |

The client needs the changed climate, attributes and effects. NeoForge removes the known pack mark of a biome whose network form changed, so the client gets the full entry (`ServerLifecycleHooks.ensureProperSync`). Pumpkin writes the changed fields into the entry of `minecraft:worldgen/biome` in the registry data, for each connection, because these fields hold vanilla values only.

The carver list accepts the vanilla carvers. The next section adds the built-in types `add_carvers` and `remove_carvers` and the mod carvers. It also covers the mod biomes, the mod structures, the structure modifiers and the mod dimensions.

The structure template palette keeps the custom properties of mod blocks (#135). A palette entry of a mod block resolves its strings through `Block::from_string_properties` once and holds the state id, which saves back with every property. An entry that does not resolve keeps its saved form (`research/worldgen-tickets.md` section 5).

Rejected alternatives:
- Native Rust feature values as the public contract (research F1): an upstream change to a feature struct breaks every mod.
- Replacing the generated enum keys in about 25 files (research K2): a conflict with every upstream change to features.
- A wrapper type `Vanilla(PlacedFeature)` or `Mod(u16)`: the feature functions take the enum as a parameter, so the wrapper changes a signature in each of the 63 files.
- Mod structures, mod biomes and mod dimensions together with the feature overlay: they build on the overlay, the accessor per biome and the loader of the features, so they come after them.

### The last world generation design pass

This section covers the carvers, the mod biomes, the mod structures, the structure modifiers and the mod dimensions with their generators. Each registry row has at least one mod in the reference modpack, so each one is in scope. The biome modifier types `add_carvers` and `remove_carvers` have no mod and no row of their own. The counts come from the 414 jars, from the registrations in the classes and from the JSON files:

| Row | Demand | Task |
|:--|:--|:--|
| mod biomes (`worldgen/biome` files) | 7 mods, 33 files: Twilight Forest 22, Ars Elemental 5, Ars Nouveau 2, and one each in AE2, Compact Machines, Dimensional Dungeons and Irregular Implements | 6.32 |
| `carver_type` | 1 mod: Twilight Forest. Carver files: 2 mods, Ars Elemental 1 (type `minecraft:cave`) and Twilight Forest 2 | 6.51 |
| `add_carvers`, `remove_carvers` | 0 mods name them, and mods name their carvers in their own biomes. The decision "World generation" gives both types to this pass, and each is one short arm of the modifier trait | 6.51 |
| dimensions (`dimension` files) | 6 mods, 8 files: Dimensional Dungeons 2, FTB Team Bases 2, and one each in Compact Machines, Iron's Spellbooks, Irregular Implements and Twilight Forest. `dimension_type`: 8 mods, 9 files. Ars Nouveau and FTB Team Bases create dimensions at run time | 6.52 |
| `chunk_generator` | 4 mods: AE2, Ars Nouveau, Dimensional Dungeons, FTB Team Bases | 6.53 |
| `biome_source` | 1 mod: Twilight Forest | 6.53 |
| `density_function_type` | 1 mod: Twilight Forest. Density function files: 1 mod, 4 files. Noise settings: 2 mods, Twilight Forest 2 and FTB Team Bases 1 | 6.54 |
| mod structures (`worldgen/structure` files) | 12 mods, 63 files: Twilight Forest 21, Cataclysm 15, Iron's Spellbooks 9, Apotheosis 4, Ars Nouveau 3, FD Bosses 3, Supplementaries 2, XyCraft World 2, and one each in AE2, Ars Elemental, FTB Team Bases and Malum. Structure sets: 12 mods, 51 files | 6.55 |
| `structure_type` | 9 mods: AE2, Ars Nouveau, Cataclysm, FD Bosses, FTB Team Bases, Malum, Twilight Forest, XyCraft World, and Supplementaries through a helper | 6.56 |
| `structure_piece` | 6 mods: AE2, Cataclysm, FTB Team Bases, Malum, Twilight Forest, XyCraft World | 6.56 |
| `structure_placement` | 4 mods: Cataclysm, FTB Team Bases, Twilight Forest, and Supplementaries through a helper | 6.56 |
| `structure_processor` | 7 mods in the inventory scan | 6.57 |
| `structure_pool_element` | 2 mods: Cataclysm, Iron's Spellbooks | 6.57 |
| `structure_modifier_serializers`, `structure_modifier` | 1 mod: Cataclysm, one type and one file | 6.58 |
| replaced `minecraft` features | 2 mods: Oritech Things (`amethyst_geode`), Twilight Forest (3 placed features) | 6.59 |

No row, task or requirement covered the mod dimensions before this pass. A chunk generator or a biome source of a mod is reachable only through a dimension, so the dimensions belong to it.

#### Route

Every row takes the engine change. No row takes the source patch route of M4. The engine change follows option S1 of `research/worldgen-tickets.md` section 3.4, with the shape that the decision "World generation" uses for placed features: a generated enum gets one variant with an index into a frozen overlay.

Reasons:
- About 30 upstream files name `StructureKeys`, and about 60 sites use a biome id. A source patch in each modpack has to follow all of them on each upstream merge.
- Two patches of two mods on the same function conflict. Twelve mods ship structures.
- The enum, the lookups and the static values are generated files, and a patch does not edit them by hand.
- With the engine change, a data pack file of a mod works without a change. This is the NeoForge behaviour.

A mod that inserts its biomes into the vanilla overworld source keeps the source patch route. Ars Nouveau and Ars Elemental do this only through TerraBlender, which the reference modpack does not have, so on NeoForge these biomes do not generate in this pack either. TerraBlender does it with mixins, and NeoForge has no API for it.

Rejected alternatives:
- The source patch route for all rows, for the reasons above.
- The wrapper type `StructureId { Vanilla(StructureKeys), Mod(u32) }` of the research: it changes the signatures in those 30 files. The variant `StructureKeys::Mod(u16)` keeps them.
- The source patch route for the rows of one mod (carvers, biome source, density functions): all of them belong to Twilight Forest, and its dimension needs each of them.

#### Load and freeze

One new file, `core/data/datapack/worldgen_registry_loader.rs`, reads the new kinds from the enabled packs in the first `load_datapacks` call, before the overlay of the features freezes. A reload does not read them again, as for the mod features. It runs after the loader of the mod data pack registries (task 6.45), because a mod type can name their entries. The loader evaluates the conditions of `neoforge-data-conditions`. It reads JSON strictly, as vanilla does (`RegistryLoadTask` uses `StrictJsonParser`). Some 21.1 files of the pack have comments (Ars Elemental, Iron's Spellbooks). NeoForge 26.4.1 rejects those too, and the port of the mod removes them.

The order is: names of all kinds, then density functions, noise settings, carvers, biomes, structures, structure sets, then the biome modifiers and the structure modifiers, then the dimensions. A file can name an entry of a later kind, so the loader collects the names first. A file that does not decode, or that names an entry that does not exist, is skipped with the vanilla text. An entry that names a skipped entry is skipped too.

The loaded values are leaked once at the freeze, so they have the `&'static` form of the generated values. The memory stays bounded, because the load runs once.

The content of the `minecraft` namespace:

| Kind | A file in the namespace of a mod | A file that replaces a `minecraft` entry |
|:--|:--|:--|
| biome, carver, structure, structure set, density function, noise settings | loads at run time | the generated value stays, with one log line per file. A biome file still goes to the clients in the registry data, as today |
| feature, placed feature | loads at run time (task 6.26) | replaces the generated value (task 6.59) |
| template pool, processor list, structure template, tags | loads at run time, as today | replaces the vanilla value, as today |
| dimension | loads at run time (task 6.52) | the `minecraft:flat` override of the three vanilla dimensions, as today |

Reason: no mod of the reference modpack replaces a `minecraft` biome, carver, structure, structure set, density function or noise settings file. Two mods replace `minecraft` features. The generated values keep the speed and the output of the vanilla generation.

Rejected alternative: all `minecraft` world generation data at run time. The generator then reads each value through a table on the hot path, the start parses the whole pack, and no mod needs it.

#### Mod biomes

The biome id stays `u8`.
- The 68 vanilla biomes and the 33 mod biomes of the reference modpack are 101 ids of 256. They also fit in the 7 bits of `VANILLA_BIOME_BITS` (`chunk/palette.rs`). From id 128 on, `direct_bits` in `crates/pumpkin-world/src/biome/custom.rs` already gives 8 bits.
- Upstream already has data pack biomes with a `u8` id: the table `CustomBiomes` in the same file, and the limit in `apply_custom_registries`, which fails with `RegisterEntryError::RawIdLimit`.
- Saves hold biome names (`palette_biome_id` in `chunk/format/mod.rs`). A wider id later needs no migration of saved data.

The cost of `u16`, computed from the types: `flat_biome_map` of a `ProtoChunk` grows by 1536 bytes for a world with a height of 384, and each section with mixed biomes grows by 64 bytes. About 60 upstream sites change. The world generation ABI for Wasm and C publishes `uint8_t` biome ids (`get_biome_id`, `set_biome_id`, `fill_biome_id`, `get_biomes_grid` and `set_biomes_grid` in `include/pumpkin_worldgen.h`), so it needs a second set of functions. The CI step "Check worldgen C header parity" (`.github/workflows/rust.yml`, script `.github/scripts/worldgen_header_parity.sh`) compares the math and the helper headers with the Rust code. It has no test on a biome id. So it stays green with `u8`, and it does not find a mistake in a change to `u16`.

The freeze fails with `RegistryError::RangeExceeded` when the vanilla and the mod biomes need more than 256 ids. The error gives the number of biomes.

A mod biome is a `&'static Biome` in the table of the new file `data/dynamic_biomes.rs`. Its id is its position in the biome registry that the clients receive: the vanilla ids first, then the mod biomes in name order. `apply_custom_registries` and the table use one list, so the two cannot differ. The codegen changes the last arm of `Biome::from_id` and `Biome::from_name`: it asks the table. `from_id` and `Structure::get` are then no longer `const`. A search found no caller in a `const` context. A reload keeps the ids.
- `registry_id` of a mod biome holds the full name, and that of a vanilla biome holds the path, as today. The new function `Biome::full_name()` gives the full name of both. The sites that write `minecraft:` in front of `registry_id` call it. The sites that look a biome up by `id.path()` pass the full name, because a mod path can be equal to a vanilla path.
- The fields of the struct that are a `phf::Map` (the spawn costs) come from the accessor of the biome modifiers (task 6.28). The accessor returns the values of the mod biome after the modifiers. The biome modifiers apply to mod biomes as to vanilla ones.
- A biome tag file can name a mod biome. `loaded_tags.rs` resolves the name through the same lookup.
- The feature order of a dimension with other biomes than the vanilla ones is computed from its possible biomes, in the order of its biome source. `select_features` gets the order from the generator. The three vanilla orders and their selection stay for the three vanilla biome lists.

Clients: the entry of a mod biome is in the `minecraft:worldgen/biome` registry data of every connection, because the chunk packet holds its id. An attribute that names a mod sound event or a mod particle is left out for a `Display` connection, because the vanilla codec rejects an unknown name and the client disconnects. The same holds for the entries of `minecraft:dimension_type`.

Saves: an unknown namespaced biome refuses the chunk until its mod returns (owner). `palette_biome_id` already returns `ChunkParsingError::MissingCustomBiome`. The chunk is not generated again, and its bytes stay in the region file.

Rejected alternatives:
- A `u16` biome id, for the cost above.
- A mod biome that shares the id of a vanilla display biome: the client then shows wrong colours and wrong weather, and a data pack biome works with a vanilla client.

#### Carver lists per biome

The generator keeps `uniform_carvers`. At its construction it compares the effective carver lists of the possible biomes, through the accessor of the biome modifiers. When all lists have equal content, the generator uses the one list. This is the case for each vanilla dimension. The field is `None` only when two possible biomes differ, for example after `add_carvers` on one biome.

With `None`, `carve` in `generation/carver/mod.rs` already takes the list of the biome at quart y 0 of each of the 17 x 17 source chunks, as `getBiomeGenerationSettingsForCarver` of vanilla `NoiseBasedChunkGenerator`. It reads the list through the accessor. Vanilla keeps the carver biome on each chunk (`ChunkAccess.carverBiome`). Here the generator gets a cache of 4096 `AtomicU64` slots, indexed by the source chunk position: 32 KiB per generator, and only for a generator with `None`. The index takes the low 6 bits of x and of z. The slot holds the other 26 bits of each and the 8 bits of the biome id, so the entry of another chunk is a miss. The value `u64::MAX` marks an empty slot. A miss samples the biome again, and no lock is needed.

Cost on a generation without mods: no biome sample, no cache, one check of an `Option` per chunk, as today. The comparison at the construction covers at most 256 biomes.

The seed stays `world seed + index`, where the index is the position in the list of the source biome, as in vanilla. So a removed carver moves the seed of the carvers after it, as on NeoForge.

Carver files have the types `minecraft:cave` and `minecraft:canyon` or a mod type. `CarverAdditionalConfig` gets the variant `Mod(u16)`, an index into the frozen trait objects. The trait `ModCarver` has the two methods of the vanilla `WorldCarver`: `is_start_chunk(random)` and `carve(context, random, chunk, source_chunk, mask)`. The mod carver writes into the carving mask, as a vanilla one does. The types are a decoder registry (task 6.3).

`add_carvers` appends to the list of each named biome in the phase `ADD`, and `remove_carvers` removes from it in the phase `REMOVE`, as `BiomeModifiers.AddCarversBiomeModifier` and `RemoveCarversBiomeModifier`.

Rejected alternatives:
- The list per source chunk in every dimension: 289 biome samples per chunk in the overworld, for equal lists.
- The biome of the source chunk from its `ProtoChunk`: the carver step then needs the biome stage of 17 x 17 chunks as a dependency.

#### Mod structures

`StructureKeys` gets the variant `Mod(u16)` in the codegen: an index into the frozen structures in name order. The index is an identity only. It is in no save, no seed and no packet. `from_name`, `to_name` and `Structure::get` fall through to the new file `data/dynamic_structures.rs`. `to_name` gives the full name for a mod structure and the path for a vanilla one, as today. The new function `StructureKeys::full_name()` gives the full name of both. `all_names` keeps the vanilla names, and the command suggestions add the mod names.

`Structure::get` returns the effective structure: the generated or the loaded value after the structure modifiers. Without a structure modifier it is the generated value. The accessor checks one flag. `Structure.biomes` is a tag name, and a mod file can name one biome or a list. So the overlay holds the biome ids of each mod structure and of each changed structure, and `structure_biomes` in `proto_chunk.rs` reads them there first. The two other places that resolve the tag (`try_generate_structure` and `lazily_generate_structure` in `structure/mod.rs`) call `structure_biomes`.

The structure sets get one list, `StructureSet::all()`: the 21 vanilla sets at their indices, then the mod sets in name order. The sites that index `StructureSet::ALL` or `NAMES` use it. So the set indices of the vanilla sets do not move, and `enabled_structure_sets` works for both. `StructurePlacementType` gets the variant `Mod(u16)`, and `StructureType` gets `Mod(u16)`.

Order: the structures of a generation step run in the order of the structure registry (`ChunkGenerator.applyBiomeDecoration`): the file path with the ending `.json`, then the namespace. The index in the step seeds the random of the pieces. So a mod structure can move the index of a vanilla structure of its step. The blocks inside that vanilla structure can then differ in new chunks, for example the loot seeds and the random block choices. Its position and its layout do not change, because `setLargeFeatureSeed` and the salt of the set give them. Existing chunks do not change. This is the order of NeoForge, and the owner chose the same order for the features on 2026-12-23. Without a mod structure and without a structure modifier, each index is the vanilla index.

Save keys:
- `starts` and `References` of the chunk use the full name `namespace:path`, as vanilla. `structure_data` in `proto_chunk_ironpumpkin.rs` writes `minecraft:` in front of each name today, and it calls `full_name()` instead.
- A piece saves the full name of its piece type under `id`.
- A structure start of an absent mod stays in the save, inactive. `unread_structures` in `start.rs` keeps each entry whose key `from_name` does not know, and the chunk writes it back unchanged. The same holds for its references. When the mod returns, the start is active again.
- A structure of a mod with the path of a vanilla structure is a different structure. `from_name` removes only the prefix `minecraft:`, so `examplemod:igloo` never resolves to the igloo.

Pumpkin computes a structure start from the seed again when a chunk near it generates. It does not build the pieces from the save. So a mod structure type must give the same pieces for the same seed, position and terrain. Its documentation states this duty. NeoForge structures have the same property, because `Structure.generate` gets its random from the seed and the position.

The run-time reader covers the vanilla type `minecraft:jigsaw`. The plain jigsaw type is the only vanilla type that a mod file names (Apotheosis, Ars Elemental, Cataclysm, FD Bosses, Iron's Spellbooks). It covers the common settings (`biomes`, `step`, `terrain_adaptation`, `spawn_overrides`) for every type, and the placement `minecraft:random_spread`. A file of another vanilla type is skipped with a log line. No mod has a set with `minecraft:concentric_rings`, so the ring search `GlobalStructureCache` stays for the strongholds only.

Mod types get one enum arm that calls a trait object, as the other world generation types (task 6.27):
- A structure type has one method: it receives the context (seed, chunk position, random, height sampler, biome check) and returns the start position and the pieces, or nothing.
- A piece of a mod implements `StructurePieceBase` behind an object-safe facade: its box, its extra save data and `place`. `StructurePieceType` gets the variant `Mod(u16)`.
- A placement type has the method `is_placement_chunk(state, x, z)` and an optional method for `/locate`. `structure_references_in_chunk` finds the candidates of the vanilla types by their grid. For a mod placement it asks each of the 17 x 17 chunks around the chunk. This cost exists only for a set with a mod placement.
- A processor type gets the template position, the block and the settings, and returns the block or nothing (`StructureProcessor::Mod`).
- A pool element type has the methods of `StructurePoolElement` (`PoolElementKind::Mod`).

Rejected alternatives:
- Vanilla structures first and mod structures after them: the vanilla indices then stay, but a NeoForge server gives other blocks for the same seed. The owner chose the NeoForge order for the features.
- A numeric key in the save: a changed mod list then changes the structure of a saved start.

#### Structure modifiers

The structure modifiers use the shape of the biome modifiers. One trait serves the built-in types `neoforge:add_spawns`, `neoforge:remove_spawns` and `neoforge:clear_spawns` and the mod types. Its method receives the structure, the phase and a builder. The builder has the parts of `StructureSettingsBuilder`: the biomes, the spawn overrides per category with their bounding box, the generation step and the terrain adaptation. A new spawn override has the bounding box `piece`. The phases are `BEFORE_EVERYTHING`, `ADD`, `REMOVE`, `MODIFY` and `AFTER_EVERYTHING`. They run after the biome modifiers (`ServerLifecycleHooks.runModifiers`), and in a phase the modifiers run in the order of the file path with `.json`, then the namespace.

The overlay holds one leaked effective `Structure` per changed structure. The readers are the spawn overrides in `natural_spawner.rs` and `chunk/mod.rs`, the biome check in `structure/mod.rs`, the step list in `proto_chunk.rs` and the terrain adaptation in `start.rs`. All of them read through `Structure::get`. `get_allowed_biomes` and the step list are computed after the freeze. The special case of the fortress in `structure_spawn_override_at` reads `Structure::FORTRESS` today, and it goes through `Structure::get` too.

#### Mod dimensions

A file `dimension/<path>.json` of any mod namespace adds a dimension, and a file of `dimension_type` adds a type. The server opens each mod dimension at the start, after the three vanilla ones, as `MinecraftServer.createLevels` does. When a pack and `world_gen_settings.dat` have the same dimension, the pack wins, as in `WorldDimensions.bake`.

Identity: `Dimension.id` is the network id of the dimension type today, and `PartialEq` compares it. Two mod dimensions can have one type, so they would be equal. The codegen splits the two meanings:
- `id` becomes the identity of the dimension, a `u16`: the vanilla values stay, and a mod dimension gets the next free number. `PartialEq` and the comparisons of `.id` in the AI code stay as they are. The number is never saved.
- `type_id` (`u8`) and `type_name` are new. The login and the respawn packets write `type_id`. `with_dimension_type_attributes` reads `type_name`.
- `minecraft_name` stays the name of the dimension, for the folder, the packets and the saves.

`Dimension::from_name` falls through to a table of the mod dimensions in the new file `data/dynamic_dimensions.rs`, so its call sites do not change. The table takes entries at run time, because Ars Nouveau and FTB Team Bases create dimensions while the server runs. An entry is leaked once per name, and a dimension that is created again uses its entry. `fire.rs` compares three dimension ids for the infiniburn tag, and it reads the field `infiniburn` instead.

The function of the mod API to create a dimension at run time takes the name, the type and a generator. It calls the existing `Server::create_world_with_generator` and writes the dimension into `world_gen_settings.dat`. The next start opens it again from there.

Generators:
- `minecraft:flat` uses the existing flat generator, with a mod biome.
- `minecraft:noise` uses `VanillaGenerator` with the noise settings and the biome source of the file.
- A mod chunk generator is a decoder registry. The decoder returns an `Arc<dyn CustomChunkGenerator>`, the trait that exists in `generation/generator/mod.rs`, and the world gets a `WorldGenerator::Custom`.
- A biome source is `minecraft:fixed`, one of the vanilla presets, or a mod type. The trait `ModBiomeSource` has `possible_biomes()` in source order and `biome(x, y, z, sampler)`. `ActiveBiomeSupplier` gets the arm `Mod`. No mod file has an inline `minecraft:multi_noise` list or `minecraft:checkerboard`, so the reader does not support them.

An unknown name in a dimension file never falls back. `from_biome_source` uses plains for an unknown biome today, and `new_with_all_settings` uses the settings of the vanilla dimension for an unknown name. For a mod dimension, an unknown generator type, biome source, biome or noise settings name is an error: the server logs it and does not open the dimension. A dimension that opens with a wrong generator writes wrong terrain next to the saved terrain.

An absent mod: the folder `dimensions/<namespace>/<path>` and the entry in `world_gen_settings.dat` stay unchanged, and the server does not open the dimension. `write_world_gen_settings` already keeps an entry that it does not read. A player who is saved in such a dimension keeps the saved position, as `entity/player/unread.rs` does today for an unknown dimension name.

Rejected alternatives:
- One world folder per mod dimension through the plugin worlds: the dimension then has the name of a vanilla one, and a portal or a command cannot name it.
- Equality of dimensions by name: it changes the comparisons in the AI code, and it compares strings in the tick.

#### Noise settings and density functions

`ProtoNoiseRouters::generate` builds the samplers from data: a `BaseNoiseRouters` with stacks of `BaseNoiseFunctionComponent`. The generated routers are such values. The run-time reader builds the same values from the JSON of a mod: the density functions with their references, the router of the noise settings and the inline material rule. The new files are `generation/noise/router/json_reader.rs` and `generation/surface/json_reader.rs`. They follow the parsers of the codegen (`parse_vanilla_df` and `parse_vanilla_spline` in `noise_router.rs`, `resolve_rule` and `resolve_condition` in `material_rule.rs`), including the order of the components in the stack.

A mod density function type gets the component `Mod` with an index into the frozen functions and the indices of its inputs. The trait `ModDensityFunction` has `min`, `max` and `sample(context, inputs)`. The context has the block position. Both functions of Twilight Forest and its biome source name an entry `twilightforest:biome_grid` of a data pack registry that the mod defines. Task 6.45 loads these registries, and the decoder of a mod type can read them.

The noises are the 65 generated ones. No mod ships a `worldgen/noise` file, a material rule type or a material condition type, so the reader rejects an unknown noise name.

A generator without a mod component runs the same samplers on the same generated values. The new enum arm is one more case of a `match` that exists.

Rejected alternative: a trait object per density function in place of the stack. It costs a dynamic call per node and per cell for the vanilla dimensions.

#### Proof for a generation without mods

Output:
- `stage_parity_hashes`, `nether_stage_parity_hashes` and `end_stage_parity_hashes` (`proto_chunk_test/stage_parity.rs`), `overworld_density_fingerprint_is_stable` (`parity_fingerprint_test.rs`), the tests of `structure_saves.rs` and the feature order captures of task 6.25 pass without a change of an expected value. No task of this section edits an expected value.
- The generated values of the biomes, the carvers, the structures, the routers and the noise settings do not change. The diff of the generated files holds only the new variants and the fall-through arms.
- Each run-time reader has a differential test against the generated values, as the feature reader has. It reads the vanilla files from `assets/datapack` and compares the results. A density function router is compared by its component stack. The test also samples both routers at 1000 positions and compares the bits.

Speed:
- Each task records a baseline of `cargo bench -p pumpkin-world` on its base commit, on the same machine, and runs it again on the branch. `full_chunk_generation`, `noise_generation`, `biomes_generation`, `structure_starts_generation`, `structure_references_generation`, `carvers_generation` and `features_generation` show no significant regression in the report of criterion (p < 0.05 and a change above the noise threshold).
- A new bench, `carvers_generation_two_lists`, gives the cost of a dimension with two carver lists. It has no limit, because it needs a mod.

### Chunk tickets

#190 saves the vanilla forced chunks first. Then an owner store records the mod that owns each forced chunk of a world. A ticket with the NeoForge `forceNaturalSpawning` flag also makes its chunk count for natural spawning: the owner store fills `World::forced_natural_spawning_chunks`, which the spawn candidates read, and `count_natural_spawn_chunks` adds those chunks to the player chunks (`research/worldgen-tickets.md` section 4.4, T1). The owners save in the vanilla ticket file under the NeoForge key `neo_ticket_data`, in the NeoForge form `OwnedChunks`, which the spec gives. One `SaveJob` copies the owners and the forced chunks, so both come from one tick, and one write puts them in the file. A mod ticket is no `/forceload` entry: `/forceload remove` keeps it, and `/forceload query` does not list it. `RegisterTicketControllersEvent` registers a controller per mod.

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

### Villager professions

#### Use in the modpack

Seven mods register 11 professions. Six use a `DeferredRegister`, and Applied Energistics 2 uses `RegisterEvent`, so the registering count of `modpack-usage.md` is 6.

| Mod | Professions | Job site | Work sound | Trades of 21.1 |
|:--|--:|:--|:--|:--|
| Immersive Engineering | 5 | five own types | vanilla 3, own 2 | `VillagerTradesEvent` |
| Advanced Peripherals | 1 | own type, a ComputerCraft block | vanilla | `VillagerTradesEvent` |
| Actually Additions | 1 | own type | own | `VillagerTradesEvent` |
| Applied Energistics 2 | 1 | own type | vanilla | `VillagerTradesEvent`; MEGA Cells adds trades to it |
| Ars Nouveau | 1 | own type | vanilla | `VillagerTradesEvent` |
| Compact Machines | 1 | own type | vanilla | none |
| Iron's Jewelry | 1 | own type | vanilla | `VillagerTradesEvent` |

- Each profession has one job site type, and the held and the acquirable predicate are the same. Six of the seven mods add their type to the tag `minecraft:acquirable_job_site`. Compact Machines does not.
- No profession requests an item. Only the profession of Advanced Peripherals names a secondary block.
- Applied Energistics 2 has a value in the data map `neoforge:raid_hero_gifts` for its profession.
- KubeJS and Moonlight offer a registration helper to other mods. The KubeJS helper takes a job site type or a tag, requested items, secondary blocks and a work sound.
- Twelve mods listen to `VillagerTradesEvent`. Some of them, such as Farmer's Delight, add trades to a vanilla profession.

#### Type and registration

`VillagerProfession` is a generated enum without fields. `VillagerData` stores the number of the profession. The new type `VillagerProfessionId(u16)` in the new file `pumpkin-data/src/villager_profession_id.rs` replaces the enum in the callers. It has `From<VillagerProfession>`, `PartialEq<VillagerProfession>`, `vanilla() -> Option<VillagerProfession>`, and the accessors of the enum under the same names. `VillagerData::profession_enum()` keeps its name and returns the new type, so most call sites do not change. The generated enum stays.

A mod registers a `VillagerProfessionBuilder` with `ModInit::register_villager_profession`. The builder is in `ironpumpkin-mods/src/id_entries.rs`, next to the potion builder, and it returns the same `IdTableError`. The entry gets the id of the id table: the vanilla count plus its position in name order. The fields are the ones of the vanilla record:
- `new(name, display)`: the full name and the vanilla display profession.
- `job_site(JobSite)`: `JobSite::Type(name)` or `JobSite::Tag(name)`, for both predicates. `acquirable_job_site(JobSite)` sets another value for the second one. Without a job site, a profession accepts none, as the nitwit does.
- `requested_items(names)` and `secondary_sites(names)`: items and blocks by full name.
- `work_sound(name)`: a vanilla or a mod sound event, or none.
- `trade_set(level, name)`: the full name of a trade set for a level from 1 to 5.

The translation key is `entity.<namespace>.villager.<path>`. The freeze resolves the names after the content tables and the point of interest types. A type, an item, a block or a sound without an entry fails the freeze with `IdTableError::MissingReference { registry, name, target }`. A tag and a trade set are data, so the server reads them at each use.

Rejected alternatives:
- A variant `Mod(u16)` in the generated enum. It breaks the casts to `i32`, the const functions and each `match`, and the generator then conflicts with upstream.
- Job site predicates as closures of the mod. `validate_nearby_poi` calls the predicate while it holds the lock of the point of interest store, and no mod code runs under a lock. The mods of the modpack need one type each.

#### Behaviour of a mod profession

- `VillagerProfessionId::holds(PoiTypeId)` and `acquires(PoiTypeId)` replace the generated lists in the point of interest predicates. They read frozen data and the tag table only. The profession `none` acquires each type of the tag `minecraft:acquirable_job_site`, as vanilla does. Today it reads a generated list of 13 types, so a mod type never counts.
- `assign_profession` asks the vanilla professions first and then the mod professions in name order. This is the registry order that vanilla uses.
- The brain has the packages that vanilla gives to each profession other than the farmer. Only the farmer gets the composter, the harvest and the bone meal weights. A mod cannot change the packages, because the vanilla record has no field for them.
- The requested items act in the pickup check and in the item exchange between villagers. The secondary blocks act in the sensor for secondary sites. A mod sound plays through `play_sound_event`.
- A zombie villager without saved data gets a random profession of the whole registry, as vanilla does.
- The hero gift comes from `neoforge:raid_hero_gifts`. The data map loader accepts a mod profession as a key. Without a value, the gift is the vanilla table `unemployed_gift`.
- `VillagerCareerChangeEvent` carries the full name of a mod profession. The WIT enum `villager-profession` equals upstream, so a plugin reads the display profession. When a plugin writes back the profession that it read, the villager keeps its own one.

#### Trades

26.4.1 has no trade code and no trade event. A `trade_set` file names its trades directly or by a tag of the registry `villager_trade`. The vanilla sets use tags such as `#minecraft:farmer/level_1`. A mod ships `trade_set`, `villager_trade` and tag files in its data pack. To add a trade to a profession of vanilla or of another mod, it adds a member to the tag of the level. This route replaces `VillagerTradesEvent`, which stays `removed` in the inventory.

`trade_loader.rs` does not serve this route yet:
- It stores each file under its full id and also under its path without the namespace. So a set of another namespace replaces the vanilla set with the same path. The lookup now takes the full name only.
- The generated vanilla trades have no names, so a pack that extends a vanilla trade tag has no effect or replaces the tag. The codegen now writes the name of each vanilla trade and the tag of each vanilla set. The loader resolves a tag through the tag table of task 6.41, and each member through the pack files first and the generated trades second.
- A level whose set, tag and trades are the vanilla ones keeps the generated path.

A member that names no trade is skipped with one log line. A level without a set gives no offers and logs one line per name after the pack load. The villager then shakes its head. `amount`, `max_uses` and `xp` stay plain numbers, and a provider object skips the file through `load_error.rs`.

Rejected alternative: a function in the mod API that adds trades in code. It is a second source for data that 26.4.1 keeps in packs, and a `/reload` would not see it.

#### A profession of an absent mod

Vanilla replaces an unknown profession with `none`, and the server does the same today. The villager then loses its offers, takes another job, and the next save has no trace of the old one. This server keeps the data.

`VillagerProfessionId::UNREAD` (`u16::MAX`) is a reserved id. `VillagerData::read_nbt` returns it for a profession name that has no entry. The struct `KeptVillagerData` in `entity/unread.rs`, next to `KeptBlockState`, holds the original tags of the profession, of an unknown villager type and of `Offers`. The save writes these tags back unchanged. The villager and the zombie villager each have one.

While the profession is unread:
- It is not `none`, so no job site gives another profession. It acquires no job site. `reset_profession` does not fire it, also with 0 experience.
- The brain has no `ValidateNearbyPoi` for the job site. The villager keeps the memory `job_site` and its ticket. Without this rule, a novice loses its profession on the first tick after the mod returns.
- `offers` is empty in memory, and the server generates none. So the villager shakes its head, and the trades, the experience and the level do not change. A trade would add experience and could skip the new trades of a level.
- The gossip does not decay. New gossip still arrives.
- A client sees the profession `none` with the saved level.
- An infection and a cure carry the kept tags. `finish_conversion` passes the profession in the NBT that it hands to the villager.

`forget` drops the kept tags only when a command, a plugin or an event sets another profession. The code that changes the type or the level uses the new functions `with_type` and `with_level`, which keep the profession. `set_villager_data` compares ids. The server logs the case once per name with `warn_kept`.

The villager also keeps each saved offer that does not read, with its position in the list. Today the next save drops it. The offers of a known profession then work beside it.

When such a villager dies, `release_poi` releases its job site, because an unread profession has no list to compare. Limit: `PoiStorage::release` refuses a record of an unknown type, so the ticket of a job site type of the absent mod stays taken. A new placement of the block frees it.

Rejected alternatives:
- A table that gives a run-time id to each unknown name. The names come from saves and from item data that a client can send, so the table grows without a limit.
- Open trading with the saved offers. It changes the experience and the stock of a profession whose rules are absent.

#### Policy for a `Display` connection

The registry maps to a vanilla display entry. The encoder of the villager data (`VillagerData::write_metadata`) writes `VillagerProfessionId::network_id(ids)`, for the villager and the zombie villager. A `Real` connection gets the id of the mod entry, and the row `minecraft:villager_profession` lists the mod names. The unread profession is `none` for both. The title of the merchant screen is the translation key of the mod with the display profession as the fallback text. A Bedrock client gets the display profession.

### Brain memories and sensors

#### Use in the modpack

| Mod | Memory types | Sensor types | Mobs |
|:--|--:|--:|:--|
| Occultism | 17 | 4 | its own spirit mob. The job of the spirit selects the sensors |
| SmartBrainLib | 5 | 23 | a library: the mobs of other mods and a test skeleton |
| Supplementaries | 1, through Moonlight | 0 | the vanilla villager |

- No type has a codec, so no mod of the modpack saves a memory.
- The values are positions, lists and sets of positions, item entities, projectiles, block states, a walk target, a facing, numbers and flags.
- The mod sensors read memories and write mod and vanilla memories.
- Moonlight adds the memory to the list of the villager, because NeoForge has no event for it.
- `modpack-usage.md` counts 2 registering mods, because Supplementaries registers through the helper of Moonlight.

#### Memory types

`MemoryModuleId(u8)` stays. The vanilla ids are 0 to 115, and a mod type gets the next ids in name order at the freeze. The modpack needs 23 of the 140 free ids. The freeze fails with `BrainRegistryError::RangeExceeded` above that number. Neither registry is synced, and no id is on the wire. So the tables live in the new file `entity/ai/brain/mod_types.rs` of `pumpkin-core`, and the id table of task 6.2 has no part in them. The lookups `name_of`, `codec_of` and `from_name` fall through to the table, and `MemoryStore::register` sizes its slots with the total count.

A mod registers a `MemoryTypeBuilder<T>` with a full name, for any `T: Any + Send + Sync`. `persistent(encode, decode)` adds the codec: `encode` returns an `NbtTag` or an error, and `decode` returns a `T` or an error. `empty_when(f)` says when a value counts as an empty collection, which vanilla erases. The const handle `ModMemoryType<T>` names the type.

The engine stores one value type, `ModMemory`. It holds an `Arc<dyn Any + Send + Sync>` and the result of `empty_when`, which the setter computes before it takes the lock. A read returns an `Arc<T>`. `describe` returns the name of the type, so the debug dump calls no mod code.

Rejected alternatives:
- `MemoryValue` as the trait of the mod. The store calls `describe` and `is_empty_collection` under the brain lock.
- Values as `NbtTag` only. A memory of the modpack holds an entity, which has no saved form.
- Ids with 16 bits. They change an upstream file that grows with each version, for a range that no pack needs.

#### Sensor types

`SensorType` is a closed enum that is written by hand. It gets one arm, `Mod(ModSensorId)`. `name`, `scan_rate` and `create_sensor` read the frozen table for it. A mod registers a `SensorTypeBuilder` with a name, a factory for an `Arc<dyn ModSensor>`, a scan rate (20 ticks by default) and the memories that the sensor needs. The factory runs once per brain, as the vanilla `Supplier` does.

`ModSensor` has one method, `sense(&self, context: &SensorContext) -> MemoryWrites`. The context has the mob, the world, the time and the readers `get(ModMemoryType<T>)`, `get_vanilla(MemoryModuleType<T>)` and `has(id)`. Each reader takes the brain lock, clones the value and releases the lock. `MemoryWrites` is a list of `set`, `set_with_expiry` and `erase`.

The engine sensor behind the arm queues the call with `BrainTick::defer_with_update`. The call runs outside the brain lock. The update applies the writes in order under the lock, before the next sensor. So a later sensor sees them, as in vanilla. A write to `minecraft:attack_target` goes through `defer_target_change`, so the target event fires. When the mob leaves the world or gets a new brain during the call, the engine drops the writes.

Rejected alternatives:
- `Sensor` as the trait of the mod: `do_tick` runs under the brain lock.
- A boxed sensor that leaves its entry for the call: a cancelled effect loses the sensor.
- A mutex around the sensor: the callback then runs under a lock.

#### How a mob gets them

`ModInit::extend_brain(entity_type, BrainExtension { memories, sensors })` adds types to the brain of an entity type. The lists take vanilla and mod names. The freeze builds one table per entity type. `BrainProvider::make_brain` is the one function that builds the brain of each brain mob, and it appends the entries of the table after the vanilla ones. This serves both cases:
- a vanilla mob, such as the villager of Supplementaries;
- a mod mob, whose `make_brain` uses a `BrainProvider` with vanilla types and whose own types come from the table.

A sensor that a mob needs only in one state, such as the job of a spirit, reads the state and returns no writes. The freeze rejects a vanilla entity type whose mob has no `BrainProvider` with `BrainRegistryError::NoBrain`, because its brain never ticks. The list of these types is a constant, and a test compares it with the brains of all vanilla mobs.

The mod API has `brains::get_memory`, `set_memory` and `erase_memory` for code outside the brain, such as an event handler.

Rejected alternative: an event per brain, as Moonlight has. It fires mod code while the server builds a brain, for a list that does not change after the start.

The functions of a `BehaviorControl` run under the brain lock, so a mod behaviour moves its own code into `BrainTick::defer`.

#### Activities

One mod registers an activity: Supplementaries adds `scared_by_noteblock` to the villager through Moonlight. The generated enum `Activity` stays, and `ActivityId(u8)` replaces it in the brain, with the mod ids after the 26 vanilla ones in name order. `ActivitySet` grows from 32 to 64 bits. The freeze fails with `BrainRegistryError::RangeExceeded` above 38 mod activities. `BrainExtension` gets a third list with the activity, its behaviours, the memories that it needs and the memories that it erases. A mod behaviour follows the form of `ModSensor`: it reads through a context, returns memory writes, and runs outside the brain lock. An activity is never saved and never on the wire.

#### Lock rules

No mod code runs under the brain lock:
- `make_brain`: `with_brain` and `refresh_brain` call it under the lock today. They now build the brain outside. `with_brain` installs it only when the slot is still empty. `refresh_brain` packs under the lock, releases, builds, locks again and packs again. When both packs are equal, it installs the brain. When they differ, it builds again from the new pack. After three tries it calls `request_refresh_brain`, which runs after the next tick.
- Save: `write_mob_nbt` takes the packed memories out of the lock and then calls `into_nbt`. A packed mod memory holds the `Arc`, and `into_nbt` calls the encoder. The snapshot of `warden/listener.rs` keeps the packed memories in place of the NBT.
- Load: `PackedMemories::from_nbt` calls the decoder before the brain exists.
- Refresh: the packed `Arc` goes into the new brain, and no codec runs. Only a persistent type survives, as in vanilla.
- Drop: when the last reference of a mod value drops under the lock, the `Drop` of `ModMemory` moves the `Arc` to a list of the thread. `with_brain` empties the list after the release. `holds_brain_lock` tells the state, so `process_brain_memory_clear` sets it too, and `set_brain` drops the old brain after the release.

The encoder runs in the save of the entity, as the encoder of a data attachment does.

#### A memory of an absent mod

`PackedMemories::from_nbt` skips an unknown name today, and the next save loses it. `PackedMemories` and `MemoryStore` get a second list, `unread`, with the name and the saved entry. Each entry that does not go into a slot moves there:
- a name without a type;
- a value that does not decode, of a mod type or a vanilla type;
- a mod or vanilla type that this mob has no slot for, because the mod that extended the brain is absent.

The list goes unchanged through the load, `refresh_brain`, `clear_memories` and each save. Its `ttl` does not count down. No sensor, behaviour or check sees it. A live value of the same name wins at the save. When the mod returns, the next load gives the value to its slot. The default `make_brain` of a mob without a provider carries the list too. The server logs each name once with `warn_kept`.

An encoder that fails keeps the entry of the last load, when one exists, and logs one line.

#### Policy for a `Display` connection

Nothing goes on the wire for a memory type or a sensor type, on both kinds of connection. NeoForge does not sync these registries, so they have no sync row. The debug dump of a brain sends names as text. A type that only the server has never disconnects a client.

### The remaining rows

The rows of this section have no decision above. The table gives the mods of the scan, the answer and the task. A count with "21.1" is the demand of the old name.

| Row | Mods | Answer | Task |
|:--|--:|:--|:--|
| `DeferredRegister#addAlias`, `IRegistryExtension` | 11, 31 | an alias map per registry | 6.60 |
| the `entity` package (`PartEntity`), `isMultipartEntity`, `getParts` | 20, 11, 7 | parts for each entity type | 6.61 |
| `common.damagesource` | 18 | death message types and damage effects of mods | 6.62 |
| `IShearable` | 11 | shear functions for mods, with the drops as a result | 6.63 |
| `ChunkTicketLevelUpdatedEvent` | 3 | event | 6.64 |
| `ChunkDataEvent.Load`, `.Save` | 5, 4 | two events on `ChunkData` | 6.65 |
| `EntityEvent.Size` | 3 | event | 6.66 |
| `ModifyDefaultComponentsEvent` | 6 | an override table of the default components | 6.67 |
| `RegisterCauldronInteractionEvent`, `.Dispatcher`, `.Interaction` | 11 (21.1 `CauldronInteraction$InteractionMap`) | an interaction table | 6.68 |
| `neoforge:auxiliary_light_data`, `getAuxLightManager`, `hasDynamicLightEmission`, `getLightEmission` | 4, 8, 7, 29 | a light map per chunk and an emission table | 6.69 |
| `neoforge:entity_data_serializers` | 9 | ids of the id table | 6.70 |
| `[[mods]] enumExtensions` | 13 | added constants of the networked enums | 6.71 |
| `RegisterRpcSchemaEvent`, `DefaultDataComponentsBoundEvent`, `NeoForgeLootContextParams`, `common.advancements.critereon`, `common.command` | 0 | `not supported`: no mod of the reference modpack uses it | none |

`AlterGroundEvent` is `not supported` for the same reason. The data files of the jars were part of the check: no file names a predicate type of `common.advancements.critereon`.

Other tasks own these neighbours:
- 6.6 owns the item abilities, the shears item and the shears checks of loot tables.
- 6.13 owns the registry callbacks (`IRegistryExtension#addCallback`).
- 6.16 owns the chunk tickets of a mod.
- 6.22 owns `RegisterCauldronFluidContentEvent`.
- 6.30 owns the extension interface hooks that this section does not name.

Two rules hold for each event of this section. The fire site checks `has_handlers` before it builds the event, as the functions in `crates/pumpkin-core/src/plugin/level_events.rs` do. The event fires with no lock held.

#### Registry aliases

Eleven mods call `DeferredRegister.addAlias` for blocks, items, block entity types and data component types. Apotheosis, Create and Create: Dragons Plus call `Registry.addAlias`. Of the other methods of `IRegistryExtension`, the mods use `getKeyOrNull`, `containsValue`, `getDataMap` and `addCallback`. No mod uses `resolve`, `doesSync` or `getMaxId`.

NeoForge: `BaseMappedRegistry.addAlias` maps an old name to a new one. An equal second call changes nothing. A second target for one name and a loop are errors. `BaseMappedRegistry.resolve` prefers a present name, then follows the chain. The patch of `MappedRegistry` resolves in each lookup by name, and `containsKey` does not resolve. `RegistrySnapshot` sends the aliases of a synced registry.

The API in `ironpumpkin-mods`:

```rust
impl ModInit {
    pub fn add_alias(&mut self, kind: ContentKind, from: &str, to: &str) -> Result<(), RegistryError>;
}
impl Registry {
    /// The name after the aliases. The name itself when it is present or has no alias.
    pub fn resolve(self, key: &str) -> Identifier;
}
```

`RegistryError` gets `AliasConflict { kind, from, to, existing }` and `AliasLoop { kind, from }`. After the freeze the call gives `RegistryFrozen`. The namespace of `from` is free, as in NeoForge. `Registry::contains` does not resolve, and `Registry::id_of` does. `key_of` is the counterpart of `getKey` and `getKeyOrNull`, and `key_of(id).is_some()` is the counterpart of `containsValue`.

The map lives in the new file `crates/pumpkin-data/src/aliases.rs`, one frozen map per `ContentKind`. The generated lookups (`Block::from_name`, `Item::from_registry_key`, `EntityType::from_name`, `StatusEffect::from_minecraft_name`, `Attributes::from_name`) end in the cold functions `block_by_name`, `item_by_name` and `entity_type_by_name` of `dynamic.rs`, and in the four `*_by_name` functions of `dynamic_registries.rs`. Each of these functions asks the alias map after a miss and looks up the target. The target can be a vanilla entry. So the vanilla path costs nothing, and each reader of saves, data packs and commands resolves. The tasks 6.4 and 6.18 add a `ContentKind`, and the match on it gives their kinds an alias map. The id table of 6.2 asks the same map with its registry id.

`configuration_tasks.rs` builds each `RegistrySnapshot` with `from_ids`, which leaves `aliases` empty. The task fills it there with the aliases of the registry.

Saved data:
- An entry with the old name loads as the new entry. The next save of its chunk or player writes the new name. This is the NeoForge behaviour. A chunk that does not load keeps the old name.
- The content manifest gets the optional map `aliases`, per registry. It keeps the manifest entry of the old name. A name that resolves gets no placeholder.
- When the mod goes, the new name and the old name both get their placeholder from the manifest. Both names stay in the save unchanged. When the mod returns, both resolve again.
- A target that no registry has gives no result. The old name then stays in the save, as an unknown name does, and the freeze logs the alias once.

Rejected alternatives:
- Keep the old name beside the entry and write it back. Each block state, stack and entity then needs a second name, and a mod that reads the save sees a name that NeoForge does not write.
- Rewrite the names in all region files at the start. It changes chunks that nothing loads, and it cannot be undone when the mod goes.

#### Part entities

Seven mods define parts: Draconic Evolution, Cataclysm, Entity JS, FTB Ocean Mobs, Iron's Spellbooks, Mighty Ender Chicken and Twilight Forest. Iron's Spellbooks has parents that are no living entity. Eight more mods read parts, as Jade, Mekanism, Ars Nouveau and Occultism do.

NeoForge: `ServerLevel` adds the `getParts` of an entity to its part list when tracking starts, and removes them when it stops. `Level.getEntities` tests the box of each part, and leaves out a part whose parent is the excluded entity. `ChunkMap.addEntity` never tracks a part, and the entity tick skips it. `Player.itemAttackInteraction` hurts the parent. `ServerPlayer.setCamera` takes the parent.

We have this for the ender dragon: `EnderDragonPart`, `Entity::part_of`, `parent_entity`, the part entries of `entity_index.rs` and `World::get_entity_or_part`. Three pieces are fixed to it: `entity_id_count` in `type.rs` reserves ids for the dragon only, `Mob::collect_sub_entities` exists on mobs only, and the constructor is private.

```rust
// ironpumpkin_mods::content
impl EntityTypeBuilder {
    /// How many parts each entity of the type has. The ids of the parts follow the id of the parent.
    pub fn parts(self, count: u8) -> Self;
}
// pumpkin_core::entity
trait EntityBase {
    /// The default calls `Mob::collect_sub_entities` of a mob.
    fn collect_parts(&self, parts: &mut Vec<Weak<dyn EntityBase>>);
}
impl Entity {
    /// The part `index` of `parent`. `None` when the type of the parent declares fewer parts.
    pub fn new_part(parent: &Entity, index: u8, size: EntityDimensions) -> Option<Entity>;
    pub fn parent(&self) -> Option<Arc<dyn EntityBase>>;
    pub fn is_part(&self) -> bool;
}
impl World {
    pub fn get_parts_at_box(&self, area: &BoundingBox) -> Vec<Arc<dyn EntityBase>>;
}
```

- `EntityTypeDefinition` gets `parts: u8`, and a frozen table by entity type id holds it. `entity_id_count` reads the table for a mod type. The ids are reserved before the factory of the mod runs, so a part always finds its id.
- `Index::rebuild` calls `EntityBase::collect_parts` for each entity. Its default calls the upstream method `Mob::collect_sub_entities`, so the dragon code stays as upstream has it.
- `collect_parts` runs in the rebuild of the index, so its documentation says that it only pushes the handles that the parent holds. It takes no lock and calls no world function.
- The mod moves its parts in the tick of the parent and forwards the damage in `damage_with_context`, as `EnderDragonPart` does.
- The spectator camera takes `parent()` when its target is a part.
- The query by entity type keeps its answer without parts. `get_parts_at_box` is the counterpart of the typed query of NeoForge for a part class, and the mod casts the result.

A part never enters `World.entities`, the tracker or a save. The save writes the parent only, and the parent creates its parts again at the load. So a part has no second copy, and an absent mod leaves no part data. `isMultipartEntity` is `parts > 0` of the type.

Rejected alternative: add each part to the world as a hidden entity. Each save, tracker, tick and count then needs an exception, and a missed one saves the part as a second entity.

#### Damage types of mods

`DamageContainer`, `Reduction` and `IReductionFunction` are done, with the tests of `crates/pumpkin-core/tests/damage_container.rs`. No mod uses `IScalingFunction`, so it is out of scope. Two mods extend the enums of a damage type: Productive Metalworks has a death message type with an `IDeathMessageProvider`, and Twilight Forest has a damage effect. Both name the value in a file of `data/<mod>/damage_type/`.

Today such a file does not parse, and `load_damage_types_recursive` drops it with no log line. The damage type is then missing.

NeoForge: `CombatTracker.getDeathMessage` calls `IDeathMessageProvider.getDeathMessage` of the message type with the victim, the last entry and the most significant fall. The vanilla logic is `IDeathMessageProvider.DEFAULT`. A tracker with no entry does not ask the provider. `CheckExtensibleEnums` compares the added constants of each enum between client and server, by number and order. `RuntimeEnumExtender` of FML orders them by mod id, then by constant name.

```rust
pub struct DeathMessageContext<'a> {
    pub victim: &'a dyn EntityBase,
    pub last: &'a CombatEntry,
    pub fall: Option<&'a CombatEntry>,
}
pub type DeathMessageProvider = Arc<dyn Fn(&DeathMessageContext<'_>) -> TextComponent + Send + Sync>;
impl ModInit {
    /// `name` is the serialized name, `constant` the Java constant of the enum extension.
    pub fn register_death_message_type(&mut self, name: &str, constant: &str, provider: DeathMessageProvider) -> Result<(), RegistryError>;
    pub fn register_damage_effects(&mut self, name: &str, constant: &str, sound: Sound) -> Result<(), RegistryError>;
}
```

- The new file `crates/pumpkin-data/src/damage_extensions.rs` holds both frozen tables. The generated enums get no variant. The loader of the damage types fills a third table there: damage type id to the message type and the effects of a mod. `DamageType` does not change, and its fields hold `Default` and `Hurt` for such a type.
- `LivingEntity::get_death_message` holds the lock of the combat tracker today. It copies the last entry and the most significant fall, releases the lock and then calls the provider.
- `extensible_enum_data` in `configuration_payloads.rs` fills `data` with the vanilla count, the total count and the constants in the order of FML. A `Real` client without the mod then disconnects, as on NeoForge.
- The registry data of a `Display` connection has the effect `hurt` for a mod effect and leaves out a mod message type. NeoForge refuses such a client. We accept it, as for each other mod entry.
- A damage type file that does not decode gets a log line through `load_error.rs`.

No saved data holds these values: a save has the name of the damage type.

Rejected alternative: a generated variant `Mod(u16)` in both enums. The enums are `Copy` constants in generated code, and each upstream match on them then needs an arm.

#### Shear hooks

Four mods implement `IShearable`, all on blocks: Farmer's Delight, Create Crafts & Additions, Irregular Implements and Malum. Mekanism, ProjectE, Ars Nouveau and Industrial Foregoing call it on entities or blocks. Advanced Peripherals and Sophisticated Backpacks call `isShearable` only.

NeoForge: `IShearable` has `isShearable`, `onSheared` and `spawnShearedDrop`. The interface is on `DeadBushBlock`, `LeavesBlock`, `SeagrassBlock`, `TallGrassBlock`, `VineBlock` and `WebBlock`, and on each `Shearable`. For a vanilla mob, `onSheared` captures the drops of `shear` and returns them. For a block the default returns an empty list. The engine itself calls the interface for entities only: `ShearsItem.interactLivingEntity` and `ShearDispenseBehavior`.

The API is the new file `crates/ironpumpkin-mods/src/shearing.rs`:

```rust
pub trait ShearableBlock: Send + Sync {
    fn is_shearable(&self, ctx: &BlockShearContext<'_>) -> bool { true }
    /// The drops. The caller of the trait has removed the block already.
    fn on_sheared(&self, ctx: &BlockShearContext<'_>) -> Vec<ItemStack> { Vec::new() }
}
/// `state` is the state that the check saw.
pub struct BlockShearContext<'a> { pub world: &'a Arc<World>, pub pos: BlockPos, pub state: BlockStateId, pub player: Option<&'a Arc<Player>>, pub shears: &'a ItemStack }

pub fn is_block_shearable(ctx: &BlockShearContext<'_>) -> bool;
/// Removes the block and gives its drops. `None` when the block is not shearable or changed.
pub fn shear_block(ctx: &BlockShearContext<'_>) -> Option<Vec<ItemStack>>;
pub fn is_entity_shearable(entity: &Arc<dyn EntityBase>, player: Option<&Arc<Player>>, shears: &ItemStack) -> bool;
/// Shears the entity and gives its drops. `None` when it was not ready.
pub fn shear_entity(entity: &Arc<dyn EntityBase>, player: Option<&Arc<Player>>, shears: &ItemStack) -> Option<Vec<ItemStack>>;
pub fn spawn_sheared_drop(entity: &Arc<dyn EntityBase>, stack: ItemStack);
```

- `BlockBuilder::shearable(Arc<dyn ShearableBlock>)` registers the trait. A frozen table by block id holds it. `is_block_shearable` answers true for a vanilla block of the six classes above and for a typed mod block of such a type.
- `shear_block` changes the block with `World::set_block_state_if` and the checked state. It asks for the drops only after that change. Two callers at once then get one set of drops. A mod that removes the block itself, as ProjectE does, finds it removed.
- `shear_entity` calls `Shearable::shear` inside `world::capture_item_drops`. `shear` claims the state of the mob in one atomic step, so one caller gets the drops.
- The capture sees `World::spawn_item_at` and `Entity::spawn_at_location` only. The sheep, the bogged and the mooshroom build an `ItemEntity` and call `World::spawn_entity`, and the sulfur cube uses `spawn_at_attachment`. Without a change the drop would be in the world and also missing in the result. These four use a captured spawn, with the same position and motion.
- A mod entity implements the existing trait `Shearable` through `Mob::as_shearable`. The shears item and the dispenser then accept it.
- `spawn_sheared_drop` uses the offsets of `IShearable.spawnShearedDrop` per mob type.
- 6.6 decides which item counts as shears. This task does not touch that check.

The counterpart of `IEntityExtension#captureDrops` is `world::capture_item_drops`. This task makes it public for mods, so that row becomes `supported` here.

Rejected alternative: `on_sheared` before the removal of the block, as the callers of NeoForge do. NeoForge runs them on one thread. Our players interact in parallel, so two callers could both get the drops.

#### Chunk ticket level event

Mekanism, CC: Tweaked and All The Leaks listen. Mekanism compares the old and the new level with the block ticking and entity ticking thresholds.

NeoForge: `ChunkMap.updateChunkScheduling` ends with `EventHooks.fireChunkTicketLevelUpdated` when the level changed.

```rust
pub struct ChunkTicketLevelUpdatedEvent {
    pub world: Arc<World>,
    pub chunk_pos: Vector2<i32>,
    pub old_level: i32,
    pub new_level: i32,
}
```

- `ChunkLoading::take_level_changes` gives the changes once per world tick. The tick drains it while it holds several guards. It keeps the list when a handler listens, and fires after the last guard drops, before `level_events::chunk_changes`.
- The levels are vanilla levels: our level minus 10. Our maximum of 49 means that the chunk has no ticket. It becomes the vanilla `ChunkLevel.MAX_LEVEL + 1`, which is 45.
- Changes within one tick give one event with the first old level and the last new level. A chunk with an equal first and last level gives none. The documentation of the event says so.
- The event has no `ChunkHolder`. No mod of the scan needs it on our side: `World` answers for the position.

Rejected alternative: an event for each step inside `ChunkLoading`. It runs under the lock of the chunk loading.

#### Chunk data events

Immersive Engineering and Mekanism mark chunks for a later ore generation, and Chisel stores its offsets. Architectury wraps both events, and Crash Utilities removes blocks of a loading chunk. They wrote own root keys in 21.1. In 26.4.1 `getData()` is the record `SerializableChunkData`, which has no place for an own key. NeoForge sends custom data to the attachments, and our API has them (`ironpumpkin_mods::attachments`).

NeoForge: `ChunkMap.scheduleChunkLoad` fires `Load` after the read, also for a chunk in generation. `ChunkMap.save` fires `Save` after `SerializableChunkData.copyOf` and before the write. Neither can be cancelled.

`ChunkData` is our counterpart of the record. The events are in the new file `crates/pumpkin-core/src/plugin/api/events/world/chunk_data.rs`:

```rust
pub struct ChunkDataLoadEvent { pub world: Arc<World>, pub data: SyncChunk, pub chunk_type: ChunkType }
pub struct ChunkDataSaveEvent { pub world: Arc<World>, pub data: SyncChunk }
pub enum ChunkType { Proto, Level }
```

Load:
- The arm `RecvChunk::IO` of `receive_chunk` puts the new entry `LoadedChunkChange::Read(SyncChunk, ChunkType)` into the change queue before `publish_chunk` puts `Loaded`. It does so only while a handler listens. `chunk_changes` fires the event in the world tick, so the event comes before `ChunkLoad` of the same chunk.
- `process_loaded_chunk` turns a chunk in generation into a `ProtoChunk`, so it hands the read `ChunkData` on beside it. Its type is `Proto`. A change of this data does not reach the generation. The documentation says so.
- A full chunk without stored light runs through the light pass again before it is public. The arm marks its holder. The entry `Read` comes when that pass publishes the chunk, with the live chunk and the type `Level`, so an attachment that a handler sets stays.
- A chunk that becomes public again from memory was not read, so it has no event.
- For a full chunk, `data` is the live chunk. A handler that edits blocks or attachments edits the world. The chunk can be public for up to one tick before the event.

Save:
- `Snapshot::take_rest` copies the chunks under the lock `pass`, so the event cannot fire there. `Saves::write` puts the snapshot into its queue and starts a task. The task first fires the event for each copy of `QueuedTerrain`, with no lock held, and then takes the lock `writer`.
- Two of these tasks can overtake each other. Each queue entry therefore has a gate. The writer takes the first entry and waits for its gate before it writes. The gate also opens when a handler panics, and it is open from the start when no handler listens.
- `data` is the copy that the save writes. A change of its blocks or block entities reaches the file. A change of the live chunk reaches the next save. The event fires once per copy and write attempt.
- A handler must not wait for a save, because that save waits for this one. It can start one. The documentation says so.
- `Level::shutdown` writes the copies that no save took. `pumpkin-world` has no event bus, so no event fires for them. A mod loses nothing: its own data is in the attachments, and each copy has them.
- An unload puts the copy into the waiting terrain. The next save writes it and fires the event then.

The upstream event `ChunkSave` has no fire site and stays as it is.

Fail-safe: a chunk that does not read fires no `Load`, and its bytes stay as the read path keeps them today.

Rejected alternatives:
- Wait for the handlers in the chunk scheduler. A tick that waits for a chunk then waits for itself.
- Fire `Save` in `copy_changed`. It holds the lock of the waiting terrain and `pass`.
- A map of own root keys in `ChunkData`. NeoForge 26.4.1 has none.

#### Entity size event

Create, Create: Hypertube and Puzzles Lib listen. Create sets the size of a player in a cardboard armor and of its deployer player.

NeoForge: `EventHooks` posts the event in the constructor of `Entity` with the standing pose, and in `Entity.refreshDimensions` before the position is corrected. A handler sets the new size, and the eye height is part of it. `fudgePositionAfterSizeChange` reads the size of the pose without the event.

```rust
pub struct EntitySizeEvent {
    pub subject: SizeSubject,
    pub pose: EntityPose,
    pub old_size: EntityDimensions,
    pub new_size: EntityDimensions,
}
pub enum SizeSubject {
    /// The entity is in its constructor: no handle exists.
    Constructing { entity_type: &'static EntityType, uuid: Uuid, world: Arc<World> },
    Live(Arc<dyn EntityBase>),
}
```

- `Entity::from_uuid_with_id` fires it before the constructing event of `entity_events.rs`. `refresh_dimensions_into` fires it before it swaps `entity_dimension`. Both sites use the helpers `listening` and `live`.
- The part constructor and `fudge_position_after_size_change_of` do not change.
- `refresh_dimensions_into` has callers in `shulker.rs`, `spawn.rs`, `living.rs`, `ageable.rs`, `area_effect_cloud.rs` and `entity/mod.rs`. The task moves a call out of a guard where one is held.
- A size that is not finite or is negative is an error of the handler: the event keeps the old size and logs it once.

The size is not saved.

#### Default components

Farmer's Delight, Cataclysm, Puzzles Lib, Functional Storage, Iron's Spellbooks and Relics change the default components of vanilla or own items. Relics uses `modifyMatching`.

NeoForge: `ModifyDefaultComponentsEvent.modify` and `modifyMatching` collect initializers. `DataComponentModifiers.apply` runs for each item the initializer of the item, then those of the matching predicates in the order of the calls. A NeoForge client with the same mods computes the same defaults.

```rust
impl NativeMod { fn modify_default_components(&self, event: &mut ModifyDefaultComponentsEvent) {} }
impl ModifyDefaultComponentsEvent {
    pub fn modify(&mut self, item: &str, edit: impl Fn(&mut DefaultComponents) + 'static) -> Result<(), RegistrationError>;
    pub fn modify_matching(&mut self, matches: impl Fn(&'static Item) -> bool + 'static, edit: impl Fn(&mut DefaultComponents) + 'static);
}
impl DefaultComponents {
    pub fn get<T: DataComponentImpl + 'static>(&self) -> Option<&T>;
    pub fn set<T: DataComponentImpl + 'static>(&mut self, value: T);
    pub fn remove(&mut self, id: DataComponent);
    pub fn set_custom(&mut self, name: &str, value: NbtTag) -> Result<(), RegistrationError>;
    pub fn remove_custom(&mut self, name: &str);
}
```

- The event runs once, after the content freeze and before the first world opens. No later change exists, so the readers take no lock.
- The new file `crates/pumpkin-data/src/default_components.rs` has the frozen table: item id to the full list of vanilla components, plus the list of mod components. `Item::default_components()` reads the table, else `Item.components`. A server without a change pays one compare.
- These readers of `Item.components` call it: `get_data_component`, `get_data_component_by_id`, `has_data_component` and `default_component` in `item_stack/mod.rs`, `color_from_item` in `cushion.rs`, `get_dye_color_from_item` in `animal.rs`, `get_food_points` in `villager/data.rs`, `get_item_data_component` in `loot/predicates.rs`, and the test reader in `codec/data_component.rs`. The task searches again for others before it starts.
- A mod component type has no default today: `ItemStack::custom_components` has values only. Its entry becomes `(u16, Option<NbtTag>)`, where `None` is a removal, as in `patch`. `get_custom_component` falls back to the default, and a redundant entry drops out as `is_redundant` does for the vanilla types. The NBT form of a removal is `!modid:name`, and the network form is the removal list of the patch.
- A `Real` client has the same defaults, so it gets the patch as it is.
- A `Display` client has the vanilla defaults. `ItemStack::client_form` gets the parameter `ids: ContentIds`. For `Display` it adds each changed default that the patch does not name, as a value or as a removal. `HashedStack::matches` uses the same form, so the click check agrees with the client.

Saved data: a save has the patch only, compared with the current defaults, as on NeoForge. A stack without an entry follows the default. When the mod goes, the stack has the vanilla default again and loses nothing. An entry that equals the current default is dropped at the load, as in vanilla.

Rejected alternatives:
- Write the changed defaults into each stack. Every save then holds them, and they stay when the mod goes.
- Leak a new `Item` per changed item. The items are compared by id and address in upstream code.

#### Cauldron interactions

NeoForge: `CauldronInteractions.registerCustomInteractions` posts `RegisterCauldronInteractionEvent.Dispatcher`, then `.Interaction`. A dispatcher has a name and belongs to a cauldron block. The vanilla names are `empty`, `water`, `lava` and `powder_snow`. An interaction is for an item or a tag, in one dispatcher or in all. An unknown dispatcher is an error. `CauldronInteraction.Dispatcher.get` asks the tags first, then the item. A later entry for an item replaces the vanilla one.

Eleven mods use the 21.1 form, as AE2, Mekanism, CC: Tweaked, Supplementaries and Sophisticated Storage do. Create: Dragons Plus and Iron's Spellbooks have their own dispatcher.

```rust
// ironpumpkin_mods::fluids::cauldron
pub type CauldronInteraction = Arc<dyn Fn(&mut CauldronUse<'_>) -> BlockActionResult + Send + Sync>;
pub enum CauldronItem<'a> { Item(&'a str), Tag(&'a str) }
impl NativeMod { fn register_cauldron_interactions(&self, event: &mut RegisterCauldronInteractionEvent) {} }
impl RegisterCauldronInteractionEvent {
    pub fn dispatcher(&mut self, name: &str, blocks: &[&str]) -> Result<(), RegistrationError>;
    pub fn interaction(&mut self, dispatcher: &str, item: CauldronItem<'_>, run: CauldronInteraction) -> Result<(), RegistrationError>;
    pub fn interaction_for_all(&mut self, item: CauldronItem<'_>, run: CauldronInteraction) -> Result<(), RegistrationError>;
}
impl CauldronUse<'_> {
    /// Changes the cauldron when it still has the state of this use, with the level event.
    pub fn change(&mut self, new_state: BlockStateId, reason: CauldronChangeReason) -> bool;
}
```

- `CauldronUse` has the world, the position, the state, the player, the hand and `item_stack`.
- The host calls the hook of all mods in two passes, first with the dispatchers, then with the interactions. So a mod can use the dispatcher of another mod.
- The frozen table is the new file `crates/pumpkin-core/src/block/cauldron_interactions.rs`, by block id. `CauldronBlock::use_with_item` reads it at its top. An empty table costs one compare.
- The lookup order is: the vanilla tag entries, the mod tag entries, the mod item entries, then the vanilla item chain of `use_with_item`. A mod can replace a vanilla item entry. The vanilla tag entries win, as in `Dispatcher.get`.
- A mod cauldron block that names a dispatcher uses the behaviour of `CauldronBlock` for an item.
- An interaction calls `change` first. When it gives `false`, another player was faster, and the interaction returns `Pass` with no item taken and no item given. `change` is `change_cauldron`, which compares the state in the write itself.

No saved data. 6.22 comes first, because it edits the same function.

Rejected alternative: move the vanilla chain into the table. It rewrites an upstream file for no new behaviour.

#### Auxiliary light

Create, Elevator Mod, FramedBlocks and Twilight Forest write the light manager. Of the 54 block classes in the scan that override `getLightEmission`, most read the block state only. Our luminance per state covers these. The others read the light manager or a block entity, and the documentation of `IBlockExtension.getLightEmission` sends the second group to the light manager.

NeoForge: `LevelChunkAuxiliaryLightManager` has a level from 0 to 15 per position. A change starts a light check and marks the chunk unsaved. The chunk saves the list `neoforge:aux_lights` with `pos` and `level`. `BlockLightEngine.getEmission`, `ChunkAccess.findBlockLightSources`, `LightEngine.hasDifferentLightProperties` and the spawn check read the emission by position. `PlayerChunkSender.sendChunk` sends the chunk packet and `AuxiliaryLightDataPayload` in one bundle, also with an empty map. NeoForge does not send a later change: the block entity of the mod does.

```rust
// ironpumpkin_mods::content
impl BlockBuilder {
    /// The light of a state for the auxiliary level at its position. `emission` is pure.
    pub fn dynamic_light(self, emission: impl Fn(&BlockProperties, u8) -> u8 + 'static) -> Self;
}
// pumpkin_core::world
impl World {
    /// `None` when the chunk is not loaded.
    pub fn aux_light(&self, pos: &BlockPos) -> Option<u8>;
    pub fn set_aux_light(&self, pos: &BlockPos, level: u8) -> bool;
    pub fn remove_aux_light(&self, pos: &BlockPos) -> bool;
    pub fn light_emission(&self, pos: &BlockPos) -> u8;
}
```

- The freeze evaluates `emission` for each state and each level. The new file `crates/pumpkin-data/src/dynamic_light.rs` holds 16 bytes per state of a block with dynamic light. So no code of a mod runs under the locks of the light engine.
- `ChunkData` gets the field `aux_lights`: a small map with its own lock. The lock is a leaf: no code takes another lock while it holds it. `set_aux_light` changes the map, releases it, marks the chunk dirty and calls `update_lighting_at`, whose queue takes no lock.
- One function `emission_at(chunk, pos, state)` gives the luminance of the state, or the table value for a dynamic state. These sites call it: `luminance_of` in `lighting/provider.rs`, both reads in `lighting/runtime/block.rs`, the stale check in `lighting/runtime/mod.rs`, `seed_proto_column` and `seed_level_column` in `lighting/engine/block.rs`, and the spawn check in `natural_spawner.rs`.
- `has_different_light_properties` answers true when one state is dynamic. `max_luminance` of a palette and the emitter sections of `proto_chunk.rs` count a dynamic state as 15, so no section with one is skipped.
- A position whose block changes keeps its level, as on NeoForge. The block entity of the mod removes it.
- `chunk_sender.rs` sends the bundle to a `Real` connection only, in `encode_batch` and `encode_batch_shared`. The payload has the chunk position and a map from a block position to a byte. The bytes of the form come from `NeoForgeStreamCodecs.CHUNK_POS`, `BlockPos.STREAM_CODEC` and `ByteBufCodecs.BYTE`.
- A `Display` client gets the light sections, which hold the result. It shows the light of its display block after a local change until the next light update.

Saved data: a full chunk writes `neoforge:aux_lights` only when it has an entry. The Anvil form is the NeoForge form. The pump form stores the same list. An entry that does not decode, or whose position is outside the chunk, stays in the save unchanged and has no effect. An entry of an absent mod also stays, because the map does not depend on the block.

Rejected alternatives:
- A callback in the light engine. It runs under the light locks and on the light threads, and the owner of the state can be gone.
- A light state per level (16 states per block). It needs state ids that a NeoForge client does not have.

#### Entity data serializers

NeoForge: `CommonHooks.getSerializerId` gives a mod serializer the id 256 plus its registry id. The registry is synced.

```rust
impl ModInit {
    pub fn register_entity_data_serializer(&mut self, name: &str) -> Result<EntityDataSerializer, RegistryError>;
}
impl EntityDataSerializer {
    /// After the freeze.
    pub fn data_type(&self) -> MetaDataType;
}
```

- The names go to the row `neoforge:entity_data_serializers` of the id table (6.2). `data_type` has the id 256 plus the index in that row.
- The value of `Metadata` writes its own bytes, as each vanilla value does. The mod gives a value type with the byte form of its Java codec.
- `Metadata::write` leaves an entry with an id of 256 or more out for a `Display` connection. The client would disconnect on an unknown serializer.
- `SynchedEntityData::write_canonical` keeps the entry, because it writes the `Real` form.

No saved data holds a serializer id.

#### Extended enums

The jars of the modpack extend nine enums. Four of them are networked in 26.4.1 and have no other task:

| Enum | Constants | Mods | Effect on the server |
|:--|--:|:--|:--|
| `Rarity` | 14 | AvaritiaNeo, Immersive Engineering, Cataclysm, Industrial Foregoing, Twilight Forest, XyCraft | the component `minecraft:rarity` of an item |
| `BiomeSpecialEffects$GrassColorModifier` | 5 | Twilight Forest | the biome data of the configuration phase |
| `ItemDisplayContext` | 4 | Tool Belt, Sophisticated Backpacks, Twilight Forest | the display context of an item display |
| `RecipeBookType` | 1 | Farmer's Delight | the open state of a recipe book |

`DeathMessageType` and `DamageEffects` belong to 6.62. `Boat$Type` is gone in 26.4.1, `RecipeBookCategories` is the registry `recipe_book_category`, and `HumanoidModel$ArmPose` is client code.

NeoForge: `CheckExtensibleEnums` compares the constants that each side added, by number and order. A client whose list differs from the one of the server disconnects. So the server must know the constants also when it never uses them.

```rust
pub enum ExtensibleEnum { Rarity, GrassColorModifier, ItemDisplayContext, RecipeBookType }
impl ModInit {
    /// `constant` is the Java constant, `name` the serialized name. `display` is the vanilla value for a client without the mod.
    pub fn extend_enum(&mut self, target: ExtensibleEnum, constant: &str, name: &str, display: &str) -> Result<(), RegistryError>;
}
```

- The table of 6.62 holds the constants, ordered by mod id and then by constant name. The id of a constant is the vanilla count plus its position. The registration through `[[mods]] enumExtensions` stays Java only: a ported mod calls the function.
- The generated enums get no variant. A component `minecraft:rarity` with a mod name reads and saves under that name. A `Real` client gets the id, and a `Display` client the id of `display`.
- A rarity of an absent mod stays in the save, as each component value that does not read does.
- A biome file with a mod grass colour modifier keeps the name for a `Real` client and has `display` for a `Display` client.
- An item display reads and saves the context by name, with the same rule for the wire.
- `RecipeBookType` needs the constant in the check. The settings of the recipe book of the mod save under its name.

## Files each decision touches

Each task of tasks.md names the files that it changes. An upstream file gets call sites only. New code goes into new IronPumpkin files.

Several tasks need the same large files. This table gives the functions that each task edits. Two tasks of one row can run at once only when their functions differ. The table "Tasks and lanes" of tasks.md lists each pair of tasks that share a file.

| File | Tasks |
|:--|:--|
| `crates/pumpkin-data/src/dynamic_ids.rs` | 6.2 creates it with every sync row, the order function and the slot of the attachment types. Each of these tasks adds the mod names of its registry to one row: 6.4, 6.5, 6.10, 6.11, 6.12, 6.13, 6.15, 6.18, 6.34, 6.48, 6.49, 6.70. 6.60 adds the alias lookup |
| `crates/pumpkin-data/src/dynamic.rs` | 6.41 (the tag functions), 6.4 (the content kind), then 6.18 (the content kind), 6.44 (`BlockDefinition` and the state loop), 6.60 (the three `*_by_name` functions and `RegistryError`), 6.61 (`EntityTypeDefinition`) |
| `crates/pumpkin-core/src/net/java/configuration_tasks.rs` | 6.2 (it reads the row list of `dynamic_ids.rs`), then 6.60 (the aliases of a snapshot) |
| `crates/ironpumpkin-mods/src/registry.rs` | 6.4, then 6.18 (both the match arms of `ContentKind`), 6.13 (the freeze of the custom registries), 6.60 (`resolve` and `id_of`) |
| `crates/ironpumpkin-mods/src/registration.rs` | 6.4 (`BlockEntityTypeAddBlocksEvent`), 6.49 (`ExtendPoiTypesEvent`), 6.13 (`NewRegistryEvent`), 6.44 (the sound set of a block), 6.29 (the hooks of a builder) |
| `crates/pumpkin-core/src/plugin/api/events/registries.rs` | 6.4, then 6.18 (the match arm of `ContentKind`) |
| `crates/pumpkin-data/src/item_stack/mod.rs` | 6.47 (the patch functions), 6.48 (the matches on `IDSet`), 6.36 (`should_apply_durability_damage_with`), 6.67 (the readers of the default components and `custom_components`) |
| `crates/pumpkin-data/src/data_component_impl/hash_ops.rs` | 6.47 (the patch hash), 6.48 (the hash of `IDSet`) |
| `crates/ironpumpkin-mods/src/transfer/mod.rs` | 6.47 (the type and its handler), 6.20 (the hover name), 6.22 (the `mod` lines) |
| `crates/pumpkin-core/src/content/behaviour.rs` | 6.18 (the fluid table), 6.19 (one `ModFlowingFluid` per fluid) |
| `crates/pumpkin-core/src/server/mod.rs` | 6.25 (`load_datapacks`), 6.52 (the dimensions of the start and `create_world_with_generator`) |
| `crates/pumpkin-core/src/net/java/login/known_packs.rs` | 6.41 (the tags), 6.43 (the registry data per connection), 6.36 (the form of an enchantment), 6.45 (the mod registries), 6.32 (the attributes of a mod biome and a mod dimension type), 6.62 (the damage types of a `Display` connection) |
| `crates/pumpkin-core/src/entity/mod.rs` | 6.6 (the shears of a leash), 6.44 (the step sound), 6.21 (the fluid scan), 6.61 (`collect_parts`), 6.66 (`from_uuid_with_id` and `refresh_dimensions_into`) |
| `crates/pumpkin-core/src/entity/living.rs` | 6.48 (the matches on `IDSet`), 6.36 (protection and equipment drops), 6.44 (the fall sound), 6.21 (travel, jump and air), 6.62 (`get_death_message`), 6.66 (a call of the size refresh) |
| `crates/pumpkin-core/src/entity/player.rs` | 6.5 (the open functions, the click check and the property packet), 6.44 (the muffled step sound), 6.21 (swim and mining speed), 6.36 (the damage of an attack) |
| `crates/pumpkin-core/src/world/mod.rs` | 6.4 (block entity load and data swap), 6.7 (one field and one unload call), 6.16 (forced chunks and natural spawning), 6.41 (the tags packet of a reload), 6.46 (fluid height and shape), 6.49 (the queries by type), 6.64 and 6.65 (the drain of the chunk changes, one after the other) |
| `crates/pumpkin-data/src/fluid.rs` | 6.18, then 6.46 (the extra state index) |
| `crates/pumpkin-core/src/block/fluid/flowing_trait.rs` | 6.17 (`try_flow`, `flow_to_sides`), then 6.19 (the nested steps), then 6.46 (source and amount) |
| `crates/pumpkin-core/src/block/fluid/mod_flowing.rs` | 6.19 creates it, then 6.46 |
| `crates/pumpkin-core/src/block/registry.rs` | 6.4 (the read of the type list), 6.18 (`get_pumpkin_fluid`), 6.21 (the call inside a fluid) |
| `crates/pumpkin-core/src/block/fluid/mod.rs` | 6.17, then 6.19, then 6.21 (the method with a position) |
| `crates/pumpkin-core/src/block/blocks/farmland.rs` | 6.7 (the tickets in `is_water_nearby`), 6.38 (`can_hydrate` in the same function), one after the other |
| `crates/pumpkin-core/src/item/items/bucket.rs` | 6.20 only |
| `crates/pumpkin-core/src/block/blocks/redstone/dispenser.rs` | 6.48 (a match on `IDSet`), 6.43 (`dispense` and `run_behaviors`), 6.38 (`dispense_boat`) |
| the loaders in `crates/pumpkin-core/src/data/datapack/` | 6.41 (`tag_loader.rs`), 6.9 (one call in each loader), 6.14 (six loaders, the check of a `type`), 6.10 and 6.11 (`recipe_loader.rs`), 6.43 and 6.36 (one row each in `dynamic_registry_loader.rs`) |
| `crates/pumpkin-core/src/data/datapack/mod.rs` | 6.41, 6.9, 6.43, 6.36, 6.45, 6.26, 6.28 and 6.32: each adds the call of its loader in `load_all_hooked_with_dimensions`. 6.52 also edits `resolve_dimensions`, and 6.81 edits `get_villager_trade_set` and `get_wandering_trader_trade_set` |
| `crates/pumpkin-core/src/data/datapack/worldgen_registry_loader.rs` | 6.32 creates it. 6.51, 6.52, 6.54, 6.55 and 6.58 add one function each and its call |
| `crates/pumpkin-core/src/data/datapack/dynamic_registry_manager.rs` | 6.43 (the dispense lists), 6.36 (the enchantments stay on a reload), 6.44 (the sound sets), 6.45 (the mod registries), 6.28 (the biome entries), 6.32 (the ids of the mod biomes) |
| `crates/pumpkin-world/src/generation/structure/template/processor.rs` | 6.8 (the rule outputs), 6.41 (`BlockTagFilter`), 6.26 (`convert_raw_processor`), 6.57 (the arm `Mod`) |
| `crates/pumpkin-world/src/generation/structure/structures/jigsaw.rs` | 6.25 (the feature name in a piece save), 6.26 (the parsers), 6.55 (`start_pool` of a mod structure), 6.57 (the arm `Mod` of a pool element) |
| `crates/pumpkin-world/src/generation/generator/mod.rs` | 6.28, then 6.51 (both `uniform_carvers`), 6.32 (the feature order of a generator), 6.53 (the biome supplier), 6.54 (settings, router and material rule), 6.55 (the structure sets) |
| `crates/pumpkin-world/src/generation/carver/mod.rs` | 6.28, then 6.51 |
| `crates/pumpkin-world/src/generation/feature/placed_features.rs` | 6.25, 6.26, 6.27 (the arm of a modifier type), 6.59 (the lookup of a replaced feature) |
| `crates/pumpkin-world/src/biome/mod.rs` | 6.32 (the vanilla name lookups), 6.53 (the arm `Mod` of `ActiveBiomeSupplier`) |
| `crates/pumpkin-core/src/world/spawner/natural_spawner.rs` | 6.28 (the biome spawns), 6.58 (`structure_spawn_override_at`), 6.69 (the light check of a spawn) |
| `crates/pumpkin-core/src/command/commands/locate.rs` | 6.32 (the biome names), 6.55 (`wanted_structures` and the set list), 6.56 (the search for a mod placement) |
| `crates/pumpkin-data/src/data_component_impl/combat.rs` | 6.48 (the matches on `IDSet`), 6.36 (`read_enchantment_levels`) |
| `crates/pumpkin-util/src/loot_table.rs` | 6.14 (the `Custom` arms), 6.36 (the arm of `LootCondition`) |
| `crates/pumpkin-core/src/world/loot/mod.rs` | 6.6 (the shears checks), 6.14 (the `Custom` arms), 6.36 (the test of the new arm) |
| `crates/pumpkin-core/src/world/loot/generation.rs` | 6.41 (the tag members of an item entry), 6.6 (the shears checks), 6.14 (the `Custom` arms), 6.36 (the arm of `LootFunctionKind::EnchantRandomly`) |
| `crates/pumpkin-core/src/world/loot/modifiers.rs` | 6.3 (`LootModifierTypes`), 6.6 (the shears check of a condition), 6.14 (the `Custom` arms), 6.9 (the tests) |
| `crates/pumpkin-core/src/entity/combat.rs` | 6.6 (the sword check of a sweep), 6.36 (the damage and the effects after an attack), 6.62 (`CombatTracker::get_death_message`) |
| `crates/pumpkin-core/src/entity/mob/equipment.rs` | 6.48 (the matches on `IDSet`), 6.36 (the enchantments of a spawned mob) |
| `crates/pumpkin-core/src/entity/passive/villager/mod.rs` | 6.7 (`wants_to_pick_up`), 6.36 (`enchanted_book_offer_items` and `enchant_trade_item`), 6.80 (`set_villager_data`, the type and level changes, `mob_read_nbt`, `mob_write_nbt`, `mob_interact`), 6.81 (the lookup in `add_trades`), 6.34 (`play_work_sound`, the requested items in `wants_to_pick_up`, `get_display_name`) |
| `crates/pumpkin-data/src/villager_profession_id.rs` | 6.80 creates it, then 6.34 (the mod table) |
| `crates/pumpkin-core/src/entity/passive/villager/data.rs` | 6.80 (`read_nbt`, `write_nbt`, `profession_enum`), then 6.34 (`write_metadata`) |
| `crates/pumpkin-core/src/entity/passive/villager/ai.rs` | 6.80 (the parameter types and the job site check of an unread profession), then 6.49 (the point of interest types), then 6.34 (the job site predicates) |
| `crates/pumpkin-core/src/entity/mob/zombie/zombie_villager.rs` | 6.80 (the kept data and `finish_conversion`), then 6.34 (the random profession) |
| the job site behaviours and `release_poi.rs` in `crates/pumpkin-core/src/entity/ai/brain/behavior/` | 6.80, then 6.49, then 6.34, one after the other |
| `crates/pumpkin-core/src/data/datapack/trade_loader.rs` | 6.9 (the call of the conditions), 6.81 (the keys and the resolution) |
| `crates/pumpkin-core/src/entity/ai/brain/memory/mod.rs`, `crates/pumpkin-core/src/entity/ai/brain/mod.rs` | 6.82 (the unread entries), then 6.35 (the mod values and the table) |
| `crates/pumpkin-core/src/entity/mob/mod.rs` | 6.82 (the default `make_brain`), then 6.35 (`with_brain`, `refresh_brain`, `set_brain`, `write_mob_nbt`) |
| `crates/pumpkin-core/src/entity/ai/brain/behavior/work/harvest_farmland.rs` | 6.7 (the plantables), 6.80 (the check for the farmer) |
| `crates/ironpumpkin-mods/src/data_maps/` | 6.18 (`registries.rs`, the fluids), 6.32 (`consumers.rs`, the biomes), 6.34 (the professions in both files) |
| `crates/ironpumpkin-mods/src/id_entries.rs` | 6.2 creates it, 6.49 (the point of interest types), 6.34 (the professions) |
| `crates/pumpkin-core/src/block/blocks/campfire.rs` | 6.6 (`use_with_item`), 6.36 (`on_entity_collision`) |
| `crates/pumpkin-core/src/plugin/level_events.rs` | 6.6 (`tool_modification`), 6.15 (`game_rule_changed`), 6.64 (a new function), 6.65 (`chunk_changes`) |
| `crates/pumpkin-core/src/world/environment/weather.rs` | 6.28 (the climate reads), 6.49 (`find_lightning_rod`) |
| `crates/pumpkin-data/src/loaded_tags.rs` | 6.41, then 6.36 (the enchantment registry), 6.49 (the names of the id table) and 6.32 (the names of mod biomes) |
| `crates/pumpkin-protocol/src/codec/data_component.rs` | 6.2 (potions and map decorations), 6.4 (the `block_entity_data` component), 6.48 (the functions of `IDSet`), 6.67 (a test reader) |
| `crates/pumpkin-inventory/src/player/player_screen_handler.rs` | 6.5 (the test player), 6.48 (a test value of `IDSet`) |
| `crates/pumpkin-wasm-host/src/events/mod.rs` | 6.15 and 6.36, both in `handle_dyn`, one after the other |
| `crates/pumpkin-world/src/generation/proto_chunk.rs` | 6.4 (`ensure_block_entity` and the block entity type list), 6.25 (the feature step), 6.32 (the order of the feature step), 6.55 (the structure steps and `structure_biomes`), 6.56 (`structure_references_in_chunk`), 6.69 (the emitter sections) |
| `crates/pumpkin-world/src/world_info/data_files.rs` | 6.15 (the game rule functions), 6.16 (`write_forced_chunks`), 6.52 (a dimension that a mod creates) |
| `crates/pumpkin-world/src/world_info/mod.rs` | 6.15 (the game rules), 6.53 (`BiomeSource`) |
| `crates/ironpumpkin-mods/src/capabilities/mod.rs` | 6.4 (the registration for a mod type), 6.47 (the use of `FluidResource`), 6.22 (the handler of a cauldron) |
| `crates/pumpkin-core/src/block/blocks/cauldron.rs` | 6.22, then 6.68 (the top of `use_with_item`) |
| `crates/ironpumpkin-mods/src/fluids/cauldron.rs` | 6.22 creates it, then 6.68 |
| `crates/pumpkin-core/src/content/mod.rs` | 6.2 (the freeze), 6.60 (the manifest and the placeholders), 6.34, 6.35, 6.61, 6.67 and 6.69 (one freeze call each) |
| `crates/ironpumpkin-mods/src/content.rs` | 6.61 (`EntityTypeBuilder`), 6.63 and 6.69 (one function each of `BlockBuilder`) |
| `crates/ironpumpkin-mods/src/lib.rs` | 6.60, 6.62 and 6.70 (one function each of `ModInit`), 6.67 and 6.68 (one hook each of `NativeMod`) |
| `crates/pumpkin-world/src/chunk/format/mod.rs` | 6.32 (the biomes of an absent mod), 6.69 (the light list) |
| `crates/pumpkin-protocol/src/java/client/play/entity_metadata.rs` | 6.2 (particle ids), then 6.70 (`Metadata::write`) |
| `crates/pumpkin-core/Cargo.toml` | 6.10 and 6.23: one `[[bench]]` entry each |
| this file | 6.1 (the row map), 6.31 (the last world generation design pass), 6.33 (the section "The remaining rows") |

Each task puts its test mod entry in a new file of `crates/ironpumpkin-test-mod/src/` and adds one `mod` line and one call to `lib.rs`. The parent module of a new file gets its `mod` line in alphabetical order. Two tasks can add such lines to the same file; the later merge resolves the conflict. Each task puts its API in a new module of `crates/ironpumpkin-mods/src/`, except 6.5 (`menus/`).

## Order of work

tasks.md groups the tasks in four lanes, with the small tasks and the close beside them. Its table gives the needs, the file conflicts and the start condition of each task. A task starts when its needs are done and a lane is free. At most four lanes build at once, because the workstation runs two or three cargo commands at a time.

Three chains set the length of the change, so each has a lane of its own and starts first:
- the id table, block entity types, the fluid kind, the fluid flow, entities in fluids, and boats and items: 6.2, 6.4, 6.18, 6.19, 6.21, 6.38;
- data pack tags, conditions, recipes and the recipe sync: 6.41, 6.9, 6.10, 6.11;
- the feature overlay, the JSON reader, the biome modifiers, the mod biomes, the mod structures and their types: 6.25, 6.26, 6.28, 6.32, 6.55, 6.56.

The fourth lane takes the tasks outside the chains. A lane whose next task waits takes a task of the fourth lane.

## Migration

This change adds save data. It writes no new data into a world without mod content, so a vanilla world stays a vanilla world.
- Mod block entities save under the full type name. A world that loses the mod keeps the NBT and writes it back.
- Mod POI records and mod custom stats save under their names. A world that loses the mod keeps a POI record of an unknown type: the store keeps the name of each record, and a query skips a name that it does not know (`typed_record` in `crates/pumpkin-world/src/poi/mod.rs`). The stats file keeps unknown stat keys (`parse_statistics`).
- A mod profession saves under its full name in `VillagerData`. The profession and the offers of an absent mod stay in the save of the villager and the zombie villager, unchanged and inactive, as the decision "Villager professions" says. A villager that an earlier version already saved with `none` does not get its profession back.
- A mod memory with a codec saves under its full name in the `Brain` tag. The memory of an absent mod stays there unchanged.
- Mod game rules save under `modid:rule` keys in the game rule data. Unknown keys stay.
- An aliased name loads as its new entry, and the next save writes the new name. The content manifest keeps the entry of the old name and its alias, so both names get a placeholder when the mod goes.
- The auxiliary light of a full chunk saves under the NeoForge key `neoforge:aux_lights`, only when it has an entry. An entry that does not decode stays unchanged.
- A changed default component is not in a save. A stack of a server without the mod follows the vanilla default.
- Mod fluids save under the full fluid name in the scheduled fluid ticks. A world that loses the mod keeps those ticks: the chunk holds the saved form of a tick of an unknown fluid (`read_pump_v4_fluid_table` in `crates/pumpkin-world/src/chunk/format/mod.rs`) and writes it back, and the tick does not run. Vanilla drops it. The liquid block of an absent mod becomes an M2 placeholder with the liquid flag. It shows the display fluid, it does not flow, and it keeps its name and level in the save. `Fluid::of_block_state` answers water for it, so an entity in it is in water.
- Forced chunks with owners save the NeoForge `neo_ticket_data` key next to the vanilla forced chunk data. The tickets of an absent mod stay in the file, inactive, as the decision "Chunk tickets" says.
- Fluid stacks of the transfer handlers save with the full fluid name. The record of an unknown fluid stays in its index, inactive, as the section "Fluid resources" says.
- An enchantment of an absent pack stays in the item, inactive, as the decision "Data pack enchantments" says.
- Mod biomes save under their full names. A chunk with a biome of an absent mod is refused and stays unchanged in the region file until the mod returns.
- Structure starts and references of a mod save under the full name of the structure. The start of an absent mod stays in the chunk, inactive, and is written back unchanged.
- A mod dimension saves in `dimensions/<namespace>/<path>` and in `world_gen_settings.dat`. Without its mod the server does not open it, and both stay unchanged.

## Issue planning

Before a task starts, the orchestrator writes its issue. The issue fixes the public API of the task in `ironpumpkin-mods` (names, signatures, error variants), the files the task creates or changes, and the acceptance criteria from the specs. The design and the research are its sources. An agent reports `question` on a contract that its issue does not fix. Task 6.30 gets a design note in its issue first, because it has no decision here.

## Verification

- Each kind has a test mod entry in `crates/ironpumpkin-test-mod`. Its test registers, uses, saves and reloads the entry.
- The captures of a NeoForge `26.4.1.5-beta` server are in `tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/`. Task 6.42 adds the capture with the reference test mod.
- Each new registry sync row has a test through the headless client `tools/pumpkin-neoforge-client`, and a capture from a NeoForge `26.4.1.5-beta` dedicated server checks its names and order (`sync_rows_match_the_neoforge_26_4_1_capture`).
- Each new play-phase payload and the chunk packet have an in-process byte test against the stream codec of the decompiled NeoForge or vanilla source. The headless client does not decode chunk data or open menus.
- Each new kind has a test with a `Display` connection.
- Task 6.39 ports one mod of the reference modpack into `examples/modpack`. It is the mod with the fewest server classes whose kinds this change supports. The pack builds and boots from the modpack blueprint, the template crate that the unit CI builds.
- The performance guardrail runs in every task that touches a tick, generation or lookup path. Task 6.10 adds a recipe lookup bench in `pumpkin-core`, and task 6.23 adds an entity tick bench. Each first records a baseline on master with the vanilla content, then runs again with the mod content of the test mod.
- The reviews follow `openspec/config.yaml`. The change closes with all levels of the CLAUDE.md section "Test levels" and `openspec archive modded-gameplay-parity`.

## Risks / Trade-offs

- [The ids of a new sync row differ from the ids that the encoders write.] -> The row and the encoders use one id function. The capture test checks the built-in names and their order.
- [Entity fluid interaction sits in upstream files that change often (`entity/mod.rs`, `living.rs`).] -> The fluid logic lives in a new file. These files get call sites only, and the two vanilla slots stay.
- [World generation has the largest upstream merge cost.] -> The overlay keeps the generated enums. Carvers, biomes and structures use the same shape: one generated variant and a frozen table in a new file.
- [The runtime JSON reader and the codegen convert the same JSON twice and can drift.] -> The differential test compares both results for every vanilla feature of the supported types.
- [A mod block entity with content outside `get_inventory()` does not implement `close` and `move_content`, so a move copies its content.] -> The registration documentation states the duty. A test moves a type with two inventories and a tank while a handler holds the old object.
- [A mod removed from a pack leaves block entities, fluids and rules in the world.] -> Saves use names, and the server writes unknown data back unchanged. This holds for the scheduled ticks and the chunk tickets of an absent mod too, which vanilla and NeoForge drop. They cost a few lines in the save and do nothing.
- [A hook table costs memory over the whole id range.] -> A slot is one trait object reference (16 bytes on 64-bit targets). A table exists only for a hook that at least one mod implements.
- [A mod decoder parses data pack JSON, and open screen extra data comes from mod code.] -> Data packs are trusted server content, as in vanilla. Decoders return errors, not panics, and a decode error skips the file with a log line. The decoder registries reject the `minecraft` namespace.
- [The `u16` block entity type index (`u16::MAX - 1` types, because `u16::MAX` means none) and the `u8` biome id limit the number of mod entries.] -> The freeze fails with `RegistryError::RangeExceeded` when a kind exceeds its range. The reference modpack needs 101 of the 256 biome ids. Saves hold biome names, so a wider id needs no migration.
- [The freeze rejects a wrong fluid link, so the server does not start.] -> This is the choice of the owner for the bucket and the cauldron links (2026-12-23). The error names the mod and the entry. A test checks each error.
- [The demand comes from a scan of 21.1 jars, and 26.4.1 renames members.] -> `extension_moves.tsv` maps the old names. Task 6.42 fails when a row loses its demand through a rename.
- [A mod dispense behaviour in the registry data disconnects a vanilla client.] -> The encoder replaces it for a `Display` connection. A test decodes the registry data of that connection against the 24 vanilla types.
- [A ported mod outside the reference modpack meets a `not supported` row.] -> The row returns to `planned` when a ported mod needs it, and the scope rule implements it.
- [A plugin that writes the data of a villager with a mod or an unread profession replaces the profession.] -> The plugin reads the display profession. A write of the same value keeps the profession, and a test checks it.
- [A mod memory value that holds an entity keeps it alive after its removal.] -> The vanilla memories have the same shape. The registration documentation tells the mod to set a ttl or to store the UUID.

- [A mod structure moves the index of a vanilla structure in its generation step, so the blocks inside that structure differ in new chunks.] -> This is the NeoForge order, as for the features. Positions, layouts and existing chunks do not change.
- [A mod chunk generator, a mod carver or a mod density function is slow, and it runs in the generation hot path.] -> Only a dimension that names it pays the cost. The vanilla dimensions run the generated values.
- [A mod dimension opens with a wrong generator and writes wrong terrain.] -> An unknown name in a dimension file is an error, and the server does not open the dimension.

- [A handler of the chunk save event waits for a save and stops all saves.] -> The writer waits for the handlers of its snapshot, so the documentation of the event forbids it. A handler that starts a save and returns is safe, and a test does it.
- [An alias rewrites the names of a world, and the mod then goes.] -> The manifest keeps the alias and both entries, so the data stays under both names. A test removes the mod and adds it again.
- [A `Real` client extends an enum that our server does not extend, and it disconnects.] -> 6.62 covers the death message types and the damage effects, and 6.71 the other networked enums that a mod of the modpack extends.

## Open Questions

None.
