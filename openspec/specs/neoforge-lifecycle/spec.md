# neoforge-lifecycle Specification

## Purpose

Defines how a ported mod is described, in which order its `init` and its lifecycle methods run, and how it finds itself and other mods. The lifecycle events of NeoForge are methods of the `NativeMod` trait with a default no-op. The server lifecycle events (`ServerAboutToStartEvent` and the others) are game bus events, so they are Pumpkin events that a mod registers with `ModInit::register_event`. `neoforge.mods.toml` is optional metadata.

## Requirements

### Requirement: Metadata is optional
A mod MAY return a `neoforge.mods.toml` text from `NativeMod::mods_toml()`, whose default is `None`. The host SHALL read it before any `init`, and SHALL take the mod's metadata and dependencies from the `[[mods]]` entry whose `modId` is the mod's `id`, or from the only entry, with the defaults of FancyModLoader 12.0.8 `ModInfo`. The trait methods `id`, `display_name` and `version` SHALL stay the fallback for a mod that returns `None`. Status: implemented (task 2.2, #103).

#### Scenario: Mod id
- **WHEN** a mod returns a `neoforge.mods.toml` with one entry with mod id `examplemod`
- **THEN** the mod is known as `examplemod` and `ModList::get_mod_container_by_id("examplemod")` returns its `ModInfo`

#### Scenario: Jar version
- **WHEN** the `[[mods]]` entry has the version `${file.jarVersion}`
- **THEN** the mod version is the `version` of the mod

#### Scenario: No mods.toml
- **WHEN** a mod returns `None` from `mods_toml`
- **THEN** the mod is known by its `id`, `display_name` and `version` methods

### Requirement: Licence key is required
A `neoforge.mods.toml` SHALL carry a non-blank `license` key, as FancyModLoader requires. A missing or blank `license` SHALL stop the server with an error that names the mod and the key. Status: implemented (task 2.2, #103, test `a_missing_or_blank_license_is_rejected`).

#### Scenario: Missing licence
- **WHEN** a mod returns a `neoforge.mods.toml` without a `license` key
- **THEN** the server refuses to start and the error names the mod and "Missing license"

### Requirement: Mod id charset and namespace
A mod that has a `neoforge.mods.toml` SHALL use the mod id pattern of FancyModLoader 12.0.8 `ModInfo.VALID_MODID`, `^(?=.{2,64}$)[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$`, and the server SHALL refuse to start with a mod whose id does not match. The registry namespace of a mod MAY differ from its mod id, through the `namespace` key, which follows `ModInfo.VALID_NAMESPACE`, `^[a-z][a-z0-9_.-]{1,63}$`. Status: implemented (task 2.2, #103).

#### Scenario: Bad id
- **WHEN** a mod with a `neoforge.mods.toml` has the mod id `My-Mod`
- **THEN** the server refuses to start and the error names the id

#### Scenario: Other namespace
- **WHEN** mod `examplemod` sets the namespace `example` in its `[[mods]]` entry
- **THEN** `ModList::get_mod_container_by_id("examplemod")` returns a `ModInfo` whose `namespace` is `example`, and the mod list still names the mod `examplemod`; the namespace is metadata, and each block, item, entity type or tag keeps the full name that its builder gets

### Requirement: Dependencies
A `required` dependency that is missing or outside its Maven version range SHALL stop the server with an error naming the dependency; an `optional` one that is present outside its range and an `incompatible` one that is present in its range SHALL do the same; a `discouraged` one that is present in its range SHALL log a warning; `CLIENT` dependencies SHALL be ignored, as in FancyModLoader 12.0.8 `ModSorter.verifyDependencyVersions`. Status: implemented (task 2.2, #103).

#### Scenario: Missing required mod
- **WHEN** a mod requires `geckolib` in `[4.0,5.0)` and no such mod is loaded
- **THEN** the server refuses to start and the error names `geckolib`

### Requirement: System mods
The mod list SHALL hold the system mods `minecraft`, with the Minecraft version of the server, and `neoforge`, with the NeoForge version that the server emulates, so a dependency on them resolves as on NeoForge. Status: implemented (task 2.2, #103).

#### Scenario: NeoForge dependency
- **WHEN** a mod requires `neoforge` in `[26.3.0.64-beta,)`
- **THEN** the mod loads and `is_loaded("neoforge")` is true

### Requirement: Init order
The host SHALL call the `init` of the mods in load order: a dependency with the ordering `BEFORE` loads the mod before the dependency, `AFTER` after it, as in FancyModLoader 12.0.8 `ModSorter.sort`. A dependency with the ordering `NONE` adds no constraint. The mod id SHALL break ties, where FML uses the discovery order. An ordering cycle SHALL stop the server with an error naming the mods of the cycle. Status: implemented (task 2.2, #103).

#### Scenario: Dependency first
- **WHEN** mod `alpha` declares a dependency on mod `zeta` with the ordering `AFTER`
- **THEN** the `init` of `zeta` runs before the `init` of `alpha`

#### Scenario: Id as tie-break
- **WHEN** mods `alpha` and `beta` have no ordering between them
- **THEN** the `init` of `alpha` runs before the `init` of `beta`

### Requirement: Lifecycle order
After the `init` of the last mod returns, and before the first tick, `init_mods` SHALL run these steps in this order, as NeoForge 26.4 `CommonModLoader.load` does: `RegisterEvent` for each backed registry; `EntityAttributeCreationEvent`, `EntityAttributeModificationEvent`, `RegisterSpawnPlacementsEvent` and `BlockEntityTypeAddBlocksEvent`; the load of the Local configs; `common_setup` and `dedicated_server_setup`; `RegisterCapabilitiesEvent`, the data map types and `ExtendPoiTypesEvent`; `inter_mod_enqueue`, `inter_mod_process` and `load_complete`; `RegisterPayloadHandlersEvent` and `AddPackFindersEvent`; the load of the Synced configs. Each step SHALL call every mod in load order before the next step starts. Status: implemented (task 2.2, #103).

#### Scenario: Setup after registration
- **WHEN** a mod registers a block in `init` and overrides the common setup method
- **THEN** the block is registered before the setup method runs

### Requirement: Dedicated server environment
`mod_list::dist()` SHALL return `Dist::DedicatedServer`, and handlers or entry points meant for the client dist SHALL never run. Status: implemented (task 2.2, #103).

#### Scenario: Licence gate
- **WHEN** a mod checks `mod_list::dist()` in its licence gate
- **THEN** it gets `Dist::DedicatedServer`

### Requirement: Mod list
The mod list API of `ironpumpkin-mods` (`ModList::get`, `is_loaded`, `get_mods`, `get_sorted_mods`, `size` and `get_mod_container_by_id`) SHALL describe every loaded native mod and the system mods, in load order, from before the first `init`. Status: implemented (task 2.2, #103).

#### Scenario: Optional integration
- **WHEN** a mod calls `is_loaded("jei")` and JEI is not a loaded mod
- **THEN** it gets false

### Requirement: Inter-mod messages
The inter-mod message queue of `ironpumpkin-mods` SHALL hold the messages that a mod sends with `InterModEnqueue::send` in its `inter_mod_enqueue` method, and the target SHALL receive them from `InterModProcess::get_messages` in its `inter_mod_process` method. A message to a mod that is not loaded SHALL be dropped and `send` SHALL return false, as `InterModComms.sendTo` does. Status: implemented (task 2.2, #103).

#### Scenario: Message delivered
- **WHEN** mod A sends an IMC message to mod B during its inter-mod enqueue method
- **THEN** the inter-mod process method of mod B lists that message

### Requirement: Built-in data packs
A pack that a mod ships with `NativeMod::data_pack` or adds in `NativeMod::add_pack_finders` SHALL load from the files that `include_data_pack!` embeds in the mod crate, as server data. The host SHALL place the mod packs above the vanilla data and below the data packs of the world, in the load order of the mods. Status: implemented (task 2.2, #103).

#### Scenario: Vanilla overrides pack
- **WHEN** a mod adds a data pack with a recipe that has the id of a vanilla recipe
- **THEN** the mod recipe replaces the vanilla recipe at the load, and a data pack of the world with the same id replaces the mod recipe
