# Spec Delta

## Purpose

Applies the scope rule to the inventory, makes the engine call the hooks of the NeoForge extension interfaces where NeoForge calls them, adds mod villager professions, brain memories and sensors, and closes the remaining `M5 engine extension:` rows.

## ADDED Requirements

### Requirement: Inventory of the target version
The inventory SHALL describe NeoForge `26.4.1.5-beta`. Each extension interface method, registry, data map, event, tag and payload of that version SHALL have one row. The inventory SHALL have no row for a member that the version does not have. A row of a renamed member SHALL carry the demand of its old name in the Mods column. When the old name is outside the extension interfaces, the reason of the row SHALL carry it. Status: planned (task 6.42).

#### Scenario: A renamed hook
- **WHEN** a reader looks up `IBlockExtension#getSounds` in the inventory
- **THEN** the Mods column has the demand of `getSoundType`

#### Scenario: A removed registry
- **WHEN** a reader looks up `neoforge:fluid_type` in the inventory
- **THEN** the inventory has no such row

#### Scenario: Demand that has no new row
- **WHEN** a removed row has demand and no new row takes it
- **THEN** the inventory gives the reason in writing

### Requirement: Scope follows the modpack demand
The inventory SHALL apply the scope rule to every `M5 engine extension:` row. A row SHALL stay `planned` when a mod of the reference modpack scan uses it on the server. A row SHALL stay `planned` when a mod of `examples/modpack` needs it, or when a task of this change names it. Every other row SHALL become `not supported` with the reason "no mod of the reference modpack uses it". Status: planned (task 6.1).

#### Scenario: A row without demand
- **WHEN** the scope rule runs and no mod of the scan uses a row
- **THEN** the row says `not supported` with the reason "no mod of the reference modpack uses it"

#### Scenario: The status script
- **WHEN** `python3 -I tools/openspec-sync/mapping_status.py --check` runs after the rule
- **THEN** it passes

### Requirement: Closed rows
Each `M5 engine extension:` row that stays `planned` SHALL end `supported`, with a test, or `not supported`, with the reason. Status: planned (task 6.1).

#### Scenario: A closed inventory
- **WHEN** the change is archived
- **THEN** no row has the status `planned` with the prefix `M5 engine extension:`

### Requirement: Register a hook implementation
A mod SHALL register a hook implementation per hook and per target with the builder of the target. The targets are blocks, items, entity types, block entity types and mob effects. The hooks of a fluid are the methods of its behaviour, as the spec `neoforge-fluids` says. The upstream behaviour traits SHALL NOT get a new method. Status: planned (task 6.29).

#### Scenario: A mod block hook
- **WHEN** a mod block builder registers an implementation of a hook that NeoForge calls on neighbour changes
- **THEN** the engine calls the implementation when a neighbour of the block changes

#### Scenario: A mob effect hook
- **WHEN** a mod mob effect builder registers an implementation of a mob effect hook
- **THEN** the engine calls it where NeoForge calls that hook

### Requirement: Slot tables
At the freeze, each hook that at least one mod implements SHALL get a table indexed by the target id. A target without an implementation SHALL have an empty slot. A hook that no mod implements SHALL get no table. A filled slot SHALL call the mod implementation. An empty slot SHALL call the vanilla function. Status: planned (task 6.29).

#### Scenario: A hook with no implementation
- **WHEN** no mod implements a hook
- **THEN** the call site calls the vanilla function and the server holds no table for the hook

#### Scenario: An empty slot
- **WHEN** a mod implements a hook for one block and the engine calls the hook for another block
- **THEN** the vanilla function answers

### Requirement: The vanilla answer in a function
The hard-coded vanilla answer of a hook SHALL live in a function. The function SHALL first resolve the vanilla type of an M2 typed mod block. A mod block of type `minecraft:tnt` SHALL get the TNT answer. Status: planned (task 6.29).

#### Scenario: A typed mod block
- **WHEN** a mod block has the M2 type `minecraft:tnt` and fire reaches it
- **THEN** the function gives the TNT answer for `onCaughtFire`

### Requirement: Hook tests
Each hook SHALL have a test with a mod target. Each hook SHALL have a test with a typed mod block. Each hook SHALL have a test with a vanilla target. Status: planned (task 6.29).

#### Scenario: Three targets
- **WHEN** the tests of a hook run
- **THEN** the mod target runs its implementation, the typed mod block gets the answer of its vanilla type, and the vanilla target gets its vanilla answer

### Requirement: Cost of a hook
A server with no mod implementation of a hook SHALL pay at most two compares at a hook call site. A server with no mod content SHALL pay at most one compare at each other added call site. Status: planned (task 6.29).

#### Scenario: The performance guardrail
- **WHEN** the benches of the performance guardrail run after a hook task
- **THEN** no bench reports a significant regression

### Requirement: Remaining rows
These rows SHALL each become `supported` with a test: `DeferredRegister#addAlias`, `IRegistryExtension`, `common.damagesource`, the `entity` package, `IShearable`, `ChunkTicketLevelUpdatedEvent`, `ChunkDataEvent.Load` and `.Save`. The same holds for `EntityEvent.Size`, `ModifyDefaultComponentsEvent`, the three `RegisterCauldronInteractionEvent` rows, `neoforge:auxiliary_light_data` and `neoforge:entity_data_serializers`. Status: planned (task 6.60 to 6.70).

#### Scenario: A supported event
- **WHEN** a row becomes `supported`
- **THEN** a test exercises the fire site, including cancel and write-back where the NeoForge event has them

#### Scenario: An event with no handler
- **WHEN** no handler listens to an event of these rows
- **THEN** its fire site builds no event

### Requirement: Remaining rows without demand
These rows SHALL be `not supported` with the reason "no mod of the reference modpack uses it": `RegisterRpcSchemaEvent`, `AlterGroundEvent`, `DefaultDataComponentsBoundEvent`, `NeoForgeLootContextParams`, `common.advancements.critereon` and `common.command`. Status: implemented (task 6.33).

#### Scenario: An unsupported row
- **WHEN** a reader looks up one of these rows in the inventory
- **THEN** the row says `not supported` and states the reason

### Requirement: Registry aliases
A mod SHALL add an alias from an old name to a new name of a content registry before the freeze. A lookup by name SHALL prefer a present entry and then follow the aliases. `Registry::contains` SHALL NOT resolve an alias. A second target for one name and a loop SHALL be errors. An equal second call SHALL change nothing. The registry snapshot of a `Real` connection SHALL hold the aliases. Status: planned (task 6.60).

#### Scenario: A lookup of an old name
- **WHEN** a mod adds the alias `mymod:old` to `mymod:new` and code looks up `mymod:old`
- **THEN** the lookup gives the entry `mymod:new`, and `contains` answers false for `mymod:old`

#### Scenario: A chain
- **WHEN** `a` has the alias `b` and `b` has the alias `c`
- **THEN** a lookup of `a` gives the entry `c`

#### Scenario: A loop
- **WHEN** a mod adds an alias that leads back to its own name
- **THEN** the call gives `AliasLoop`

#### Scenario: A present name
- **WHEN** the old name is also a registered entry
- **THEN** the lookup gives that entry

### Requirement: Aliases in a save
A saved block, item or entity with an aliased name SHALL load as the target entry, and the next save SHALL write the target name. The content manifest SHALL keep the entry of the old name and its alias. When the mod is absent, both names SHALL stay in the save unchanged and inactive. When the target of an alias does not exist, the old name SHALL stay in the save unchanged. Status: planned (task 6.60).

#### Scenario: An old chunk
- **WHEN** a chunk with `mymod:old` loads and saves
- **THEN** the block is `mymod:new` in the world and in the file

#### Scenario: The mod goes and returns
- **WHEN** a world with chunks under both names starts without the mod, saves, and starts with the mod again
- **THEN** each block is `mymod:new`, with its properties and its block entity data

#### Scenario: A missing target
- **WHEN** the alias names an entry that no mod registers
- **THEN** the old name stays in the save, and the server logs the alias once

### Requirement: Part entities
A mod SHALL declare the number of parts of an entity type. Each entity of the type SHALL reserve the ids of its parts directly after its own id. A part SHALL take part in box queries, in the lookup by id for an attack or an interaction, and in the damage of its parent. A part SHALL NOT be in the entity list of the world, in the tracker, in the entity tick or in a save. The parent can be an entity that is no mob. Status: planned (task 6.61).

#### Scenario: A hit on a part
- **WHEN** a player attacks the id of a part
- **THEN** the part gets the damage and can forward it to its parent

#### Scenario: A query that excludes the parent
- **WHEN** a box query excludes the parent
- **THEN** the result has no part of that parent

#### Scenario: A save
- **WHEN** a chunk with a parent saves and loads twice
- **THEN** the world has one parent and one set of parts

#### Scenario: A removed parent
- **WHEN** the parent leaves the world
- **THEN** no query and no id lookup finds its parts

#### Scenario: A spectator
- **WHEN** a spectator takes the view of a part
- **THEN** the camera is the parent

### Requirement: Death message types and damage effects
A mod SHALL register a death message type with a provider and a damage effect with a sound. A damage type file SHALL name both. The combat tracker SHALL ask the provider with the victim, the last entry and the most significant fall. The provider SHALL run with no lock held. A tracker without an entry SHALL give the generic message. A damage type file that does not decode SHALL be logged. Status: planned (task 6.62).

#### Scenario: A death by a mod damage type
- **WHEN** a player dies by a damage type with a mod message type
- **THEN** the death message is the one of the provider

#### Scenario: A provider that reads the victim
- **WHEN** the provider reads the combat tracker of the victim
- **THEN** the call returns

#### Scenario: An unknown message type
- **WHEN** a damage type file names a message type that no mod registers
- **THEN** the server skips the file and logs its name

### Requirement: Extended damage enums on the wire
The enum check of a `Real` connection SHALL name the added constants of both damage enums, ordered by mod id and then by constant name, with the vanilla count and the total count. The registry data of a `Display` connection SHALL have the effect `hurt` for a mod effect and SHALL leave out a mod message type. Status: planned (task 6.62).

#### Scenario: A NeoForge client with the mod
- **WHEN** a client with the same added constants connects
- **THEN** the check passes

#### Scenario: A Display connection
- **WHEN** a `Display` connection gets the registry data
- **THEN** each damage type decodes with the vanilla enums

### Requirement: Extended enums of mods
A mod SHALL add constants to `Rarity`, `GrassColorModifier`, `ItemDisplayContext` and `RecipeBookType` before the freeze, each with a vanilla value for a `Display` connection. The enum check of a `Real` connection SHALL name them by mod id and then by constant name. A save SHALL hold the name of a constant, and the value of an absent mod SHALL stay in the save unchanged. Status: planned (task 6.71).

#### Scenario: A client with the same mods
- **WHEN** a NeoForge client with the same added constants connects
- **THEN** the enum check passes, and the client reads the rarity of a mod item

#### Scenario: A client without the mod
- **WHEN** a `Display` connection gets an item with a mod rarity
- **THEN** the component has the vanilla value that the mod named

#### Scenario: The mod goes and returns
- **WHEN** an item with a mod rarity loads and saves without the mod, and the mod returns
- **THEN** the item has the mod rarity again

### Requirement: Shear functions
A mod SHALL register a block as shearable, and SHALL ask and shear any block or entity. The function SHALL give the drops as its result and SHALL NOT put them into the world. A block SHALL be removed before its drops exist, and only when it still has the checked state. The vanilla block classes with `IShearable` SHALL answer that they are shearable. Status: planned (task 6.63).

#### Scenario: A sheep
- **WHEN** a mod shears a sheep
- **THEN** the result has the wool, the world has no new item, and the sheep is sheared

#### Scenario: Two callers
- **WHEN** two threads shear the same block or the same sheep at once
- **THEN** one call gives the drops and the other gives none

#### Scenario: A changed block
- **WHEN** the block changes between the check and the call
- **THEN** the call gives no drops and changes nothing

#### Scenario: A vanilla block
- **WHEN** a mod asks for a vine
- **THEN** the answer is true

### Requirement: Chunk ticket level event
The server SHALL fire the event for each chunk whose ticket level changed since the last world tick, with the old and the new vanilla level. A chunk without a ticket SHALL have the level `ChunkLevel.MAX_LEVEL + 1`. The event SHALL fire with no lock held. Status: planned (task 6.64).

#### Scenario: A player comes near
- **WHEN** a chunk becomes entity ticking
- **THEN** the event has a new level of 31 or less

#### Scenario: The last ticket goes
- **WHEN** a chunk loses its last ticket
- **THEN** the event has the new level 45

#### Scenario: A handler that adds a ticket
- **WHEN** a handler adds a chunk ticket
- **THEN** the call returns, and the next tick fires its change

### Requirement: Chunk data load event
The server SHALL fire the load event for each chunk that it reads from the disk, before `ChunkLoad` of the same chunk. The event SHALL give the chunk data and its type. A chunk that the server generates SHALL NOT fire it. A chunk that does not read SHALL NOT fire it. Status: planned (task 6.65).

#### Scenario: A full chunk
- **WHEN** a full chunk loads from the disk
- **THEN** the event has the type `Level` and the live chunk, and `ChunkLoad` fires after it

#### Scenario: A chunk in generation
- **WHEN** a chunk with an unfinished generation loads
- **THEN** the event has the type `Proto`

#### Scenario: A chunk that needs light
- **WHEN** a full chunk without stored light loads and a handler sets an attachment
- **THEN** the attachment is in the chunk after the light pass

### Requirement: Chunk data save event
The server SHALL fire the save event for each chunk copy before it writes the copy. The event SHALL fire with no lock held. A change of the copy SHALL reach the file. The writes of two saves SHALL keep their order. Status: planned (task 6.65).

#### Scenario: A changed copy
- **WHEN** a handler changes a block of the copy
- **THEN** the file has the change and the live chunk does not

#### Scenario: Two saves
- **WHEN** the handler of the first save is slow and a second save starts
- **THEN** the file has the state of the second save

#### Scenario: A handler that panics
- **WHEN** a handler panics
- **THEN** the chunk is written

### Requirement: Entity size event
The server SHALL fire the size event in the construction of an entity and in each refresh of its dimensions, with the pose, the old size and the new size. The size that a handler sets SHALL be the size and the eye height of the entity. Status: planned (task 6.66).

#### Scenario: A crouching player
- **WHEN** a player changes the pose and a handler sets a smaller size
- **THEN** the bounding box and the eye height follow the size of the handler

#### Scenario: A new entity
- **WHEN** the server creates an entity
- **THEN** the event has the entity type and the standing pose

### Requirement: Changed default components
A mod SHALL change the default components of an item, by its name or by a predicate, once before the first world opens. Each reader of a default component SHALL see the change. The modifiers of an item SHALL run before the modifiers with a predicate. A default SHALL be possible for a mod component type, and a stack SHALL be able to remove it. A save SHALL hold the patch only. Status: planned (task 6.67).

#### Scenario: A smaller stack size
- **WHEN** a mod sets the maximum stack size of an item to 16
- **THEN** an inventory takes at most 16 of it in one slot

#### Scenario: A removed default
- **WHEN** a mod removes the food component of an item
- **THEN** a player cannot eat the item

#### Scenario: A mod component
- **WHEN** a mod gives a vanilla item a default of its own component type and a stack removes it
- **THEN** the removal is still there after a save and a load

#### Scenario: The mod goes
- **WHEN** a world with such stacks starts without the mod
- **THEN** each stack has the vanilla default and its other data

### Requirement: Changed defaults on a Display connection
The server SHALL send each changed default to a `Display` connection as an entry of the stack. The hash check of a click SHALL use the same form. A `Real` connection SHALL get the patch without these entries. Status: planned (task 6.67).

#### Scenario: A click
- **WHEN** a vanilla client clicks a stack with a changed default
- **THEN** the hashes agree and the server sends no correction

#### Scenario: A removed default
- **WHEN** a default is removed and a vanilla client gets the stack
- **THEN** the patch has the removal

### Requirement: Cauldron interactions
A mod SHALL register a dispatcher for a cauldron block and an interaction for an item or a tag, in one dispatcher or in all. An unknown dispatcher SHALL be an error. A vanilla tag entry SHALL win over a mod entry, and a mod item entry SHALL win over a vanilla item entry. An interaction SHALL change the cauldron before an item moves. Status: planned (task 6.68).

#### Scenario: A mod item
- **WHEN** a player uses a mod item on a water cauldron
- **THEN** the interaction of the mod runs

#### Scenario: Two players
- **WHEN** two players use the same cauldron at once
- **THEN** the cauldron changes once and one player gets the item

#### Scenario: A dispatcher of another mod
- **WHEN** a mod registers an interaction for the dispatcher of a mod that loads later
- **THEN** the interaction works

### Requirement: Auxiliary light
A chunk SHALL hold a light level from 0 to 15 per position. A block with dynamic light SHALL emit the level that its function gives for its state and the auxiliary level. A change of the level SHALL start a light check. No code of a mod SHALL run under a lock of the light engine. The spawn check SHALL use the light by position. Status: planned (task 6.69).

#### Scenario: A lamp
- **WHEN** a mod sets the auxiliary level of a dynamic block to 12
- **THEN** the block emits 12 and the light reaches its neighbours

#### Scenario: A chunk that loads
- **WHEN** a chunk with auxiliary light runs its light pass
- **THEN** the block light has the emission of each position

#### Scenario: A block without dynamic light
- **WHEN** the position of a stone block has an auxiliary level
- **THEN** the block emits nothing

### Requirement: Auxiliary light in a save
A full chunk SHALL save its levels under `neoforge:aux_lights` in the NeoForge form, only when it has one. An entry that does not decode SHALL stay in the save unchanged. Status: planned (task 6.69).

#### Scenario: A NeoForge world
- **WHEN** a chunk from a NeoForge server with `neoforge:aux_lights` loads and saves
- **THEN** the list has the same entries

#### Scenario: An absent mod
- **WHEN** the mod of the block is absent
- **THEN** the entry stays in the save

#### Scenario: A wrong entry
- **WHEN** an entry has a position outside the chunk
- **THEN** it has no effect and stays in the save

### Requirement: Auxiliary light payload
The server SHALL send the levels of a chunk to a `Real` connection in one bundle with the chunk packet, also when the chunk has none. A `Display` connection SHALL NOT get the payload. Status: planned (task 6.69).

#### Scenario: A Real connection
- **WHEN** a chunk goes to a `Real` connection
- **THEN** the bundle has the chunk packet and `neoforge:auxiliary_light_data`

#### Scenario: A Display connection
- **WHEN** a chunk goes to a `Display` connection
- **THEN** it gets the chunk packet only

### Requirement: Entity data serializers
A mod SHALL register an entity data serializer. Its network id SHALL be 256 plus its index in the sync row. The server SHALL leave out an entry with a mod serializer for a `Display` connection. Status: planned (task 6.70).

#### Scenario: A Real connection
- **WHEN** an entity has an entry with a mod serializer
- **THEN** the metadata packet has the id of the serializer and the bytes of the mod

#### Scenario: A Display connection
- **WHEN** the same entity goes to a `Display` connection
- **THEN** the packet has the other entries only

### Requirement: Command argument types
A mod SHALL register a command argument type in the id table before the freeze. A `Real` connection SHALL parse a command that uses it with the type of the mod. The command tree SHALL leave out the nodes of a mod argument type for a `Display` connection, as the NeoForge `CommandTreeCleaner` does. It SHALL leave out each node below them, and the remaining nodes SHALL have correct child and redirect indices. Status: planned (task 6.12).

#### Scenario: A Real connection
- **WHEN** a mod registers an argument type and a command that uses it
- **THEN** the command tree of a `Real` connection holds the nodes with the type of the mod

#### Scenario: A Display connection
- **WHEN** a `Display` connection receives the command tree
- **THEN** the tree holds no node of a mod argument type

#### Scenario: The indices after a removed node
- **WHEN** the tree has vanilla commands before and after a command with a mod argument type, and a `Display` connection receives it
- **THEN** each child and each redirect names the same command node as on a `Real` connection, and a redirect to a removed node is absent

#### Scenario: A suggestion provider of a mod
- **WHEN** a mod command has a node with a suggestion provider of the mod
- **THEN** the tree names `minecraft:ask_server` for that node, and the server answers the suggestion request

### Requirement: Command argument type row
The command tree carries argument ids, so the `command_argument_type` sync row SHALL list the built-in names of NeoForge first, in the order of the capture, then the mod names in name order. The built-in names are the vanilla names and `neoforge:modid`. Status: planned (task 6.12).

#### Scenario: A row for an argument type
- **WHEN** a mod registers an argument type
- **THEN** the `command_argument_type` row has the built-in names first

### Requirement: Registries with an engine change
The registries `villager_profession`, `memory_module_type` and `sensor_type` SHALL each be `supported`, with a test. Each registry SHALL state its policy for a `Display` connection. Status: planned (tasks 6.34 and 6.35).

#### Scenario: A villager profession
- **WHEN** the task for `villager_profession` ends
- **THEN** the inventory says that a mod profession works, and names its test and the policy for a `Display` connection

#### Scenario: Memories and sensors on the wire
- **WHEN** a mod registers a memory type and a sensor type, and a `Display` or a `Real` connection joins
- **THEN** no packet and no sync row names them, and the client stays connected

### Requirement: Mod villager professions
A mod SHALL register a villager profession in the id table before the freeze. The registration SHALL take a vanilla display profession, the job sites, the requested items, the secondary sites, the work sound and one trade set name per level. The brain of the villager SHALL have the vanilla packages of a profession other than the farmer. Status: planned (task 6.34).

#### Scenario: A villager takes a mod job
- **WHEN** a villager without a profession reaches the job site of a mod profession
- **THEN** it gets the mod profession, it works at the block with the work sound of the mod, and it offers trades of the set for level 1

#### Scenario: Save and load
- **WHEN** a villager with a mod profession saves and loads
- **THEN** the save has the full name of the profession, and the villager has the same profession, level, experience, offers and gossip

#### Scenario: A missing reference
- **WHEN** a mod profession names a point of interest type, an item, a block or a sound that has no entry
- **THEN** the freeze fails with an error that names the profession and the missing name

#### Scenario: A hero gift
- **WHEN** the data map `neoforge:raid_hero_gifts` has a value for a mod profession
- **THEN** a villager of that profession gives an item of that loot table

### Requirement: Job sites of a mod profession
A job site SHALL be a point of interest type or a tag. The server SHALL call no mod code for a job site check. A villager without a profession SHALL look for each type of the tag `minecraft:acquirable_job_site`. When several professions hold one type, the vanilla professions SHALL come first, and then the mod professions in name order. Status: planned (task 6.34).

#### Scenario: A type outside the tag
- **WHEN** a mod profession holds a type that is not in `minecraft:acquirable_job_site`
- **THEN** a villager without a profession does not take that job site

#### Scenario: Two professions for one type
- **WHEN** a mod profession holds the type `minecraft:farmer`
- **THEN** a villager that takes a composter becomes a farmer

### Requirement: Professions on a Display connection
The villager data of a `Display` connection SHALL hold the id of the display profession. The villager data of a `Real` connection SHALL hold the id of the `minecraft:villager_profession` row. Status: planned (task 6.34).

#### Scenario: Two clients see one villager
- **WHEN** a `Display` and a `Real` connection receive the data of a villager or a zombie villager with a mod profession
- **THEN** the first one reads the display profession, and the second one reads the id of the mod profession

#### Scenario: The merchant screen
- **WHEN** a player on a `Display` connection opens the trades of a mod profession
- **THEN** the title shows the name of the display profession, and the offers are the ones of the mod profession

### Requirement: Trades from data packs
The server SHALL find a trade set, a trade and a trade tag by the full name only. A pack SHALL add a trade to a vanilla level through the tag of the registry `villager_trade`. The vanilla trades SHALL stay in that tag unless the pack replaces it. Status: planned (task 6.81).

#### Scenario: A pack adds a farmer trade
- **WHEN** a pack adds a trade to the tag `minecraft:farmer/level_1`
- **THEN** a new farmer picks its offers from the vanilla trades and the added trade

#### Scenario: The same path in another namespace
- **WHEN** a pack has the trade set `examplemod:farmer/level_1`
- **THEN** the trades of the vanilla farmer do not change

#### Scenario: A missing trade set
- **WHEN** a profession names a trade set that no pack has
- **THEN** the villager has no offers for that level and shakes its head, and the log names the set once

### Requirement: A profession of an absent mod
The server SHALL keep the profession name, the offers, the gossip, the level and the experience of a villager or a zombie villager whose profession has no entry. It SHALL write the profession name and the offers back unchanged. The villager SHALL take no other profession, SHALL lose no profession and SHALL not trade. It SHALL keep its job site. Its gossip SHALL not decay. Status: planned (task 6.80).

#### Scenario: A novice without experience
- **WHEN** a villager with a profession of an absent mod, level 1 and 0 experience ticks for one day next to a free composter, and then saves
- **THEN** the saved profession, offers, gossip, level and experience are equal to the loaded ones

#### Scenario: A player asks for a trade
- **WHEN** a player uses such a villager
- **THEN** no screen opens, the villager shakes its head, and its offers stay in the save

#### Scenario: Infection and cure
- **WHEN** such a villager becomes a zombie villager, saves, loads and is cured
- **THEN** the villager has the same profession name, offers, gossip, level and experience

#### Scenario: The mod returns
- **WHEN** the server starts again with the mod
- **THEN** the villager has its profession, its offers and its job site, and it trades

#### Scenario: A plugin changes the experience
- **WHEN** a plugin reads the data of such a villager and writes it back with another experience value
- **THEN** the profession name and the offers stay

### Requirement: Offers that do not read
The server SHALL keep each saved offer of a villager that does not read, and write it back at its position in the list. The other offers SHALL work. Status: planned (task 6.80).

#### Scenario: One unreadable offer
- **WHEN** a farmer has three saved offers, the second one does not read, and the farmer saves
- **THEN** the save has the three offers in the same order, and a player sees two of them

### Requirement: Mod memory types
A mod SHALL register a memory type for a value type of its own, with an optional codec. The server SHALL save a value only when its type has a codec, under the full name of the type with its remaining ttl. Status: planned (task 6.35).

#### Scenario: A persistent memory
- **WHEN** a memory type has a codec, a mob has a value with a ttl, and the mob saves and loads
- **THEN** the mob has an equal value with the same remaining ttl

#### Scenario: A memory without a codec
- **WHEN** a memory type has no codec, and the mob saves
- **THEN** the save has no entry for it

#### Scenario: Too many types
- **WHEN** the mods register more memory types than the id range holds
- **THEN** the freeze fails with an error that names the registry and the count

### Requirement: Mod sensor types
A mod SHALL register a sensor type with a factory, a scan rate and the memories that it needs. Each brain SHALL have its own sensor. The server SHALL apply the writes of a sensor before the next sensor of the brain runs. A write to `minecraft:attack_target` SHALL fire the target event. Status: planned (task 6.35).

#### Scenario: A later sensor reads the result
- **WHEN** a mob has two mod sensors, and the first one writes a memory that the second one reads in the same tick
- **THEN** the second one reads the new value

#### Scenario: The mob leaves the world
- **WHEN** a sensor call removes its mob
- **THEN** the server drops the writes of the call

### Requirement: Brain extensions
A mod SHALL add memory types and sensor types, of its own or of vanilla, to the brain of an entity type. The entity type SHALL be a vanilla type with a brain or a mod type. The additions SHALL come after the vanilla ones. Status: planned (task 6.35).

#### Scenario: A vanilla villager
- **WHEN** a mod adds a memory and a sensor to `minecraft:villager`
- **THEN** each villager has them, also after a change of its profession

#### Scenario: A mob without a brain
- **WHEN** a mod adds a sensor to `minecraft:zombie`
- **THEN** the freeze fails with an error that names the entity type

### Requirement: Mod activities
A mod SHALL register an activity and add it to the brain of an entity type, with its behaviours and the memories that it needs. The server SHALL call the behaviour of a mod without the brain lock. Status: planned (task 6.83).

#### Scenario: A villager flees
- **WHEN** a mod sensor sets the memory that a mod activity of the villager needs, and the mod makes that activity active
- **THEN** the behaviours of that activity run, and the villager returns to its schedule after the memory is gone

### Requirement: No mod code under the brain lock
The server SHALL call the sensor, the factory, the encoder, the decoder and the destructor of a mod value without the brain lock. Status: planned (task 6.35).

#### Scenario: A callback reads the brain
- **WHEN** each of these functions reads a memory of the same mob
- **THEN** the read returns, and the server does not block

#### Scenario: A refresh during a write
- **WHEN** another thread sets a persistent memory while the server builds the new brain of a villager
- **THEN** the new brain has that memory

### Requirement: A memory of an absent mod
The server SHALL keep each saved memory that has no type, that does not decode or that the mob has no slot for. It SHALL write the entry back unchanged, with its ttl. Status: planned (task 6.82).

#### Scenario: An unknown memory
- **WHEN** a villager with a memory of an absent mod loads, ticks, changes its profession and saves
- **THEN** the saved entry is equal to the loaded one

#### Scenario: The mod of the memory returns
- **WHEN** the server starts again with the mod
- **THEN** the villager has the value of the memory
