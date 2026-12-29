# Tasks

Each item mirrors one GitHub issue of this repository. Items without an issue number get one when the wave that implements them is planned.

Milestones named below: M1 Native mod channel, M2 Content registry, M3 NeoForge handshake and registry sync, M4 Native API with NeoForge semantics, M5 Modded gameplay parity.

## 1. Inventories and contract

- [x] 1.1 Complete inventory of the NeoForge 26.3.x API surface as the M4 contract (#34); verify: design.md lists every family with counts, every row has a side and a status, `openspec validate --all` passes
- [x] 1.2 Scan the reference modpack (FTB StoneBlock 4) for the NeoForge and Minecraft classes its mods use (#46); verify: `modpack-usage.md` in this change folder
- [x] 1.3 Mapping table of the NeoForge API to its counterparts (#36); verify: `mapping-table.md` in this change folder, every server-side inventory row has a counterpart or a reason
- [x] 1.4 Update the contract against the modpack scan (#49): mods column and gap verdicts in `mapping-table.md`, the event propagation and one event pipeline requirements, the task order; verify: `openspec validate neoforge-shaped-plugin-api --strict`
- [x] 1.5 Native channel proposal and design (#50): the section "Native channel" of design.md, the spec `neoforge-native-channel`, this task order; verify: `openspec validate neoforge-shaped-plugin-api --strict`, `openspec validate --all`, `uvx typos` on this change folder
- [x] 1.6 Method-level mixin target scan of the reference modpack (#51), the demand by target method; verify: the mixin targets by method in `modpack-usage.md`, `openspec validate --all`
- [x] 1.7 Two native primitives (#53, landed `b83ce68e5`): the native API and compile-time source patches in the section "Native channel" of design.md, the spec `neoforge-native-channel`, the mapping table verdicts, the README and `openspec/config.yaml`; verify: `openspec validate neoforge-shaped-plugin-api --strict`, `openspec validate --all`, `uvx typos` on the changed files

## 2. Native channel

The two primitives, in order: the native API `ironpumpkin-mods`, which takes the semantics and the catalogue of NeoForge in Pumpkin shape, and the source patches that the modpack build applies. The NeoForge events are Pumpkin events with the NeoForge names, fire sites, fields and cancel and result rules. The foundation (2.1) runs first because every later task tests through a mod linked into an example pack binary. The family tasks (2.2 to 2.18, then 2.25) are ordered by the number of reference modpack mods that need their largest row (in brackets, from `mapping-table.md`), except that a task follows the task it builds on. Each family task implements its delta spec for native mods as modules of `ironpumpkin-mods` and as Pumpkin events.

Every event task has the performance guardrail as a verification line: no evident impact on Pumpkin performance. A fire site checks for registered handlers before it builds the event. `cargo bench -p pumpkin-world` (`noise_generation`, `full_chunk_generation`) and the dispatch bench with zero listeners show no regression outside the bench noise.

### 2.1 Foundation

- [x] 2.1.1 `pumpkin` library entry point and native mod registration (#52): `pumpkin::run()`, `ironpumpkin-mods` with `NativeMod` and `register_mod!` over `inventory`, an example mod and the example modpack workspace `examples/modpack`; verify: the example pack boots and logs its mod, `cargo test -p ironpumpkin-mods`
- [x] 2.1.2 Patch application in the modpack blueprint build (#54, landed `a9131abe9`, narrowed by `316f16246` to the server crates that the binary links; follows 2.1.1): `modpack.toml`, the build tool that checks out IronPumpkin at the pinned commit and applies the source patches of the mods as design.md says, and the GitHub Action that builds the binaries per pack; verify: the patch scenarios of `neoforge-native-channel`, the example pack builds and boots from the blueprint

### 2.2 to 2.18 and 2.25 NeoForge families

- [x] 2.2 `lifecycle` (#103; 411 mods, `@Mod`): the FML lifecycle events as `NativeMod` methods with a default no-op, called by `init_mods` in NeoForge order after the last `init`; `neoforge.mods.toml` optional through `NativeMod::mods_toml() -> Option<&'static str>`, with the trait methods as the fallback; the FML mod id pattern `^(?=.{2,64}$)[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$` for a mod with a mods.toml, which also needs a non-blank `license`; `init` in dependency order with the mod id as tie-break; the mod list API (`is_loaded`, `get_mods`, sorted mods, container by id); the IMC queue; pack finders and reload listeners; verify: the `neoforge-lifecycle` scenarios as tests
- [x] 2.3 `event-bus` core with the server, tick and root package events (slice 1 landed with #102 and slice 2 with #111: `ServerAboutToStartEvent`, `StatAwardEvent` with `value`, `PotionBrewEvent.Post`, `GrindstoneEvent.OnTakeItem` and the enchanting events outside the screen-handler lock; the rows that need a new hook stay open, such as `VanillaGameEvent`, `CommandEvent`, `PlayerBrewedPotionEvent` and the per-entity tick events; 263 mods, `IEventBus#addListener`): `PluginManager::fire_dyn` honours `EventPriority` (blocking handlers sorted by priority, then non-blocking handlers), the criterion bench of event dispatch with zero listeners in `pumpkin-core`, and the events of `event`, `event.server`, `event.tick`, `event.brewing`, `event.enchanting` and the other packages as Pumpkin events (one event per fire site: a Pumpkin event that exists gets the missing fields, a new struct with the NeoForge name exists only where Pumpkin has none), with write-back, cancellation and results; verify: the `neoforge-event-bus` scenarios, one test per supported event row of these packages in `mapping-table.md`, the cancel and write-back tests of this family, the priority test, and the performance guardrail
- [x] 2.4 (#121) One event pipeline (follows 2.3): the world mutators that a mod calls through `ironpumpkin-mods` (the `World` and entity methods; table "Mutators and their events" of `design.md`) fire the Pumpkin events of the vanilla action, with projectile causes resolved to their owner; verify: a v0.2 plugin sees and cancels each mutation that a player or an entity causes, including a mod projectile that breaks a block, a cause-less `World::set_block_state` fires no event, and the performance guardrail
- [x] 2.5 `registration` (#109; 224 mods, `DeferredHolder`): the M2 builders are the API (`ModInit::register_block`, `register_item`, `register_entity_type` and `register_tag` with `content::BlockBuilder` and the other builders, backed by `crates/pumpkin-data/src/dynamic.rs`) for blocks, items and entity types; entries apply at init and bind at the single freeze, and lookups after the freeze go through the frozen tables (`ironpumpkin_mods::registry`); `RegistryError::RegistryFrozen` and `RegistryError::Duplicate` are the errors; mod behaviours as `BlockBehaviour` and `ItemBehaviour` implementations that the builders take with `.behaviour(..)`; the vanilla `display` entry as the one IronPumpkin-only extension, documented as such; `creative_mode_tab` accepted and ignored; `RegisterEvent` as a Pumpkin event once per backed registry; the other registration events and the behaviour by type are task 2.25; verify: the `neoforge-registration` scenarios of these requirements, a boot test that registers and places a block
- [x] 2.6 (#123) Data component types, sound events, mob effects and attributes (247 mods, `DataComponentType`; follows 2.5): back the four registries and the `data-components`, `mob-effects` and `entity-attributes` modules of `ironpumpkin-mods`, and the NeoForge attributes `neoforge:swim_speed` and `neoforge:creative_flight`; verify: the task 2.6 scenarios of `neoforge-registration`
- [x] 2.7 (#153) `capabilities` (189 mods, the `transfer` packages): the `capabilities` module of `ironpumpkin-mods` with capability keys, mod providers, lookups and caches, Pumpkin inventories as item providers, fluid and energy handlers and transactions; verify: the `neoforge-capabilities` scenarios
- [x] 2.8 `mod-config` (#104; 182 mods, `ModConfigSpec`): a Rust TOML config spec in `ironpumpkin-mods` (a builder with comments, sections, typed values with ranges, enums and lists; correction; write with comments; `get`, `set` and `save`; reload by polling every N ticks; no new dependency) with the types Local, Synced and Startup in `config/<modid>-<type>.toml`; the Synced type feeds the `neoforge:config_file` sync of M3 through a live source that the `SyncConfig` configuration task reads, so a reloaded synced file reaches the next client; Startup configs load before registration; loading and reloading are `NativeMod` methods or Pumpkin events; verify: the `neoforge-mod-config` scenarios
- [x] 2.9 (#154) `menus` (176 mods, `AbstractContainerMenu`; follows 2.5 and 2.7): open menus of vanilla menu types over the Pumpkin screen handlers, slots over the four slot sources, data slots and the menu callbacks; mod menu types wait for M5 `advanced_open_screen`; verify: the `neoforge-menus` scenarios
- [x] 2.10 `shapes` (#155; 170 mods, `VoxelShape`): shape reads and collision tests over the generated block shapes, and the declared shapes of mod blocks in Pumpkin collision; verify: the `neoforge-shapes` scenarios
- [x] 2.11 `network` (#116; 170 mods, `RegisterPayloadHandlersEvent`): payload registration per channel in `ironpumpkin-mods` over the M3 negotiation (`NegotiatedState`, `NetworkRegistry::register`), per-channel dispatch, send-to-player, send-to-all and send-to-dimension helpers, the payload context, and mod configuration tasks as a dynamic variant of `ConfigurationTask` (`ConfigurationTask::Mod { index, task_type }`) with an unexpected-reply kick that knows the mod channels; verify: the `neoforge-network` scenarios with `tools/pumpkin-neoforge-client`
- [x] 2.12 `event-bus` player events (#112; 96 mods, `PlayerEvent`; `event.entity.player`): the player events as Pumpkin events; verify: one test per supported row of the package, the cancel and write-back tests of this family, and the performance guardrail
- [x] 2.13 (#120) `event-bus` level and block events (65 mods, `BlockEvent`; `event.level`, `event.level.block`): the level and block events as Pumpkin events, with the missing `BreakBlockEvent` fields added to `BlockBreakEvent`; verify: one test per supported row of these packages, the cancel and write-back tests of this family, the cross-mod `break-block-event` scenario of `neoforge-event-bus`, and the performance guardrail
- [x] 2.14 (#168) `attachments` (57 mods, `IAttachmentHolder#getData`; also the `@Unique` state of mixins): attachment storage, saving, copy on death and `neoforge:sync_attachments` (owner decision of 2026-11-23: the storage is part of M4); verify: the `neoforge-attachments` scenarios
- [x] 2.15 (#137, #138) `event-bus` entity, living and item entity events (49 mods, `EntityJoinLevelEvent`; `event.entity`, `event.entity.living`, `event.entity.item`), with an entity tick event per entity, as on NeoForge, behind the handler check; verify: one test per supported row of these packages, the cancel and write-back tests of this family, and the performance guardrail
  - The living entity events (#137) and the entity, mob and spawn events (#138, with `EntityJoinLevelEvent` on a chunk load and for riders, and the invulnerability check of non-living entities) are supported with their WIT v0.2 records. `LivingEquipmentChangeEvent`, `CanContinueSleepingEvent` and `XpOrbTargetingEvent` landed with #181.
- [x] 2.16 (#166) `loot` (29 mods, `IGlobalLootModifier`): global loot modifier types, the loader of the `data/<namespace>/loot_modifiers/` files (NeoForge 26.3 layout: one file per modifier, no list file) and the built-in `neoforge:add_table` and `neoforge:loot_table_id`; verify: the `neoforge-loot` scenarios
- [x] 2.17 (#167) `data-maps` (27 mods, `DataMapType`): data map registration, the data map loader, mergers, removers and sync (owner decision of 2026-11-23: the loader is part of M4); verify: the `neoforge-data-maps` scenarios
- [x] 2.18 Cross-channel dispatch check (#152) (follows 2.13 and 2.15, which wire the block, entity and damage events): v0.2 Wasm plugins and native mods share the one Pumpkin dispatch for every event of the table "Mutators and their events"; verify: all "One event pipeline" and "One dispatch" scenarios of `neoforge-event-bus`, in both directions (a v0.2 plugin cancels and a native mod observes, a native mod cancels and a v0.2 plugin observes)
- [x] 2.25 (#122) `registration` events and behaviour by type (follows 2.5; `DeferredHolder`): the NeoForge events `EntityAttributeCreationEvent`, `EntityAttributeModificationEvent`, `RegisterSpawnPlacementsEvent`, `BlockEntityTypeAddBlocksEvent` and `ExtendPoiTypesEvent` as `NativeMod` methods that receive a registration handle; behaviour by type: a custom block without its own `BlockBehaviour` runs the Pumpkin behaviour of the `minecraft:block_type` id in its definition, and a custom item without its own `ItemBehaviour` runs the Pumpkin item behaviour it names; verify: the "Registration events" and "Behaviour by type" scenarios of `neoforge-registration`

### 2.19 to 2.23 Parity, porting guide, play state, branding and table sync

- [x] 2.19 Differential parity harness (slice 1 landed with #105, slice 2 with #117 over 2.21): a Java probe mod on a real NeoForge 26.3.0.64-beta dedicated server and a Rust probe native mod on IronPumpkin subscribe to the same events and write a normalized trace (event name, ordinal and stable fields, no timestamps); a scripted client performs the same actions on both servers; `tools/parity-probe/diff.py` reports the differences. Slice 1 covers the events that fire before play with the headless client `tools/pumpkin-neoforge-client` in the configuration phase: lifecycle, `RegisterEvent`, config loading and the configuration-phase payload events. Login, logout and every play event need the play state in that tool (2.21) and come with slice 2; verify: `diff.py` reports for slice 1 the 16 events of the Java trace in the NeoForge order with the same fields and 4 `extra` `RegisterEvent` lines (`minecraft:attribute`, `minecraft:data_component_type`, `minecraft:sound_event`, `minecraft:mob_effect`) that the Java probe does not trace, and a changed field in the Rust probe makes it report one more; for slice 2, `diff.py --slice2` attributes each event to a script step and reports 0 differences in `tools/parity-probe/captures/ironpumpkin/diff-slice2.txt`, and the `hold` step grants no advancement because `story/mine_stone` tests `#minecraft:stone_tool_materials`; each slice 1 difference has its cause in `tools/parity-probe/README.md`
- [x] 2.20 (#169) Porting guide (first pages landed with #106; the player events are in `events.md` since #112; the network page `network.md` landed with #116; the level and entity event pages follow their tasks): the folder `docs/porting-from-neoforge/`, modelled on the Pumpkin guide "Migrating from Bukkit" (<https://docs.pumpkinmc.org/plugin-dev/migrating-from-bukkit/>, sources in `Pumpkin-MC/Pumpkin-Docs`, `docs/en/plugin-dev/migrating-from-bukkit/`). `index.md` has a concept table (NeoForge against IronPumpkin: language and binary, mod descriptor, lifecycle hooks, event bus, registration, config, network, mixins and reflection, build and distribution) and links to the topic pages. Each topic page has the same skeleton: a two-paragraph intro, a "Key Differences" table, a "Code Comparison" with the NeoForge Java snippet and the IronPumpkin Rust snippet side by side, and a "Do and don't" list. The topics are: mod setup and build (`neoforge.mods.toml`, the pack blueprint in `blueprint/`, the template repository `EdenNetworkItalia/ironpumpkin-pack-template`, `cargo xtask check` and `cargo xtask build`, the licence rules); registration (`DeferredRegister` to the `ModInit::register_*` builders); events (`@SubscribeEvent` to `ModInit::register_event` with NeoForge semantics, blocking and non-blocking handlers, priority, cancel); config (`ModConfigSpec` to the TOML spec and the synced type); network payloads (`PayloadRegistrar` to the channel registration over the M3 negotiation); mixins, reflection and access transformers (to source patches: when a patch is allowed, the justification file, the binding to one commit); and a page that lists what is unsupported, with `mapping-table.md` as the lookup. The Rust snippet of each page compiles against the current `ironpumpkin-mods`. A page for an API that does not exist yet is written when its task lands, and the index marks it "planned". The guide is grounded in the WITS port (`EdenNetworkItalia/ironpumpkin-pack-test`) and grows with every wave; verify: a reader follows the guide from the template repository to a booting pack binary, the Rust snippets compile, `uvx typos` on the folder, and each wave review checks the pages of the families that the wave lands
- [x] 2.21 Play state in the headless client (#110) (`tools/pumpkin-neoforge-client`): join the world, perform scripted actions (chat, block break and place, item use, movement) and record the clientbound packets, so the parity harness (2.19) can compare player, level and entity events; verify: the client joins an IronPumpkin server and a NeoForge 26.3.0.64-beta server, performs one scripted action, and records the packets of both
- [x] 2.22 IronPumpkin branding (#101): the console banner and the support links in `crates/pumpkin/src/main.rs` (`print_support_links_and_warning`: drop the Pumpkin Discord and the donate line; keep a Discord line for `https://discord.eden.network` (the EdenNetwork Discord), the website `https://eden.network` and an issues link to `https://github.com/EdenNetworkItalia/IronPumpkin/issues`); the `/pumpkin` command in `crates/pumpkin-core/src/command/commands/pumpkin.rs` (remove the `[Donate]` button and the donators fetch from `market.pumpkinmc.org`; point the GitHub and website links to IronPumpkin and `https://eden.network`; keep a Discord link to `https://discord.eden.network`; name IronPumpkin; keep the Pumpkin credit line); the startup "Pumpkin" strings; the telemetry default (`crates/pumpkin-config/src/telemetry.rs` sends a heartbeat to `market.pumpkinmc.org` with `server_type: "pumpkin"` by default: default off); and the server brand sent to clients; verify: the boot log shows the IronPumpkin banner with the Discord, website and issues links only, `/pumpkin` in the headless client output has no donate link, `cargo test -p pumpkin-core` passes, and the changes stay limited to those files so the upstream merge cost stays bounded
- [x] 2.23 Mapping table status sync (#107): a script under `tools/` reads the Status column of every inventory row of design.md and writes the Status column and the Coverage table of `mapping-table.md` from it, so the two files agree (after a run, the table and design.md both hold 161 supported, 574 planned and 148 not supported rows; design.md also holds 210 client-only rows that the table does not list); verify: the script runs twice with no second diff, the Coverage table equals the design.md summary, `uvx typos` on both files
- [x] 2.24 Template and blueprint pin (#113): `blueprint/modpack.toml` and the template repository `EdenNetworkItalia/ironpumpkin-pack-template` pin the same IronPumpkin commit at or after the wave 1 landing, a pack from the template builds and boots with no manual pin change, the guide drops the "pin a newer commit" step; verify: the boot banner of a pack built from the template, `typos`
- [x] 2.26 (#124) `PlayerInteractEvent` fields like NeoForge (follows 2.19 slice 2): hand, face, item, action and use phase on the left click block, right click block, right click item and use item on block events, `use_block` / `use_item` denials and the cancellation result honoured as `CommonHooks` does; verify: one test per event at the fire site, the denial tests, and the slice 2 capture re-recorded with the two "fields" rows closed
- [x] 2.27 (#131) The events and fields of tasks 2.13 and 2.26 for v0.2 Wasm plugins (follows 2.13, 2.4 and 2.26): the WIT v0.2 records of the new events in `neoforge-events.wit` and the new fields of the existing records, the conversions and write-back of the settable fields in `pumpkin-wasm-host`, and the cost of a Wasm listener on the tick events; verify: one v0.2 test per event in `crates/pumpkin-wasm-host/tests`, `World::place_block` by an entity in both directions, `cargo bench -p pumpkin-wasm-host --bench tick_events` recorded in design.md
- [x] 2.28 (#136) The events of tasks 2.3 and 2.12 for v0.2 Wasm plugins (follows 2.27): the player events of #112, `PotionBrewEventPost`, `PlayerEnchantItemEvent`, `GrindstoneEventOnTakeItem`, `LevelTickEventPre` and `LevelTickEventPost` as WIT v0.2 records in `neoforge-events.wit`, with the settable fields written back and the others kept by the host; the server lifecycle, registration and network events stay native-only because they fire before the Wasm plugins load or have no Wasm use; verify: a v0.2 round trip per event in `crates/pumpkin-wasm-host/tests` that asserts an empty resource table, the routing test of the new `EventType`s, and the level tick cost with no handler
- [x] 2.29 (#165) Mod data packs (follows 2.1.1; 2.16 and 2.17 read their files through it): a native mod ships the `data/` files of its crate, embedded in the pack binary, and they load as mod resources in mod load order, in the position NeoForge gives them relative to the vanilla pack and the world data packs, through the existing loaders of `DatapackManager`; verify: a test mod ships a loot table or a tag and the server sees it, and the override order against a world data pack

### 2.30 to 2.35 M4 close

- [x] 2.30 (#170) Data map consumers (follows 2.17): the vanilla behaviours read the NeoForge built-in data maps where NeoForge reads them, and the NeoForge default values load at the lowest priority from a GPL-3.0 server crate; verify: one test per consumer, the copper, wax and composter parity tests
- [x] 2.31 (#171) Loot context parameters (follows 2.16): the parameters that vanilla 26.3 sets and mods read, filled at each vanilla call site; verify: one test per call site, the vanilla loot parity dump
- [x] 2.32 (#175) Inventory rows that M3, the content registry and wave 8 already cover, the `DeferredRegister` getters, and the abstract event rule; verify: each listed row has a test, an `M5 engine extension:` reason or a `not supported` reason, `mapping_status.py --check`, `openspec validate --all`
- [x] 2.33 (#176) Config, mod list, event bus and `neoforge.mods.toml` members (follows 2.2 and 2.8); verify: one unit test per member, `ModConfigEvent.Unloading` at shutdown
- [x] 2.34 (#177) Payload send helpers for player groups and `enqueueWork` (follows 2.11); verify: one test per helper with a player inside and a player outside the set
- [x] 2.35 (#178) Server, data pack and command events with their fire sites (follows 2.3); verify: one test per event, a v0.2 round trip per game-bus event, the performance guardrail
- [x] 2.36 (#179) Sound and vanilla game events through one `World` entry point, and the sound ranges of the wave 4 review; verify: one test per event, the list of direct sound sends that stay, a v0.2 round trip per event
- [x] 2.37 (#180) Item, enchantment and brewing events with their fire sites; verify: one test per event, no extra cost on the enchantment lookup without a handler
- [x] 2.38 (#181) Living and player events that need a vanilla code path (equipment diff, wake checks, the experience orb follow, clone, advancement progress, negotiation); verify: one test per event and per ported vanilla path
- [x] 2.39 (#182) Farmland trample, entity section, entity constructing and spawn position events; verify: one test per event, the fixed-seed spawn equal to master, the world generation benches
- [x] 2.40 (#183) The NeoForge tag ids missing from the conventional tags; verify: a codegen rerun changes nothing, a unit test per registry
- [x] 2.41 (#184) Extension interfaces as one inventory row per hook, with the demand of the modpack scan; verify: the script reruns with no diff, `mapping_status.py --check`
- [x] 2.42 (#185) Damage container, permission nodes, transfer handlers and the other remaining packages; verify: a test per handler and per reduction kind
- [x] 2.43 (#186) Block and item event gaps of the wave 4 review; verify: a test per fix
- [x] 2.44 (#187) Damage, cause, explosion and tick gaps of the wave 4 review; verify: a test per fix
- [x] 2.45 (#188) Registration and registry gaps of the wave 4 review; verify: a test per fix
- [x] 2.46 (#151) Component hashes and nested item stack templates like vanilla; verify: hashes against the decompiled `HashOps`, template bytes from the decompiled codecs
- [x] 2.47 (#162) The hopper and the dropper ask the mod block capability before the entity containers; verify: the minecart test, the `hopper_tick` bench
- [x] 2.48 (#189) World generation adds the vanilla placement modifiers `cuboid`, `random_chance` and `randomly_selected`, and the codegen fails on an unknown modifier; verify: a test per modifier, a fixed-seed chunk test, a codegen rerun changes nothing, the world generation benches
- [x] 2.49 (#190) Forced chunks save and load in the vanilla format, and the fluid spread event carries the source, the destination and the fluid block; verify: a save and reload test, a test for water and lava
- [x] 2.50 (#191) The vanilla recipe sync is sent, data pack cooking recipes cook, and `"#tag"` ingredient strings parse as tags; verify: the packet bytes against the decompiled codec, a headless client test, a test per cooking block
- [x] 2.51 (#192) The chunk packet carries the vanilla update tag of each block entity, pending or live, and no saved NBT; the type id matches the full name; verify: the reproducer test, a test per block entity kind, an upstream PR draft
- [x] 2.53 (#196) World generation places the vanilla `template` and `sequence` features (desert wells, sculk patches, sulfur pools and springs), and the codegen fails on a feature reference it cannot read; verify: a fixed-seed test per type against the vanilla classes, a desert well chunk test, the feature benches
- [x] 2.54 (#197) Coral decoration converts every vanilla block state provider, and the coral features place through their `feature` field; verify: fixed-seed tests against the vanilla classes, a warm ocean chunk test, the feature benches
- [x] 2.55 (#193) Random sequences seed and save as in vanilla, and unseeded loot rolls draw from the sequence of their table; verify: the first values of a sequence against the decompiled algorithm, a save and reload test, a two-roll stream test
- [x] 2.56 (#198) The block ticking chunks around an entity ticking chunk tick block entities and scheduled ticks with the vanilla level rules (random ticks, entities and weather stay in entity ticking chunks), a forced chunk holds the vanilla ticket level 31, and `/forceload query` replies as `NeoForge`; verify: a scheduled tick, a furnace and a crop next to a forced chunk, the edge of the simulation distance, the reply tests, the tick benches
- [x] 2.57 (#199) Biome generation gives the same result under parallel load; verify: a stress loop of the biome hash tests with zero failures, the generation benches
- [x] 2.58 (#200) The panda eating test passes every run: the cause of the missing sit goal is measured and fixed in the engine or the test; verify: 300 of 300 stress runs
- [x] 2.59 (#201) Data pack decode errors follow the rule the owner picks for the reloadable registries; verify: a test per registry with the vanilla error text
- [x] 2.60 (#202) The headless client tests pass under parallel load; verify: 30 of 30 stress runs of the whole `ironpumpkin-test-mod` suite
- [x] 2.61 (#203) The creeper flee test cannot fail by chance: the failing step of the avoid entity start check is measured and fixed in the engine or in the test; verify: 1000 of 1000 stress runs
- [x] 2.62 (#204) A furnace keeps its cook when a hopper pushes into it during the parallel block entity tick, and `CampfireStartEvent` fires without a slot lock held; verify: a reproducer test for each, `pumpkin-core --lib`
- [x] 2.63 (#206) Game events carry the vanilla cause at every emit site, and no sound or game event fire site holds a lock while handlers run (follows #179); verify: a test per group of emit sites, the lock list of every fire site
- [x] 2.64 (#207) Recipe follow-ups of #191: plugin recipes survive a reload, the recipe commands take vanilla ids, data pack tags change recipe matching, the legacy ingredient object fails as vanilla, the fuel speed multiplier; verify: a reproducer test per item
- [x] 2.65 (#208) Feature placement follows vanilla: the full shape update pass, scheduled ticks from features, template waterlogging and fluid levels (follows #196); verify: a test per item against the vanilla algorithm, the generation benches
- [x] 2.66 (#214) The slot tracker checks a client hash in the connection mode of its player only (follows #151); verify: a `Real` client hash without a mod component triggers a resync
- [x] 2.67 (#215) Sync v0.2 imports that reach native events use the v0.2 mechanism of #179, so a Wasm handler of the event does not hang the call; verify: a `wasm_dispatch` test per event group
- [x] 2.68 (#217) Players load chunks at the server view distance, and inhabited time and thunder run in the spawning chunks only, as vanilla; verify: a test per item, the chunk load benches, an upstream PR draft
- [x] 2.69 (#220) The vanilla game events that Pumpkin never emits fire at their vanilla sites (entity death, hit ground, lightning, container close, drink, bounce, mount and dismount, resonance); verify: a test per event, an upstream PR draft
- [x] 2.70 (#221) Scheduled ticks that a chunk loads from disk or gets from its generation step from the load on, as vanilla `LevelChunk.registerTickContainerInLevel`; verify: a save and reload test for a block tick and a fluid tick, a new chunk test, the `chunk_tick` bench, an upstream PR draft
- [x] 2.71 (#224) No event that a mob brain behaviour fires runs under the brain lock, and a save during the tick keeps the brain memories; verify: handler tests for the melee and sensing damage that read the attacker, the #206 lock tests
- [ ] 2.72 (#225) The other vanilla post-processing mark sources (the block `postProcess` property of mushrooms, soul sand and magma, aquifers, the blender, the template structure pieces) and the `capped` processor; verify: a test per source, a Java oracle for `capped`, the world generation benches
- [x] 2.73 (#226) Async v0.2 imports that reach a blocking fire outside `run_blocking` run inside it or defer, and the calls on one jukebox keep their order; verify: a test per import group, `sync_fires.py --check` with no open row
- [x] 2.52 The inventory moves before the archive: the inventory tables of this design.md, `mapping-table.md` and `modpack-usage.md` move to `docs/neoforge-inventory/`, `tools/openspec-sync/mapping_status.py` reads that folder by default, and phase 6 (`openspec/changes/modded-gameplay-parity/`) points there; verify: `mapping_status.py --check`, the unit tests of the script, `openspec validate --all`

### 2.74 and later: bugs, merges and follow-ups of the phase

The acceptance criteria and the evidence of each item are in its issue.

- [x] 2.74 (#103) M4 lifecycle, neoforge.mods.toml, dependency order and mod list in ironpumpkin-mods
- [x] 2.75 (#104) M4 mod config: TOML spec, Local/Synced/Startup types, live synced source
- [x] 2.76 (#106) M4 porting guide first pages: docs/porting-from-neoforge (index, setup and build, registration, patches, unsupported)
- [x] 2.77 (#108) Branding follow-up: Dockerfile, docker-compose and the Pterodactyl egg still install upstream Pumpkin
- [x] 2.78 (#109) M4 registration events and lookups: RegisterEvent per registry, registry and tag lookups, creative tab ignored
- [x] 2.79 (#111) M4 event slice 2: ServerAboutToStartEvent, StatAwardEvent value semantics, enchanting events outside the lock, brew Post, grindstone take
- [x] 2.80 (#116) Network: payload registration per channel, dynamic configuration tasks and the payload events
- [x] 2.81 (#126) Event bus follow-ups from the wave 4 review (parked, label `later`)
- [x] 2.82 (#127) Registration and registry follow-ups from the wave 4 review (parked, label `later`)
- [x] 2.83 (#132) Merge upstream/master at 44d881c32 (typed block properties, pump chunk format, 26.3 blocks)
- [x] 2.84 (#133) Typed property paths drop the custom properties of mod blocks after the upstream merge
- [x] 2.85 (#134) Chunk saves write DataVersion 5023 with the 26.2 palette keys: vanilla 26.3 cannot read them
- [x] 2.86 (#135) Structure template palette drops custom properties of mod blocks
- [x] 2.87 (#140) Merge upstream/master at e9dc12e9a
- [x] 2.88 (#141) Align with upstream: block predicates, bare-name palette, dimension argument
- [x] 2.89 (#145) Native mods across several servers in one process
- [x] 2.90 (#146) Write world data at DataVersion 5023 in the 26.3 shape
- [x] 2.91 (#147) Move fork code out of upstream files
- [x] 2.92 (#155) Shapes: reads, collision and mod block shapes (2.10)
- [x] 2.93 (#156) flaky entity event tests under nextest
- [x] 2.94 (#161) Merge upstream/master at a49be4bee
- [x] 2.95 (#228) Saved ticks lost by the relight downgrade and by resumed proto chunks, and the order of loaded ticks
- [x] 2.96 (#230) SNBT parser depth limit and the vanilla permission level of entity selectors
- [x] 2.97 (#231) Game master blocks and op-only block entity data need the vanilla permission checks
- [x] 2.98 (#232) Stack use of the text component JSON output, and saved data deeper than the NBT reader accepts
- [x] 2.99 (#233) Decode adventure mode block predicates like vanilla
- [x] 2.100 (#234) Clean up item stack patches like vanilla
- [x] 2.101 (#238) Merge upstream/master up to e908d6fa7 (156 commits)
- [x] 2.102 (#239) Game event follow-ups: container_close of a removed chest vehicle, a stray close after a cancelled open, the shelf mushroom bounce sound, the painting drop in creative
- [x] 2.103 (#240) Item-use place events: the powder snow bucket on a replaceable block, the skipped placed callback in the replay, the Used statistic on a cancel
- [x] 2.104 (#241) Entity chunk eviction races an activation and saves entities twice
- [x] 2.105 (#242) Entities stay live in a watched chunk that leaves FULL, and other leftovers of the chunk loading review
- [x] 2.106 (#243) Every scheduled tick runs one game tick late
- [x] 2.107 (#244) Chunks tick before their post-processing marks ran, and the marks of the outer ring never run
- [x] 2.108 (#245) Health is reset to 20 on every respawn and dimension change
- [x] 2.109 (#246) A player death deletes most armor and off-hand items instead of dropping them
- [x] 2.110 (#247) Merge upstream/master 78a398a07: the lighting engine, the v0.1 Wasm API removal and the host rename
- [x] 2.111 (#248) An entity save that races the eviction of its chunk loses the entities
- [x] 2.112 (#249) LivingDropsEvent is marked supported but the death event has no drop list
- [x] 2.113 (#250) GameTest sleep_skips_daytime_thunderstorm fails on master and passes on upstream
- [x] 2.114 (#251) A negative saved delay of a scheduled tick wraps to about 250 ticks
- [x] 2.115 (#252) The headless bot sometimes misses the Wither in the peaceful despawn check (parked, label `later`)
- [x] 2.116 (#256) The Used statistic counts twice for blocks and items that count it themselves
- [x] 2.117 (#257) The screen of a removed chest vehicle stays open, and two more container and painting differences
- [x] 2.118 (#258) The GameTest clear can miss entities, a ride is saved in the chunk and not with its player, raiders spawn in chunks below FULL
- [x] 2.119 (#259) A player UUID never resolves in a selector, and message arguments resolve no selectors
- [x] 2.120 (#260) The dragon and the wither use the mob despawn check, three entity kinds skip the invulnerability check, TNTPrimeEvent has one cause
- [x] 2.121 (#261) A command block placed with auto does not run, and two more differences of block entity data on placement
- [x] 2.122 (#262) The item consume event fires on every use in the air, and other statistic conditions differ from vanilla
- [x] 2.123 (#263) An unreadable player file is overwritten with default data
- [x] 2.124 (#264) The screen of a block container stays open after the block is gone or out of reach
- [x] 2.125 (#265) Death drops that differ from vanilla: pillager and piglin inventories, the player drop delay and position, a spectator's drops
- [x] 2.126 (#266) A player may survive /kill in a test, the thrower of an item is not found for a player, and two message argument differences
- [x] 2.127 (#267) The advancements file and the JSON config files are overwritten after a read error, and level.dat_old is never tried
- [x] 2.128 (#268) An item name or lore that the server cannot decode is lost on save
- [x] 2.129 (#269) Merge upstream/master 80104db70: the port to Minecraft 26.4.1 and 132 more commits
- [x] 2.130 (#270) Chunks are written with DataVersion 5136 but in the pre-26.4 layout, so vanilla 26.4 regenerates them
- [x] 2.131 (#271) The nightly full CI fails: a /proc test off Linux, two stale doc examples, a noisy timing test, a stack overflow on ARM64
- [x] 2.132 (#272) Align the API inventory, two events and the captures with NeoForge 26.4.1
- [x] 2.133 (#274) The trial spawner fires events while it holds its own lock
- [x] 2.134 (#275) The chest of an ocean ruin gets a loot seed that is not the vanilla one
- [x] 2.135 (#276) The autosave does not write live entities, so a crash loses them
- [x] 2.136 (#277) A chunk that waits for a missing biome can stay parked after the biome is registered
- [x] 2.137 (#278) map_decorations, bees, block_entity_data and number arguments of texts lose or change data
- [x] 2.138 (#279) Fail-safe data: keep unknown and unreadable saved data
- [x] 2.139 (#280) The autosave writes random_sequences.dat on the tick thread
- [x] 2.140 (#281) Save the scoreboard, boss bars, scheduled functions, stopwatches and command storage
- [x] 2.141 (#282) Block entities lose their attachments when a command or a block move builds them again
- [x] 2.142 (#283) Desert pyramid sand, mansion height and jungle temple trap differ from vanilla
- [x] 2.143 (#284) An overdue scheduled tick did not run on the first block tick (Windows nightly)
- [x] 2.144 (#285) A chunk saved with a lower bottom than its dimension is shown too high and loses sections
- [x] 2.145 (#286) An attachment change during the save of its chunk can be lost
- [x] 2.146 (#287) Duplication audit: menus, world and saves
- [x] 2.147 (#288) The pairing packets of an entity are not one bundle
- [x] 2.148 (#289) The entity tracker does not send the moves of players
- [x] 2.149 (#290) World border, weather and clocks do not survive a restart
- [x] 2.150 (#291) world: folders of an old world layout are ignored without a message
- [x] 2.151 (#294) Merge upstream 3b66305cb: World method moves, the plugin API compiler and 40 commits
- [x] 2.152 (#297) Containers other than chests lose their loot table on load, and four smaller keys
- [x] 2.153 (#298) Close the drift between the M4 specification and the code: trade offers, six fire sites, the patch check
- [x] 2.154 (#299) Close the drift between the M4 specs and the mod API: menu close, config backup, attachments, chest caches
- [x] 2.155 (#300) An attribute of a mod gives the Wasm host an enum value that does not exist
- [x] 2.156 (#301) Entities lose the block state of an absent mod

## Workflow follow-up

- Plan the implementation waves from design.md, `modpack-usage.md` and `mapping-table.md`, then give each section 2 item its issue number.
- Archive this change with `openspec archive neoforge-shaped-plugin-api` when the phase lands.
