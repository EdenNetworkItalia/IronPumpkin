# Spec Delta

## Purpose

Lets a ported mod add entries to the static registries that Pumpkin generates as closed sets and that a mod of the reference modpack uses. It also covers the registry sync rows, item abilities, special plantables, the farmland water hook, dispense behaviours, block sound sets and mod-defined registries.

## ADDED Requirements

### Requirement: Registries with demand
The server SHALL accept mod entries in the id table registries `particle_type`, `point_of_interest_type`, `potion`, `custom_stat` and `map_decoration_type`. The recipe, menu and fluid registries have their own specs. Status: planned (task 6.1).

#### Scenario: A listed registry
- **WHEN** a mod registers an entry in `potion` before the freeze
- **THEN** the registration succeeds

### Requirement: Decoder registries with demand
The server SHALL accept decoder entries in `trigger_type`, `loot_function_type`, `loot_pool_entry_type`, `loot_condition_type`, `data_component_predicate_type`, `entity_sub_predicate_type`, `context_int_provider_type`, `context_float_provider_type` and `dispense_behavior_type`. The world generation registries and the enchantment registries have their own requirements. Status: planned (task 6.1).

#### Scenario: A listed decoder registry
- **WHEN** a mod registers a decoder in `loot_condition_type` before the freeze
- **THEN** the registration succeeds

### Requirement: Registries without demand
A mod uses a registry when it registers an entry into it, through the registry or through a helper such as `GameRules.register`. A registry that no mod of the reference modpack uses SHALL be `not supported` in the inventory. The reason SHALL be "no mod of the reference modpack uses it". Status: planned (task 6.1).

#### Scenario: A registry without demand
- **WHEN** a reader looks up `consume_effect_type` in the inventory
- **THEN** the row says `not supported` with the reason "no mod of the reference modpack uses it"

#### Scenario: A helper registration
- **WHEN** a mod of the reference modpack registers a game rule through `GameRules.register`
- **THEN** the game rule row counts that mod as demand

### Requirement: Ids of id table entries
At the freeze, each mod entry of an id table registry SHALL get an id after the vanilla entries, in name order. A lookup by vanilla name or vanilla id SHALL return the vanilla entry. Each registry SHALL have a test of its vanilla count and names against the generated lookups. Status: planned (task 6.2).

#### Scenario: A mod particle type
- **WHEN** a mod registers the particle type `examplemod:spark`
- **THEN** its id follows the last vanilla particle type, and every vanilla particle type keeps its id

#### Scenario: Registration after the freeze
- **WHEN** a mod registers a potion after the freeze
- **THEN** the call fails with the frozen-registry error and the registry does not change

#### Scenario: Duplicate name
- **WHEN** two mods register the custom stat `examplemod:crafted_gears`
- **THEN** the second call fails with the duplicate error

#### Scenario: Too many entries
- **WHEN** a registry gets more entries than its id range holds
- **THEN** the freeze fails with `RegistryError::RangeExceeded` that names the registry

### Requirement: Display entry at registration
A mod SHALL name the display entry of each particle type, potion and map decoration type at registration. A `Display` connection SHALL get that display entry where an encoder writes the id. Status: planned (task 6.2).

#### Scenario: A named display entry
- **WHEN** a mod registers a potion with the display entry `minecraft:water`
- **THEN** a `Display` connection receives `minecraft:water` for that potion

### Requirement: Point of interest types
A mod SHALL register a point of interest type through the id table. The type SHALL work with `ExtendPoiTypesEvent` of M4. The registration SHALL take the block states, the ticket count and the valid range of the type, as the vanilla record `PoiType` does. The POI store and the POI save SHALL keep the name of the type. The tags packet SHALL hold the mod point of interest ids on a `Real` connection only. Status: planned (task 6.49).

#### Scenario: A mod POI type
- **WHEN** a mod registers `examplemod:forge_station` and adds its block states in `ExtendPoiTypesEvent`
- **THEN** a placed block of that state registers a point of interest of that type, and a query by that type finds it

#### Scenario: A POI save
- **WHEN** the chunk saves and loads
- **THEN** the point of interest keeps its mod type

#### Scenario: The tickets
- **WHEN** a mod registers a type with 2 tickets, and two villagers claim the same point of interest
- **THEN** the point of interest has no free ticket, and a query for a free one does not return it

#### Scenario: The row and the tags
- **WHEN** a mod registers a point of interest type, a tag holds it, and a `Real` connection joins
- **THEN** the `minecraft:point_of_interest_type` row lists the type, and the tags packet has its id

### Requirement: Sync rows
The registry sync SHALL send one row for each registry that NeoForge syncs, also for a registry without a mod entry. These are the 32 registries of `NeoForgeRegistriesSetup.VANILLA_SYNC_REGISTRIES`, the 5 synced registries of NeoForge and each mod-defined registry with `sync(true)`. A registry that NeoForge does not sync SHALL get no row. Status: planned (task 6.2).

#### Scenario: No mod content
- **WHEN** a `Real` connection joins a server without mod content
- **THEN** the sync sends 37 rows, and each row holds the names and the ids of a NeoForge `26.4.1.5-beta` server

#### Scenario: A mod entry
- **WHEN** a mod registers a particle type and a `Real` connection joins
- **THEN** the `minecraft:particle_type` row has the vanilla names first and `examplemod:spark` last

#### Scenario: A decoder registry
- **WHEN** a mod registers a decoder entry in `loot_condition_type`
- **THEN** the sync sends no row for that registry

### Requirement: Order of the sync rows
The start payload and the row payloads SHALL have the order in which Java iterates the `HashMap` of `RegistryManager.snapshotSyncedRegistries`. The insertion order SHALL be the order of the root registry: the vanilla registries, then the registries of NeoForge, then the mod-defined registries in registration order. Status: planned (task 6.2).

#### Scenario: The order of NeoForge
- **WHEN** the test `sync_rows_match_the_neoforge_26_4_1_capture` compares the rows with the capture of a NeoForge `26.4.1.5-beta` server without mods
- **THEN** the names in the start payload, the order of the row payloads, and each id and name in each row are equal

#### Scenario: A larger map
- **WHEN** mods add 12 synced registries, so the map has 49 entries
- **THEN** the order is the one of a Java `HashMap` with 128 buckets

### Requirement: Rows list every mod
A row SHALL list the entries of every mod that registers in that registry. A NeoForge client needs the client half of every mod with synced content. Status: planned (task 6.2).

#### Scenario: A mod without a required client half
- **WHEN** a mod whose `client_required()` returns false registers a particle type
- **THEN** the row lists that particle type

### Requirement: One id function
A sync row and the packet encoders SHALL use the same id function. A row SHALL list the built-in names of NeoForge `26.4.1.5-beta` first, then the mod names in name order. The built-in names are the vanilla names and the names that NeoForge adds, for example `neoforge:modid` in `command_argument_type`. The row `neoforge:synced_attachment_types` SHALL list its names in registration order. Status: planned (task 6.2).

#### Scenario: Ids match the packets
- **WHEN** a test decodes a particle packet of a mod particle with the ids of the sync row
- **THEN** the id resolves to the same particle

### Requirement: Policy of id table registries
For a `Display` connection, the encoders SHALL map a mod potion or map decoration type to its display entry. They SHALL map a mod particle type to an option-less vanilla particle. They SHALL leave a mod custom stat out of the statistics packet. They SHALL leave mod ids out of the tags packet. Status: planned (task 6.2); the tags packet: planned (task 6.49).

#### Scenario: A particle on a Display connection
- **WHEN** the server sends a mod particle to a `Display` connection
- **THEN** the packet holds an option-less vanilla particle

#### Scenario: A custom stat on a Display connection
- **WHEN** a player earns a mod custom stat on a `Display` connection
- **THEN** the statistics packet omits the stat

#### Scenario: A tag on a Display connection
- **WHEN** a tag holds a mod potion and the connection is `Display`
- **THEN** the tags packet omits the mod entry

### Requirement: Decoder registries
A mod SHALL register a decoder in a decoder registry before the freeze. A decoder maps a name to a function that decodes the JSON of a data pack file into a behaviour of the mod. The registry SHALL reject a duplicate name. The registry SHALL reject the `minecraft` namespace. It SHALL close at the freeze. Status: planned (task 6.3).

#### Scenario: The minecraft namespace
- **WHEN** a mod registers the loot function type `minecraft:scale`
- **THEN** the call fails with a namespace error

#### Scenario: After the freeze
- **WHEN** a mod registers a trigger type after the freeze
- **THEN** the call fails with the frozen-registry error

#### Scenario: No id and no row
- **WHEN** a mod registers a decoder
- **THEN** the decoder gets no numeric id and the sync sends no row for its registry

### Requirement: Use sites call the decoded behaviour
A data pack file that names a mod decoder entry as its type SHALL use the behaviour of the mod where vanilla uses an entry of that registry. A decode error SHALL skip the file with a log line. A file that names an unregistered type SHALL be skipped with a log line. Status: planned (task 6.14).

#### Scenario: A mod loot function
- **WHEN** a loot table names the mod loot function type `examplemod:scale_by_depth`
- **THEN** a drop from that table runs the function of the mod

#### Scenario: A mod number provider
- **WHEN** a loot table has a `set_count` function whose count names the mod type `examplemod:moon_phase`
- **THEN** the count of the drop is the value of the mod, rounded as for a vanilla provider

#### Scenario: A mod advancement trigger
- **WHEN** a mod fires its trigger type for a player
- **THEN** the advancements of that player that name the trigger type evaluate their criteria

#### Scenario: An unregistered type
- **WHEN** a loot table names `othermod:unknown_function` and no mod registers it
- **THEN** the server logs the table id and the type, skips that table, and loads the other tables

### Requirement: Decoder registries are server-only
A `Display` connection and a `Real` connection SHALL receive no data of a decoder entry. Status: planned (task 6.3).

#### Scenario: A client joins
- **WHEN** a client joins a server whose mods register decoder entries
- **THEN** the join succeeds and no packet holds a decoder name

### Requirement: Enchantment effect registries
A data pack enchantment SHALL run its effects. A mod SHALL register a decoder in `enchantment_effect_component_type` and `enchantment_entity_effect_type`. The decode path of a mod entry SHALL sit next to the vanilla decode path. The server SHALL load the entries at the start, and a data pack reload SHALL keep them. A new enchantment SHALL get an id after the vanilla ones, in name order. A file that does not decode SHALL be skipped with a log line. Status: planned (tasks 6.36 and 6.37).

#### Scenario: A data pack enchantment
- **WHEN** a data pack enchantment names a vanilla effect
- **THEN** the effect runs, and it runs only when its requirements pass

#### Scenario: A pack replaces a vanilla enchantment
- **WHEN** a data pack has `data/minecraft/enchantment/sharpness.json` with the damage effect `add` 10
- **THEN** a weapon with Sharpness adds 10 damage, and a broken file with that name leaves the vanilla Sharpness

#### Scenario: The enchanting table
- **WHEN** a pack adds its enchantment to `minecraft:in_enchanting_table`
- **THEN** the enchanting table can offer it for its supported items

#### Scenario: A reload
- **WHEN** a pack with a new enchantment is enabled on a running server and `/reload` runs
- **THEN** the enchantments and their ids do not change, and the enchantment loads at the next start

#### Scenario: An absent pack
- **WHEN** an item has `examplemod:drain` and Sharpness, and the pack of `examplemod:drain` is absent
- **THEN** Sharpness works, `examplemod:drain` does nothing, and the next save holds both. When the pack returns, `examplemod:drain` works again

#### Scenario: A Wasm plugin
- **WHEN** a plugin reads and writes back the enchantment levels of an item that has a data pack enchantment
- **THEN** the plugin sees the vanilla enchantments, and the item keeps the data pack enchantment

#### Scenario: A mod enchantment effect
- **WHEN** a data pack enchantment names a mod effect component type
- **THEN** the enchantment loads and the effect runs

#### Scenario: A mod effect on a Display connection
- **WHEN** a `Display` connection joins and an enchantment has a mod effect component type
- **THEN** the registry data holds the enchantment without that component, and the client completes the configuration phase

### Requirement: Holder set types
A mod SHALL register a custom holder set type, with a decoder for data files and a stream codec, as an entry of the id table for `neoforge:holder_set_type`. The types `neoforge:any`, `neoforge:and`, `neoforge:or` and `neoforge:not` SHALL exist without a mod, with the ids 0 to 3. Status: planned (task 6.48).

#### Scenario: A built-in type
- **WHEN** a data file has a `neoforge:or` holder set of two tags
- **THEN** the set holds the members of both tags

### Requirement: Custom holder sets on the wire
For a `Real` connection, the server SHALL write a custom holder set as the VarInt `-1 - id` of its type, then the data of the type. For a `Display` connection, it SHALL write the direct list of the members. The server SHALL read the same form from a `Real` connection. It SHALL refuse an id that no type has. Status: planned (task 6.48).

#### Scenario: A NeoForge client
- **WHEN** the server sends a component with a `neoforge:or` holder set of two tags to a `Real` connection
- **THEN** the packet holds the VarInt -3, the VarInt 2 and the two tag holder sets

#### Scenario: A vanilla client
- **WHEN** the server sends the same component to a `Display` connection
- **THEN** the packet holds the list of the member ids

#### Scenario: A round trip
- **WHEN** a `Real` connection sends the component back
- **THEN** the server decodes the same holder set type and the same tags

### Requirement: Saves keep mod entries by name
A save SHALL record a mod entry of an id table registry by its name. A world that holds an entry of an absent mod SHALL load. The next save SHALL write the unknown data back unchanged (owner, 2026-12-23). A POI record of an unknown type SHALL stay as a raw record that no query matches. The stats file SHALL keep unknown stat keys. Status: planned (tasks 6.2 and 6.49).

#### Scenario: A removed mod
- **WHEN** a world saved with a stat of `examplemod` loads in a modpack without `examplemod`
- **THEN** the world loads and the next save holds the stat under its name

#### Scenario: An unknown POI type
- **WHEN** a chunk holds a POI record of a type of an absent mod
- **THEN** no POI query returns the record and the next save writes it back

### Requirement: Item abilities
The server SHALL answer `can_perform_action(stack, ability)` for each vanilla ability with its NeoForge default. A mod SHALL answer for its own item with a fixed answer or an answer that depends on the stack. Each vanilla site that tests an ability SHALL use this function. Each entity that a player shears SHALL accept only a shears item, because NeoForge 26.4.1 shears them from `ShearsItem`. Status: planned (task 6.6).

#### Scenario: A mod item shears
- **WHEN** a mod answers `shears_harvest` for its item and a player uses it on a beehive
- **THEN** the beehive gives honeycomb as it does for shears

#### Scenario: A stack-dependent answer
- **WHEN** a mod answers `shears_dig` with true only for a stack with durability left, and the stack breaks
- **THEN** the next use of the stack does not count as shears

#### Scenario: A vanilla item
- **WHEN** a player uses vanilla shears on a tripwire
- **THEN** the tripwire is disarmed

### Requirement: Special plantables
A mod SHALL register a special plantable for its item. The plantable SHALL answer whether a plant can be placed at a position. The plantable SHALL place it. The plantable SHALL say whether a villager may plant the item. The villager farming code and the villager pickup check SHALL call it, with the `neoforge:villager_farmlands` tag of M4. A villager SHALL pick such an item up only when its profession has a secondary site in that tag. Status: planned (task 6.7).

#### Scenario: A villager plants a mod crop
- **WHEN** a mod item in the tag `minecraft:villager_plantable_seeds` has a special plantable that allows villagers, and a farmer holds the item next to tilled farmland
- **THEN** the farmer plants the crop at a position that the plantable accepts

#### Scenario: A plantable refuses the position
- **WHEN** the plantable answers false for a position
- **THEN** the farmer places nothing there and keeps the item

#### Scenario: The pickup check
- **WHEN** a farmer sees a mod item whose plantable allows villagers
- **THEN** the villager picks it up

### Requirement: Planting takes the item first
The item of a special plantable SHALL leave the inventory of the villager before the plant is placed. It SHALL go back when the plantable refuses. Status: planned (task 6.7).

#### Scenario: The plantable accepts
- **WHEN** a farmer with 3 items plants one of them
- **THEN** the world has one plant more, and the farmer has 2 items

#### Scenario: The plantable refuses at the placement
- **WHEN** the plantable accepts the position and then refuses to place the plant
- **THEN** the world has no new plant, and the farmer has 3 items

### Requirement: Farmland water tickets
A mod SHALL add a water ticket for a box or a position with an owner. Farmland inside a ticket SHALL count as watered. A box ticket SHALL count in each chunk that the box touches. A ticket SHALL leave when its master chunk unloads, the chunk nearest to its centre. A world with no tickets SHALL pay one empty check per farmland random tick. Status: planned (task 6.7).

#### Scenario: A ticket waters farmland
- **WHEN** a mod adds a water ticket over dry farmland that has no water nearby
- **THEN** the farmland does not dry out on its random tick

#### Scenario: A chunk unloads
- **WHEN** the master chunk of a box ticket over two chunks unloads
- **THEN** the ticket is gone from both chunks

### Requirement: Minecart collision handler
The inventory SHALL mark `IMinecartCollisionHandler` `not supported`. The reason SHALL be "no mod of the reference modpack uses it". Status: planned (task 6.1).

#### Scenario: The inventory row
- **WHEN** a reader looks up `IMinecartCollisionHandler` in the inventory
- **THEN** the row says `not supported` with that reason

### Requirement: Dispense behaviour types
A mod SHALL register a dispense behaviour type as a decoder entry. The type `neoforge:fluid_container` SHALL exist without a mod. Status: planned (task 6.43).

#### Scenario: The fluid container type
- **WHEN** a pack list names `neoforge:fluid_container` and no mod registers a type
- **THEN** the list loads

### Requirement: Dispense behaviour contract
The dispenser SHALL take one item from its slot before a behaviour runs. A behaviour SHALL have the method `execute`, which receives the world, the dispenser position, the facing, that one item, and the dispenser inventory without it. On success the dispenser SHALL put the stack of the result into the slot, else into its inventory, else it SHALL eject it. Status: planned (task 6.43).

#### Scenario: A mod behaviour
- **WHEN** a dispenser fires a mod item whose behaviour list has a mod type that returns success with an empty stack
- **THEN** the behaviour runs once, the slot has one item less, and the success sound plays

#### Scenario: A container item
- **WHEN** a slot has 2 items, and the behaviour returns success with one other item
- **THEN** the slot has 1 item, and the other item is in the inventory or drops

#### Scenario: The total of items
- **WHEN** a behaviour drops its item in the world and returns success with an empty stack, with 1 item and with 2 items in the slot
- **THEN** the slot, the inventory and the world together have as many items as before

### Requirement: Dispense behaviour results
The result of a behaviour SHALL be success with the stack that replaces the item, failure, or continue. Failure and continue SHALL leave the item unchanged. Success and failure SHALL stop the list. In vanilla `DispenseBehavior` these results are `Success`, `StoppingFailure` and `Failure`: the vanilla `Failure` does not stop the list, so it is "continue" here. Status: planned (task 6.43).

#### Scenario: Continue
- **WHEN** the first behaviour of a list returns continue
- **THEN** the second behaviour runs

#### Scenario: No behaviour stops
- **WHEN** each behaviour of a list returns continue
- **THEN** the stack stays in the slot and the failure sound plays

### Requirement: Dispense sounds and animation
The success sound, the failure sound and the animation of a behaviour SHALL have the vanilla defaults. A behaviour MAY replace each of them. Status: planned (task 6.43).

#### Scenario: An own success sound
- **WHEN** a mod behaviour replaces the success sound and returns success
- **THEN** the dispenser plays the sound of the mod and the vanilla animation

### Requirement: Dispense behaviour data
The server SHALL load the files of `dispense_behavior` from the enabled data packs at startup. A file SHALL replace the vanilla list of the same key. A list SHALL accept vanilla types and mod types. An item SHALL name its list in the component `minecraft:dispense_behavior`. A mod item without that component SHALL use `minecraft:default`. A vanilla item SHALL dispense as before when no pack changes its list. A data pack reload SHALL keep the lists of the startup load. Status: planned (task 6.43).

#### Scenario: A mod projectile
- **WHEN** a mod pack has the list `examplemod:bolt` with `minecraft:shoot_projectile`, and a mod item names it
- **THEN** a dispenser shoots the projectile of that item with the values of the file

#### Scenario: A mod item without a component
- **WHEN** a dispenser fires a mod item that names no list
- **THEN** the dispenser drops one item

#### Scenario: An unknown type
- **WHEN** a file names a type that is not registered
- **THEN** the server logs the id of the file and the type, and skips the file

### Requirement: Dispense behaviours on a Display connection
The registry data of a `Display` connection SHALL name vanilla dispense behaviour types only. The encoder SHALL replace a behaviour of another type by `minecraft:drop_item`. A `Real` connection SHALL receive the lists unchanged. Status: planned (task 6.43).

#### Scenario: A vanilla client joins
- **WHEN** a vanilla client joins a modpack whose list `examplemod:bolt` has a mod type
- **THEN** the registry data holds `examplemod:bolt` with `minecraft:drop_item`, and the client completes the configuration phase

### Requirement: Block sound sets
A mod block SHALL name a block sound set by key, a vanilla key or a key of a mod data pack. A block with no key SHALL use the sound set of its display state. The step, place, break, hit and fall sounds of the server SHALL come from that set. The freeze SHALL fail when the vanilla sets and the mod sets exceed 255. A block whose set is not loaded SHALL be silent, as with vanilla `BlockSoundSet.EMPTY`, and the server SHALL log the block and the key. Status: planned (task 6.44).

#### Scenario: A mod sound set
- **WHEN** a mod block names `examplemod:crystal`, and the pack of the mod defines that set with the mod sound `examplemod:crystal_step`
- **THEN** a step on the block plays `examplemod:crystal_step` for the other players

#### Scenario: No key
- **WHEN** a mod block names no sound set and its display block is stone
- **THEN** the block has the stone sounds

#### Scenario: A missing set
- **WHEN** a mod block names a set that no pack defines
- **THEN** the server starts, logs the block and the key, and plays no sound for the block

### Requirement: Sounds of a sound set
A sound set SHALL accept a vanilla sound event, a mod sound event and an inline sound. An inline sound is an object with `sound_id` and an optional `range`. The server SHALL send an inline sound by name with its range. A set that names a sound event that no mod registers does not decode, so the server SHALL skip the set with a log line. Status: planned (task 6.44).

#### Scenario: An inline sound
- **WHEN** a set has the step sound `{"sound_id": "examplemod:hum", "range": 8.0}`, and no mod registers `examplemod:hum`
- **THEN** a step on the block sends a sound packet with that name and the range 8.0

#### Scenario: A sound with no entry
- **WHEN** the set `examplemod:crystal` names the step sound `examplemod:missing`, which no mod registers
- **THEN** the server logs `Failed to parse examplemod:crystal` with the cause, skips the set, and starts

### Requirement: Mod-defined registries
A mod SHALL define its own registry, as `NewRegistryEvent#create(RegistryBuilder)` does in NeoForge. The registry SHALL accept entries from the owner mod and from other mods before the freeze. It SHALL freeze with the other mod registries. Entries SHALL get ids in name order. Status: planned (task 6.13).

#### Scenario: An addon registers into a base mod registry
- **WHEN** a base mod defines `basemod:machine_types` and an addon mod registers `addon:press` into it
- **THEN** after the freeze a lookup by name returns the entry of the addon

#### Scenario: A late entry
- **WHEN** a mod registers into a mod-defined registry after the freeze
- **THEN** the call fails with the frozen-registry error

#### Scenario: No sync row
- **WHEN** a `Real` connection joins a server with a mod-defined registry without `sync(true)`
- **THEN** the server sends no sync row for it

### Requirement: Synced mod-defined registries
A mod-defined registry with `sync(true)` SHALL get a sync row with its names and ids, also when it has no entry. A payload of a mod SHALL be able to write the id of an entry, and that id SHALL be the one of the row. Status: planned (task 6.13).

#### Scenario: A synced registry
- **WHEN** a mod defines `basemod:machine_types` with `sync(true)`, two mods add entries, and a `Real` connection joins
- **THEN** the sync sends the row `basemod:machine_types` with all entries in name order

#### Scenario: A Display connection
- **WHEN** a `Display` connection joins the same server
- **THEN** no packet names `basemod:machine_types`

### Requirement: Mod datapack registries
A mod SHALL define a datapack registry with a name, a decoder and an optional network encoder before the freeze, as `NewDatapackRegistryEvent` does. The server SHALL load its files from `data/<namespace>/<registry namespace>/<registry path>/` of the enabled packs at startup, with the conditions. A reload SHALL keep the entries. The server SHALL skip a file that does not decode, with a log line. Status: planned (task 6.45).

#### Scenario: Read an entry
- **WHEN** a mod defines the registry `examplemod:spell`, and a pack has `data/examplemod/examplemod/spell/fireball.json`
- **THEN** a lookup of `examplemod:fireball` returns the decoded value after the start

#### Scenario: A file that does not decode
- **WHEN** the file of an entry of `examplemod:spell` does not decode
- **THEN** the server logs the registry and the file, skips the entry, and starts

### Requirement: Sync of mod datapack registries
In the configuration phase, the server SHALL send the entries of a mod datapack registry with a network encoder to a `Real` connection. It SHALL send the full content of each loaded entry and no skipped entry, so both sides have the same ids. It SHALL send no data of the registry to a `Display` connection. Status: planned (task 6.45).

#### Scenario: A synced registry
- **WHEN** a `Real` connection joins and the registry has a network encoder
- **THEN** the registry data of the configuration phase holds `examplemod:spell` with the entry `examplemod:fireball`

#### Scenario: A skipped entry
- **WHEN** the server skipped `examplemod:broken`, and the registry also has `examplemod:fireball`
- **THEN** the registry data holds `examplemod:fireball` only, and its id is the same on the server and on the client

#### Scenario: A client without NeoForge
- **WHEN** a `Display` connection joins the same server
- **THEN** no packet names `examplemod:spell`, and the client completes the configuration phase

#### Scenario: A server-only registry
- **WHEN** a registry has no network encoder
- **THEN** no packet names it on any connection

### Requirement: Registry callbacks
`ModifyRegistriesEvent` and the registry callbacks SHALL attach to the mod tables. An add callback SHALL run once per entry at registration. A bake callback SHALL run once after the freeze. A clear callback SHALL NOT run. Status: planned (task 6.13).

#### Scenario: Add and bake
- **WHEN** a mod registers a registry with an add callback and a bake callback and adds 3 entries
- **THEN** the add callback runs 3 times and the bake callback runs once after the freeze
