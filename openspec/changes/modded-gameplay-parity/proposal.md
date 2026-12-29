## Why

M4 gives a ported NeoForge mod the NeoForge events and the NeoForge APIs over the content that Pumpkin already has: blocks, items, entity types, data components, sound events, mob effects and attributes. Most mods of the reference modpack also register content of a kind that Pumpkin cannot hold, because the engine has a closed, generated set for it: 90 of the 98 mods that register blocks also register a block entity type, 78 register a menu type, 74 register a recipe serializer, 41 a particle type, 16 a fluid, and 72 add world generation. The inventory marks the rows of these kinds `planned` with the prefix `M5 engine extension:` (140 rows for NeoForge 26.3; the scope task counts them for 26.4.1). This change adds the extension points, so that a mod that needs them can be ported. The target is Minecraft 26.4.1 and NeoForge `26.4.1.5-beta`.

## What Changes

- The inventory of the NeoForge surface for 26.4.1, with the demand of renamed members.
- A generic table for mod entries of the static registries that need only an id, or an id and a server behaviour that a Rust trait object carries (particle types, potions, custom stats, map decorations, loot functions, conditions and entry types, triggers, argument types and the others), with one registry sync row for each registry that NeoForge syncs.
- Mod block entity types: a registry entry, a factory, load and save, ticking, client sync and the type id on the wire.
- Mod menu types: a registry entry, `neoforge:advanced_open_screen` with the extra data that the menu logic writes, and `neoforge:advanced_container_set_data` for 32-bit data slots.
- Item abilities, special plantables and the farmland water hook; mod-defined registries (`NewRegistryEvent#create`) as a `CustomRegistry<T>`, with a sync row for `sync(true)`; custom holder set types; mod datapack registries (`NewDatapackRegistryEvent`).
- The `neoforge:conditions` key of data pack files, evaluated once for every loader that NeoForge covers.
- Mod recipe types and serializers, custom ingredient types, and the `neoforge:recipe_content` sync.
- Mod game rules beside the generated vanilla rules.
- Data pack enchantments whose effects run, and mod enchantment effect types.
- Dispense behaviour types of mods and the `dispense_behavior` data files. Block sound sets of mod blocks.
- Mod fluids: one fluid per liquid with the properties `source` and `level`, the vanilla and the NeoForge fluid properties, the flow, contact rules between fluids, buckets, cauldron content and the interaction with entities.
- World generation: mod features and placed features of the vanilla feature types, mod feature and placement modifier types, NeoForge biome modifiers and spawns, mod biome modifier types; mod biomes and structures last.
- Chunk tickets per mod (`RegisterTicketControllersEvent`, `TicketController`) saved with the world.
- The extension interface hooks that #184 marks `M5 engine extension:`, ordered by the demand of the modpack scan.
- The remaining M5 rows: chunk data events, entity size, default components, cauldron interactions and the others, each implemented or marked `not supported` with the reason.

## Capabilities

### New Capabilities
- `neoforge-static-registries`: the generic mod registry table, the run-time registry sync rows, item abilities, enchantment effects, dispense behaviours, block sound sets, mod-defined registries and mod datapack registries.
- `neoforge-block-entity-types`: mod block entity types.
- `neoforge-menu-types`: mod menu types, the advanced open screen payload and the 32-bit data slots.
- `neoforge-data-tags`: the tags of data packs in the tag checks and in the tags packet.
- `neoforge-data-conditions`: `neoforge:conditions` in the data pack loaders.
- `neoforge-recipes`: mod recipe types, serializers, ingredient types and recipe sync.
- `neoforge-game-rules`: mod game rules.
- `neoforge-fluids`: mod fluids, their contact rules, buckets, cauldrons and entity interaction.
- `neoforge-worldgen`: mod features, placement modifiers, biome modifiers, mod biomes and structures.
- `neoforge-chunk-tickets`: chunk tickets per mod.
- `neoforge-extension-hooks`: the inventory for the target version, the hooks of the NeoForge extension interfaces that the engine calls, mod villager professions, and mod brain memories and sensors.

### Modified Capabilities
- None in `openspec/specs/`. The M4 capabilities (`neoforge-registration`, `neoforge-menus`, `neoforge-capabilities`) are still in the change `neoforge-shaped-plugin-api`; this change adds new capabilities next to them and does not change their requirements.

## Impact

- `crates/pumpkin-data` (the dynamic content registry: new kinds and the generic table; the regenerated files `fluid.rs`, `tag.rs`, `placed_feature.rs`, `block.rs` and `enchantment.rs`), `tools/pumpkin-codegen` (the fluid lookups, the tag references and indices, the mod variant of the placed features, the sound ids of the sound sets, the missing enchantment components), `crates/pumpkin-core` (block entities, screens, data pack loaders, recipes, game rules, fluids, entity fluid interaction, world generation, chunk tickets, the configuration tasks), `crates/pumpkin-world`, `crates/pumpkin-inventory`, `crates/pumpkin-protocol`, `crates/ironpumpkin-mods` (the mod API of every new kind), the porting guide `docs/porting-from-neoforge/`, the inventory `docs/neoforge-inventory/`.
- Wire: every registry sync row of NeoForge for NeoForge clients, custom holder sets, and the NeoForge payloads `advanced_open_screen`, `advanced_container_set_data` and `recipe_content`. A vanilla client sees no change on a server without mod content.
- Saves: mod block entities, fluids, game rules and tickets save by name. A world keeps the data of a mod that is absent, its chunk tickets and its scheduled fluid ticks included. This data is inactive until the mod returns.
- Upstream merge cost: every extension follows the M2 pattern (a fallthrough after the generated lookup, one added arm or one call in an upstream file); the design lists the upstream files that each extension touches.
