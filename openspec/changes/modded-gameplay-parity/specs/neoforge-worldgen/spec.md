# Spec Delta

## Purpose

Lets a ported mod add world generation: features and placed features as JSON, mod feature types and placement modifier types, NeoForge biome modifiers and mod biome modifier types, mod biomes, carvers, structures, structure modifiers and dimensions with their generators.

## ADDED Requirements

### Requirement: Vanilla placement modifiers
World generation SHALL support the vanilla placement modifiers `cuboid`, `random_chance` and `randomly_selected`. Status: M4 wave 10 (#189), checked by task 6.25.

#### Scenario: A vanilla placement
- **WHEN** a placed feature uses one of these placement modifiers
- **THEN** the feature places as the decompiled vanilla 26.4.1 code does

### Requirement: Startup load
The server SHALL read the world generation files of the enabled data packs once, before the first world loads. These are the features, the placed features, the biomes, the carvers, the structures, the structure sets, the density functions, the noise settings, the dimensions, the biome modifiers and the structure modifiers. A data pack reload SHALL skip them. Status: planned (tasks 6.26, 6.28, 6.32, 6.51, 6.52, 6.54, 6.55 and 6.58).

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
A mod SHALL register a biome modifier type in a decoder registry. Its behaviour SHALL receive the biome, the phase and a builder of the biome. The built-in types SHALL use the same contract. Status: planned (task 6.28).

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
A structure template SHALL keep the block properties of a mod block when it parses and when it saves. A template block of a mod SHALL place with its state. Status: implemented (#135).

#### Scenario: A mod block in a template
- **WHEN** a template palette holds a mod block with a property that has no vanilla property kind
- **THEN** placing the template gives the block that state

#### Scenario: Re-save
- **WHEN** the template saves again
- **THEN** the property is still in the palette

### Requirement: The last design pass
One design pass SHALL cover `add_carvers`, `carver_type`, `chunk_generator`, `biome_source` and `density_function_type`. The same pass SHALL cover mod biomes, mod structures, mod dimensions, `structure_modifier` and `structure_modifier_serializers`. design.md SHALL give the route per row with its reason: the engine change for every row. It SHALL give the biome id width, the structure keys and the structure save keys. Status: decided (task 6.31), planned (tasks 6.32 and 6.51 to 6.59).

#### Scenario: The decision
- **WHEN** the design pass ends
- **THEN** design.md records the route, the reason, the demand and the task of each row

#### Scenario: Unknown structure data
- **WHEN** a world holds a structure start of an absent mod
- **THEN** the world loads and the next save keeps the start

### Requirement: Vanilla content of a data pack
A data pack file that replaces a `minecraft` feature or placed feature SHALL replace the generated value. A data pack file that replaces a `minecraft` biome, carver, structure, structure set, density function or noise settings entry SHALL NOT change the generation, and the server SHALL log its id once. A replaced biome file SHALL still go to the clients in the registry data. Status: planned (tasks 6.32 and 6.59).

#### Scenario: A replaced feature
- **WHEN** a mod data pack has the file `data/minecraft/worldgen/feature/amethyst_geode.json` with another block
- **THEN** new chunks place the geode with that block, at the index and with the seed of the vanilla geode

#### Scenario: A replaced biome file
- **WHEN** a data pack has the file `data/minecraft/worldgen/biome/plains.json` without features
- **THEN** new plains chunks have the vanilla features, and the log names `minecraft:plains` once

### Requirement: Mod biomes
A mod SHALL register a biome as the 26.4.1 JSON of `worldgen/biome`, in a data pack or as a JSON value in code. The server SHALL use its climate, attributes, features, carvers, spawns and spawn costs as those of a vanilla biome. Biome modifiers and biome tags SHALL accept mod biomes. Status: planned (task 6.32).

#### Scenario: A flat world with a mod biome
- **WHEN** a dimension has the biome `examplemod:crystal_plains`, which has a placed feature and a spawn list
- **THEN** new chunks have that biome and that feature, and its mobs spawn there

#### Scenario: A biome tag
- **WHEN** the tag `minecraft:is_forest` of a data pack names `examplemod:glowing_forest`
- **THEN** a tag check on that biome answers true

#### Scenario: An equal path
- **WHEN** a mod registers `examplemod:swamp` and an operator runs `/locate biome examplemod:swamp`
- **THEN** the command searches for the mod biome and does not report `minecraft:swamp`

### Requirement: Biome ids
A mod biome SHALL have the id of its position in the biome registry of the clients: the vanilla ids first, then the mod biomes in name order. The ids SHALL fit in 8 bits. The start SHALL fail with an error that gives the number of biomes when they do not. A reload SHALL NOT move an id. A save SHALL hold the full name of the biome. Status: planned (task 6.32).

#### Scenario: The ids of the client
- **WHEN** a client joins a server with two mod biomes
- **THEN** the id of each biome in a chunk packet is its position in the registry data that the client received

#### Scenario: Too many biomes
- **WHEN** the packs have 189 mod biomes next to the 68 vanilla biomes
- **THEN** the server does not start, and the error gives the number 257

#### Scenario: A new mod
- **WHEN** a second mod adds a biome that comes first in name order
- **THEN** the saved chunks keep their biomes

### Requirement: Mod biomes on the client
Each connection SHALL receive the entry of each mod biome and of each mod dimension type in the registry data. For a `Display` connection, the entry SHALL leave out an attribute that names a mod sound event or a mod particle. Status: planned (task 6.32).

#### Scenario: A vanilla client
- **WHEN** a vanilla client joins and enters a chunk with a mod biome whose music is a mod sound event
- **THEN** the client stays connected and shows the colours of the biome

### Requirement: Biomes of an absent mod
A chunk with a namespaced biome that the server does not know SHALL NOT load and SHALL NOT generate again. Its saved bytes SHALL stay. Status: implemented for data pack biomes, checked for mod biomes by task 6.32.

#### Scenario: A mod that returns
- **WHEN** a world starts without the mod of a saved biome, a player goes to that chunk, and the next start has the mod again
- **THEN** the chunk has the blocks and the biomes that it had before

### Requirement: Carver lists per biome
Chunk generation SHALL take the carvers of each source chunk from the biome at its first block column at y 0, after the biome modifiers. The seed of a carver SHALL be the world seed plus its position in that list. The built-in biome modifier types SHALL include `neoforge:add_carvers` and `neoforge:remove_carvers`. A dimension whose biomes have equal lists SHALL NOT sample a biome for the carvers. Status: planned (task 6.51).

#### Scenario: A carver in one biome
- **WHEN** a biome modifier adds a carver to `minecraft:desert`
- **THEN** in new chunks the carver starts only in source chunks whose carver biome is desert, and its tunnels can reach other biomes

#### Scenario: Equal lists
- **WHEN** no biome modifier changes a carver list
- **THEN** the overworld uses one list for each chunk

### Requirement: Mod carvers
A mod SHALL register a carver as the JSON of `worldgen/carver`, of the types `minecraft:cave` and `minecraft:canyon` or of a mod type. A mod SHALL register a carver type in a decoder registry. Its behaviour SHALL decide if a source chunk starts the carver, and SHALL write into the carving mask. Status: planned (task 6.51).

#### Scenario: A mod carver type
- **WHEN** a mod registers the type `examplemod:tube`, and a biome of a dimension names a carver of that type
- **THEN** new chunks of the dimension have the tubes, also across chunk borders

### Requirement: Mod structures
A mod SHALL register a structure of the type `minecraft:jigsaw` and a structure set with `minecraft:random_spread` as the 26.4.1 JSON. The structure SHALL generate, and `/locate`, `/place`, structure tags and spawn overrides SHALL accept it. Status: planned (task 6.55).

#### Scenario: A mod jigsaw structure
- **WHEN** a mod data pack has a jigsaw structure, its set and its template pools
- **THEN** new chunks have the structure at the positions that the salt and the spacing of the set give, and `/locate structure examplemod:tower` finds it

#### Scenario: Biomes as a list
- **WHEN** the field `biomes` of a structure is a list with one vanilla and one mod biome
- **THEN** the structure starts in these two biomes only

### Requirement: Structure order
The structures of a generation step SHALL run in the order of their file path with the ending `.json`, then of the namespace, vanilla and mod structures together. The index in that order SHALL seed the random of the pieces. The position and the layout of a vanilla structure SHALL NOT depend on the mods. Status: planned (task 6.55).

#### Scenario: A moved index
- **WHEN** a mod structure comes before `minecraft:igloo` in its step
- **THEN** the igloos of new chunks have the same positions and pieces, and the seed of the next index

#### Scenario: No mod structure
- **WHEN** no mod adds or changes a structure
- **THEN** each structure has its vanilla index

### Requirement: Structure save keys
A chunk SHALL save the structure starts and the references under the full name of the structure, and each piece under the full name of its piece type. An unknown name SHALL stay in the save, inactive and unchanged. Status: planned (task 6.55).

#### Scenario: A structure with the path of a vanilla one
- **WHEN** a chunk has a start of `examplemod:igloo`
- **THEN** the save has the key `examplemod:igloo`, and the loaded chunk has no start of `minecraft:igloo`

#### Scenario: A mod that returns
- **WHEN** a world saves a mod structure start, runs and saves without the mod, and starts with the mod again
- **THEN** the start and its references are active, with the same box and pieces in the save

### Requirement: Mod structure types
A mod SHALL register a structure type in a decoder registry. Its behaviour SHALL receive the seed, the chunk position, a random, the terrain heights and the biome check, and SHALL return the start position with the pieces, or nothing. The server SHALL be able to compute a start again from the seed. Status: planned (task 6.56).

#### Scenario: A mod structure type
- **WHEN** a mod registers the type `examplemod:arena` and a structure of that type
- **THEN** new chunks have the arena, complete across its chunk borders

#### Scenario: A restart in the middle
- **WHEN** the server restarts after one of four chunks of the arena is generated
- **THEN** the other three chunks complete the same arena

### Requirement: Mod structure pieces
A mod SHALL register a structure piece type. A piece SHALL have a box, SHALL place its blocks in each chunk that the box touches, and SHALL add its own data to the save. Status: planned (task 6.56).

#### Scenario: The save of a piece
- **WHEN** a chunk with a start of a mod piece type saves
- **THEN** the entry in `Children` has the full name of the piece type, the box and the data of the mod

### Requirement: Mod structure placements
A mod SHALL register a structure placement type in a decoder registry. Its behaviour SHALL answer if a chunk is a candidate. The frequency, the salt and the exclusion zone SHALL work as for a vanilla placement. Status: planned (task 6.56).

#### Scenario: One chunk only
- **WHEN** a set has a mod placement that answers true for the chunk 0, 0 only
- **THEN** the structure generates once in the dimension, and the chunks around it hold its references

### Requirement: Mod processors and pool elements
A mod SHALL register a structure processor type and a structure pool element type in decoder registries. A processor list and a template pool SHALL accept them. Status: planned (task 6.57).

#### Scenario: A mod processor
- **WHEN** a template pool names a processor list with a mod processor that replaces stone with a mod block
- **THEN** the placed structure has the mod block in the place of each stone

#### Scenario: A mod pool element
- **WHEN** a template pool has an element of a mod type
- **THEN** the jigsaw layout uses its size and its jigsaw blocks, and the element places its blocks

### Requirement: Structure modifiers
The server SHALL apply the NeoForge structure modifiers `neoforge:add_spawns`, `neoforge:remove_spawns` and `neoforge:clear_spawns` to vanilla and mod structures, after the biome modifiers. The phases and the order in a phase SHALL be those of the biome modifiers. A modifier SHALL pass the conditions of `neoforge-data-conditions`. Status: planned (task 6.58).

#### Scenario: Add a spawn
- **WHEN** a structure modifier adds a monster spawn to `minecraft:pillager_outpost`
- **THEN** that monster can spawn inside the bounds of the spawn override of new and existing outposts

#### Scenario: A new spawn override
- **WHEN** a structure modifier adds a spawn to a structure without an override for that category
- **THEN** the override applies inside the pieces of the structure

### Requirement: Structure modifier types
A mod SHALL register a structure modifier type in a decoder registry. Its behaviour SHALL receive the structure, the phase and a builder with the biomes, the spawn overrides, the generation step and the terrain adaptation. The built-in types SHALL use the same contract. Status: planned (task 6.58).

#### Scenario: Another biome list
- **WHEN** a mod modifier sets the biomes of `minecraft:igloo` to `minecraft:desert`
- **THEN** igloos start in deserts of new chunks and `/locate` finds them there

### Requirement: Mod dimensions
A mod SHALL add a dimension and a dimension type as the 26.4.1 JSON of `dimension` and `dimension_type`. The server SHALL open each mod dimension at the start. The file of a pack SHALL win over the saved dimension of the same name. An unknown generator type, biome source, biome or noise settings name SHALL keep the dimension closed, with an error in the log. Status: planned (task 6.52).

#### Scenario: A flat mod dimension
- **WHEN** a mod data pack has the dimension `examplemod:pocket` of the type `minecraft:flat` with a mod biome
- **THEN** a player can teleport into it, and its chunks save in `dimensions/examplemod/pocket`

#### Scenario: An unknown generator
- **WHEN** a dimension file names a generator type that no mod registers
- **THEN** the server starts without that dimension, logs its name and the cause, and writes no chunk of it

### Requirement: Dimension identity
Two dimensions with one dimension type SHALL be different dimensions for each check of the server. The login and the respawn packets SHALL hold the network id of the dimension type and the name of the dimension. Status: planned (task 6.52).

#### Scenario: Two dimensions of one type
- **WHEN** a villager has a job site in `examplemod:pocket_a` and is in `examplemod:pocket_b` at the same position, and both have the type `examplemod:pocket`
- **THEN** the villager does not use that job site

### Requirement: Dimensions at run time
A mod SHALL create a dimension while the server runs. The server SHALL save it in `world_gen_settings.dat` before its first chunk generates, and SHALL open it at the next start. Status: planned (task 6.52).

#### Scenario: A dimension per team
- **WHEN** a mod creates `examplemod:team_1`, a player builds there and the server restarts
- **THEN** the dimension opens with the same generator, the same seed and the same blocks

### Requirement: Dimensions of an absent mod
The server SHALL NOT open a saved dimension whose mod is absent. Its folder and its entry in `world_gen_settings.dat` SHALL stay unchanged. Status: planned (task 6.52).

#### Scenario: A mod that returns
- **WHEN** a world runs and saves without the mod of a dimension, and then starts with the mod again
- **THEN** the dimension opens with its saved chunks

### Requirement: Mod chunk generators
A mod SHALL register a chunk generator type in a decoder registry. The generator SHALL run the generation stages of the chunks of its dimension. Status: planned (task 6.53).

#### Scenario: A void generator
- **WHEN** a dimension names a mod generator that places one platform in the chunk 0, 0
- **THEN** that chunk has the platform and each other chunk is empty

### Requirement: Mod biome sources
A mod SHALL register a biome source type in a decoder registry. It SHALL give its possible biomes in a fixed order and the biome at a position. The feature order of the dimension SHALL use that order. Status: planned (task 6.53).

#### Scenario: A mod biome source
- **WHEN** a dimension of the type `minecraft:noise` names a mod biome source with two biomes
- **THEN** its chunks have these two biomes at the positions that the source gives, with their features and carvers

### Requirement: Noise settings and density functions
The server SHALL read noise settings with their router and material rule, and density functions, from the 26.4.1 JSON of a mod data pack. A file with an unknown noise, density function type or material rule type SHALL be skipped with a log line that names its id. Status: planned (task 6.54).

#### Scenario: Mod noise settings
- **WHEN** a dimension names `examplemod:hills`, whose file has another sea level and default block than the overworld
- **THEN** its chunks have that sea level, that block and the terrain of its router

#### Scenario: The reader against the generated values
- **WHEN** the test reads the vanilla noise settings files at run time
- **THEN** each router gives the same bits as the generated router at each sampled position

### Requirement: Mod density functions
A mod SHALL register a density function type in a decoder registry. Its behaviour SHALL give the minimum, the maximum and the value at a position, and SHALL read its input functions. Status: planned (task 6.54).

#### Scenario: A mod density function
- **WHEN** the router of a mod names a density function of a mod type with one vanilla input
- **THEN** the terrain follows the values of the mod function

### Requirement: Generation without mods
A server without mod world generation content SHALL generate the same chunks as before the tasks of the last design pass, and at the same speed. Status: planned (tasks 6.32, 6.51 to 6.59).

#### Scenario: The output
- **WHEN** the tests `stage_parity_hashes`, `nether_stage_parity_hashes`, `end_stage_parity_hashes` and `overworld_density_fingerprint_is_stable` run after a task
- **THEN** they pass with the expected values that they had before it

#### Scenario: The speed
- **WHEN** `cargo bench -p pumpkin-world` runs on the base commit and on the branch of a task
- **THEN** the benches of `chunk_gen.rs` show no significant regression

### Requirement: Server-only content and cost
A `Display` connection and a `Real` connection SHALL receive no data of a mod feature, carver, structure, density function, noise settings entry or generator. The mod biomes and the mod dimension types are registry data of the client and follow the requirement "Mod biomes on the client". A modpack with no mod world generation content SHALL pay one check of the overlay tables in chunk generation. Status: planned (task 6.28).

#### Scenario: A client joins
- **WHEN** a client joins a modpack with mod features
- **THEN** the join succeeds and no packet holds a mod feature name

#### Scenario: The performance guardrail
- **WHEN** `cargo bench -p pumpkin-world` runs with no mod world generation content
- **THEN** `noise_generation` and `full_chunk_generation` show no significant regression
