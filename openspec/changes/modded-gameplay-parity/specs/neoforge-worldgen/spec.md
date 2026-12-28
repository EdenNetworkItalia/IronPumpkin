# Spec Delta

## Purpose

Lets a ported mod add world generation: features and placed features as JSON, mod feature types and placement modifier types, NeoForge biome modifiers and mod biome modifier types. Carvers, mod biomes and mod structures follow in a last design pass.

## ADDED Requirements

### Requirement: Vanilla placement modifiers
World generation SHALL support the vanilla placement modifiers `cuboid`, `random_chance` and `randomly_selected`. Status: M4 wave 10 (#189), checked by task 6.25.

#### Scenario: A vanilla placement
- **WHEN** a placed feature uses one of these placement modifiers
- **THEN** the feature places as the decompiled vanilla 26.4.1 code does

### Requirement: Startup load
The server SHALL read the features, the placed features and the biome modifiers of the enabled data packs once, before the first world loads. A data pack reload SHALL skip the mod features and the biome modifiers. Status: planned (tasks 6.26 and 6.28).

#### Scenario: A startup load
- **WHEN** a mod data pack has a placed feature and the server starts
- **THEN** the feature is known before the first world loads

#### Scenario: A reload
- **WHEN** an operator reloads data packs after a placed feature file changed
- **THEN** world generation keeps the features of the startup load

### Requirement: JSON is the registration contract
A mod SHALL register features and placed features as the 26.4.1 JSON of `worldgen/feature` and `worldgen/placed_feature`, in mod data packs or as JSON values in code. The public API of `ironpumpkin-mods` SHALL NOT expose the feature structs of `pumpkin-world`. Mod features SHALL have their full names in a table beside the vanilla names. A biome feature list SHALL accept vanilla and mod placed features. Status: planned (tasks 6.25, 6.26 and 6.28).

#### Scenario: A mod ore
- **WHEN** a mod registers an `ore` feature and a placed feature as JSON, and a biome modifier adds it to the overworld
- **THEN** chunk generation places the ore in new chunks

#### Scenario: A vanilla feature
- **WHEN** a chunk generates in a modpack with mod features
- **THEN** each vanilla feature that the biome still has runs, with the index of the requirement "Feature order"

### Requirement: Feature order
The server SHALL sort the vanilla and the mod features of each generation step together, with the algorithm of vanilla `FeatureSorter.buildFeaturesPerStep`, on the biomes of the dimension after the biome modifiers. The index of a feature SHALL be its position in the sorted list of its step in that dimension. The features of a step SHALL run in ascending index. Status: planned (task 6.25).

#### Scenario: The NeoForge order
- **WHEN** a NeoForge `26.4.1.5-beta` server and this server both add the placed feature `oracle:marker` to `minecraft:plains` in the step `vegetal_decoration`
- **THEN** each step of each dimension has the same features with the same indices on both servers

#### Scenario: No mod feature
- **WHEN** no biome modifier changes a feature list
- **THEN** each step of each dimension has the features and the indices of a vanilla 26.4.1 server

#### Scenario: A removed vanilla feature
- **WHEN** the overlay removes one vanilla feature from each biome of a dimension
- **THEN** the indices are the result of the same sort without that feature

### Requirement: Feature seed
Before each feature, the server SHALL seed the random with `decorationSeed + index + 10000 * step`, as `WorldgenRandom.setFeatureSeed` does. So a mod can change the positions of vanilla features in new chunks. A chunk that exists SHALL NOT change. Status: planned (task 6.25).

#### Scenario: A vanilla feature that moves
- **WHEN** a mod feature moves a vanilla feature from index 20 to index 21 of step 9
- **THEN** the vanilla feature gets the seed of index 21 in new chunks

#### Scenario: An existing chunk
- **WHEN** a mod with features is added to a world
- **THEN** the chunks that are already generated keep their blocks

### Requirement: Feature order cycle
A cycle in the feature order SHALL stop the server at the first decorated chunk of the dimension, with the vanilla error `Feature order cycle found, involved sources: ` and the names of the biomes. Status: planned (task 6.25).

#### Scenario: Two opposite biomes
- **WHEN** one biome has the feature `examplemod:a` before `examplemod:b` in a step, and another biome of the dimension has them in the opposite order
- **THEN** the server stops with that error, which names both biomes

### Requirement: Runtime JSON reader
The server SHALL read features and placed features from JSON at run time. A feature file SHALL have its fields next to `type`, with no `config` object. A file SHALL pass the conditions of `neoforge-data-conditions`. An invalid file SHALL be skipped with a log line that names its id. Status: planned (task 6.26).

#### Scenario: A data pack ore
- **WHEN** a mod data pack has an `ore` feature and a placed feature in JSON
- **THEN** the feature exists after the startup load and generates like a vanilla one

#### Scenario: An invalid file
- **WHEN** a feature file has a `config` object, or a type that is not supported
- **THEN** the server skips the file and logs its id and the cause

#### Scenario: An unknown placement modifier
- **WHEN** a placed feature file names a placement modifier that does not exist
- **THEN** the server logs the id and the cause, and loads the other files

### Requirement: Feature types of the reader
The supported vanilla feature types SHALL be `ore`, `scattered_ore`, `tree`, `simple_block`, `random_selector`, `weighted_random_selector`, `simple_random_selector`, `random_boolean_selector`, `geode`, `block_column`, `root_system` and `waterlogged_vegetation_patch`, with their placements. These are the vanilla types that a mod of the reference modpack uses. Status: planned (task 6.26).

#### Scenario: A data pack geode
- **WHEN** a mod data pack has a `geode` feature of mod blocks and its placed feature in JSON
- **THEN** the feature generates as the vanilla amethyst geode does, with the mod blocks

### Requirement: Differential test
A test SHALL parse every vanilla feature of the supported types, and every vanilla placed feature that names one, from the 26.4.1 pack in `assets/datapack` at run time. The test SHALL fail when the pack is not the one of 26.4.1. The test SHALL compare each result with the generated value. A difference SHALL fail the test. Status: planned (task 6.26).

#### Scenario: A reader that drifts
- **WHEN** the generated value of a supported feature differs from the runtime reader result
- **THEN** the differential test fails

### Requirement: Mod types with a trait object
A mod SHALL register a type in each of these registries: `feature_type`, `placement_modifier_type`, `block_state_provider_type`, `trunk_placer_type`, `foliage_placer_type`, `tree_decorator_type`, `rule_test_type`, `height_provider_type` and `int_provider_type`. The server SHALL call the behaviour of the mod where vanilla uses an entry of that registry. The behaviour SHALL see the world through an object-safe facade. Status: planned (task 6.27).

#### Scenario: A mod feature type
- **WHEN** a mod registers the feature type `examplemod:crystal_cluster` and a placed feature of that type is in the overlay of a biome
- **THEN** chunk generation calls the behaviour of the mod at each position

#### Scenario: A mod placement modifier
- **WHEN** a placed feature uses a mod placement modifier that filters by depth
- **THEN** the feature places only at the positions that the modifier lets pass

#### Scenario: A mod height provider
- **WHEN** a placement names a mod height provider type
- **THEN** the runtime reader decodes it and the placement uses its heights

### Requirement: Biome modifiers
The server SHALL apply the NeoForge biome modifiers `add_features`, `remove_features`, `add_spawns` and `remove_spawns` as an overlay per biome. The modifiers come from data packs and from mods. The overlay SHALL freeze before the first chunk generates. The vanilla biome data SHALL stay the same. A modifier SHALL pass the conditions of `neoforge-data-conditions`. Status: planned (task 6.28).

#### Scenario: Add a spawn
- **WHEN** a biome modifier adds a spawn for a mod entity type to `minecraft:plains`
- **THEN** the mob spawner can spawn that entity in plains

#### Scenario: Remove a feature
- **WHEN** a biome modifier removes a vanilla placed feature from a biome
- **THEN** chunks that generate afterwards do not place that feature in that biome

#### Scenario: A late modifier
- **WHEN** a modifier file loads after the first chunk generates
- **THEN** it does not apply, and the server logs it

### Requirement: Biome modifier types
A mod SHALL register a biome modifier type in a decoder registry. Its behaviour SHALL receive the biome, the phase and a builder of the biome. The four built-in types SHALL use the same contract. Status: planned (task 6.28).

#### Scenario: A mod modifier type
- **WHEN** a mod registers the type `examplemod:add_if_cold`, and a modifier file of that type adds a placed feature in the phase `ADD` to each cold biome
- **THEN** new chunks of `minecraft:snowy_plains` place the feature, and new chunks of `minecraft:desert` do not

### Requirement: Biome builder
The builder SHALL read and change each part that `ModifiableBiomeInfo.BiomeInfo.Builder` of NeoForge has. The scenario "The parts of the builder" lists them. The server code SHALL use the changed values. Status: planned (task 6.28).

#### Scenario: The parts of the builder
- **WHEN** a modifier changes a part of the table
- **THEN** each reader of the table uses the new value

| Part | Values | Readers |
|:--|:--|:--|
| climate | precipitation, temperature, temperature modifier, downfall | rain and snow, freezing, the surface, clients |
| environment attributes | each vanilla attribute with its modifier | the attribute checks at a position, clients |
| special effects | water, foliage, dry foliage and grass colour, grass colour modifier | clients |
| generation settings | the feature list per step, the carver list | chunk generation |
| spawn settings | the spawn lists, the spawn costs | natural spawning |

#### Scenario: A colder biome
- **WHEN** a modifier sets the temperature of `minecraft:plains` to -0.5
- **THEN** it snows in plains, and water with sky access freezes there

#### Scenario: Another carver list
- **WHEN** a modifier removes each carver of `minecraft:plains`
- **THEN** new chunks whose carver biome is plains start no cave and no canyon there

### Requirement: Changed biomes on the client
The registry data SHALL hold the changed climate, attributes and effects of a modified biome, with the full content of the entry, on each connection. A biome without a change SHALL have the same registry data as without modifiers. Status: planned (task 6.28).

#### Scenario: A water colour
- **WHEN** a modifier sets the water colour of `minecraft:swamp` to red and a client joins
- **THEN** the entry `minecraft:swamp` of the registry data has that colour

### Requirement: Order of biome modifiers
The server SHALL run the phases in the order of `BiomeModifier.Phase`: `BEFORE_EVERYTHING`, `ADD`, `REMOVE`, `MODIFY`, `AFTER_EVERYTHING`. In a phase, the modifiers SHALL run in the order of their file path with the ending `.json`, then of the namespace. Status: planned (task 6.28).

#### Scenario: The order of two modifiers
- **WHEN** the modifiers `zmod:a_ores` and `amod:b_ores` add a feature to the same step of one biome
- **THEN** the feature of `zmod:a_ores` comes first in the list of the biome

### Requirement: Structure template palette keeps mod properties
A structure template SHALL keep the block properties of a mod block when it parses and when it saves. A template block of a mod SHALL place with its state. A rotation SHALL leave a property without a vanilla property kind unchanged. Status: planned (task 6.8).

#### Scenario: A mod block in a template
- **WHEN** a template palette holds a mod block with a property that has no vanilla property kind
- **THEN** placing the template gives the block that state

#### Scenario: Re-save
- **WHEN** the template saves again
- **THEN** the property is still in the palette

### Requirement: The last design pass
One design pass SHALL cover `add_carvers`, `carver_type`, `chunk_generator`, `biome_source` and `density_function_type`. The same pass SHALL cover mod biomes, mod structures, `structure_modifier` and `structure_modifier_serializers`. It SHALL decide between the engine change of option S1 and the source patch route. It SHALL decide the biome id width, the structure keys and the structure save keys. Status: planned (tasks 6.31 and 6.32).

#### Scenario: The decision
- **WHEN** the design pass ends
- **THEN** design.md records the route and the reason, and each row states `supported` with a test or `not supported` with the reason

#### Scenario: Unknown structure data
- **WHEN** a world holds a structure start of an absent mod
- **THEN** the world loads and the next save keeps the start

### Requirement: Server-only content and cost
World generation content SHALL be server-only. A `Display` connection and a `Real` connection SHALL receive no data of a mod feature. A modpack with no mod world generation content SHALL pay one check of the overlay tables in chunk generation. Status: planned (task 6.28).

#### Scenario: A client joins
- **WHEN** a client joins a modpack with mod features
- **THEN** the join succeeds and no packet holds a mod feature name

#### Scenario: The performance guardrail
- **WHEN** `cargo bench -p pumpkin-world` runs with no mod world generation content
- **THEN** `noise_generation` and `full_chunk_generation` show no significant regression
