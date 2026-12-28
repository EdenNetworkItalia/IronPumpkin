# Spec Delta

## Purpose

Lets a ported mod register fluids with the behaviour of the NeoForge 26.4.1 `BaseFlowingFluid` and `IFluidExtension`: one fluid per liquid, flow, contact rules, buckets, cauldron content and the interaction with entities.

## ADDED Requirements

### Requirement: Register a fluid
A mod SHALL register one fluid per liquid before the freeze. A fluid SHALL have the state properties `source` and `level`, as `FlowingFluid` of 26.4.1 has. No second fluid SHALL exist for the flowing states. The registration SHALL take the full name, the properties, the behaviour, an optional liquid block name and a display fluid, which is water or lava. At the freeze, the mod fluids SHALL get ids after the 3 vanilla fluids, in name order. Status: planned (task 6.18).

#### Scenario: Register a fluid
- **WHEN** a mod registers `examplemod:brine` with the liquid block `examplemod:brine`
- **THEN** one fluid `examplemod:brine` exists after the freeze, `empty`, `water` and `lava` keep the ids 0, 1 and 2, and no fluid `examplemod:flowing_brine` exists

#### Scenario: A fluid with no block
- **WHEN** a mod registers a fluid with no liquid block
- **THEN** the freeze succeeds, tanks can hold the fluid, and no block state holds it

#### Scenario: Fluid tags
- **WHEN** a mod adds `examplemod:brine` to the tag `minecraft:water`
- **THEN** each check of that tag is true for the fluid

### Requirement: Liquid block
The registration of a fluid with a liquid block name SHALL also register that block. The block SHALL have the property `level` with the values 0 to 15, no outline shape and no drops. Each block state SHALL emit the light of the property `light_emission`. The registration SHALL fail when another registration already uses the block name. Status: planned (task 6.18).

#### Scenario: A used block name
- **WHEN** a mod registers a fluid whose liquid block name another registration uses
- **THEN** the registration fails with an error that names the block

### Requirement: Liquid block levels
Level 0 SHALL be the source. The levels 1 to 7 SHALL be the amounts 7 to 1. The levels 8 to 15 SHALL be the falling state with amount 8. Status: planned (task 6.18).

#### Scenario: Block states and fluid states
- **WHEN** a test reads the fluid state of each of the 16 block states of `examplemod:brine`
- **THEN** each result names `examplemod:brine` with the source flag, the amount and the falling flag that vanilla `LiquidBlock` gives for the same level

#### Scenario: Not water
- **WHEN** code asks for the fluid of a block state of `examplemod:brine`
- **THEN** the answer is `examplemod:brine`, not water

### Requirement: Fluid properties
A fluid registration SHALL take the properties of vanilla `Fluid.Properties` and of NeoForge `ExtendedFluidProperties`. The scenario "Defaults" lists them.

The registration SHALL fail for a `light_emission` above 15. Status: planned (task 6.18).

#### Scenario: Defaults
- **WHEN** a mod registers a fluid with no property values
- **THEN** each property has the default of the table

| Property | Default | Source |
|:--|:--|:--|
| `bucket_item` | none | `Fluid.Properties` |
| `pickup_sound` | none | `Fluid.Properties` |
| `explosion_resistance` | 0 | `Fluid.Properties` |
| `random_ticks` | false | `Fluid.Properties` |
| `drag` | 1.0 | `Fluid.Properties` |
| `fall_distance_multiplier` | 0.0 | `Fluid.Properties` |
| `pathfindable` | false | `Fluid.Properties` |
| `dripstone_transfer_probability` | none | `Fluid.Properties` |
| `can_push_entity` | true | `ExtendedFluidProperties` |
| `can_drown` | true | `ExtendedFluidProperties` |
| `can_extinguish` | false | `ExtendedFluidProperties` |
| `can_hydrate` | false | `ExtendedFluidProperties` |
| `supports_boating` | false | `ExtendedFluidProperties` |
| `item_movement_multiplier` | 0.99 | `ExtendedFluidProperties` |
| `path_type` | `WATER` | `ExtendedFluidProperties` |
| `adjacent_path_type` | `WATER_BORDER` | `ExtendedFluidProperties` |
| `light_emission` | 0 | `ExtendedFluidProperties` |
| `rarity` | common | `ExtendedFluidProperties` |
| `drip_info` (filled cauldron block, particle) | none | `ExtendedFluidProperties` |
| `sounds` | empty map | `ExtendedFluidProperties` |
| `description_id` | `fluid.<namespace>.<path>` | `ExtendedFluidProperties` |

#### Scenario: Light out of range
- **WHEN** a mod registers a fluid with `light_emission` 16
- **THEN** the registration fails with an error that names the fluid

### Requirement: Fluid behaviour
A fluid registration SHALL take a behaviour, a trait object. Its methods have the defaults of `BaseFlowingFluid`, `Fluid` and `IFluidExtension`. The scenario "Default behaviour" lists them.

The flow parameters SHALL be methods that receive the world, because 26.4.1 has no flow parameter properties. The trait SHALL have each method that at least one mod of the reference modpack overrides on the server. Status: planned (task 6.19).

#### Scenario: Default behaviour
- **WHEN** a mod registers a fluid with the default behaviour
- **THEN** each method gives the default of the table

| Method | Default |
|:--|:--|
| `slope_find_distance` | 4 |
| `drop_off` | 1 |
| `tick_delay` | 5 |
| `flow_scale` | 0.0 |
| `can_convert_to_source` | false |
| `can_be_replaced_with` | true only for the direction down and a different fluid |
| `before_destroying_block` | does nothing: the engine drops the loot of the block after it |
| `random_tick` | does nothing |
| `tick` | the vanilla tick: compute the new liquid of a flowing state, write it, then spread |
| `new_liquid` | the vanilla result from the 4 neighbours, the source rule and the fluid above |
| `spread_to` | fills a liquid container, or destroys the block with its loot and writes the target state |
| `height` | 1.0 below the same fluid, else the own height |
| `flow` | the vanilla current from the heights of the neighbours |
| `shape` | one box with the height of the fluid |
| `entity_inside` | extinguishes the entity when `can_extinguish` is true |
| `can_hydrate` | the property `can_hydrate` |
| `path_type` | the property `path_type` |
| `sound` | the entry of the `sounds` map |
| `description_id` | the property `description_id` |
| `description` | a translatable text with the description id |
| `light_emission` | the property `light_emission` |
| `move_entity` | false: the engine moves the entity |
| `set_item_movement` | the fluid movement of an item with `item_movement_multiplier` |
| `bucket` | one item of `bucket_item` |
| `is_vaporized_on_placement` | false |
| `on_vaporize` | the sound and the smoke of water in the Nether |

#### Scenario: A flow parameter per dimension
- **WHEN** a behaviour returns the drop off 1 in the Nether and 2 in the Overworld
- **THEN** the fluid spreads 7 blocks on a flat floor in the Nether and 3 blocks in the Overworld

### Requirement: Bucket and cauldron links
A fluid MAY declare a bucket item and a cauldron link. A fluid MAY have neither. The freeze SHALL fail when a declared link has a target that does not exist. The freeze SHALL fail when the bucket item is a mod item that is not a filled bucket of that fluid. The error SHALL name the mod, the fluid and the target (owner, 2026-12-23). Status: planned (tasks 6.20 and 6.22).

#### Scenario: A missing bucket
- **WHEN** a fluid declares a bucket item that no mod registers
- **THEN** the freeze fails with an error that names the mod, the fluid and the bucket

#### Scenario: No links
- **WHEN** a fluid declares no bucket item and no cauldron link
- **THEN** the freeze succeeds

### Requirement: Shared flow code
The replace rule SHALL ask the fluid in the target position, with the state of that fluid, the world, the position, the incoming fluid and the direction. The server SHALL ask it before the spread. After a refusal downward, the fluid SHALL spread to the sides, as in vanilla. Status: planned (task 6.17).

#### Scenario: A fluid that is not water
- **WHEN** a flowing fluid that is not water reaches a position with another fluid
- **THEN** the rule of the fluid in that position decides

#### Scenario: A refusal downward
- **WHEN** the fluid below refuses the downward flow
- **THEN** the flowing fluid spreads to the sides

#### Scenario: Water and lava
- **WHEN** the water and lava flow tests run
- **THEN** they give the vanilla results

### Requirement: Behaviour lookup of a mod fluid
The block registry SHALL answer for a fluid id that is not generated with the behaviour that the content registry holds for that id, as it does for a mod block. Status: planned (task 6.18).

#### Scenario: A mod fluid
- **WHEN** a mod registers a behaviour for `examplemod:brine`
- **THEN** the lookup by the id of that fluid gives this behaviour, and the lookups of water and lava give the vanilla behaviours

### Requirement: Flow
A mod fluid SHALL flow, spread and decay as vanilla `FlowingFluid` does with the parameters of its behaviour. The server SHALL fire `CreateFluidSourceEvent` for each neighbour source, with the answer of `can_convert_to_source` as the vanilla result. Status: planned (task 6.19).

#### Scenario: Spread on flat ground
- **WHEN** a player places a source of a fluid with the default behaviour on a flat floor
- **THEN** the fluid spreads 7 blocks with decreasing levels

#### Scenario: Source creation
- **WHEN** `can_convert_to_source` returns true and two sources flank a flowing block on solid ground
- **THEN** the flowing block becomes a source

#### Scenario: No source creation by default
- **WHEN** two sources of a fluid with the default behaviour flank a flowing block on solid ground
- **THEN** the flowing block stays a flowing block

### Requirement: Own flow steps
A behaviour MAY replace the tick, the computation of the new liquid and the spread into a position: `tick`, `new_liquid` and `spread_to`. Each SHALL be able to run the vanilla step. The vanilla step SHALL call the other steps through the behaviour. The server SHALL test the replace rule and fire the spread event before it calls `spread_to`. Status: planned (task 6.19).

#### Scenario: Own new liquid
- **WHEN** the `new_liquid` of a behaviour returns no liquid, and a flowing block of the fluid gets a tick
- **THEN** the block becomes air, and the source next to it stays

#### Scenario: Own spread
- **WHEN** the `spread_to` of a behaviour writes stone in place of the target state for the direction down
- **THEN** a source above air gives stone below it, and the fluid spreads to the sides at a later tick

#### Scenario: Own tick
- **WHEN** the `tick` of a behaviour counts its calls and then runs the vanilla step
- **THEN** the fluid flows as with the default behaviour, and the count is the number of its fluid ticks

#### Scenario: A cancelled spread
- **WHEN** a listener cancels the spread event of a mod fluid
- **THEN** `spread_to` does not run for that position

### Requirement: Own fluid states
A fluid registration MAY add state properties next to `source` and `level`, as `createFluidStateDefinition` does. The liquid block SHALL have the same extra properties. Status: planned (task 6.46).

#### Scenario: An extra property
- **WHEN** a mod registers `examplemod:concrete` with the extra property `hardness` with the values 0 to 3, and its `new_liquid` returns a state with `hardness` 2
- **THEN** the block in the world has `hardness` 2, and a later `tick` reads 2 from its state

### Requirement: Functions of a fluid state
The registration MAY give functions of the state for the source flag, the amount and the own height. It MAY name a block of the mod in place of the automatic liquid block, with a function for each direction between block states and fluid states. The freeze SHALL evaluate each function once per state. It SHALL fail when the two directions do not agree. Status: planned (task 6.46).

#### Scenario: Own layers
- **WHEN** a mod registers a fluid with its own block with 16 layers, and gives the amount and the own height per layer
- **THEN** `Fluid::fluid_state_of` gives the fluid with that amount and that height for each of the 16 block states

#### Scenario: A mismatch
- **WHEN** the two functions of a fluid do not agree for one state
- **THEN** the freeze fails with an error that names the fluid and the block state

### Requirement: Own height, flow and shape
The server SHALL ask the behaviour of a mod fluid for its height in the world, for its current and for its shape. The entity scan, the eyes check, the boat and the fishing bobber SHALL use the height. The push of an entity SHALL use the current. A ray that hits fluids SHALL use the shape. Status: planned (task 6.46).

#### Scenario: Height
- **WHEN** the `height` of a behaviour returns 0.5 and a player stands in a source of that fluid
- **THEN** the tracker of the fluid has the height 0.5 above the bottom of the block

#### Scenario: Flow
- **WHEN** the `flow` of a behaviour returns a current to the east and `flow_scale` is above 0
- **THEN** an entity in a source of that fluid moves to the east

#### Scenario: Shape
- **WHEN** the `shape` of a behaviour returns a box with the height 0.25, and a ray that hits fluids passes at the height 0.5
- **THEN** the ray does not hit the fluid

### Requirement: Fluid contact rules
A mod SHALL register a contact rule for a fluid, as `FluidInteractionRegistry.addInteraction` does. A rule SHALL have a condition and a result. The condition SHALL receive the world, the position of the fluid, the position of the neighbour and the state of the fluid. Each fluid SHALL have one list of rules. The lists of water and lava SHALL start with the three rules of NeoForge. Status: planned (task 6.19).

#### Scenario: The rules of NeoForge
- **WHEN** a fluid touches a neighbour of the table
- **THEN** the block of the fluid becomes the result

| Fluid | Condition | Result |
|:--|:--|:--|
| lava | the neighbour has the fluid `minecraft:water` | obsidian for a source, cobblestone for a flowing block, with the fizz event |
| lava | the block below the lava is soul soil and the neighbour is blue ice | basalt, with the fizz event |
| water | the neighbour is blue ice at the same height | brittle ice, with no fizz event |

#### Scenario: A mod fluid in the water tag
- **WHEN** lava touches a mod fluid that is in the tag `minecraft:water`, and no mod rule matches
- **THEN** the lava stays, because the rule compares the fluid and not the tag

### Requirement: Contact rule checks
The server SHALL check the rules of a fluid when its liquid block is placed and when a neighbour changes. It SHALL check the neighbour above and the 4 horizontal neighbours, and SHALL stop at the first match. For each neighbour in the order above, north, south, west, east, the server SHALL test the rules in registration order. When a rule runs, the server SHALL NOT schedule the fluid tick. Status: planned (task 6.19).

#### Scenario: A mod fluid and lava
- **WHEN** a mod registers a rule that turns `examplemod:brine` next to lava into stone, and lava flows next to a brine block
- **THEN** the brine block becomes stone and the server fires the block form event

#### Scenario: A rule on a vanilla fluid
- **WHEN** a mod registers a rule on lava with the neighbour `examplemod:brine`, and a player places lava next to brine
- **THEN** the lava block becomes the block of the rule

#### Scenario: Two neighbours
- **WHEN** lava has brine to the north and water to the south, and a mod rule on lava matches brine
- **THEN** the mod rule runs, because north comes before south

#### Scenario: Two rules for one neighbour
- **WHEN** lava has water to the north only, and a mod rule on lava also matches water
- **THEN** the rule of NeoForge runs, because it comes first in the list

### Requirement: Buckets
The vanilla empty bucket SHALL ask the fluid of a source block for its bucket through one helper call after its vanilla arms. It SHALL play `pickup_sound` when the fluid has one. A dispenser SHALL place and pick up a mod fluid with the same code. Status: planned (task 6.20).

#### Scenario: Pick up
- **WHEN** a player uses an empty bucket on a source of a mod fluid
- **THEN** the source is gone and the player holds the bucket of that fluid

#### Scenario: A fluid with no bucket
- **WHEN** a player uses an empty bucket on a source of a mod fluid with no bucket item
- **THEN** the source stays and the player holds the empty bucket

#### Scenario: Vanilla buckets
- **WHEN** a player uses an empty bucket on water or lava
- **THEN** the player gets the vanilla bucket

#### Scenario: A dispenser
- **WHEN** a dispenser with a filled bucket of a mod fluid faces an empty block and gets a signal
- **THEN** a source of the fluid appears and the dispenser holds an empty bucket

### Requirement: Filled buckets
A filled bucket of a mod fluid SHALL be an item behaviour that names its fluid. That behaviour SHALL place a source, play the bucket empty sound that `sound` gives, or the vanilla sound when it gives none, and return an empty bucket. Status: planned (task 6.20).

#### Scenario: Place a fluid
- **WHEN** a player uses a bucket of `examplemod:brine` on a block
- **THEN** a source of the fluid appears and the player holds an empty bucket

#### Scenario: Vaporize
- **WHEN** `is_vaporized_on_placement` returns true for the position
- **THEN** no fluid appears, `on_vaporize` runs, and the player holds an empty bucket

### Requirement: Names and sounds of a fluid
The server SHALL ask the behaviour for the description, the description id and the sound of an action. The bucket code SHALL ask `sound` for the empty sound and for the vaporize sound. Status: planned (task 6.20).

#### Scenario: Own description
- **WHEN** a behaviour returns the text "Hot Brine" from `description`
- **THEN** the hover name of a stack of that fluid is "Hot Brine"

#### Scenario: Own sound
- **WHEN** a behaviour returns a mod sound for the bucket empty action, and the `sounds` map is empty
- **THEN** a bucket of the fluid plays that sound

### Requirement: Fluid resources with components
A fluid resource SHALL be a fluid with a data component patch, as `FluidResource` and `FluidStack` of NeoForge are. It SHALL accept vanilla components and mod components. Two resources SHALL be equal when the fluid and the components are equal. A fluid handler SHALL keep the components when it stores, moves and saves a resource. The behaviour methods `bucket`, `is_vaporized_on_placement`, `on_vaporize`, `description` and `description_id` SHALL receive the resource. Status: planned (task 6.47).

#### Scenario: Two resources of one fluid
- **WHEN** a tank holds `examplemod:potion_fluid` with the potion component `minecraft:swiftness`, and a pipe inserts the same fluid with the component `minecraft:healing`
- **THEN** the tank refuses the insertion

#### Scenario: A name from a component
- **WHEN** the `description` of a behaviour reads the potion component of the resource
- **THEN** two resources with different potions have different names

#### Scenario: A plain fluid
- **WHEN** a mod makes a resource from `minecraft:water`
- **THEN** its component patch is empty, and it equals each other plain water resource

### Requirement: Saved fluid stacks
The save of a fluid handler SHALL hold the fluid id, the amount and the components of each stack. A stack with an unknown fluid id SHALL stay in its index as an inactive record, and the next save SHALL write it back unchanged. A component that does not read SHALL stay in the save too. Status: planned (task 6.47).

#### Scenario: Save and load
- **WHEN** a tank with a component on its fluid saves and loads
- **THEN** the resource has the same fluid and the same component

#### Scenario: A fluid of an absent mod
- **WHEN** a tank with 500 of `examplemod:brine` loads in a modpack without `examplemod`
- **THEN** the tank gives no fluid and accepts no other fluid in that index, and the next save holds the same stack

#### Scenario: A component that does not read
- **WHEN** a tank loads a stack with a component of an absent mod
- **THEN** the next save holds that component with the same content

### Requirement: Entity fluid trackers
The entity fluid scan SHALL keep one tracker for each fluid that the entity touches, as `EntityFluidInteraction` does. A tracker SHALL hold the height, the flag for the eyes, and the current. A mod fluid SHALL NOT count as water or lava. The scan SHALL push the entity with `flow_scale` of each fluid whose `can_push_entity` is true. An entity that touches only vanilla fluids SHALL allocate nothing for mod fluids. Status: planned (task 6.21).

#### Scenario: Not in water
- **WHEN** an entity stands in `examplemod:brine` only
- **THEN** the entity is not in water, not in lava, and has a tracker for `examplemod:brine` with the height

#### Scenario: Two fluids
- **WHEN** an entity touches water and `examplemod:brine` at the same time
- **THEN** each fluid has its own height and its own push

#### Scenario: The performance guardrail
- **WHEN** the entity tick bench runs with a registered mod fluid and no entity in it
- **THEN** the bench reports no significant regression against the baseline

### Requirement: Movement in a mod fluid
A living entity in a mod fluid SHALL move with the water movement, unless it is in lava or `move_entity` returns true. A flying entity in a fluid SHALL scale its movement with the smallest `drag` of the fluids that it touches, as vanilla `travelFlying` does. A player SHALL swim when the fluid is in the tag `minecraft:swimmable`. A player SHALL mine at the reduced speed when the fluid at the eyes is in the tag `minecraft:water`. Status: planned (task 6.21).

#### Scenario: Swim
- **WHEN** a sprinting player is under the surface of a fluid in the tag `minecraft:swimmable`
- **THEN** the player swims

#### Scenario: No swim by default
- **WHEN** a sprinting player is under the surface of a mod fluid that is not in the tag `minecraft:swimmable`
- **THEN** the player does not swim and moves with the water movement

#### Scenario: Drag
- **WHEN** a ghast flies through a mod fluid with `drag` 0.5
- **THEN** its movement after each tick is multiplied by 0.5

#### Scenario: Custom movement
- **WHEN** `move_entity` returns true
- **THEN** the engine applies no other fluid movement in that tick

### Requirement: Entity effects of a mod fluid
A mod fluid SHALL act on an entity as NeoForge 26.4.1 defines it:
- a living entity whose eyes are in the fluid loses air when `can_drown` is true, and keeps its air when it is false;
- a burning entity stops burning when `can_extinguish` is true;
- the fall distance is multiplied by `fall_distance_multiplier`. The smallest value of the fluids that the entity touches applies. A fluid with the value 0 also applies when the entity only crossed it in this tick.

Status: planned (task 6.21).

#### Scenario: Drown
- **WHEN** a player stays under a fluid with `can_drown` false
- **THEN** the air supply of the player does not drop

#### Scenario: Drown by default
- **WHEN** a player stays under a fluid with the default properties
- **THEN** the air supply drops and the player takes drown damage, as in water

#### Scenario: Extinguish
- **WHEN** a burning entity enters a fluid with `can_extinguish` true
- **THEN** the fire stops

#### Scenario: Fall into a fluid
- **WHEN** a player falls 20 blocks into a mod fluid with the default properties
- **THEN** the player takes no fall damage

#### Scenario: A thin layer
- **WHEN** a player falls fast enough to cross a layer of one block of that fluid in one tick
- **THEN** the fall distance is 0 after that tick

### Requirement: Inside a mod fluid
For each position of a mod fluid that an entity is inside, the server SHALL call `entity_inside` once per tick with the world, the position, the entity and the effect collector. The collected effects SHALL run after the block scan, in the order of `InsideBlockEffectType`. Status: planned (task 6.21).

#### Scenario: A fluid that hurts
- **WHEN** the `entity_inside` of a behaviour damages the entity, and a cow stands in the fluid
- **THEN** the cow takes that damage

#### Scenario: Ignite and extinguish
- **WHEN** an `entity_inside` adds the effects extinguish and lava ignite in this order
- **THEN** the ignite effect runs first and the extinguish effect runs last, so the entity does not burn

### Requirement: Boats, items, plants and paths
The code outside the living entities SHALL use the properties of a mod fluid:
- a boat floats when `supports_boating` is true;
- an item entity moves with `set_item_movement` of its highest fluid;
- farmland and sugar cane count a fluid as water when `can_hydrate` returns true for the state, the plant block and its position;
- the path finder asks `path_type` for a position in the fluid and `adjacent_path_type` for a position next to it.

Status: planned (task 6.38).

#### Scenario: A boat
- **WHEN** a boat is on a source of a fluid with `supports_boating` true
- **THEN** the boat floats

#### Scenario: A boat on another fluid
- **WHEN** a boat is on a source of a fluid with the default properties
- **THEN** the boat sinks

#### Scenario: Farmland
- **WHEN** a fluid with `can_hydrate` true is within the water range of farmland
- **THEN** the farmland gets wet

#### Scenario: Water for one block only
- **WHEN** a `can_hydrate` returns true for farmland and false for each other block
- **THEN** farmland near the fluid gets wet, and concrete powder next to it stays powder

#### Scenario: Own path type
- **WHEN** the `path_type` of a behaviour returns `LAVA`
- **THEN** a cow does not take a path through the fluid

#### Scenario: An item
- **WHEN** an item entity is in a mod fluid with the default behaviour
- **THEN** it moves as an item in water does, with the multiplier 0.99

### Requirement: Dispensed boats, arrows and wet blocks
A dispenser SHALL put a boat on a fluid with `supports_boating` true. A burning arrow SHALL stop burning in a fluid with `can_extinguish` true. Coral blocks and concrete powder, also as a falling block, SHALL count a fluid with `can_hydrate` true as water. A sponge SHALL absorb such a fluid. Status: planned (task 6.38).

#### Scenario: Concrete powder
- **WHEN** concrete powder is next to a fluid with `can_hydrate` true
- **THEN** it becomes concrete

#### Scenario: A dispensed boat
- **WHEN** a dispenser with a boat faces a source of a fluid with `supports_boating` true
- **THEN** the boat appears on the fluid

#### Scenario: A burning arrow
- **WHEN** a burning arrow enters a fluid with `can_extinguish` true
- **THEN** the fire stops

### Requirement: Cauldron content and transfer
A mod SHALL link a cauldron block to a fluid, a volume and an optional level property. The registration SHALL reject a duplicate block, a duplicate fluid, a volume of 0 and a level property that does not start at 1. The cauldron code and the fluid handler of a cauldron block SHALL read one content table. The table SHALL hold the vanilla empty, water and lava cauldrons. A bucket SHALL fill and empty a linked cauldron. Status: planned (task 6.22).

#### Scenario: Fill a cauldron
- **WHEN** a player uses a bucket of a mod fluid on an empty cauldron, and a mod links a cauldron block to that fluid
- **THEN** the block becomes the linked cauldron and the player holds an empty bucket

#### Scenario: A duplicate link
- **WHEN** a mod links a cauldron block that another link already uses
- **THEN** the registration fails

#### Scenario: A wrong cauldron target
- **WHEN** a fluid declares a cauldron link to a block that no mod registers
- **THEN** the freeze fails with an error that names the mod and the fluid

#### Scenario: A pipe
- **WHEN** a mod block asks the fluid handler of a linked cauldron and inserts one full volume
- **THEN** the cauldron is full and the handler reports the inserted volume

### Requirement: Cauldron drip
A source of a fluid with `drip_info` and `dripstone_transfer_probability` SHALL drip through a stalactite into an empty cauldron. The chance per random tick SHALL be `dripstone_transfer_probability`. The cauldron SHALL become the filled cauldron block of `drip_info`. Status: planned (task 6.22).

#### Scenario: A drip fills a cauldron
- **WHEN** a source of a fluid with `drip_info` and the probability 1.0 is above a stalactite over an empty cauldron, and the stalactite gets a random tick
- **THEN** the cauldron becomes the filled cauldron of that fluid

#### Scenario: No drip info
- **WHEN** a source of a fluid with no `drip_info` is above the stalactite
- **THEN** the cauldron stays empty

### Requirement: Registry sync
The tags packet and the fluid stacks of mod payloads carry fluid ids. The `fluid` row SHALL list `empty`, `water` and `lava` first, then the mod names in name order. The server SHALL NOT send a row `neoforge:fluid_type`, because NeoForge 26.4.1 has no such registry. Status: planned (task 6.18).

#### Scenario: A row with a mod fluid
- **WHEN** a modpack has the mod fluid `examplemod:brine` and no other
- **THEN** the `fluid` row has 4 names, and `examplemod:brine` has the id 3

#### Scenario: No mod fluid
- **WHEN** a modpack has no mod fluid
- **THEN** the `fluid` row has the 3 vanilla names

### Requirement: Milk
A mod SHALL enable the fluid `minecraft:milk` with one call before the freeze, as `NeoForgeMod.enableMilkFluid` does. The fluid SHALL have no liquid block, and its bucket item SHALL be `minecraft:milk_bucket`. A second call SHALL do nothing. The use of a milk bucket by a player SHALL stay as in vanilla. Status: planned (task 6.18).

#### Scenario: Two mods enable milk
- **WHEN** two mods enable the milk fluid
- **THEN** one fluid `minecraft:milk` exists after the freeze

#### Scenario: Milk is off
- **WHEN** no mod enables the milk fluid
- **THEN** a lookup of `minecraft:milk` finds no fluid

### Requirement: Policy for Display connections
For a `Display` connection, the id function SHALL map a mod fluid to its display fluid. The tags packet SHALL leave out the mod fluid ids. Each level of the liquid block SHALL show the same level of the liquid block of the display fluid. Status: planned (task 6.18).

#### Scenario: A Display connection
- **WHEN** a `Display` connection loads a chunk with a flowing mod fluid whose display fluid is lava
- **THEN** the client sees lava with the same level, and no packet holds a mod fluid id

#### Scenario: A Real connection
- **WHEN** a `Real` connection loads the same chunk
- **THEN** the chunk packet holds the real state ids of the liquid block

### Requirement: Saves keep mod fluids
A chunk SHALL save a fluid tick with the full name of a mod fluid, in the Anvil format and in the Pump format. A chunk that holds a tick of an unregistered fluid SHALL load. That tick SHALL not run, and each save SHALL hold it unchanged. The liquid block SHALL save as each other mod block, by its name. Status: planned (task 6.18).

#### Scenario: A pending tick
- **WHEN** a mod fluid has a scheduled tick and the chunk saves and reloads
- **THEN** the tick is still scheduled

#### Scenario: A removed mod
- **WHEN** a chunk holds a tick of a fluid whose mod the modpack no longer has
- **THEN** the chunk loads, the tick does not run, and a save and a load with the mod back give a scheduled tick again

#### Scenario: A liquid block of a removed mod
- **WHEN** a chunk holds the liquid block of a fluid whose mod the modpack no longer has
- **THEN** the client sees the display fluid, the block does not flow, and the next save keeps the name and the level of the block

### Requirement: Fluid spread event
The fluid spread event SHALL carry the positions and the block of the spread for a mod fluid. Status: planned (task 6.19).

#### Scenario: A flow event
- **WHEN** a mod fluid flows into a block
- **THEN** the event names the liquid block of that fluid, the source position, the target position and the target block
