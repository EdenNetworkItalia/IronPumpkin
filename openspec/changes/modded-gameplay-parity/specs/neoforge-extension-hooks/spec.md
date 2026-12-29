# Spec Delta

## Purpose

Applies the scope rule to the inventory, makes the engine call the hooks of the NeoForge extension interfaces where NeoForge calls them, and closes the remaining `M5 engine extension:` rows.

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
These rows SHALL each become `supported` with a test or `not supported` with the reason: `ChunkDataEvent.Load` and `.Save`, `EntityEvent.Size`, `ModifyDefaultComponentsEvent` and `DefaultDataComponentsBoundEvent`. The same holds for the three `RegisterCauldronInteractionEvent` rows and `neoforge:auxiliary_light_data`. It also holds for `neoforge:entity_data_serializers`, `NeoForgeLootContextParams`, `common.advancements.critereon` and `common.command`. Status: planned (task 6.33).

#### Scenario: A supported event
- **WHEN** a row becomes `supported`
- **THEN** a test exercises the fire site, including cancel and write-back where the NeoForge event has them

#### Scenario: An unsupported row
- **WHEN** a row becomes `not supported`
- **THEN** the inventory states the reason in the row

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
The registries `villager_profession`, `memory_module_type` and `sensor_type` SHALL each be `supported`, with a test, or `not supported`, with the reason. Each `supported` registry SHALL state its policy for a `Display` connection. Status: planned (tasks 6.34 and 6.35).

#### Scenario: A villager profession
- **WHEN** the task for `villager_profession` ends
- **THEN** the inventory says whether a mod profession works, and the policy for a `Display` connection
