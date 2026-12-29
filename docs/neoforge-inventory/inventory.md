# NeoForge API inventory

Each row says what a mod author gets when a mod is ported to IronPumpkin: the status of one element of the NeoForge 26.4.1 API and the reason for it. `mapping-table.md` gives the counterpart of each row, and `modpack-usage.md` the use of the API by the reference modpack.

The inventory tables are hand-written. A task edits the rows of its issue, recounts the counts in the `####` headings, the family rows and the Total row, and runs `python3 -I tools/openspec-sync/mapping_status.py` (`tools/openspec-sync/README.md`). A generator wrote the first version of the tables; it is not in the repository. The one exception is the family "Extension interfaces": `tools/openspec-sync/extension_table.py` writes its tables and its rows in `mapping-table.md` from the NeoForge sources, `tools/openspec-sync/extension_rows.tsv` (the hand-written statuses) and `tools/modpack-scan/extension_demand.tsv` (the demand per method). The mapping tables of the generator follow the decision "Engine extensions are the next phase": a row whose reason is a missing engine extension point is `planned` with the reason prefix `M5 engine extension:`. The arguments are: the NeoForge clone (`git clone --filter=blob:none --sparse -b 26.3.x https://github.com/neoforged/NeoForge`, then `git sparse-checkout add src/main/java src/client/java src/generated src/main/resources patches`), the unpacked FancyModLoader sources (`https://maven.neoforged.net/releases/net/neoforged/fancymodloader/loader/12.0.8/loader-12.0.8-sources.jar`), the unpacked eventbus sources (`https://maven.neoforged.net/releases/net/neoforged/bus/8.0.5/bus-8.0.5-sources.jar`), this checkout, the prose before and after the tables, and the output file.

## Sources

| Source | Version | Used for |
|:--|:--|:--|
| neoforged/NeoForge, branch 26.4.x | commit `827c61cfc12318b2618280233699b9c28a8983be` | `src/main/java`, `src/client/java`, `patches`, `src/main/resources/META-INF/injected-interfaces.json`, `src/generated/resources/reports/registry_order.json`, `gradle.properties` |
| FancyModLoader sources jar (maven.neoforged.net) | 12.0.8 | FML lifecycle and config events, `@Mod`, `@EventBusSubscriber`, `ModContainer`, `ModList`, `ModConfig`, `neoforge.mods.toml` keys |
| NeoForge eventbus sources jar (maven.neoforged.net) | 8.0.5 | `Event`, `ICancellableEvent`, `IEventBus`, `EventPriority`, `@SubscribeEvent`, the abstract event rule |
| IronPumpkin working tree | this checkout | Pumpkin events (`crates/pumpkin-core/src/plugin/api/events`), their fire sites, WIT v0.2 `event.wit`, `metadata.wit`, `context.rs`, the phase 1 codecs (`crates/pumpkin-protocol/src/java/neoforge/`), the generated tags |

## How the generator classifies a row

| Column | Rule |
|:--|:--|
| Event | A class whose superclass chain reaches `net.neoforged.bus.api.Event`. Names resolve through nested classes, imports and the same package. |
| Bus | `mod` when the class or a supertype implements `IModBusEvent`, else `game`. |
| Side | `client` for the client source set, a `.client.` package, `FMLClientSetupEvent`, or an event that only client code constructs (`src/client`, patches under `net/minecraft/client` and `com/mojang/blaze3d`). `server` for `event.server`, the permission events, `FMLDedicatedServerSetupEvent`, or a constructor or field of a server-only type (`ServerPlayer`, `ServerLevel`, `MinecraftServer` and similar). `both` otherwise. NeoForge 26.4 has no `@OnlyIn` on API classes. |
| Cancel | The class or a supertype implements `ICancellableEvent`. |
| Result | Setters in the class or its superclasses that take a `Result` enum, a `TriState` or an `InteractionResult`. |
| Abstract | The eventbus rejects listeners on abstract event classes, so an abstract row has no handler of its own and takes its status from its subclass rows. It is `supported` when each subclass row is `supported`, `client-only` or `not supported` and at least one is `supported`. It stays `planned` while a subclass row is `planned`. It is `not supported` when each subclass row is `not supported`. The Reason cell lists the subclass statuses, counted over the concrete subclasses at any depth. |
| Holder | A class with no members of its own, such as `Tags` or `NeoForgeRegistries`, follows its nested rows or constants, as an abstract row follows its subclasses. It is `supported` when each nested row is `supported`, and `planned` while one is `planned`. The Reason cell gives the counts. |
| Status | `supported`: a Pumpkin event or API exists today. For events, the generator checks that the struct exists, that code outside the events folder constructs it, and names the files and the WIT v0.2 exposure. A mapped Pumpkin event that nothing fires becomes `planned`. A non-event API claim is checked by a string search in the named file. `planned`: server-side and mappable to the named Pumpkin concept, or server-side with an engine extension point that Pumpkin lacks (the reason has the prefix `M5 engine extension:`). `client-only`: never runs on a dedicated server. `not supported`: Java-only, client-only or display-only, or a vanilla feature that Pumpkin lacks; the reason says why. |
| Method rows | One row per public method name; overloads are counted in the Kind column. |

The status of each row comes from hand-written mapping tables next to the generator. The generator stops when a class has no mapping, a reason is empty, or a claimed Pumpkin event or API is missing from this checkout.

## Inventory

### Summary per family

| Family | Rows | Supported | Planned | Client-only | Not supported |
|:--|:--|:--|:--|:--|:--|
| Events, server and common | 283 | 236 | 26 | 1 | 20 |
| Events, client | 174 | 0 | 0 | 174 | 0 |
| Registries | 147 | 36 | 99 | 0 | 12 |
| Capabilities | 35 | 33 | 0 | 0 | 2 |
| Attachments | 26 | 23 | 0 | 0 | 3 |
| Data maps | 26 | 25 | 1 | 0 | 0 |
| Config | 37 | 30 | 0 | 1 | 6 |
| Networking | 88 | 59 | 4 | 0 | 25 |
| Lifecycle and metadata | 82 | 42 | 0 | 10 | 30 |
| Loot and conditions | 25 | 5 | 18 | 0 | 2 |
| Extension interfaces | 478 | 11 | 315 | 33 | 119 |
| Client-only subsystems | 9 | 0 | 0 | 9 | 0 |
| Other server-side packages | 88 | 23 | 24 | 0 | 41 |
| Total | 1498 | 523 | 487 | 228 | 260 |

Method: each family row counts the Status cells of the tables in one section of this inventory. The section "Events" gives two families: the table "Client events" and all other event tables. Every other section gives one family. The Total row is the sum of the family rows. `python3 -I tools/openspec-sync/mapping_status.py` compares the Total row with the Status cells of all inventory tables.

### Events

Event classes found: 456 (78 on the mod bus, 378 on the game bus). Server or common: 282. Client: 174. Abstract classes: 71.

#### `event` (38: 22 supported, 6 planned, 1 client-only, 9 not supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| AddAttributeTooltipsEvent | game | both | no | - | not supported | - | tooltip text is built for display; the client renders tooltips from item components |
| AddPackFindersEvent | mod | both | no | - | supported | `NativeMod::add_pack_finders` with `ironpumpkin_mods::registration::AddPackFindersEvent` | fires once after `load_complete` and the payload handler step, as `ResourcePackLoader.populatePackRepository` runs after `ServerModLoader.load`; `add_pack` adds a pack with an id and the files of `include_data_pack!`; the added packs load after the packs of the mods and before the packs of the world; an invalid id, a mod id or a duplicate id stops the start; test `add_pack_finders_collects_the_added_packs_and_rejects_bad_ids` |
| AddServerReloadListenersEvent | game | server | no | - | supported | `AddServerReloadListenersEvent` (`pumpkin_core::plugin::server`) | fired by `plugin::server_events::server_data_loaded` at each load; `add_listener` adds a `ReloadListener` under a key (a duplicate key is an error), `add_dependency` orders two listeners; the vanilla loaders of Pumpkin are not listeners, so every listener runs after them, in registration order, with the loaded packs; a cycle logs an error and runs none of the listeners of that load; native only: a listener is host code; tests `add_server_reload_listeners_event_runs_the_listeners_in_order`, `a_cycle_of_reload_listener_dependencies_fails_the_sort` |
| AnvilUpdateEvent | game | both | yes | - | supported | `PrepareAnvilEvent` | fires on every anvil result update with a non-empty left input (slot click, quick move, rename), after the screen-handler lock is released, with the vanilla result, cost and material cost; `output`, `repair_cost` and `material_cost` apply and a cancel clears the output and the cost, only if the inputs, the name and the result did not change meanwhile; tests `change_a_settable_field_anvil_update_event`, `anvil_update_event_handler_closes_the_screen`, `update_result_without_handler_is_vanilla`; WIT v0.2 |
| BlockEntityTypeAddBlocksEvent | mod | both | no | - | supported | `NativeMod::block_entity_type_add_blocks` with `ironpumpkin_mods::registration::BlockEntityTypeAddBlocksEvent` | fires after `RegisterSpawnPlacementsEvent`; a mod block joins a vanilla block entity type, its states carry that type and placing it creates the block entity; a vanilla block keeps its own type; tests `each_registration_event_fires_once_at_its_neoforge_position`, `a_block_entity_type_accepts_the_mod_block` |
| BuildCreativeModeTabContentsEvent | mod | both | no | - | not supported | - | creative tab contents are client UI; the server never reads them |
| CommandEvent | game | server | yes | - | supported | `CommandEvent` (`pumpkin_core::plugin::server`) | fired by the interceptor of the server dispatcher (`CommandDispatcher::handle_command`, `plugin/server_events.rs`) for each command that a sender performs: a player, the console, a command block, a sign; a function line (`handle_function_command`) fires nothing, as `performCommand` is not on the function path of NeoForge; it fires after the slash is removed and before the parse, with `command` the input of the parse: Pumpkin has no parse result that a handler can keep, so a set `command` replaces it with a new parse; a cancel stops the command, and `exception` sends a failure message to the sender and logs it; `PlayerCommandPreprocessEvent` now fires for a player command before `PlayerCommandSendEvent` (NeoForge has no event there), and `ServerCommandEvent` keeps firing first for the console; tests `cancel_command_event`, `replace_the_command_of_a_command_event`, `command_event_from_a_player_with_an_exception`, `a_function_line_fires_no_command_event`, `player_command_preprocess_event_replaces_and_cancels`; WIT v0.2, tests `a_plugin_replaces_the_command_and_cancels_with_an_exception`, `the_console_sender_of_a_command_has_no_player` |
| DefaultDataComponentsBoundEvent | game | both | no | - | planned | engine extension point (M5) | M5 engine extension: default item components come from generated pumpkin-data and are never rebound |
| DifficultyChangeEvent | game | both | no | - | client-only | - | NeoForge 26.3 posts it only from `ClientLevel.ClientLevelData.setDifficulty` (`CommonHooks.onDifficultyChange` has no server caller), so a dedicated server never fires it |
| GameShuttingDownEvent | game | both | no | - | supported | `GameShuttingDownEvent` (`pumpkin_core::plugin::server`) | fired once in `PumpkinServer::run` after the ticker stopped, before `ServerStoppingEvent` and before the plugins and mods unload, as `DedicatedServer.stopServer` posts it before `MinecraftServer.stopServer`; tests `neoforge_lifecycle_events` and `second_server` (`crates/ironpumpkin-test-mod/tests`); WIT v0.2, test `a_plugin_receives_the_tags_update_and_the_shutdown` |
| GatherSkippedAttributeTooltipsEvent | game | both | no | - | not supported | - | tooltip display only, see AddAttributeTooltipsEvent |
| GrindstoneEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| GrindstoneEvent.OnPlaceItem | game | both | yes | - | supported | `PrepareGrindstoneEvent` | fires on every grindstone result update (input change or take), after the screen-handler lock is released; `result_item` is the id of the vanilla result; a set `output` replaces the result and `xp` applies when it is 0 or more; a cancel clears the result; the result applies only if the inputs did not change meanwhile; tests `one_event_per_fire_site_grindstone_event_on_place_item`, `update_result_without_handler_is_vanilla`; WIT v0.2 |
| GrindstoneEvent.OnTakeItem | game | both | yes | - | supported | `GrindstoneEventOnTakeItem` | fired on every take of the grindstone result, after the screen-handler lock is released (`plugin/container_events.rs`); `xp` is the amount of a place handler or the vanilla amount; the inputs and the result are in no slot while the handlers run; the player gets the result, and the inputs become `new_top` and `new_bottom`, with or without a cancel (`NeoForge` leaves the inputs in the grindstone after a cancel and does not read the two fields); without a cancel the grindstone gives `xp` and makes its sound; with no known grindstone position, `pos` is the zero position and no orbs or sound spawn; a stack that cannot go back into a closed grindstone (`ScreenHandlerBehaviour::closed`, read under the screen-handler lock, so a close on another thread during the event counts) or onto new inputs goes to the player; WIT v0.2, test `a_plugin_changes_the_inputs_and_the_experience_of_a_grindstone_take` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_grindstone_event_on_take_item` |
| ItemAttributeModifierEvent | game | both | no | - | supported | `ItemAttributeModifierEvent` (`pumpkin_core::plugin::inventory`) | fired by the hook of `ItemStack::get_attribute_modifiers`, which replaces the reads of the attribute modifiers component for equipment (the attributes of a living entity, the attack speed of a player attack, the spear, the mob equipment estimate); the hook installs when the first handler registers, so a read with no handler costs one atomic load and borrows the component; `modifiers` is settable and the event has `add_modifier` (fails on the same attribute and id), `remove_modifier`, `replace_modifier` (keeps the position), `remove_if`, `remove_all_modifiers_for` and `clear_modifiers`; a read inside a handler returns the modifiers before the event; gap: the hook fires on every server of the process that has a handler, because a stack has no server; tests `item_attribute_modifier_event_adds_replaces_and_removes`; WIT v0.2, test `a_plugin_replaces_the_attribute_modifiers_of_an_item` (the host keeps the display of a modifier that stays, a new one has the default display) |
| ItemStackedOnOtherEvent | game | both | yes | - | supported | `ItemStackedOnOtherEvent` (`pumpkin_core::plugin::inventory`) | fired by `Player::on_slot_click` for a pickup click and for the end of a drag over one slot (vanilla turns it into a pickup click), before the click takes the lock of the screen handler and before the bundle logic (`overrideStackedOnOther`, `overrideOtherStackedOnMe`); `carried_item` and `stacked_on_item` are settable (NeoForge hands out live stacks and a `SlotAccess`), and the click takes a changed stack only when the cursor and the slot still hold the stacks of the event; a cancel with `cancellation_result` true (the default) ends the click, with false the click runs without the bundle logic (`skip_item_click_overrides`); gap: `slot` is the slot index, not a `Slot` object; a quick move fires nothing, as in vanilla; tests `item_stacked_on_other_event_cancels_the_click_and_changes_the_stacks`; WIT v0.2, test `a_plugin_changes_the_stacks_of_a_click_and_cancels_with_a_result` |
| LootTableLoadEvent | game | both | yes | - | supported | `LootTableLoadEvent` (`pumpkin_core::plugin::server`) | fired by `plugin::server_events::server_data_loaded` for each loot table that the data packs of the mods and of the world loaded, at the first load and after each reload, before the data maps load; the compiled vanilla tables that no pack replaces fire it too, built from `pumpkin_data::loot_table::all_loot_tables()` only when a handler listens, and a changed or cancelled vanilla table is stored as a loaded table that `DatapackManager::get_loot_table` prefers; a set `table` (a new `Arc`) replaces the table, a cancel loads an empty table; tests `loot_table_load_event_replaces_and_cancels`, `loot_table_load_event_changes_a_vanilla_table`; WIT v0.2 has `name` and `cancelled` only, test `a_plugin_cancels_a_loot_table_load_and_the_host_keeps_the_table` |
| ModMismatchEvent | mod | both | no | - | not supported | - | needs per-world mod version records, which Pumpkin does not keep |
| ModifyDefaultComponentsEvent | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: vanilla default components are generated constants; phase 2 adds components only for new items |
| OnDatapackSyncEvent | game | server | no | - | supported | `OnDatapackSyncEvent` (`pumpkin_core::plugin::server`) | fired in `World::spawn_java_player` for the joining player, before the data maps go out, and in `Server::reload_datapacks` with no player for all players; `relevant_players` gives the players to sync; gap: `sendRecipes` is not supported, the recipe content payload has no sender; tests `tags_updated_and_datapack_sync_events_after_a_reload`, `datapack_sync_event_of_a_join`; WIT v0.2, test `a_plugin_receives_the_player_of_a_datapack_sync` |
| PlayLevelSoundEvent | game | both | yes | - | supported | `PlayLevelSoundEvent` (`pumpkin_core::plugin::world`) | concrete parent: a `ParentEventHandler` gets `PlayLevelSoundEventAtPosition` and `PlayLevelSoundEventAtEntity`; known difference: the take-result and equip sounds of a screen click go out after its content sync packets, where vanilla plays them inside `clicked()`; a sound that a `FireDeferral` queues (the brain tick of a mob) returns 0 players |
| PlayLevelSoundEvent.AtEntity | game | both | yes | - | supported | `PlayLevelSoundEventAtEntity` (`pumpkin_core::plugin::world`) | fired by `World::play_seeded_sound_at_entity` (vanilla `playSeededSound` with an entity); the shears of sheep, mooshroom, snow golem, copper golem and bogged, the goat horn (`except` is the player), the trident, the dye on a sheep, the lead break of a firework, the frog tongue and eating, and the allay item sounds use it; Pumpkin lacks the vanilla entity sounds of the sniffer eating, the breeze, `RamTarget`, `LongJumpToRandomPos`, `LongJumpMidJump`, `TryLaySpawnOnFluidNearLand`, the copper golem scraping and the empty map; `sound`, `source`, `new_volume`, `new_pitch` and the cancel are settable, a `None` sound sends nothing; tests `a_handler_changes_the_sound_and_cancels_at_an_entity`, `a_plugin_changes_a_sound_at_an_entity`; WIT v0.2 `play-level-sound-event-at-entity-data` |
| PlayLevelSoundEvent.AtPosition | game | both | yes | - | supported | `PlayLevelSoundEventAtPosition` (`pumpkin_core::plugin::world`) | fired by `World::play_seeded_sound`, the one entry point of every `World::play_*` sound call (a handler check comes before the event is built); the range is the fixed range or 16 blocks times a volume above 1 (a goat horn at volume 16 reaches 256 blocks), measured as a distance; the sounds that stay direct are `Player::play_sound` (vanilla `playNotifySound`), the `/playsound` command and the Bedrock level sound; no fire site holds a lock that a mod can reach at the fire (the goal selector lock stays, by design), see `fire-site-locks.md`; tests `a_handler_changes_the_sound_the_source_the_volume_and_the_pitch_at_a_position`, `a_cancel_or_a_null_sound_sends_nothing_at_a_position`, `a_sound_reaches_the_players_closer_than_its_range`, `a_custom_sound_has_a_range`, `a_vanilla_sound_reaches_sixteen_blocks_times_its_volume`, `a_plugin_changes_a_sound_at_a_position`; WIT v0.2 `play-level-sound-event-at-position-data` |
| RegisterCauldronInteractionEvent (abstract) | mod | both | no | - | planned | shared fields of 2 subclasses | M5 engine extension: abstract: the bus rejects listeners on abstract events; subclasses: 2 planned |
| RegisterCauldronInteractionEvent.Dispatcher | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: cauldron interactions are hard-coded in the cauldron BlockBehaviour |
| RegisterCauldronInteractionEvent.Interaction | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: cauldron interactions are hard-coded in the cauldron BlockBehaviour |
| RegisterCommandsEvent | game | server | no | - | supported | `ModInit::register_command` (API, no event) | API call instead of an event; commands are not rebuilt on reload; test `one_event_per_fire_site_register_commands_event` |
| RegisterGameRuleCategoryEvent | mod | both | no | - | not supported | - | game rule categories group rules in the client UI only |
| RegisterGameTestsEvent | mod | both | no | - | not supported | - | NeoForge game tests run inside the Java server; pumpkin-gametest is a separate harness |
| RegisterRecipePropertiesEvent | mod | both | no | - | not supported | - | recipe property sets feed client recipe displays; Pumpkin derives them from generated data |
| RegisterStructureConversionsEvent | game | both | no | - | not supported | - | converts pre-1.18.2 structure ids; Pumpkin does not upgrade old worlds |
| RegisterTooltipAppendersEvent | mod | both | no | - | not supported | - | tooltip display only |
| ServerChatEvent | game | server | yes | - | supported | `PlayerChatEvent` | fired in `net/bedrock/play/chat_message.rs`, `net/java/play/chat_message.rs`; `message` is plain text, not a component; `raw_text` is filled only when a chat handler was registered when the event is created; test `cancel_server_chat_event`; WIT v0.2 |
| SortedReloadListenerEvent (abstract) | game | both | no | - | planned | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 1 planned, 1 client-only |
| StatAwardEvent | game | both | yes | - | supported | `PlayerStatisticIncrementEvent` | fired by `increment_stat` and `set_stat` (`plugin/stat_events.rs`), as `StatsCounter.setValue`, with `value` the new total, resets to 0 included; the server stores `value` in the stat that `category` and `stat` name after the handlers, and a cancel stores nothing; `amount` is the change; a Wasm handler that changes `amount` moves `value` by the same step; gap: the stats lock is not held during the event, so the stored `value` overwrites a change to the same statistic that another thread made while the event fired; test `one_event_per_fire_site_stat_award_event`; WIT v0.2 |
| TagsUpdatedEvent | game | both | no | - | supported | `TagsUpdatedEvent` (`pumpkin_core::plugin::server`) | concrete parent that the server never fires: a `ParentEventHandler` gets `TagsUpdatedEventServerDataLoad`; test `tags_updated_and_datapack_sync_events_after_a_reload` |
| TagsUpdatedEvent.ServerDataLoad | game | server | no | - | supported | `TagsUpdatedEventServerDataLoad` | fired by `plugin::server_events::server_data_loaded` after the first data pack load and after each reload, after the data maps load (`DataMapHost::load`, which fires `DataMapsUpdatedEvent`, as NeoForge loads them in its own handler of this event) and after the loot table and reload listener events, so a handler sees the new data maps; the data maps go out to the players after `OnDatapackSyncEvent`; it has no fields: Pumpkin has no registry access or server resources object; tests `tags_updated_and_datapack_sync_events_after_a_reload`, `the_data_maps_load_before_the_tags_and_the_datapack_sync_events`; WIT v0.2 without a payload, test `a_plugin_receives_the_tags_update_and_the_shutdown` |
| VanillaGameEvent | game | both | yes | - | supported | `GenericGameEvent` (`pumpkin_core::plugin::world`) | `World::emit_game_event_with_context` is the one emit path (vanilla `Level.gameEvent`): it fires the event with `world`, `event_key()`, `position()`, `cause` and `affected_state()` (`getCause` and `getContext().affectedState()`, no setter, as in NeoForge), and a cancel posts nothing to the vanilla listeners; every emit site passes the `GameEventContext` of its vanilla class, built with `of_entity` (`Context.of(entity)`), `of_state` (`Context.of(state)`) or `of_entity_state`; `emit_game_event_by` passes the entity that the world lists under an id, and `of_owner` passes an entity that the caller holds, so the cause is that entity after the world removed it (`ShulkerBullet.destroy` removes the bullet and then emits `entity_damage`, the one emit of Pumpkin on a removal path); the sites that pass no entity are the sites where vanilla passes none: the neighbor updates of doors, trapdoors and fence gates, tripwire hooks, the explosion of candles, the button tick, dispensers, cauldron interactions, potions and the `placeLiquid` of campfires and candles; the allay vibration listener ignores a dampening affected state, as `VibrationSystem.Listener`; Pumpkin has an emit site for each of the 61 vanilla game events; the sites of #220 are `bounce` (`Entity.move`, the bounce of a block on landing), `container_close` (`ContainerOpenersCounter`, `ShulkerBoxBlockEntity`, `Shulker`, chest minecarts and chest boats), `drink` and `eat` (`Consumable.onConsume`, `Witch`, `Mob.ate` of the sheep that eats grass, NeoForge's `TamableAnimal.feed`), `entity_die` (`LivingEntity.die`, `ServerPlayer.die`, `Entity.kill`, `BlockAttachedEntity.kill`, `ArmorStand.kill` and the end of the ender dragon death sequence, which emit after the removal, with `source.getEntity()` as the cause, else the entity itself), `entity_mount` (`Entity.startRiding` with `sendEventAndTriggers`: not for spawn jockeys, raid riders, the restored vehicle of a login and the remount after a dimension change) and `entity_dismount` (`removeVehicle`), `hit_ground` (`Entity.checkFallDamage` of every entity, living or not), `lightning_strike` (`LightningBolt.tick`) and `resonate_1` to `resonate_15` (`SculkSensorBlock.tryResonateVibration`); mechanics that are missing, so a site stays without an emit: `bounce` of a player (the movement of a player is client authoritative) and of a wall or ceiling hit (no `BOUNCINESS` attribute), `container_open` of a block container, a chest minecart and a shulker (vanilla emits it at the first viewer), and the resonance in play: a sculk sensor block has no vibration listener, so `SculkSensorBlock::trigger` has no caller; gaps: the v0.2 record `generic-game-event-data` has the key, the position and the cancel, not the world, the cause or the state (a new record field would break a plugin built against v0.2); the lectern book that a menu takes passes no player, and `Entity.drop_all_leash_connections` has no caller that passes one; no fire site holds a lock that a mod can reach at the fire (the goal selector lock stays, by design), see `fire-site-locks.md`; known difference: the game event of a villager that plants a seed fires after the brain tick, so a handler sees the seed already used; inside a v0.2 guest call of `container-block-entity.remove-stack` the fire reaches the native handlers only: a Wasm handler would wait for the root permit that the guest call holds (a jukebox stops its record), test `a_plugin_takes_a_record_while_a_wasm_handler_listens_to_the_game_event` (`crates/ironpumpkin-mods/tests/wasm_dispatch.rs`); tests `one_event_per_fire_site_vanilla_game_event`, `a_vanilla_game_event_carries_its_cause`, `a_cancel_stops_the_vanilla_game_event_listeners`, `a_plugin_cancels_a_vanilla_game_event`, `an_entity_self_emit_has_the_entity_as_its_cause`, `a_block_event_has_the_acting_entity_and_the_state`, `a_block_entity_event_has_the_block_state`, `a_dispenser_event_has_the_block_state`, `a_cauldron_event_has_the_new_state`, `the_cause_of_an_entity_that_emits_after_its_removal_is_the_entity`, `a_dampening_affected_state_makes_no_vibration`, and for #220 the tests of `missing_game_events.rs` (one per event) |

#### `event.brewing` (4: 4 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| PlayerBrewedPotionEvent | game | both | no | - | supported | `PlayerBrewedPotionEvent` (`pumpkin_core::plugin::inventory`) | fired when a player takes a potion out of a brewing stand potion slot, by a click or a shift-click (`InventoryPlayer::on_brewed_potion`), before the `BREWED_POTION` advancement trigger, after the click released the screen-handler lock (`Deferral`); `stack` is a copy and a change is not applied; tests `player_brewed_potion_event_fires_when_a_potion_is_taken`; WIT v0.2, test `a_plugin_receives_the_player_and_the_potion_of_a_brew_take` |
| PotionBrewEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| PotionBrewEvent.Post | game | both | no | - | supported | `PotionBrewEventPost` | fired in `plugin/brewing_events.rs` after the vanilla brew and after a cancelled `PotionBrewEvent.Pre`; `stacks` is a copy of the stand inventory, and the stand takes changed stacks when its inventory did not change meanwhile, as NeoForge hands out the live stacks; after the vanilla brew it fires before the ingredient is consumed, as NeoForge fires before the shrink, and the stand consumes one ingredient after the handlers; gap: it fires after every cancelled Pre (NeoForge skips it when the Pre handler changed all five stacks); WIT v0.2, test `a_plugin_changes_the_stacks_of_a_brew_and_reads_an_enchant` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_potion_brew_event_post` |
| PotionBrewEvent.Pre | game | both | yes | - | supported | `BrewEvent` | fired in `plugin/brewing_events.rs`; a cancel applies `stacks` only if the stand inventory did not change meanwhile, then `PotionBrewEvent.Post` fires; test `one_event_per_fire_site_potion_brew_event_pre`; WIT v0.2 |

#### `event.enchanting` (4: 4 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| EnchantedBlockLootEvent | game | server | no | - | supported | `EnchantedBlockLootEvent` (`pumpkin_core::plugin::enchantment`) | fired by `plugin::item_events::block_loot_enchantment_level` in `tool_enchantment_level` (`world/loot.rs`), the read of `ApplyBonusCount` and `BonusLevelTableCondition`, when the loot context has a world, a block state and a position; `enchantment_level` is settable and a negative level is ignored; gap: the `lookup` of NeoForge has no counterpart; tests `enchanted_block_loot_event_changes_the_level_of_a_block_loot`; WIT v0.2, test `a_plugin_changes_the_level_of_a_block_loot_and_the_host_ignores_a_negative_level` |
| EnchantedEntityLootEvent | game | both | no | - | supported | `EnchantedEntityLootEvent` (`pumpkin_core::plugin::enchantment`) | fired by `plugin::item_events::entity_loot_enchantment_level` in `attacker_enchantment_level` (`world/loot.rs`), the read of `EnchantedCountIncreaseFunction`, `LootItemRandomChanceWithEnchantedBonusCondition` and the looting condition, when the loot context has a living entity and a damage type; `damage_source` has the damage type, the direct and the causing entity of the context; `enchantment_level` is settable and a negative level is ignored; also fires once for the looting level of the attacker in the equipment drops (`LivingEntity::drop_equipment`, which approximates `processEquipmentDropChance`: Pumpkin has no `EQUIPMENT_DROPS` effect); tests `enchanted_entity_loot_event_changes_the_level_of_an_entity_loot`; WIT v0.2, test `a_plugin_changes_the_level_of_an_entity_loot` |
| EnchantmentLevelSetEvent | game | both | no | - | supported | `PrepareItemEnchantEvent` | fired once for the three rows, after the clues are chosen, after the enchanting-table screen-handler lock is released (`plugin/container_events.rs`); the rows apply only if the item and the rows did not change meanwhile, and when the rows changed while the event fired it fires once more for the new rows; `pos` is the open container position (the zero position with no container) and `original_level_requirements()` returns the vanilla levels; tests `one_event_per_fire_site_enchantment_events`, `enchanting_events_handler_closes_the_screen`; WIT v0.2 |
| GetEnchantmentLevelEvent | game | both | no | - | supported | `GetEnchantmentLevelEvent` (`pumpkin_core::plugin::enchantment`) | fired by the hook of `ItemStack::get_enchantment_level` (one enchantment, `target_enchant` set) and `ItemStack::get_all_enchantments` (all, `target_enchant` empty), which the effect iteration (`EnchantmentHelper`), the protection, attack, bow, crossbow, trident and spear reads and the tag checks use; the component keeps its levels and `get_tag_enchantment_level` reads it; `enchantments` is settable: a level of 0 or less removes the enchantment and a level above 255 becomes 255; hot path: with no handler a lookup costs one atomic load of a `OnceLock` (the hook is set when the first handler registers) and no allocation, and with a handler the hook builds the event and clones the stack only on a server that has a handler; a lookup inside a handler returns the levels before the event; the `smelts_loot` weapon check, the `minecraft:enchantments` item predicate and the zombie villager armor check read it too; gap: the `lookup` and `getHolder` of NeoForge have no counterpart, and the anvil, grindstone and crafting merges read the component, as vanilla does; a lookup with the hook set and no live handler allocates nothing (test `a_read_with_a_hook_set_and_no_live_handler_allocates_nothing`); tests `get_enchantment_level_event_changes_the_levels_of_a_lookup`; WIT v0.2, test `a_plugin_changes_the_enchantment_levels_of_a_lookup` |

#### `event.entity` (21: 19 supported, 2 planned)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| EntityAttributeCreationEvent | mod | both | no | - | supported | `NativeMod::entity_attribute_creation` with `ironpumpkin_mods::registration::EntityAttributeCreationEvent` | fires after the last `RegisterEvent`; `put` sets the default attributes of a mod entity type and rejects a type that has them; an attribute is an `Attributes` value or a namespaced name, and a mod attribute binds at the freeze when the server builds the table of defaults; tests `each_registration_event_fires_once_at_its_neoforge_position`, `a_spawned_mod_entity_has_the_attributes_of_the_creation_event`, `a_mod_attribute_named_in_a_registration_event_is_a_default_of_every_entity_of_the_type` |
| EntityAttributeModificationEvent | mod | both | no | - | supported | `NativeMod::entity_attribute_modification` with `ironpumpkin_mods::registration::EntityAttributeModificationEvent` | fires after `EntityAttributeCreationEvent`; `add` adds or replaces an attribute of any type, vanilla ones included, by `Attributes` value or by name (a mod attribute changes the default of every entity of the type); an unregistered name is an `UnknownAttribute` error; tests `the_modification_event_adds_an_attribute_to_a_vanilla_entity`, `a_mod_attribute_named_in_a_registration_event_is_a_default_of_every_entity_of_the_type` |
| EntityEvent (abstract) | game | both | no | - | planned | shared fields of 122 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 106 supported, 9 planned, 5 not supported, 2 client-only |
| EntityEvent.EnteringSection | game | both | no | - | supported | `EntityEventEnteringSection` | fired by `plugin::entity_events::entering_section` in `Entity::set_pos` when the block position moves into another section, as `PersistentEntitySectionManager.Callback.onMove`; `packed_old_pos` and `packed_new_pos` are `SectionPos.asLong` values, `old_pos`, `new_pos` and `did_chunk_change` decode them; it fires for an entity of the world, players included, and not for an entity that has not joined its world, as vanilla fires it from the section storage; no lock is held; test `one_event_per_fire_site_entering_section`; WIT v0.2, test `a_plugin_receives_an_entity_entering_a_section` |
| EntityEvent.EntityConstructing | game | both | no | - | supported | `EntityEventEntityConstructing` | fired by `plugin::entity_events::constructing` at the end of `Entity::from_uuid_with_id`, once per entity, before it reads its saved data, joins a world or ticks; the event owns the `Entity` while it fires and gives it back, so a handler sets attachments with `AttachmentAccess` and a saved value of the same attachment replaces it at the load; gap: `entity` is the base `Entity`, not the mob type that holds it, as the subclass of `NeoForge` has no fields set yet; tests `one_event_per_entity_entity_constructing`, `an_attachment_of_the_entity_constructing_event_survives_the_load` (`crates/ironpumpkin-mods/tests`); WIT v0.2 with the id, the UUID and the type and no `entity` resource, as the entity is not shared yet, test `a_plugin_receives_an_entity_under_construction` |
| EntityEvent.Size | game | both | no | - | planned | engine extension point (M5) | M5 engine extension: entity dimensions come from generated pumpkin-data; no dynamic size hook |
| EntityInvulnerabilityCheckEvent | game | both | no | - | supported | `EntityInvulnerabilityCheckEvent` | fired in `entity/mod.rs` at the end of `Entity::is_invulnerable_to` (vanilla `isInvulnerableToBase`), which the damage of living entities, item entities, armor stands, item frames (fixed ones too), paintings, end crystals, projectiles, falling blocks and ender dragon parts reads; the invulnerable flag of an end crystal is the base flag of the entity, as in vanilla; `invulnerable` is settable and starts at the Pumpkin result, which also counts the damage immunities of plugins; a removed entity returns before the event, where NeoForge fires it with the vanilla result `true`; `damage_type` and `attacker` stand for the `DamageSource`; tests `change_a_settable_field_entity_invulnerability_check_event`, `an_item_frame_fires_the_invulnerability_check`, `an_invulnerable_painting_does_not_break`, `fire_does_not_destroy_an_end_crystal`; WIT v0.2 |
| EntityJoinLevelEvent | game | both | yes | - | supported | `EntitySpawnEvent` | fired in `world/mod.rs` for a spawn, for each rider that a spawned mob brings (vanilla `addFreshEntityWithPassengers`) and for an entity that loads from its chunk; `loaded_from_disk` (NeoForge `loadedFromDisk`) is true only for the chunk load (`World::load_chunk_entity`); a cancel keeps the entity out of the world, and a cancelled loaded entity is gone with the next save of its chunk, as on NeoForge; tests `cancel_entity_join_level_event_of_a_rider`, `one_event_per_fire_site_entity_join_level_event_on_load`, `cancel_entity_join_level_event_on_load`; WIT v0.2; gap: the upstream v0.2 record `entity-spawn-event-data` has no `loaded-from-disk`, so a Wasm handler cannot tell a load from a spawn, and the host keeps the native flag; CreatureSpawnEvent carries the spawn reason |
| EntityLeaveLevelEvent | game | both | no | - | supported | `EntityLeaveLevelEvent` | fired in `world/mod.rs` after an entity left the entity list: `World::remove_entity` (a kill, a discard, a despawn), the unload of its chunk, and a player that leaves; Pumpkin's `EntityRemoveEvent` still fires nowhere; the dragon fight removes the summoning crystals after it released its lock; test `one_event_per_fire_site_entity_leave_level_event` (removal, chunk unload, player leave); WIT v0.2 |
| EntityMobGriefingEvent | game | server | no | - | supported | `EntityMobGriefingEvent` | fired by `entity_events::can_entity_grief` where vanilla reads `mobGriefing` for an entity and NeoForge posts `canEntityGrief`: the turtle egg trample, the farmland trample, the enderman block pick-up and place goals, the remove block goal, the door break goal, the sheep grass eating, the wither block breaking, and the piglin item pick-up and wanted item search (the item sensor runs under the brain lock, so the piglin fires the event once before the brain tick on which the sensor runs and the sensor reads that answer; NeoForge fires it in the sensor for each item it tests); `can_grief` is settable; gap: the mob explosion interaction fires nothing, because `World::explode` has no source entity, and the other NeoForge sites (fox, rabbit, snow golem, ravager, evoker, silverfish, allay, villager farming, farmland trample, small fireball, projectile `mayInteract`, wither rose) have no `mobGriefing` check in Pumpkin; tests `change_a_settable_field_entity_mob_griefing_event`, `a_griefing_handler_decides_the_wanted_item_outside_the_brain_lock`; WIT v0.2 |
| EntityMountEvent | game | both | yes | - | supported | `EntityMountEvent` | fired in `entity/mod.rs`; WIT v0.2; EntityDismountEvent for dismounting |
| EntityStruckByLightningEvent | game | both | yes | - | supported | `EntityStruckByLightningEvent` | fired in `entity/lightning.rs` before `on_lightning_strike` of each struck entity, outside the lock of the struck set; a cancel spares the entity from the bolt; Pumpkin strikes an entity once per bolt, vanilla on every tick of the bolt; test `cancel_entity_struck_by_lightning_event`; WIT v0.2 |
| EntityTeleportEvent | game | server | yes | - | supported | `EntityTeleportEvent` | fired in `entity/mob/enderman.rs`; WIT v0.2; fired from the enderman only |
| EntityTeleportEvent.EnderEntity | game | both | yes | - | supported | `EntityTeleportEvent` | fired in `entity/mob/enderman.rs`; WIT v0.2; fired from the enderman only; NeoForge also covers the shulker |
| EntityTeleportEvent.EnderPearl | game | server | yes | - | supported | `PlayerTeleportEvent` | fired in `entity/player.rs`; WIT v0.2 |
| EntityTeleportEvent.ItemConsumption | game | both | yes | - | supported | `PlayerTeleportEvent` | fired in `entity/player.rs`; WIT v0.2; chorus fruit |
| EntityTeleportEvent.SpreadPlayersCommand | game | server | yes | - | supported | `EntityTeleportEventSpreadPlayersCommand` | fired in `command/commands/spreadplayers.rs` before each teleport, for players and other entities; `target` is settable; a cancel leaves the entity where it is; a handler of Pumpkin's `EntityTeleportEvent` does not get it; tests `change_a_settable_field_entity_teleport_event_spread_players_command`, `cancel_entity_teleport_event_spread_players_command`; WIT v0.2 |
| EntityTeleportEvent.TeleportCommand | game | server | yes | - | supported | `PlayerTeleportEvent` | fired in `entity/player.rs`; WIT v0.2; EntityTeleportEvent for non-players |
| EntityTravelToDimensionEvent | game | both | yes | - | supported | `EntityPortalEvent` | fired in `entity/mod.rs`; WIT v0.2; PlayerPortalEvent for players |
| ProjectileImpactEvent | game | both | yes | - | supported | `ProjectileImpactEvent` | fired before a projectile handles a hit: the shared tick of thrown projectiles in `entity/projectile/mod.rs` (snowballs, eggs, ender pearls, potions, experience bottles, fireballs, wither skulls, wind charges, llama spit, firework rockets), arrows, tridents, shulker bullets and the entity hook of a fishing bobber; `ray` is the block hit (position, face, point) or the entity hit; a cancel skips the hit and the projectile flies on, as the event class says (the 26.3 patch of `ThrowableProjectile` keeps the hit); gap: the block stop of a fishing bobber fires nothing; on a cancel, a shulker bullet and a fishing bobber fire the event once for each entity they overlap in the tick, where vanilla has one hit result per tick, and a shulker bullet still checks the entities after a cancelled block hit; arrows also fire `ProjectileHitEvent`; tests `cancel_projectile_impact_event`, `cancel_projectile_impact_event_of_an_arrow`; WIT v0.2 |
| RegisterSpawnPlacementsEvent | mod | both | no | - | supported | `NativeMod::register_spawn_placements` with `ironpumpkin_mods::registration::RegisterSpawnPlacementsEvent`; `check_spawn_rules` and the natural spawner read the merged placement | fires after `EntityAttributeModificationEvent`; placement type, heightmap and predicate with `And`, `Or` and `Replace` as `MergedSpawnPredicate`; the predicate gets no spawn reason or random source; a vanilla type without an entry in `SpawnPlacements` (78 of the 161 types in 26.3, among them `allay`, `bee`, `player` and every boat, minecart, projectile and display) takes its first registration as its placement, as a mod type does; the generated `has_spawn_placement` flag comes from the Extractor field of the same name in `assets/entities.json`; tests `a_spawn_placement_rejects_a_position`, `the_types_without_a_vanilla_placement_need_one_on_their_first_registration` and the other `spawn_placements::tests` unit tests |

#### `event.entity.item` (3: 3 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| ItemEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| ItemExpireEvent | game | both | no | - | supported | `ItemDespawnEvent` | fired in `entity/item.rs`; WIT v0.2 |
| ItemTossEvent | game | both | yes | - | supported | `PlayerDropItemEvent` | fired in `entity/player.rs`; WIT v0.2 |

#### `event.entity.living` (48: 47 supported, 1 planned)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| AnimalTameEvent | game | both | yes | - | supported | `EntityTameEvent` | fired in `entity/mob/mod.rs`; WIT v0.2 |
| ArmorHurtEvent | game | both | yes | - | supported | `PlayerItemDamageEvent` | fired in `entity/player.rs`; WIT v0.2; players only |
| BabyEntitySpawnEvent | game | both | yes | - | supported | `EntityBreedEvent` | fired in `entity/mob/mod.rs`; WIT v0.2 |
| EffectParticleModificationEvent | game | both | no | - | supported | `EffectParticleModificationEvent` (`pumpkin_core::plugin::living`) | fired for each active effect in `LivingEntity::sync_effect_particles` (vanilla `updateSynchronizedMobEffectParticles`), outside the effect lock; `visible` and `particle_color` apply; gap: Pumpkin sends the particle `minecraft:entity_effect` only, so the particle options are its ARGB colour; inside a v0.2 guest call of `living-entity.remove-effect` the fire reaches the native handlers only: a Wasm handler would wait for the root permit that the guest call holds, test `a_plugin_removes_an_effect_while_a_wasm_handler_listens_to_the_particle_event` (`crates/ironpumpkin-mods/tests/wasm_dispatch.rs`); WIT v0.2, test `a_plugin_hides_an_effect_particle_and_refuses_an_effect` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_effect_particle_modification_event` |
| EndermanAngerEvent | game | both | yes | - | supported | `EndermanAngerEvent` | fired in `entity/mob/enderman.rs` at the end of `is_player_staring` (vanilla `isBeingStaredBy`) when the stare and the line of sight hold; a cancel makes the stare not count, for the chase and the teleport goals; test `cancel_enderman_anger_event`; WIT v0.2 |
| FinalizeSpawnEvent | game | server | yes | - | supported | `CreatureSpawnEvent` | fired in `world/mod.rs`; WIT v0.2 |
| LivingBreatheEvent | game | both | no | - | supported | `EntityAirChangeEvent` | fired in `entity/breath.rs`; WIT v0.2 |
| LivingChangeTargetEvent | game | both | yes | - | supported | `EntityTargetEvent` | fired in `entity/mob/mod.rs`; WIT v0.2; EntityTargetLivingEntityEvent for living targets |
| LivingConversionEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| LivingConversionEvent.Post | game | both | no | - | supported | `LivingConversionEventPost` (`pumpkin_core::plugin::living`) | fired before the new mob joins the world in the conversions of a hoglin to a zoglin and of a piglin and a piglin brute to a zombified piglin; gap: the other vanilla conversions (zombie villager, drowned, stray, witch, mooshroom, tadpole and the others) are not in Pumpkin; WIT v0.2, test `a_plugin_cancels_a_destroy_block_and_receives_a_conversion` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_living_conversion_event_post`, `one_event_per_fire_site_living_conversion_event_post_of_a_piglin` |
| LivingConversionEvent.Pre | game | both | yes | - | supported | `EntityTransformEvent` | fired in `entity/mob/mod.rs`; WIT v0.2 |
| LivingDamageEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| LivingDamageEvent.Post | game | both | no | - | supported | `LivingDamageEventPost` (`pumpkin_core::plugin::living`) | fired at the end of `LivingEntity::damage_with_context` after the health changed, also after the death; `source` (damage type, direct and causing entity, position), the inflicted and health damage, the shield damage, the hurt cooldown and the reductions; `container` has every reduction apart (`InnateResistance` too); gap: `reductions.magic` of the WIT record holds `ENCHANTMENTS` and `MOB_EFFECTS` together, a shield that blocks the whole damage ends the hurt before the event (NeoForge fires it with the blocked damage), and only a mob or a player fires it (see the row of `EntityBase::damage` in "Mutators and their events"); WIT v0.2, test `a_plugin_changes_the_damage_of_a_living_damage_pre_and_reads_the_post` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_damage_event_pre`, `a_function_of_the_absorption_reduction_changes_the_split_with_the_health` |
| LivingDamageEvent.Pre | game | both | no | - | supported | `LivingDamageEventPre` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::damage_with_context` after the armor, the effects and the hurt cooldown and before the absorption; `new_damage()` and `set_new_damage` read and write the damage of the container, which holds the only damage value, and an infinite damage becomes the largest float; `container` (`DamageContainer`) shows the reductions and takes the post attack invulnerability ticks and the side effects; gap: a function that a handler adds to the container in this event runs only for the absorption, which comes after the event (NeoForge too: only the incoming event is early enough for the other reductions), and a shield that blocks the whole damage ends the hurt before the event (NeoForge fires it with 0 outside the hurt cooldown); WIT v0.2, test `a_plugin_changes_the_damage_of_a_living_damage_pre_and_reads_the_post` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_damage_event_pre`, `the_pre_container_changes_the_side_effects_and_shows_the_reductions` (`crates/pumpkin-core/tests/damage_container.rs`) |
| LivingDeathEvent | game | both | yes | - | supported | `EntityDeathEvent` | fired in `entity/living.rs`; WIT v0.2; `PlayerDeathEvent` for players: a cancel means no drops, no experience and no death screen, and the player stays at health 0 (`NeoForge` saves the entity on a cancel of `LivingDeathEvent`); `keep_inventory` starts as the game rule, and its value after the handlers rules the drops, the experience and what the respawn keeps; a spectator keeps its items whatever the value; `dropped_exp` starts as the experience of the death and the player drops what the handlers leave, but none when it keeps its levels; a value equal to the start value follows the levels and `keep_inventory` after the handlers |
| LivingDestroyBlockEvent | game | both | yes | - | supported | `LivingDestroyBlockEvent` (`pumpkin_core::plugin::living`) | fired for each block that a wither breaks around it and in `BreakDoorGoal::can_start` (NeoForge `CommonHooks.canEntityDestroy`); a cancel keeps the block; gap: the ender dragon breaks no blocks in Pumpkin; WIT v0.2, test `a_plugin_cancels_a_destroy_block_and_receives_a_conversion` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_living_destroy_block_event` |
| LivingDropsEvent | game | both | yes | - | supported | `LivingDropsEvent` (`pumpkin_core::plugin::living`) | fired once per death by `plugin::living_events::living_drops` with the drops that the death held back (`captureDrops`): a mob in `LivingEntity::on_death` (`Mob::on_die`, `pre_drop_death_loot`, the loot table, `Mob::drop_custom_death_loot` (the nether star of a wither), the equipment and `Mob::drop_inventory`), a player in `Player::handle_killed` (every inventory slot, also with `keep_inventory`, where the list is empty; a spectator death fires no event); a drop is `ItemDrop` (stack, position, velocity), not an item entity, and the server builds the item entities of the list as the handlers left it, each with `ItemSpawnEvent` and `EntityJoinLevelEvent` after the event; a cancel spawns nothing; no handler means no capture and the drops spawn as before; the capture is `capture_item_drops` (thread local, open only around `Mob::on_die`, `pre_drop_death_loot`, the loot drop with `Mob::drop_custom_death_loot`, the equipment drop and `Mob::drop_inventory`, where `World::spawn_item_at` and `Entity::spawn_at_location` record into it; `PluginManager::block_on_dispatch` takes the capture out while the handlers of a blocking event run, so an item that a handler spawns is not a drop of the death, because `captureDrops` is a field of the dying entity and holds only its own drops; a death that a handler causes inside the window opens its own capture and fires its own event); gaps: the pickup delay of a drop is not settable (40 for a drop of a player death, else 10), the `lootingLevel` of the javadoc is no field in 26.3, a player's own loot table (empty in vanilla) spawns outside the list, the experience is `LivingExperienceDropEvent` and fires before the equipment drops, `EntityConstructing` of a dropped item fires when the server builds the item entity, after this event and not for a drop that a handler removed or cancelled (NeoForge builds the entity before it captures it, so it fires before this event and also for a cancelled drop); WIT v0.2 (new record `living-drops-event-data` and `living-drop`, new case `living-drops` at the end of `event-type`, new `get-living-drops` and `set-living-drops`, additive; the native ABI changes because `Player::handle_killed` takes the damage source as a closure); tests `a_mob_death_fires_the_drops_event_once_and_spawns_the_list_that_the_handler_left`, `a_cancel_of_the_drops_event_drops_nothing_of_a_mob`, `a_player_death_fires_the_drops_event_once_with_every_stack`, `a_cancel_of_the_drops_event_drops_nothing_of_a_player`, `the_drops_event_fires_with_an_empty_list_when_the_player_keeps_the_inventory`, `the_nether_star_of_a_wither_is_a_drop_of_its_death`, `an_item_that_a_handler_drops_inside_the_drop_window_is_not_a_drop_of_the_death`, `a_kill_that_the_killer_refuses_fires_no_drops_event_and_drops_nothing`, `living_drops_no_handler` (no handler), `a_plugin_edits_the_drops_of_a_death` (`crates/pumpkin-wasm-host/tests`), `living_drops_event_of_a_death` (`wasm_dispatch`) |
| LivingDrownEvent | game | both | yes | - | supported | `LivingDrownEvent` (`pumpkin_core::plugin::living`) | fired in each tick that a player is out of air under water (`BreathManager::tick`); `drowning` is `true` in the tick of the drowning damage; `drowning`, `damage_amount` and `bubble_count` apply, and a cancel deals no damage; gap: Pumpkin ticks the air of players only, and `bubble_count` has no effect on the server, as in vanilla; WIT v0.2, test `a_plugin_changes_a_knockback_a_fall_and_a_drown` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_drown_event`, `cancel_living_drown_event` |
| LivingEntityUseItemEvent | game | both | no | - | supported | `LivingEntityUseItemEvent` (`pumpkin_core::plugin::living`) | concrete parent: a `ParentEventHandler` gets `LivingEntityUseItemEventStart`, `Tick` and `Stop`; gap: `Finish` is `PlayerItemConsumeEvent`, which does not reach the parent; test `cancel_living_entity_use_item_event_start` |
| LivingEntityUseItemEvent.Finish | game | both | no | - | supported | `PlayerItemConsumeEvent` | fired in `entity/living.rs` at the finish of the use of a consumable, before its effects and before the stack changes; `NeoForge` fires it after `finishUsingItem` and lets a handler replace the result stack, while this event is cancellable: a cancel ends the use and changes nothing; WIT v0.2; players only |
| LivingEntityUseItemEvent.Start | game | both | yes | - | supported | `LivingEntityUseItemEventStart` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::set_active_hand` (vanilla `startUsingItem`) for players and mobs, only when no use runs, as vanilla starts only then (a brush calls `set_active_hand` again to refresh its use); `duration` applies, and a cancel or a negative duration starts no use; WIT v0.2, test `a_plugin_sets_the_durations_of_the_item_use_events_and_cancels_them` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_living_entity_use_item_event_start`, `one_event_per_fire_site_living_entity_use_item_event_start` |
| LivingEntityUseItemEvent.Stop | game | both | yes | - | supported | `LivingEntityUseItemEventStop` (`pumpkin_core::plugin::living`) | fired in `Player::release_using_item` (vanilla `releaseUsingItem`) when the Java or Bedrock client releases the item; a cancel skips the release of the item, so a bow shoots nothing, and the use stops; WIT v0.2, test `a_plugin_sets_the_durations_of_the_item_use_events_and_cancels_them` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_living_entity_use_item_event_stop` |
| LivingEntityUseItemEvent.Tick | game | both | yes | - | supported | `LivingEntityUseItemEventTick` (`pumpkin_core::plugin::living`) | fired in the living tick before the item ticks; `duration` becomes the remaining use ticks and a cancel sets them to -1; with no remaining tick a consumable finishes in that tick and a crossbow keeps its use, as vanilla keeps the use of a `useOnRelease` item; gap: another item stops being used, because the server finishes only consumables, and the event no longer fires for a crossbow with no remaining tick; WIT v0.2, test `a_plugin_sets_the_durations_of_the_item_use_events_and_cancels_them` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_entity_use_item_event_tick`, `cancel_living_entity_use_item_event_tick`, `living_entity_use_item_event_tick_of_zero_on_other_items` |
| LivingEquipmentChangeEvent | game | both | no | - | supported | `LivingEquipmentChangeEvent` (`pumpkin_core::plugin::living`) | fired by `LivingEntity::detect_equipment_updates` (vanilla `detectEquipmentUpdates` and `collectEquipmentChanges`), which the living tick runs after the arrow and stinger counts, once for each slot whose stack differs from the stack of the last diff, in the order of `EquipmentSlot.VALUES`, with the stack of the last diff as `from` and the stack now as `to`, before the attribute modifiers of the new stacks apply and before the packet goes out; the diff replaces the 35 direct sends of `send_equipment_changes` (removed): a slot that anything wrote goes out with the next diff, in one `CSetEquipment` packet with every changed slot, and a swap of the hands sends the entity status 55 (`SwapHands`) in place of the stacks, as `handleHandSwap` does; the first diff of an entity compares with empty slots, so an entity that joins fires the event for each worn stack; `from` and `to` are copies, as the event has no setter; gaps: `stopLocationBasedEffects` of the previous stack has no Pumpkin counterpart, and the location-changed enchantment effects run for the feet slot only, where vanilla `runLocationChangedEffects` runs them for every changed slot whose enchantment slot group matches; the modifiers of a broken stack are skipped, as `collectEquipmentChanges` skips `isBroken`; tests `the_event_fires_once_for_each_changed_slot_in_slot_order`, `a_player_fires_the_event_for_the_held_item_the_off_hand_and_armor`, `the_diff_sends_a_slot_that_a_direct_write_missed`, `a_swap_of_the_hands_sends_the_status_and_not_the_stacks` (`crates/pumpkin-core/tests/living_equipment_diff.rs`); WIT v0.2, test `a_plugin_reads_the_slot_and_the_stacks_of_an_equipment_change` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| LivingEvent (abstract) | game | both | no | - | planned | shared fields of 98 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 83 supported, 8 planned, 5 not supported, 2 client-only |
| LivingEvent.LivingJumpEvent | game | both | no | - | supported | `LivingEventLivingJumpEvent` (`pumpkin_core::plugin::living`) | fired after a mob jumps in `LivingEntity::jump` (vanilla `jumpFromGround`) and in `Player::jump`, which the server calls for the jump that the movement packets show; gap: the client already moved the player, so a handler cannot change the jump, and the jumps of horses, camels and slimes are not in Pumpkin; WIT v0.2, test `a_plugin_receives_a_jump_and_changes_a_visibility` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_living_jump_event`, `one_event_per_fire_site_living_jump_event_of_a_mob` |
| LivingEvent.LivingVisibilityEvent | game | both | no | - | supported | `LivingEventLivingVisibilityEvent` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::visibility_percent` (vanilla `getVisibilityPercent`) for the target selection of mobs and piglins; `visibility_modifier` applies, at least 0 and at most 10; WIT v0.2, test `a_plugin_receives_a_jump_and_changes_a_visibility` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_living_visibility_event` |
| LivingExperienceDropEvent | game | both | yes | - | supported | `LivingExperienceDropEvent` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::on_death` before the experience drop of a player or of a mob that a player killed; `dropped_experience` applies, and a cancel drops none; `attacking_player` is the killer or the player that hurt the entity last; for a player it has the `dropped_exp` that a handler of `PlayerDeathEvent` set; a player drops experience at every death, also without a player hit and with `mob_drops` off (the amount is 0 with `keep_inventory`, and a spectator fires none); gap: the ender dragon drops no experience in Pumpkin; WIT v0.2, test `a_plugin_cancels_an_experience_drop_and_replaces_a_projectile` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_living_experience_drop_event`, `change_a_settable_field_living_experience_drop_event` |
| LivingFallEvent | game | both | yes | - | supported | `LivingFallEvent` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::handle_fall_damage` after the flight check and the fall statistic of a player; `distance` and `damage_multiplier` apply, and a cancel deals no fall damage; gap: the fall distance of a player comes from its client, and an entity immune to fall damage fires nothing; WIT v0.2, test `a_plugin_changes_a_knockback_a_fall_and_a_drown` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_fall_event`, `cancel_living_fall_event` |
| LivingGetProjectileEvent | game | both | no | - | supported | `LivingGetProjectileEvent` (`pumpkin_core::plugin::living`) | fired by `living_events::player_projectile` (vanilla `Player.getProjectile`) for the use and the release of a bow and the use and the load of a crossbow, and for the bow and crossbow attacks of mobs (`Monster.getProjectile`); `projectile` applies; gap: a projectile that a handler sets is a copy, so the server takes nothing from the inventory for it; WIT v0.2, test `a_plugin_cancels_an_experience_drop_and_replaces_a_projectile` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_get_projectile_event`, `change_a_settable_field_living_get_projectile_event_of_a_crossbow` |
| LivingHealEvent | game | both | yes | - | supported | `EntityRegainHealthEvent` | fired at the start of `LivingEntity::heal`, for every call, also with an amount of 0 and for the dead; `amount` is settable and a value that is not finite keeps the amount before the event; a cancel heals nothing; then an amount that is not above 0 heals nothing (`if (heal <= 0) return`), so the negative amount of an overflowing instant health amplifier takes no health, unlike vanilla; WIT v0.2; tests `change_a_settable_field_living_heal_event`, `living_heal_event_fires_for_every_heal_and_heals_only_a_positive_amount` |
| LivingIncomingDamageEvent | game | both | yes | - | supported | `EntityDamageEvent` | fired in `entity/item.rs`, `entity/living.rs`, after the invulnerability, death and fire returns; a living entity's hit with a negative damage returns false before the event and fires no event, as NeoForge (`LivingEntity.java.patch`, "Avoid negative base damage"), where vanilla clamps it to 0 and goes on (owner decision, 2026-12-11), test `a_hit_with_a_negative_damage_returns_false_and_fires_no_event`; the check is in `living.rs` only, an item takes the damage as it is; the rolled-up armadillo and the closed shulker keep their reduced negative damage for this return (no clamp, as `Armadillo.hurtServer` has none), tests `a_rolled_up_armadillo_fires_no_incoming_event_for_a_hit_below_one` and `a_closed_shulker_fires_no_incoming_event_for_a_negative_damage`; a handler that kills the entity in the event, in `EntityDamageByEntityEvent` or in `EntityDamageByBlockEvent` stops the hit, as NeoForge's `isDeadOrDying` check does, so the entity dies once, tests `a_hit_whose_incoming_handler_killed_the_entity_stops`, `a_by_entity_handler_that_kills_the_entity_gives_one_death_event`, `a_by_block_handler_that_kills_the_entity_gives_one_death_event`; a damage that is NaN or infinite shows a handler the largest float, and the hit takes the container's damage back only from a handler that changed it, so the result does not depend on whether a handler listens (tests `a_nan_damage_from_the_front_kills_when_a_handler_changes_nothing`, `an_infinite_damage_from_the_front_kills_when_a_handler_changes_nothing`, `a_nan_damage_does_not_destroy_an_item_when_a_handler_changes_nothing`); a handler changes the container through its methods and does not replace it, a replacement drops the reduction functions, the source and the blocked damage that other handlers set; WIT v0.2; EntityDamageByEntityEvent and EntityDamageByBlockEvent carry the source, and a negative damage that a handler of one of them writes becomes 0, tests `a_negative_damage_of_a_by_entity_handler_does_not_raise_the_next_hit_in_the_cooldown` and `a_negative_damage_of_a_by_block_handler_does_not_raise_the_next_hit_in_the_cooldown`; `damage()` and `set_damage` read and write the damage of `container` (`DamageContainer`), the only holder of the damage; `container` takes `add_modifier` for each `Reduction`, the new damage and the post attack invulnerability ticks, and the host applies them; tests `a_function_of_the_armor_reduction_changes_the_final_damage`, `a_function_of_the_enchantment_reduction_changes_the_final_damage`, `a_function_of_the_mob_effect_reduction_changes_the_final_damage`, `a_function_of_the_invulnerability_reduction_changes_the_damage_within_the_cooldown`, `the_incoming_container_changes_the_damage_and_the_cooldown` (`crates/pumpkin-core/tests/damage_container.rs`); only a living entity has the container |
| LivingKnockBackEvent | game | both | yes | - | supported | `LivingKnockBackEvent` (`pumpkin_core::plugin::living`) | fired before the knockback resistance for the knockback of a damage and of a player attack (`combat::handle_knockback`); a mob that replaces the knockback (`Mob::mob_knockback`, the sulfur cube with a body item) fires no event, as vanilla `SulfurCube.knockback` does not call `super.knockback`, where NeoForge posts the event; `strength`, `ratio_x` and `ratio_z` apply, and a negative or not finite strength or a ratio that is not finite keeps the values before the event; a cancel gives no knockback; upstream `EntityKnockbackEvent` stays unfired; gap: Pumpkin knocks back before the health changes, where vanilla runs `actuallyHurt` first; WIT v0.2, test `a_plugin_changes_a_knockback_a_fall_and_a_drown` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_living_knock_back_event`, `change_a_settable_field_living_knock_back_event`, `a_plugin_that_writes_back_a_nan_knockback_keeps_the_vanilla_knockback` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| LivingShieldBlockEvent | game | both | no | - | supported | `LivingShieldBlockEvent` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::damage_with_context` for a damage to an entity that holds up a shield, also for a damage that bypasses the shield (`original_blocked` is `false`, the blocked damage follows the facing of the shield), not for a damage of 0 (a damage type that bypasses the shield is then not blocked, as in NeoForge 26.4) and not for a NaN damage, which no shield blocks (NeoForge fires it with NaN, with the same outcome: no block, no durability loss); `blocked`, `blocked_damage` and `shield_damage` apply, and the rest of a partly blocked damage goes on; gap: it also fires for an arrow with piercing, where vanilla blocks nothing before the event; WIT v0.2, test `a_plugin_unblocks_a_shield_and_sets_its_durability_loss` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_living_shield_block_event`, `change_a_settable_field_living_shield_block_event_partly` |
| LivingSwapItemsEvent (abstract) | game | both | no | - | supported | shared fields of 1 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 1 supported |
| LivingSwapItemsEvent.Hands | game | both | yes | - | supported | `PlayerSwapHandItemsEvent` | fired in `entity/player.rs`; WIT v0.2; players only |
| LivingUseTotemEvent | game | both | yes | - | supported | `EntityResurrectEvent` | fired in `entity/living.rs`; WIT v0.2 |
| MobDespawnEvent | game | server | no | setResult(Result) | supported | `MobDespawnEvent` | fired at the start of `MobEntity::check_despawn`, once per mob and tick, also for a persistent mob; `result` is settable: `Allow` removes the mob, `Deny` skips the check and resets `no_action_time` (`mob.setNoActionTime(0)`), `Default` runs it; the wither fires it too, then resets `no_action_time` at every check (vanilla `WitherBoss.checkDespawn`; `World::tick` removes it on Peaceful before the check, as every mob that its type does not allow there), and the ender dragon has no check and fires none (vanilla `EnderDragon.checkDespawn` is empty); tests `change_a_settable_field_mob_despawn_event`, `deny_mob_despawn_event`, `the_ender_dragon_has_no_despawn_check`, `the_wither_resets_its_idle_time_at_every_despawn_check`, `the_wither_fires_the_mob_despawn_event`, `a_wither_is_removed_on_peaceful`; WIT v0.2 |
| MobEffectEvent (abstract) | game | both | no | - | supported | shared fields of 4 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 4 supported |
| MobEffectEvent.Added | game | both | no | - | supported | `EntityPotionEffectEvent` | fired in `entity/living.rs`; WIT v0.2; action added |
| MobEffectEvent.Applicable | game | both | no | setResult(Result) | supported | `MobEffectEventApplicable` (`pumpkin_core::plugin::living`) | fired in `LivingEntity::add_effect` before `MobEffectEvent.Added`; `result` applies; gap: Pumpkin knows no source entity of an effect, so `effect_source` is `None`, and an entity that is not in its world yet fires nothing (vanilla fires it); WIT v0.2, test `a_plugin_hides_an_effect_particle_and_refuses_an_effect` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_mob_effect_event_applicable` |
| MobEffectEvent.Expired | game | both | yes | - | supported | `EntityPotionEffectEvent` | fired in `entity/living.rs`; WIT v0.2; action expired |
| MobEffectEvent.Remove | game | both | yes | - | supported | `EntityPotionEffectEvent` | fired in `entity/living.rs`; WIT v0.2; action removed |
| MobSpawnEvent (abstract) | game | server | no | - | supported | shared fields of 3 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 3 supported |
| MobSpawnEvent.PositionCheck | game | server | no | setResult(Result) | supported | `MobSpawnEventPositionCheck` | fired for a created mob in the natural spawner and the chunk generation spawns (`world/natural_spawner.rs`), in `spawn_util::try_spawn_mob` (the warden of a sculk shrieker) and in the mob spawner block, with the spawn type and the spawner position; `result` is settable; `Default` keeps the check of Pumpkin at the site: the obstruction check of the summon, and none elsewhere, because Pumpkin has no `Mob.checkSpawnRules`; test `change_a_settable_field_mob_spawn_event_position_check`; WIT v0.2 |
| MobSpawnEvent.SpawnPlacementCheck | game | server | no | setResult(Result) | supported | `MobSpawnEventSpawnPlacementCheck` | fired at the end of `check_spawn_rules` (vanilla `SpawnPlacements.checkSpawnRules`) for the natural spawner and the chunk generation spawns, with the result of the spawn rules as `default_result`; `result` is settable; no random source; the peaceful check of Pumpkin is inside the rules, so it reaches the handler, where vanilla returns before the event; gap: the mob spawner block and zombie reinforcements read no spawn rules in Pumpkin; test `change_a_settable_field_mob_spawn_event_spawn_placement_check`; WIT v0.2 |
| MobSplitEvent | game | both | yes | - | supported | `MobSplitEvent` | fired in `cube_mob::split_on_removal` when a dead or dying slime or magma cube leaves the world (vanilla `Slime.remove`), before the children spawn; `children` is settable, and the server spawns only new entities of the list; a cancel spawns no child; Pumpkin's `SlimeSplitEvent` fires before it and can cancel the split or change the number of children; tests `change_a_settable_field_mob_split_event`, `cancel_mob_split_event`; WIT v0.2, where a handler keeps a subset of the children |
| SpawnClusterSizeEvent | game | both | no | - | supported | `SpawnClusterSizeEvent` | fired in `spawn_category_for_position` after each natural spawn, with the mob and the limit per chunk of its type (vanilla `getMaxSpawnClusterSize`); `size` is settable; gap: the mob is not in the world yet, because the natural spawner of Pumpkin adds the pack after the loop, where vanilla fires after `addFreshEntityWithPassengers`; test `change_a_settable_field_spawn_cluster_size_event`; WIT v0.2 |

#### `event.entity.player` (68: 60 supported, 3 planned, 5 not supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| AdvancementEvent (abstract) | game | both | no | - | planned | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 1 supported, 1 planned |
| AdvancementEvent.AdvancementEarnEvent | game | both | no | - | supported | `PlayerAdvancementDoneEvent` | fired in `entity/player/advancement.rs`; WIT v0.2 |
| AdvancementEvent.AdvancementProgressEvent | game | both | no | - | supported | `AdvancementEventAdvancementProgressEvent` (`pumpkin_core::plugin::player`) | fired for each criterion that `PlayerAdvancement::award` grants and `revoke` revokes, as `PlayerAdvancements.award` and `revoke` fire it right after the progress changed; the progress changes under the advancement lock, so both functions note the change (only while a handler listens) and the caller fires after it released the lock: `finish_award` calls `finish_progress` before the completion event and the rewards, and a revoke caller calls `finish_progress` (the `advancement` command, the v0.1 host and, deferred until the guest call ends because its import is synchronous, the v0.2 host); the event carries the advancement id, the criterion name, the progress type and a copy of the progress after the change (`done`, the completed and the remaining criteria), where NeoForge hands out the live `AdvancementProgress`; a trigger that awards a criterion fires it; tests `advancement_progress_event_fires_for_a_grant_and_a_revoke_after_the_lock`; WIT v0.2, test `a_plugin_reads_an_advancement_progress` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| AnvilCraftEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| AnvilCraftEvent.Post | game | both | no | - | supported | `AnvilCraftEventPost` | fired by `player_events::fire_anvil_take` after the slot click released the screen-handler lock, after the levels are paid, the inputs are used and the anvil update event fired; not fired after a cancelled Pre; WIT v0.2, test `a_plugin_cancels_an_anvil_take_and_reads_the_post` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_anvil_craft_event_pre`, `anvil_craft_events_handler_closes_the_screen_or_changes_the_inputs` |
| AnvilCraftEvent.Pre | game | both | yes | - | supported | `AnvilCraftEventPre` | when a handler listens (`InventoryPlayer::listens_to_anvil_craft`), a click that takes the result takes the inputs and the output out of their slots, and `player_events::fire_anvil_take` fires the event after the slot click released the screen-handler lock, before the cost is paid; the player gets the output with or without a cancel; a cancel skips the levels, the damage of the anvil and the Post, as `AnvilMenu#onTake` of `NeoForge` returns, and the inputs become `new_left` and `new_right`, empty by default (`NeoForge` leaves the inputs in the anvil); a handler that closes the anvil does not stop the take: the player gets the output and what the handler put back; for a player that left, both fall to the ground after a cancel, and without a cancel the take is undone, because the saved player cannot pay: the inputs fall to the ground, with no output, no levels, no damage and no Post; WIT v0.2, test `a_plugin_cancels_an_anvil_take_and_reads_the_post` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_anvil_craft_event_pre`, `anvil_craft_events_handler_closes_the_screen_or_changes_the_inputs` |
| ArrowLooseEvent | game | both | yes | - | supported | `ArrowLooseEvent` | fired in `BowItem::release_bow` for players; `charge` written back, a cancel shoots nothing; WIT v0.2, test `a_plugin_sets_the_action_of_a_nock_and_the_charge_of_a_loose` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_arrow_loose_event`; `has_ammo` has no NeoForge 26.4 member |
| ArrowNockEvent | game | both | yes | setAction(InteractionResult) | supported | `ArrowNockEvent` | fired in the bow `normal_use`; a cancel or a set `action` stops the draw, Pumpkin's item use returns no result; WIT v0.2, test `a_plugin_sets_the_action_of_a_nock_and_the_charge_of_a_loose` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_arrow_nock_event` |
| AttackEntityEvent | game | both | yes | - | supported | `EntityDamageByEntityEvent` | fired in `entity/living.rs`; WIT v0.2; fires later, after the damage is computed |
| BonemealEvent | game | both | yes | - | supported | `BlockFertilizeEvent` | fired in `block/registry.rs`; WIT v0.2 |
| CanContinueSleepingEvent | game | both | no | - | supported | `CanContinueSleepingEvent` (`pumpkin_core::plugin::living`) | fired by `Player::wake_when_the_bed_rule_ends_sleep` (vanilla `Player.tick`, each tick that a player sleeps in a bed block: the problem is `OTHER_PROBLEM` when the bed rule of the level does not allow sleep, as at day) and by `Player::wake_when_the_bed_is_gone` (vanilla `LivingEntity.tick`, `checkBedExists`: `OTHER_PROBLEM` when the block of the bed is no bed) and by the villager tick (`check_bed_exists`); no lock is held at the fires; `may_continue_sleeping` is settable and a false value wakes the entity (`wake_up`, and the bed check also clears the sleep timer as `stopSleeping` does); gap: Pumpkin has one bed rule per dimension for all beds, where vanilla reads an environment attribute per bed block, and `BedSleepingProblem` has the message only; tests `a_sleeping_player_wakes_at_day_and_a_handler_can_keep_it_asleep`, `a_sleeping_player_wakes_when_the_bed_is_gone_unless_a_handler_keeps_it`; WIT v0.2, test `a_plugin_keeps_a_sleeper_asleep_after_a_problem` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| CanPlayerSleepEvent | game | server | no | - | supported | `PlayerBedEnterEvent` | fired in `block/blocks/bed.rs`, `block/blocks/straw_bed.rs`; WIT v0.2 |
| ClientInformationUpdatedEvent | game | server | no | - | supported | `ClientInformationUpdatedEvent` | fired in `net/java/play/client_information.rs` after the settings are stored; Java only; WIT v0.2, test `a_plugin_reads_a_trade_and_the_client_information` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_client_information_updated_event` |
| CriticalHitEvent | game | both | no | - | supported | `CriticalHitEvent` | fired in `Player::attack`; `critical_hit`, `damage_multiplier`, `disable_sweep` written back; the sprint knockback and the mace smash keep the vanilla attack type, only the sound and the particle follow the event; Pumpkin's `AttackType::new` never marks a falling mace hit critical (vanilla does), so `vanilla_critical` is `false` there; WIT v0.2, test `a_plugin_changes_a_critical_hit_and_stops_a_sweep` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_critical_hit_event`, `forced_critical_hit_keeps_the_sprint_knockback_and_the_mace_smash` |
| CustomClickActionEvent | game | server | yes | - | supported | `DialogClickActionEvent` | fired in `net/java/mod.rs`; WIT v0.2; custom click actions from dialogs |
| FluidTooltipEvent | game | both | no | - | not supported | - | tooltip lines are built by the client; Pumpkin never builds them |
| ItemEntityPickupEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| ItemEntityPickupEvent.Post | game | both | no | - | supported | `ItemEntityPickupEventPost` | fired in `ItemEntity::on_player_collision` after the items moved; WIT v0.2, test `a_plugin_cancels_an_orb_pickup_and_forces_an_item_pickup` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_item_entity_pickup_events` |
| ItemEntityPickupEvent.Pre | game | both | no | setCanPickup(TriState) | supported | `ItemEntityPickupEventPre` | fired in `ItemEntity::on_player_collision` for a living player that is not a spectator, before the pickup delay check; `can_pickup` (`TriState`) applied; `EntityPickupItemEvent` fires after the insert and cannot stop it; WIT v0.2, test `a_plugin_cancels_an_orb_pickup_and_forces_an_item_pickup` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_item_entity_pickup_events` |
| ItemFishedEvent | game | both | yes | - | supported | `PlayerFishEvent` | fired in `entity/projectile/fishing_bobber.rs`; WIT v0.2 |
| ItemTooltipEvent | game | both | no | - | not supported | - | tooltip lines are built by the client; Pumpkin never builds them |
| PermissionsChangedEvent | game | server | yes | - | supported | `PermissionsChangedEvent` (`pumpkin_core::plugin::player`) | fired by `plugin::server_events::permission_change_cancelled` before the op list changes, in the op and deop commands, in `op_player` and `deop_player` of the v0.1 and v0.2 hosts and in the operator methods of the server management protocol (`operators/add`, `remove`, `clear` and `set`, `net/management/handlers.rs`), for an online player and only when the level changes, as `EventHooks.onPermissionChanged`; `old_level` is the level of the op list entry; a cancel leaves the op list and the level of the player; `Player::change_permission_lvl`, which the permission level call of the v0.1 and v0.2 hosts uses, fires it with the level of the player as the old level, because that call does not touch the op list (NeoForge has no such call); tests `permissions_changed_event_of_op_and_deop`, `cancel_permissions_changed_event`, `the_management_operator_methods_fire_permissions_changed_event`, `change_permission_lvl_fires_permissions_changed_event`; WIT v0.2, test `a_plugin_reads_the_levels_of_a_permission_change_and_cancels_it` |
| PlayerContainerEvent | game | both | no | - | supported | `PlayerContainerEvent` | concrete parent: a `ParentEventHandler` gets `InventoryOpenEvent` and `InventoryCloseEvent`; test `handler_on_a_parent_player_container_event` |
| PlayerContainerEvent.Close | game | both | no | - | supported | `InventoryCloseEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerContainerEvent.Open | game | both | no | - | supported | `InventoryOpenEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerDestroyItemEvent | game | both | no | - | supported | `PlayerItemBreakEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerEnchantItemEvent | game | both | no | - | supported | `PlayerEnchantItemEvent` | fired by `container_events::on_button_click` after the levels and the lapis are paid and the enchantments apply, after the screen-handler lock is released; the table writes `enchanted_item` back to slot 0 when slot 0 still holds the enchanted item; a handler that closes the table, or a player that leaves, gets the rest of the lapis back; WIT v0.2, test `a_plugin_changes_the_stacks_of_a_brew_and_reads_an_enchant` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_enchantment_events`, `enchanting_events_handler_closes_the_screen`, `player_enchant_item_event_fires_after_the_lapis_is_paid` |
| PlayerEvent (abstract) | game | both | no | - | planned | shared fields of 60 subclasses | abstract: the bus rejects listeners on abstract events (EventBus 8.0.5 `addToListeners`); subclasses: 48 supported, 5 planned, 5 not supported, 2 client-only |
| PlayerEvent.BreakSpeed | game | both | yes | - | supported | `PlayerEventBreakSpeed` | fired in `block::calc_block_breaking` on every mining step; `new_speed` written back, a cancel gives -1; the client also predicts break speed; WIT v0.2, test `a_plugin_slows_the_mining_and_refuses_the_harvest_of_a_block` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_break_speed_and_harvest_check` |
| PlayerEvent.Clone | game | both | no | - | supported | `PlayerEventClone` (`pumpkin_core::plugin::player`) | fired by `plugin::player_events::cloned` from `World::respawn_player` (`was_death` is `!alive`) after the respawn reset (experience, inventory, health, food) and before `PlayerRespawnEvent`, so a handler sees the reset player and what it writes stays; the End exit fires it from the exit portal in `world/portal/mod.rs` (`was_death` false) at the portal, before the credits and the teleport, and fires no `PlayerRespawnPositionEvent` and no `PlayerRespawnEvent` (the exit does not go through `respawn_player`, where NeoForge fires the respawn position event, Clone and `PlayerRespawnEvent` with `endConquered` true after the credits: gap, not changed); `World::respawn_player` and the End exit keep the same `Arc<Player>`, so `original` is `player`, one object that already holds the new state, and a handler reads the old state from `original_state`: `clone_snapshot` takes the experience level, progress and total before the reset, only while a handler listens, and `cloned` adds the attachments that the death dropped (`AttachmentHooks::clone_player` returns them; a native mod reads them with `ironpumpkin_mods::attachments::dropped_data`); the death without `keepInventory` drops every inventory slot (`Player::handle_killed`, as `Player.dropEquipment`), so after it the reset finds nothing to clear and `original_state` holds no stack, and with `keepInventory` it holds the non-empty stacks of the kept inventory; `cloned` copies the attachments first (`AttachmentInternals.onPlayerClone`, a Normal-priority handler of the event on NeoForge, so a handler of any priority sees the copied attachments, where NeoForge shows a Highest or High handler the old attachments on `original`), then starts the equipment diff of the player from empty slots (as a new `ServerPlayer`, so the next tick fires `LivingEquipmentChangeEvent` for each worn stack), then fires the event; tests `player_event_clone_fires_on_a_death_respawn_before_the_respawn_event`, `a_clone_handler_write_survives_the_respawn`, `a_clone_handler_sees_the_player_after_the_respawn_reset`, `a_clone_handler_reads_the_old_experience_from_the_snapshot`, `a_clone_handler_reads_an_empty_inventory_after_a_death_that_dropped_everything`, `a_clone_handler_reads_the_kept_inventory_with_keep_inventory`, `a_clone_handler_health_write_survives_the_respawn`, `player_event_clone_fires_on_the_end_exit_without_a_death` (it runs the End exit code of `PortalType::End`); WIT v0.2 (the new record `player-clone-snapshot` and the new function `player-event-clone-original-state` of the event resource, additive), tests `a_plugin_reads_the_clone_of_a_player`, `a_plugin_reads_the_old_state_of_a_clone` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| PlayerEvent.HarvestCheck | game | both | no | - | supported | `PlayerEventHarvestCheck` | fired in `Player::can_harvest` (mining speed and drops); `can_harvest` written back; inside a v0.2 guest call of `player.can-harvest-block` the fire reaches the native handlers only: a Wasm handler would wait for the root permit that the guest call holds, test `a_plugin_checks_a_harvest_while_a_wasm_handler_listens_to_the_harvest_check` (`crates/ironpumpkin-mods/tests/wasm_dispatch.rs`); WIT v0.2, test `a_plugin_slows_the_mining_and_refuses_the_harvest_of_a_block` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_break_speed_and_harvest_check` |
| PlayerEvent.ItemCraftedEvent | game | both | no | - | supported | `CraftItemEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerEvent.ItemSmeltedEvent | game | both | no | - | supported | `FurnaceExtractEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerEvent.ItemSmithedEvent | game | both | no | - | planned | `SmithItemEvent` | Pumpkin fires `SmithItemEvent` in `entity/player.rs` with the player and the recipe id only, and a handler can cancel it; NeoForge passes the input container and the result, fires it before the inputs shrink, and has no cancel |
| PlayerEvent.LoadFromFile | game | both | no | - | supported | `PlayerEventLoadFromFile` | fired in `Server::add_player` after the data load; `player_file(suffix)`; WIT v0.2, test `a_plugin_receives_the_tracking_and_the_player_file_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_player_file_events` |
| PlayerEvent.NameFormat | game | both | no | - | supported | `PlayerEventNameFormat` | fired in `Player::get_display_name` when no name is set through the API; not cached, fires on every read; WIT v0.2, test `a_plugin_renames_a_player_in_the_chat_and_in_the_tab_list` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_name_format_events` |
| PlayerEvent.PlayerChangeGameModeEvent | game | both | yes | - | supported | `PlayerGamemodeChangeEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerEvent.PlayerChangedDimensionEvent | game | both | no | - | supported | `PlayerChangedWorldEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerEvent.PlayerLoggedInEvent | game | both | no | - | supported | `PlayerJoinEvent` | fired in `world/mod.rs`; WIT v0.2 |
| PlayerEvent.PlayerLoggedOutEvent | game | both | no | - | supported | `PlayerLeaveEvent` | fired in `world/mod.rs`; WIT v0.2 |
| PlayerEvent.PlayerRespawnEvent | game | both | no | - | supported | `PlayerRespawnEvent` | fired in `world/mod.rs` as the last step of `World::respawn_player`, after the respawn position event, `PlayerEventClone`, the teleport request, the world info and the Bedrock refresh, as `PlayerList.respawn` does, so a handler's teleport and state writes stay (an upstream plugin that read the player in this event before the reset now reads the reset player, see `docs/porting-from-neoforge/events.md`); test `a_respawn_event_handler_write_survives_the_respawn`; WIT v0.2 |
| PlayerEvent.SaveToFile | game | both | no | - | supported | `PlayerEventSaveToFile` | fired in `ServerPlayerData` on leave, periodic save and `save_all_players` while saving is enabled, with the player handle of the caller (a leaving player is no longer in the player list); the periodic save fires before the asynchronous write and does not report whether the write succeeds; WIT v0.2, test `a_plugin_receives_the_tracking_and_the_player_file_events` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_player_file_events`, `one_event_per_fire_site_logout_save_and_stop_tracking` |
| PlayerEvent.StartTracking | game | both | no | - | supported | `PlayerEventStartTracking` | fired in `TrackedEntity::add_pairing`, after the iteration of the entity map (`player_events::Deferral`); WIT v0.2, test `a_plugin_receives_the_tracking_and_the_player_file_events` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_tracking_events`, `tracking_events_fire_after_the_entity_map_iteration` |
| PlayerEvent.StopTracking | game | both | no | - | supported | `PlayerEventStopTracking` | fired in `TrackedEntity::remove_player`, `forget_player` and `broadcast_removed`, after the iteration of the entity map; a player that leaves the world (logout, cross-dimension respawn) gets it through `player_events::untrack_leaving_player`; WIT v0.2, test `a_plugin_receives_the_tracking_and_the_player_file_events` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_tracking_events`, `tracking_events_fire_after_the_entity_map_iteration`, `one_event_per_fire_site_logout_save_and_stop_tracking` |
| PlayerEvent.TabListNameFormat | game | both | no | - | supported | `PlayerEventTabListNameFormat` | fired in `Player::get_tab_list_name` when no name is set through the API; not cached, fires on every read (NeoForge caches it until `refreshTabListName`); `set_tab_list_name` sends the change; inside a v0.2 guest call of `player.get-tab-list-name` the fire reaches the native handlers only: a Wasm handler would wait for the root permit that the guest call holds, test `a_plugin_reads_a_tab_list_name_while_a_wasm_handler_listens_to_the_name_event` (`crates/ironpumpkin-mods/tests/wasm_dispatch.rs`); WIT v0.2, test `a_plugin_renames_a_player_in_the_chat_and_in_the_tab_list` (`crates/pumpkin-wasm-host-v0_2/tests`); test `change_a_settable_field_name_format_events` |
| PlayerFlyableFallEvent | game | both | no | - | supported | `PlayerFlyableFallEvent` | fired in `LivingEntity::handle_fall_damage` for a player that may fly; nothing read back; `distance` is the fall distance (NeoForge 26.3 passes the multiplier twice); WIT v0.2, test `a_plugin_receives_a_flyable_fall_and_a_hotbar_switch` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_player_flyable_fall_event` |
| PlayerInteractEvent (abstract) | game | both | no | - | supported | shared fields of 6 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 4 supported, 2 not supported |
| PlayerInteractEvent.EntityInteract | game | both | yes | setCancellationResult(InteractionResult) | supported | `PlayerInteractEntityEvent` | fired in `net/bedrock/play/inventory_action.rs`, `net/java/play/interact.rs`; WIT v0.2 |
| PlayerInteractEvent.LeftClickBlock | game | both | yes | setUseBlock(TriState), setUseItem(TriState) | supported | `PlayerInteractEvent` | fired in `net/java/play/player_action.rs` first for each dig action (start, stop, abort), before the reach check, as `ServerPlayerGameMode.handleBlockBreakAction` (`interact_events::left_click_block`); fields `left_click_action`, `face`, `hand` (always the main hand) and `clicked_pos`; `use_block` set to `False` skips the block attack at the dig start, and `use_item` has no server effect, as in NeoForge; a cancel stops the action: a cancelled start starts no dig, the finish of the dig that the client still sends breaks nothing (a finish breaks only at the position of the started dig, as STOP_DESTROY_BLOCK breaks only at `destroyPos`), and the client gets the block back; a cancel does not set `use_block` and `use_item` to `False` as NeoForge `setCanceled` does, which only a later handler that receives cancelled events sees; a swing that hits a block fires nothing; `CHANGE_DESTROY_DIRECTION` also fires it, as the `START` action (`LeftClickBlock.Action.convert` maps every other action to `START`), and a cancel re-syncs the block; no Bedrock code fires it; WIT v0.2 with the NeoForge fields, `use_block`, `use_item` and `cancellation_result` written back, test `a_plugin_receives_the_dig_action_of_a_left_click_block` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `left_click_block_fires_at_the_dig_start`, `left_click_block_fires_for_the_change_of_the_destroy_direction` and `finished_digging_breaks_only_the_started_dig`; parity trace slice 2 |
| PlayerInteractEvent.LeftClickEmpty | game | both | no | - | not supported | - | only the client knows about a click on air; vanilla sends only the swing |
| PlayerInteractEvent.RightClickBlock | game | both | yes | setUseBlock(TriState), setUseItem(TriState), setCancellationResult(InteractionResult) | supported | `PlayerInteractEvent` | fired in `net/java/play/use_item_on.rs` (a use on a block, also in spectator) before the use phases (`interact_events::right_click_block`); fields `hand`, `face`, `hit_vector` (world coordinates), `clicked_pos` and `item_stack()`; `use_block` and `use_item` decide the phases as `ServerPlayerGameMode.useItemOn` of NeoForge: `use_block` set to `True` uses the block also for a sneaking player and `False` skips the block use; `use_item` set to `False` skips both item phases and `True` runs the item phase after the block also for an empty hand; a cancel skips the use, sends the block back and ends with `cancellation_result`: `Success` swings the arm for the other players and `SuccessServer` for every player, as `handleUseItemOn`; no Bedrock code fires it; WIT v0.2 with the NeoForge fields, `use_block`, `use_item` and `cancellation_result` written back, test `a_plugin_sets_the_decisions_of_a_right_click_block` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `right_click_block_and_use_item_on_block_fire_each_phase`, `use_block_and_use_item_denials_follow_common_hooks` and `a_success_cancellation_result_swings_the_arm_without_the_action`; parity trace slice 2 |
| PlayerInteractEvent.RightClickEmpty | game | both | no | - | not supported | - | only the client knows about an empty-hand click on air |
| PlayerInteractEvent.RightClickItem | game | both | yes | setCancellationResult(InteractionResult) | supported | `PlayerInteractEvent` | fired in `net/java/play/use_item.rs` before the item use, for each use of a non-empty hand by a player who is not a spectator, whatever the ray of the player hits, as `ServerPlayerGameMode.useItem` (`interact_events::right_click_item`), and in `net/bedrock/play/inventory_action.rs` (a Bedrock use of an item); fields `hand` and `item_stack()`; on Java a cancel skips the use (also the equip and the start of the use) and ends with `cancellation_result`, which swings the arm as for `RightClickBlock`; on Java it does not fire while the item is on cooldown, where vanilla returns before the event, and the Bedrock path still fires it then; WIT v0.2 with the NeoForge fields; action right click air; tests `a_success_cancellation_result_swings_the_arm_without_the_action`, `right_click_item_skips_an_item_on_cooldown` |
| PlayerNegotiationEvent | game | both | no | - | supported | `PlayerNegotiationEvent` (`pumpkin_core::plugin::api::events::network`) | fired once for each Java connection by `register_configuration_tasks` (`plugin/network_events.rs`) when the configuration phase starts, before `RegisterConfigurationTasksEvent`, behind the handler check (`fire_with`); a handler calls `enqueue_work` (a blocking `Runnable`) or `enqueue_future` (a `Future<Void>`), which start the work at once, and the work becomes a `ConfigurationTask::Mod` task (type `ironpumpkin:player_negotiation`) before the tasks of `RegisterConfigurationTasksEvent`: the connection awaits it on its own task, without blocking the server, through the new `CustomConfigurationTask::pending_work`, and then finishes the task; the wait reads the socket itself (`wait_for_work` in `plugin/network_events.rs`), so a close or a reset by the client ends it at once, and the packets that arrive meanwhile wait in `early_packets`; after the handshake idle timeout of 30 s the server kicks the client, so work that never ends cannot hold the connection (the client gets no packet, so it times out after the same 30 s); a panic of the work is logged with the player name and the login goes on; NeoForge 26.3.0.64-beta declares the event and its javadoc but has no code that posts it, so a NeoForge server never calls such a handler; a v0.2 Wasm handler sees the name and the UUID but cannot enqueue work; tests `the_configuration_waits_for_the_work_of_a_negotiation_handler`; WIT v0.2, test `a_plugin_sees_a_connection_that_negotiates` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| PlayerRespawnPositionEvent | game | server | no | - | supported | `PlayerSpawnLocationEvent` | fired in `World::respawn_player`; position, yaw, pitch, dimension and `copy_original_spawn_position` written back; a cancel keeps the vanilla position and the respawn point (NeoForge has no cancel); WIT v0.2 sees the position only; test `change_a_settable_field_respawn_position_event` |
| PlayerSetSpawnEvent | game | server | yes | - | supported | `PlayerSpawnChangeEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerSpawnPhantomsEvent | game | both | no | setResult(Result) | not supported | - | Pumpkin has no phantom spawner |
| PlayerSwitchHotbarSlotEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| PlayerSwitchHotbarSlotEvent.Post | game | both | no | - | supported | `PlayerSwitchHotbarSlotEventPost` | fired in `net/java/play/set_held_item.rs`, `net/bedrock/play/mob_equipment.rs` after the change, only when the slot changed; WIT v0.2, test `a_plugin_receives_a_flyable_fall_and_a_hotbar_switch` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_switch_hotbar_slot_event_post` |
| PlayerSwitchHotbarSlotEvent.Pre | game | both | yes | - | supported | `PlayerItemHeldEvent` | fired in `net/bedrock/play/mob_equipment.rs`, `net/java/play/set_held_item.rs` only when the slot changes, as `handleSetCarriedItem`; WIT v0.2; test `switch_hotbar_slot_event_pre_fires_only_on_a_change` |
| PlayerWakeUpEvent | game | both | no | - | supported | `PlayerBedLeaveEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerXpEvent (abstract) | game | both | no | - | supported | shared fields of 3 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 3 supported |
| PlayerXpEvent.LevelChange | game | both | yes | - | supported | `PlayerLevelChangeEvent` | fired in `entity/player.rs`; WIT v0.2 |
| PlayerXpEvent.PickupXp | game | both | yes | - | supported | `PlayerXpEventPickupXp` | fired in `ExperienceOrbEntity::on_player_collision` before the pickup delay is set; a cancel leaves the orb; WIT v0.2, test `a_plugin_cancels_an_orb_pickup_and_forces_an_item_pickup` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_pickup_xp_event` |
| PlayerXpEvent.XpChange | game | both | yes | - | supported | `PlayerExpChangeEvent` | fired in `entity/player.rs`; WIT v0.2 |
| SweepAttackEvent | game | both | yes | - | supported | `SweepAttackEvent` | fired in `Player::attack` after `CriticalHitEvent`; `sweeping` written back, also on cancel; WIT v0.2, test `a_plugin_changes_a_critical_hit_and_stops_a_sweep` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_sweep_attack_event` |
| TradeWithVillagerEvent | game | both | no | - | supported | `TradeWithVillagerEvent` | recorded in `complete_trade` of the villager and the wandering trader, fired after the slot click released the trade screen-handler lock (`player_events::Deferral`); WIT v0.2, test `a_plugin_reads_a_trade_and_the_client_information` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_trade_with_villager_event` (a villager and a wandering trader) |
| UseItemOnBlockEvent | game | both | yes | setCancellationResult(InteractionResult) | supported | `UseItemOnBlockEvent` | fired in `net/java/play/use_item_on.rs` after `RightClickBlock`, once for each phase that runs (`ItemBeforeBlock`, `Block`, `ItemAfterBlock`), as the NeoForge patches of `ItemStack.onItemUseFirst`, `BlockStateBase.useItemOn` and `ItemStack.useOn` (`interact_events::use_item_on_block`); fields `hand`, `item` (a copy at the start of the phase), `pos`, `face`, `hit_vector` and `phase`; a cancel skips the phase and gives `cancellation_result` (`TryWithEmptyHand` by default): in the item before block phase any result but `Pass` ends the use; in the block phase the result takes the place of the block result, and `TryWithEmptyHand` goes on to the use without the item; in the item after block phase the item use and the block placement do not run; Pumpkin items have no use before the block, so that phase only fires the event; the arm swings for `Success` and `SuccessServer` as for `RightClickBlock`, except for a block phase result, which swings only for `SuccessServer`, as every Pumpkin block use does; WIT v0.2 (`neoforge-events.wit`), `cancellation_result` written back, test `a_plugin_cancels_use_item_on_block_and_sets_its_result` (`crates/pumpkin-wasm-host-v0_2/tests`); no Bedrock code fires it; tests `right_click_block_and_use_item_on_block_fire_each_phase`, `use_block_and_use_item_denials_follow_common_hooks` and `cancel_use_item_on_block_event_ends_its_phase`; parity trace slice 2 |

#### `event.level` (41: 32 supported, 8 planned, 1 not supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| AlterGroundEvent | game | both | no | - | planned | engine extension point (M5) | M5 engine extension: tree decorator internals of world generation; Pumpkin exposes no decorator hooks |
| BlockDropsEvent | game | server | yes | - | supported | `BlockDropItemEvent` | fired in `block/mod.rs`; WIT v0.2 |
| BlockEvent (abstract) | game | both | no | - | planned | shared fields of 17 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 16 supported, 1 planned |
| BlockEvent.BlockToolModificationEvent | game | both | yes | - | supported | `BlockEventBlockToolModificationEvent` (`pumpkin_core::plugin::level`) | fired by `level_events::tool_modification` at the sites of NeoForge 26.3: `Ignition::ignite_block` (flint and steel, fire charge; ability `firestarter_light`), `Ignition::ignite_dispensed` (a dispenser of flint and steel, after the fire placement and before a TNT primes, as `FlintAndSteelDispenseItemBehavior`) and the shears use on a growing plant (`shears_trim`); NeoForge 26.3 fires nothing for axes, hoes and shovels, which use the data-driven block transformers; `final_state` settable (`None` is no change; the unchanged state keeps the vanilla change); a cancel is no change, so a fire starter places fire next to the block; WIT v0.2 (`neoforge-events.wit`), `final_state` written back, tests `a_plugin_sets_the_final_state_of_a_tool_modification`, `a_plugin_cancels_a_tool_modification` (`crates/pumpkin-wasm-host-v0_2/tests`); a dispenser of shears fires it with `shears_harvest` first (`DispenserBlock::shear_harvest_block`, `CommonHooks.tryDispenseShearsHarvestBlock`), for the block in front, with the state of the dispenser as NeoForge passes `source.state()`; a final state replaces the block in front, fires the shear game event and counts as a success, and without a handler or with a cancel the beehive and the entity uses go on; gap: no `getContext`, only the player, the tool and the position; tests `dispensed_shears_fire_the_tool_event_with_shears_harvest`, `shears_on_a_growing_plant_fire_the_tool_event_with_shears_trim`, `one_event_per_fire_site_block_tool_modification_event`, `cancel_block_tool_modification_event`, `change_a_settable_field_block_tool_modification_event`, `dispensed_flint_and_steel_fires_the_tool_event_after_the_fire` |
| BlockEvent.EntityMultiPlaceEvent | game | both | yes | - | supported | `BlockMultiPlaceEvent` | fired by `level_events::player_place` in `BlockRegistry::place_block` after `BlockPlaceEvent` and before the blocks change, for a bed, a door, a tall plant or a small dripleaf, with `placed_blocks` and `replaced_blocks`; a cancel places no block; NeoForge posts one `EntityMultiPlaceEvent`, which an `EntityPlaceEvent` listener also gets, after the placement and restores the snapshots on a cancel; WIT v0.2 with `replaced_blocks`, the cancel written back, test `a_plugin_receives_the_replaced_blocks_of_a_multi_place` (`crates/pumpkin-wasm-host-v0_2/tests`); test `cancel_entity_multi_place_event` |
| BlockEvent.EntityPlaceEvent | game | both | yes | - | supported | `BlockPlaceEvent`, `BlockEventEntityPlaceEvent` (`pumpkin_core::plugin::level`) | a player placement fires `BlockPlaceEvent` in `BlockRegistry::place_block` with `placed_state` and `replaced_state`; an enderman placement fires `BlockEventEntityPlaceEvent` in `PlaceBlockGoal::tick` with the entity, because `BlockPlaceEvent` needs a player; both fire before the block changes, where NeoForge fires a player placement after it and restores the snapshot on a cancel; NeoForge 26.3 builds the enderman snapshot at the block below the target, IronPumpkin gives the target; a cancelled block item placement re-sends the slot of the hand, as `onPlaceItemIntoWorld`; every other item use on a block goes through `JavaClient::use_on_block_with_place_events` (`use_item_on_ironpumpkin.rs`), which ports `CommonHooks.onPlaceItemIntoWorld`: `BlockCapture` (`world/ironpumpkin.rs`, a thread-local hook in `World::on_block_state_set`) records the blocks that the use sets, and when the use consumed the action, `BlockPlaceEvent` fires for one block and `BlockMultiPlaceEvent` alone for more (flint and steel, fire charge, axe, hoe, shovel, bone meal, shears trim and any other item that sets blocks); here the event fires after the change, as NeoForge: a cancel restores the blocks in reverse order, restores the stack, re-sends the slot and fails the use; `Stats.ITEM_USED` counts only a use that consumed the action and that no handler cancelled (`handle_use_item_on` awards it after the place event, as `onPlaceItemIntoWorld`; a cancelled `RightClickBlock` or place event counts none), tests `a_cancelled_item_use_does_not_count_as_used` and `a_cancelled_right_click_block_does_not_count_as_used`; held back while the use runs, as `Level.captureBlockSnapshots` does: `World::on_block_state_set` writes the chunk, removes the block entity and runs `on_state_replaced` (vanilla's `affectNeighborsAfterRemoval`, which runs in the chunk write in `LevelChunk.java.patch`), creates the block entity, but skips `placed`, the client sync, the neighbour updates and the POI update (`Level.java.patch` skips `markAndNotifyBlock`); after a non-cancelled event `World::apply_captured_block_updates` runs `placed` and `World::notify_block_state_set` per snapshot, in order, with the flags of the snapshot (`CommonHooks.onPlaceItemIntoWorld`; `SKIP_BLOCK_ADDED_CALLBACK` still skips `placed`, where NeoForge calls `onPlace` anyway: IronPumpkin callers set the flag to avoid work that their own `placed` does and that vanilla's `onPlace` does not, so a replay of `placed` would run it twice or loop: the `placed` of a tall plant places the upper half, which `place_tall_grass` of bone meal already placed, and the `placed` of a powered TNT primes it, which the restore after a cancelled priming must not do), so flint and steel in an obsidian frame posts one event for the fire and the portal forms after it, and a cancel runs none of them; captures do not nest, as in NeoForge; the powder snow bucket, a `BlockItem` in vanilla that NeoForge captures, takes the same capture in `FilledBucketItem::normal_use_with_hand` and, as `BlockItem.place`, overwrites a replaceable block (a plant) with one `setBlock`, without a break, so it posts one `BlockPlaceEvent` whose replaced state is the plant, and the other buckets are excluded as NeoForge does (`BucketItem`); gaps: block entity data is not part of a snapshot, a dispenser and an entity use send no event (NeoForge fires only from `ItemStack.useOn`), and no Bedrock code fires it; WIT v0.2 with the states, and `BlockEventEntityPlaceEvent` in `neoforge-events.wit`, tests `a_plugin_receives_the_states_of_a_block_place` and `world_place_block_by_an_entity_reaches_plugins_and_mods` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `flint_and_steel_posts_the_place_event_for_the_fire`, `fire_charge_posts_the_place_event_for_the_fire`, `axe_posts_the_place_event_for_the_stripped_block`, `hoe_posts_the_place_event_for_the_farmland`, `shovel_posts_the_place_event_for_the_path`, `bone_meal_posts_the_place_event_for_a_crop`, `bone_meal_posts_the_multi_place_event_for_grass`, `shears_post_the_place_event_for_the_trimmed_plant`, `a_cancelled_item_use_restores_the_blocks_and_the_stack`, `a_cancelled_placement_resyncs_the_slot_of_the_hand`, `flint_and_steel_in_a_portal_frame_posts_one_place_event_for_the_fire`, `a_cancelled_portal_lighting_restores_the_frame`, `a_cancelled_wax_keeps_the_chest_contents`, `a_cancelled_item_use_resyncs_the_slot_of_the_hand`, `a_powder_snow_bucket_posts_the_place_event`, `a_cancelled_powder_snow_bucket_keeps_the_air_and_the_bucket`, `a_powder_snow_bucket_on_a_plant_posts_one_place_event`, `a_cancelled_powder_snow_bucket_keeps_the_plant`, `the_replay_of_a_capture_keeps_skipping_placed_for_the_skip_flag`, `entity_multi_place_event_carries_the_second_block_of_each_kind`, `one_event_per_fire_site_entity_place_event`, `cancel_entity_place_event`, `one_event_per_fire_site_entity_place_event_of_an_entity`, `cancel_entity_place_event_of_an_entity`; parity trace slice 2 |
| BlockEvent.FarmlandTrampleEvent | game | both | yes | - | supported | `BlockEventFarmlandTrampleEvent` | fired by `plugin::level_events::farmland_trample` in `FarmlandBlock::on_landed_upon` (vanilla `FarmlandBlock.fallOn` with `CommonHooks.onFarmlandTrample`) after `Entity.canTrample` allowed it: a living entity, a random roll below `fall_distance - 0.5`, the spawn protection for a player or `EventHooks.canEntityGrief` (`EntityMobGriefingEvent`) for another entity, and a size above 0.512; a cancel keeps the farmland; then `EntityChangeBlockEvent` fires, and the farmland turns to dirt with `Block.pushEntitiesUp` and the `block_change` game event; tests `a_player_tramples_farmland`, `a_mob_tramples_farmland_only_with_mob_griefing`, `a_small_mob_does_not_trample_farmland`, `cancel_farmland_trample_event`; WIT v0.2, test `a_plugin_cancels_a_farmland_trample` |
| BlockEvent.FluidPlaceBlockEvent | game | both | yes | - | supported | `BlockFormEvent` | fired in `block/fluid/lava.rs` and `water.rs`; WIT v0.2; lava and water forming stone, cobblestone or obsidian, and water by blue ice forming brittle ice |
| BlockEvent.NeighborNotifyEvent | game | both | yes | - | supported | `BlockPhysicsEvent` | fired in `world/mod.rs`; WIT v0.2; neighbour update |
| BlockEvent.PortalSpawnEvent | game | both | yes | - | supported | `PortalCreateEvent` | fired in `item/items/ignite/fire_charge.rs`, `item/items/ignite/flint_and_steel.rs`; WIT v0.2; fired from flint and steel and fire charge only |
| BlockGrowFeatureEvent | game | both | yes | - | supported | `StructureGrowEvent` | fired in `block/blocks/plant/mangrove_propagule.rs`, `block/blocks/plant/mushroom_plant.rs`, `block/blocks/plant/sapling.rs`; WIT v0.2 |
| ChunkDataEvent (abstract) | game | both | no | - | planned | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 planned |
| ChunkDataEvent.Load | game | both | no | - | planned | chunk deserialization in `pumpkin-world` | M5 engine extension: the chunk I/O runs on the `pumpkin-world` I/O threads, which have no hook into the event bus, and Pumpkin has no `SerializableChunkData` for a mod to read or extend; `ChunkEvent.Load` is `ChunkLoad` |
| ChunkDataEvent.Save | game | both | no | - | planned | chunk serialization in `pumpkin-world` | M5 engine extension: the chunk I/O runs on the `pumpkin-world` I/O threads, which have no hook into the event bus, and Pumpkin has no `SerializableChunkData` for a mod to extend; `ChunkSave` is defined but never fired |
| ChunkEvent (abstract) | game | both | no | - | planned | shared fields of 4 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported, 2 planned |
| ChunkEvent.Load | game | both | no | - | supported | `ChunkLoad` | fired in `World::update_active_chunks` (the world tick) for each chunk that joined the loaded chunks of the world since the last tick; `cancelled` has no effect, the chunk is loaded; `is_new_chunk` (`isNewChunk`) is `true` when the chunk generation made the chunk full for this load, and `false` for a full chunk read from disk or kept in memory; WIT v0.2 with the chunk, gap: the v0.2 record has no `is-new-chunk`, as a new field would break a plugin built against v0.2, test `a_plugin_reads_the_chunk_of_a_chunk_load` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_chunk_load_and_unload_events` |
| ChunkEvent.Unload | game | both | no | - | supported | `ChunkUnloadEvent` | fired through `World::unload_chunk` in `World::update_active_chunks` (the world tick) for each chunk that left the loaded chunks of the world since the last tick; a chunk that loaded and left again since the last tick fires neither `ChunkLoad` nor `ChunkUnloadEvent`; `cancelled` has no effect; WIT v0.2; tests `one_event_per_fire_site_chunk_load_and_unload_events`, `a_chunk_loaded_and_unloaded_within_one_tick_fires_no_chunk_event` |
| ChunkTicketLevelUpdatedEvent | game | server | no | - | planned | engine extension point (M5) | M5 engine extension: ticket levels are internal to the pumpkin-world chunk system |
| ChunkWatchEvent (abstract) | game | server | no | - | supported | shared fields of 3 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 3 supported |
| ChunkWatchEvent.Sent | game | server | no | - | supported | `ChunkSend` | fired in `net/bedrock/mod.rs`, `net/java/mod.rs`, `world/mod.rs`; WIT v0.2 |
| ChunkWatchEvent.UnWatch | game | server | no | - | supported | `ChunkWatchEventUnWatch` (`pumpkin_core::plugin::level`) | fired once per chunk in `chunker::update_position` for the chunks that leave the view, and for each chunk of the view when the player changes world (`Player::teleport_world`, a respawn in another dimension) and when the player leaves (`Player::remove`), as `ChunkMap.dropChunk`; WIT v0.2, test `a_plugin_receives_a_chunk_unwatch` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_chunk_watch_event_unwatch` |
| ChunkWatchEvent.Watch | game | server | no | - | supported | `ChunkSend` | fired in `net/bedrock/mod.rs`, `net/java/mod.rs`, `world/mod.rs`; WIT v0.2 |
| ExplosionEvent (abstract) | game | server | no | - | supported | shared fields of 3 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 3 supported |
| ExplosionEvent.Detonate | game | server | no | - | supported | `ExplosionEventDetonate` (`pumpkin_core::plugin::level`) | fired in `Explosion::explode` after the explosion found its blocks and entities and before the damage, as `ServerExplosion.hurtEntities`; `affected_blocks` and `affected_entities` settable; the explosion finds its blocks before the damage, as vanilla; WIT v0.2, both lists written back, test `a_plugin_changes_the_blocks_and_entities_of_a_detonation` (`crates/pumpkin-wasm-host-v0_2/tests`); it fires only from a power of `1.0E-5` (`MIN_EXPLOSION_RADIUS`), as `ServerExplosion.hurtEntities` does nothing below it; tests `change_a_settable_field_explosion_event_detonate`, `explosion_event_detonate_writes_back_the_entity_list` and `explosion_event_detonate_does_not_fire_below_the_minimum_radius` |
| ExplosionEvent.Start | game | server | yes | - | supported | `ExplosionEventStart` (`pumpkin_core::plugin::level`) | fired in `World::run_explosion` for every explosion, before the explosion finds its blocks, with `world`, `center`, `power` and `source_entity_id` (0 without a source entity); a cancel stops the explosion; upstream's `EntityExplodeEvent` stays a separate event that fires once, with the blocks, for an explosion with an entity source; gap: no `ServerExplosion` (damage source, block interaction); WIT v0.2 `explosion-event-start-data`, test `a_plugin_receives_the_world_of_an_explosion_start_and_cancels_it` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `cancel_explosion_event_start` and `an_entity_explosion_fires_the_start_and_the_explode_event_once` |
| ExplosionKnockbackEvent | game | server | no | - | supported | `ExplosionKnockbackEvent` (`pumpkin_core::plugin::level`) | fired in `Explosion::damage_entities` for each entity that the explosion pushes, before the push; `knockback` is the vector of `ServerExplosion.hurtEntities` with the factor `1 - explosion_knockback_resistance` of the entity (the attribute `minecraft:explosion_knockback_resistance` exists in the generated attributes), and settable; WIT v0.2, `knockback` written back, test `a_plugin_sets_the_knockback_of_an_explosion` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_explosion_knockback_event` and `the_knockback_of_an_explosion_event_includes_the_explosion_knockback_resistance` |
| GameRuleChangedEvent | game | server | no | - | supported | `GameRuleChangedEvent` (`pumpkin_core::plugin::level`) | fired after the `/gamerule` command (the rules of the server) and after `World::set_game_rule` (the rules of one world), with `rule`, `value` and `world` (`target-world` in WIT: the world whose rule changed, none for the rules of the server, which have no world; NeoForge has one rule set and no world field); WIT v0.2, test `a_plugin_receives_the_rule_and_value_of_a_game_rule_change` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_game_rule_changed_event` |
| LevelEvent (abstract) | game | both | no | - | planned | shared fields of 11 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 9 supported, 2 planned |
| LevelEvent.CreateSpawnPosition | game | both | yes | - | supported | `LevelEventCreateSpawnPosition` | fired by `Server::set_initial_spawn` (vanilla `MinecraftServer.setInitialSpawn`) once for the overworld of a world without `level.dat`, after its `WorldLoadEvent` and before the vanilla spawn search; the settings (`getSettings`) are `world.level_info`, where a handler sets the spawn; a cancel skips the search and keeps that spawn; `level.dat` is written after the pick; only a native mod sees it, as the Wasm plugins load after the worlds; tests `a_new_world_fires_create_spawn_position_once_and_keeps_the_spawn_of_master`, `cancel_create_spawn_position`; WIT v0.2, test `a_plugin_cancels_create_spawn_position` |
| LevelEvent.Load | game | both | no | - | supported | `WorldLoadEvent` | fired in `server/mod.rs`; WIT v0.2 |
| LevelEvent.PotentialSpawns | game | both | yes | - | supported | `LevelEventPotentialSpawns` (`pumpkin_core::plugin::level`) | fired in `natural_spawner::get_random_spawn_mob_at` and `can_spawn_mob_at`, the two users of `NaturalSpawner.mobsAt`; `spawns` settable, a new entry is a `&'static Spawner`; a cancel spawns nothing; gap: the biome lists of Pumpkin have no weights and no nether fortress list; WIT v0.2, `spawns` written back: a v0.2 entry names its entity type; an entry with an unknown type, a minimum below 1, a maximum below the minimum or above the mob cap of the category is dropped; the host reads at most 256 entries and leaks each new entry once, at most 256 in all; tests `a_plugin_changes_and_cancels_the_potential_spawns`, `added_spawn_entries_are_reused_and_capped` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `change_a_settable_field_level_event_potential_spawns`, `cancel_level_event_potential_spawns` |
| LevelEvent.Save | game | both | no | - | supported | `WorldSaveEvent` | fired in `world/mod.rs`; WIT v0.2 |
| LevelEvent.Unload | game | both | no | - | supported | `WorldUnloadEvent` | fired in `world/mod.rs`; WIT v0.2 |
| ModifyCustomSpawnersEvent | game | server | no | - | not supported | - | Pumpkin has no custom spawner list (phantom, patrol, cat, trader, siege) to modify |
| NoteBlockEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| NoteBlockEvent.Change | game | both | yes | - | supported | `NoteBlockEventChange` (`pumpkin_core::plugin::level`) | fired in the note block `normal_use` before the note changes; `note` settable, the note id 0 to 24 of `getVanillaNoteId` (the `Note` and `Octave` enums are not ported); a cancel keeps the note and fails the use; WIT v0.2, `note` written back, test `a_plugin_tunes_and_cancels_a_note_block_change` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_note_block_event_change`, `cancel_note_block_event_change`, `change_a_settable_field_note_block_event_change` |
| NoteBlockEvent.Play | game | both | yes | - | supported | `NotePlayEvent` | fired in `block/blocks/note.rs`; WIT v0.2 |
| PistonEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| PistonEvent.Post | game | both | no | - | supported | `PistonEventPost` (`pumpkin_core::plugin::level`) | fired at the end of the piston synced block event after an extend or a retract moved the blocks; WIT v0.2, test `a_plugin_receives_a_piston_post` (`crates/pumpkin-wasm-host-v0_2/tests`); gap: no `getStructureHelper`; test `one_event_per_fire_site_piston_event_post` |
| PistonEvent.Pre | game | both | yes | - | supported | `BlockPistonExtendEvent` | fired in `block/blocks/piston/piston.rs`; WIT v0.2; BlockPistonRetractEvent for retraction |
| SleepFinishedTimeEvent | game | server | yes | - | supported | `TimeSkipEvent` | fired in `world/mod.rs`; WIT v0.2; night skip reason |

#### `event.level.block` (5: 5 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| BreakBlockEvent | game | both | yes | - | supported | `BlockBreakEvent` | fired in `World::break_block` and `World::destroy_block` (vanilla `Level.destroyBlock`, with the player that owns the breaker in `player`) before the block changes; NeoForge posts no `BreakBlockEvent` from `Level.destroyBlock`, so a break by a projectile, a mob or a machine fires one only on IronPumpkin; with `player`, `state`, `block_position`, `exp` and `drop`; `exp` is the experience that the break drops when it drops items and is settable (NeoForge 26.3 sets it in `BlockDropsEvent`); a creaking heart has none, and pops its own 20 to 24 outside the event, as vanilla `CreakingHeartBlock.playerWillDestroy` (upstream Pumpkin puts it in `exp`), test `heart_break_event_sets_the_drop_experience_without_preserving_the_protector`; Pumpkin also fires it without a player where NeoForge posts nothing: a block that loses its support, a piston that breaks a block, a bed or a respawn anchor that explodes, a hatched egg, a sheep that eats grass, and a machine or a mob without a player owner, which a `FakePlayer` does in NeoForge; a port reads `player == None` as such a break; gap: no `notifyClient` (the Java client always gets the block back), and no pre-cancelled event for a held item that cannot break the block or a game master block; WIT v0.2 with the state, test `a_plugin_receives_the_state_of_a_block_break_and_sets_its_drops` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_break_block_event`, `cancel_break_block_event`, `change_a_settable_field_break_block_event`, `a_mod_cancels_the_break_of_another_mods_block` (`crates/ironpumpkin-mods/tests`); parity trace slice 2 |
| CreateFluidSourceEvent | game | server | no | - | supported | `CreateFluidSourceEvent` (`pumpkin_core::plugin::level`) | fired in `FlowingFluid::get_new_liquid` and `check_infinite_source_formation` for each source next to a flowing fluid; `fluid` is the flowing fluid (`getFluid`), in the Rust API only; `can_convert` settable; Pumpkin also checks a new source when the fluid spreads, so the event fires more often than in NeoForge; WIT v0.2, `can_convert` written back, test `a_plugin_sets_can_convert_of_create_fluid_source` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_create_fluid_source_event`, `change_a_settable_field_create_fluid_source_event` |
| CropGrowEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| CropGrowEvent.Post | game | both | no | - | supported | `CropGrowEventPost` (`pumpkin_core::plugin::level`) | fired after the growth in the random tick of each block that NeoForge patches: `CropBlockBase::random_tick` (wheat, carrots, potatoes, beetroots, torchflower), the stem, the sweet berry bush, sugar cane (at the new block above), the nether wart (with the grown state as the original one, as `NetherWartBlock.randomTick` reassigns `state` before it posts), the growing plant heads (kelp, weeping vines, twisting vines, cave vines; at the new head), cactus, bamboo, the chorus flower and cocoa; WIT v0.2, test `a_plugin_receives_a_crop_grow_post` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_crop_grow_event_post` and `one_event_per_fire_site_crop_grow_event_post_of_a_stem`, `_of_a_sweet_berry_bush`, `_of_sugar_cane`, `_of_a_nether_wart`, `_of_a_growing_plant_head`, `_of_a_cactus`, `_of_a_bamboo`, `_of_a_chorus_flower` and `_of_a_cocoa` |
| CropGrowEvent.Pre | game | both | no | setResult(Result) | supported | `CropGrowEventPre` (`pumpkin_core::plugin::level`) | fired before the growth roll on each random tick where the block can grow, in `CropBlockBase::random_tick` (wheat, carrots, potatoes, beetroots, torchflower) and in the stem, the sweet berry bush, sugar cane, the nether wart, the growing plant heads (kelp, weeping vines, twisting vines, cave vines), cactus, bamboo, the chorus flower and cocoa, as the sites of `CropGrowEvent.Post`; the position is the plant, except for the growing plant heads (the block that the head grows into: `canCropGrow(level, pos.relative(growthDirection), state, ...)` in `GrowingPlantHeadBlock.java.patch`), the cactus (`canCropGrow(level, above, state, true)` right after the empty above check, before the column count, in `CactusBlock.java.patch`) and the chorus flower (`canCropGrow(level, above, state, true)` in `ChorusFlowerBlock.java.patch`), which carry the block above; `CropGrowEvent.Post` keeps the position of the plant; bamboo fires only below the height of 16 (`height < 16 && canCropGrow(...)` in `BambooStalkBlock.java.patch`); `result` is settable: `Grow` grows without the roll, `DoNotGrow` skips the growth, `Default` keeps the roll; a block with no roll in vanilla grows on `Grow` and `Default`; `BlockGrowEvent` stays the event of the crop growth in `CropBlockBase::random_tick` and fires after this one; checked against the `NeoForge` 26.3 patches of `CropBlock`, `StemBlock`, `SweetBerryBushBlock`, `SugarCaneBlock`, `NetherWartBlock`, `GrowingPlantHeadBlock`, `CactusBlock`, `BambooStalkBlock`, `ChorusFlowerBlock` and `CocoaBlock` for the condition, the position and the state of each `canCropGrow` and `fireCropGrowPost` call; `CommonHooks.canCropGrow(level, pos, state, def)` takes the vanilla roll as the `def` argument, so NeoForge evaluates it before it posts, while `CropGrowEventPre` posts first and rolls only on `Default`; a handler does not need the roll: `CropGrowEvent.Pre` has no field for it and `Grow` and `DoNotGrow` ignore it, and the roll uses `rand::rng()`, a source that no world seed or tick reproduces, so the draws that `Grow` and `DoNotGrow` skip are not observable either; the order stays as it is; WIT v0.2, test `a_plugin_sets_the_result_of_a_crop_grow_pre` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_crop_grow_event_pre`, and `crop_grow_event_pre_grows_*` and `crop_grow_event_pre_stops_*` for a crop, a stem, a sweet berry bush, sugar cane, a nether wart, kelp, weeping vines, twisting vines, cave vines, a cactus, a bamboo, a chorus flower and a cocoa pod (the cactus and the chorus flower at the block above), `cactus_pre_carries_the_block_above`, `chorus_flower_pre_carries_the_block_above`, `a_full_cactus_column_still_fires_pre` and `a_bamboo_of_height_16_does_not_fire_pre` |

#### `event.server` (7: 6 supported, 1 planned)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| RegisterRpcSchemaEvent | game | server | no | - | planned | management JSON-RPC server (`net/management/rpc.rs`) | M5 engine extension: the server answers `rpc.discover` with the fixed schema file `assets/json-rpc-api-schema.json`, and no hook adds a schema component |
| ServerAboutToStartEvent | game | server | no | - | supported | `ServerAboutToStartEvent` | fired in `Server::new` after the mod lifecycle and the synced config load, after the content freeze and before the worlds load, as `ServerLifecycleHooks.handleServerAboutToStart` before `loadLevel`; native mods only, because the Wasm plugins load later; gap: the datapack recipes and tags are not loaded yet (`datapack_manager.load_all` runs after the worlds), while NeoForge has them in the `WorldStem`; boot test `neoforge_lifecycle_events`; parity trace |
| ServerLifecycleEvent (abstract) | game | server | no | - | supported | shared fields of 5 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 5 supported |
| ServerStartedEvent | game | server | no | - | supported | `ServerLoadEvent` | fired in `lib.rs` after the plugins load and before the ticker starts, as on `NeoForge`; test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`); WIT v0.2 |
| ServerStartingEvent | game | server | no | - | supported | `ServerStartingEvent` | fired in `lib.rs` after the worlds load and before the ticker starts; Wasm plugins load later; test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| ServerStoppedEvent | game | server | no | - | supported | `ServerStoppedEvent` | fired in `lib.rs` after the worlds save; Wasm plugins are unloaded before it; test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| ServerStoppingEvent | game | server | no | - | supported | `ServerStoppingEvent` | fired in `lib.rs` when the server stops accepting connections, after the ticker thread exits, with no time limit (a warning every 30 s while a tick runs); test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |

#### `event.tick` (12: 12 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| EntityTickEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| EntityTickEvent.Post | game | both | no | - | supported | `EntityTickEventPost` (`pumpkin_core::plugin::level`) | fired in `World::tick` after an entity that is not a player ticked; the entities tick in parallel, so handlers of two entities can run at the same time; WIT v0.2, one event per entity and tick (section "Performance guardrail"), test `a_plugin_receives_the_entity_and_player_tick_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_entity_tick_events` |
| EntityTickEvent.Pre | game | both | yes | - | supported | `EntityTickEventPre` (`pumpkin_core::plugin::level`) | fired in `World::tick` before an entity that is not a player ticks; a cancel skips the tick, the age and `EntityTickEventPost`; a rider ages and loses its motion before the event, so a cancel keeps both, as NeoForge fires the event in `rideTick` after `ServerLevel.tickPassenger` ran `commonTick`; a player fires `PlayerTickEvent` only (NeoForge also fires `EntityTickEvent` for a `ServerPlayer`); the despawn check (`EntityBase::check_despawn`, mobs only) runs in `World::tick` at the entity's turn, before the rider skip and before this event, as `ServerLevel.tick` runs `Entity.checkDespawn` before `tickNonPassenger` (the owner decided on 2026-12-12 to follow NeoForge), so a cancel keeps the despawn check and the peaceful discard; it runs once per tick, not in the mob tick; tests `cancel_entity_tick_event_pre_keeps_the_despawn_check`, `cancel_entity_tick_event_pre_keeps_a_persistent_mob`, `the_despawn_check_runs_once_per_tick`; tick order: Pumpkin ticks every player (`PlayerTickEvent`) before the other entities of the world, vanilla ticks a `ServerPlayer` in the entity list of `ServerLevel.tick` and runs `ServerPlayer.doTick` after all levels, and the order is not changed because a change reaches the island scheduling of `World::tick`; WIT v0.2, one event per entity and tick (section "Performance guardrail"), test `a_plugin_cancels_an_entity_tick` (`crates/pumpkin-wasm-host-v0_2/tests`); tests `one_event_per_fire_site_entity_tick_events`, `cancel_entity_tick_event_pre`, `cancel_entity_tick_event_pre_of_a_rider_keeps_its_age` |
| LevelTickEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| LevelTickEvent.Post | game | both | no | - | supported | `LevelTickEventPost` | fired in `server/mod.rs` after each world ticks, also while the game is frozen (once per world, in sequence); in a normal tick the worlds tick in parallel, so handlers of two worlds can run at the same time; WIT v0.2, test `a_plugin_receives_the_level_tick_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_level_tick_events` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| LevelTickEvent.Pre | game | both | no | - | supported | `LevelTickEventPre` | fired in `server/mod.rs` before each world ticks, also while the game is frozen (once per world, in sequence); in a normal tick the worlds tick in parallel, so handlers of two worlds can run at the same time; WIT v0.2, test `a_plugin_receives_the_level_tick_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_level_tick_events` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| PlayerTickEvent (abstract) | game | both | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| PlayerTickEvent.Post | game | both | no | - | supported | `PlayerTickEventPost` (`pumpkin_core::plugin::level`) | fired at the end of `Player::tick`; WIT v0.2, one event per player and tick (section "Performance guardrail"), test `a_plugin_receives_the_entity_and_player_tick_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_player_tick_events`; parity trace slice 2 |
| PlayerTickEvent.Pre | game | both | no | - | supported | `PlayerTickEventPre` (`pumpkin_core::plugin::level`) | fired in `Player::tick` after the packets of the tick; the players tick in parallel; WIT v0.2, one event per player and tick (section "Performance guardrail"), test `a_plugin_receives_the_entity_and_player_tick_events` (`crates/pumpkin-wasm-host-v0_2/tests`); test `one_event_per_fire_site_player_tick_events`; parity trace slice 2 |
| ServerTickEvent (abstract) | game | server | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 supported |
| ServerTickEvent.Post | game | server | no | - | supported | `ServerTickEndEvent` | fired in `server/ticker.rs`; `has_time()`; test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`); WIT v0.2 |
| ServerTickEvent.Pre | game | server | no | - | supported | `ServerTickStartEvent` | fired in `server/ticker.rs`; `has_time()`; test `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`); WIT v0.2 |

#### `event.village` (1: 1 not supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| VillageSiegeEvent | game | both | yes | - | not supported | - | Pumpkin has no village siege spawner |

#### `fml.event.config` (4: 4 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| ModConfigEvent | mod | both | no | - | supported | `NativeMod::config_loading`, `config_reloading`, `config_unloading` | concrete parent of the config events; the Rust API has the three hooks and no parent handler, so a listener on the parent implements the three hooks; tests of the three hooks below |
| ModConfigEvent.Loading | mod | both | no | - | supported | `NativeMod::config_loading` | called once per config after it loads: Startup inside `register_config`, Local before `common_setup`, Synced after `load_complete`; the hooks of all mods run one at a time; tests `local_configs_load_before_common_setup_and_synced_after_load_complete` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| ModConfigEvent.Reloading | mod | both | no | - | supported | `NativeMod::config_reloading` | called after a reload that the poll finds (`mod_config_reload_ticks`) and after `ModConfig::save`; a `save` inside a hook of the same config does not call the hook again; tests `save_calls_the_reloading_hook_once_even_when_the_hook_saves`, `an_edit_reloads_within_the_interval_and_changes_the_synced_body` and `neoforge_client_syncs_custom_content` (`crates/ironpumpkin-test-mod/tests`) |
| ModConfigEvent.Unloading | mod | both | no | - | supported | `NativeMod::config_unloading` | called for each Synced config after the server stopped and `ServerStoppedEvent` fired, as `ServerLifecycleHooks.handleServerStopped` calls `ConfigTracker.unloadConfigs(SYNCED)`; the values are gone inside the hook; Local and Startup configs never unload, as in NeoForge; a config that never loaded is skipped; tests `a_stopped_server_unloads_the_synced_configs_and_calls_the_hook_for_each` (`config.rs`) and `second_server` (`crates/ironpumpkin-test-mod/tests`, the real stop path) |

#### `fml.event.lifecycle` (8: 8 supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| FMLCommonSetupEvent | mod | both | no | - | supported | `NativeMod::common_setup` | called for every mod in load order after the last `init`, with the Local configs loaded; tests `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc`, `local_configs_load_before_common_setup_and_synced_after_load_complete` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| FMLConstructModEvent | mod | both | no | - | supported | `NativeMod::init` | `init_mods` calls `init` of each mod in load order, with the `ModInit` registration API; tests `init_runs_in_dependency_order` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| FMLDedicatedServerSetupEvent | mod | server | no | - | supported | `NativeMod::dedicated_server_setup` | called for every mod in load order after `common_setup`; test `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc` |
| FMLLoadCompleteEvent | mod | both | no | - | supported | `NativeMod::load_complete` | called for every mod in load order after the IMC steps; the Synced configs load right after it; tests `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc`, `local_configs_load_before_common_setup_and_synced_after_load_complete` and `neoforge_lifecycle_events` (`crates/ironpumpkin-test-mod/tests`) |
| InterModEnqueueEvent | mod | both | no | - | supported | `NativeMod::inter_mod_enqueue` (`InterModEnqueue::send`) | a send to a mod that is not loaded returns false; test `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc` |
| InterModProcessEvent | mod | both | no | - | supported | `NativeMod::inter_mod_process` (`InterModProcess::get_messages`) | the target mod lists the messages that were sent to it; test `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc` |
| ModLifecycleEvent (abstract) | mod | both | no | - | supported | shared fields of 7 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 6 supported, 1 client-only |
| ParallelDispatchEvent (abstract) | mod | both | no | - | supported | shared fields of 7 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 6 supported, 1 client-only |

#### Events in other packages (19: 10 supported, 5 planned, 4 not supported)

| Event | Bus | Side | Cancel | Result | Status | Pumpkin event or concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| RegisterCapabilitiesEvent (`capabilities`) | mod | both | no | - | supported | `NativeMod::register_capabilities` with `ironpumpkin_mods::capabilities::RegisterCapabilitiesEvent` | called once per `EventPriority` phase for every mod in load order, host first, after `dedicated_server_setup` and before `ExtendPoiTypesEvent` (`RegistrationEvents.init`); closes after the last phase; tests `every_mod_gets_each_phase_in_order_after_the_host`, `registration_closes_after_the_event` |
| RegisterTicketControllersEvent (`common.world.chunk`) | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: per-mod forced chunk tickets are not exposed by the pumpkin-world chunk system |
| ExtendPoiTypesEvent (`common.world.poi`) | mod | both | no | - | supported | `NativeMod::extend_poi_types` with `ironpumpkin_mods::registration::ExtendPoiTypesEvent`; `content::poi::poi_type_for_state` gives the POI storage the type of the added blocks | fires after `dedicated_server_setup`; `add_block_to_poi` adds every state of a block to a job site POI type; `addStatesToPoi` with a part of the states has no counterpart, and a POI type without a profession logs a warning; tests `each_registration_event_fires_once_at_its_neoforge_position`, `the_poi_storage_records_the_mod_poi`, `a_villager_finds_paths_to_and_claims_the_mod_poi`; a block of any vanilla POI type is rejected as a duplicate |
| GatherDataEvent (abstract) (`data.event`) | mod | both | no | - | not supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 2 not supported |
| GatherDataEvent.Client (`data.event`) | mod | both | no | - | not supported | - | data generation runs at build time |
| GatherDataEvent.Server (`data.event`) | mod | both | no | - | not supported | - | data generation runs at build time; ported mods ship the generated files |
| XpOrbTargetingEvent (`entity`) | game | both | no | - | supported | `XpOrbTargetingEvent` (`pumpkin_core::plugin::level`) | fired by `ExperienceOrbEntity::follow_nearby_player` (vanilla `followNearbyPlayer`) in each tick in which the orb follows nobody, follows a spectator or follows a player more than 8 blocks away, behind the handler check; `scan_distance` is 8; no decision keeps the default search of `Level.getNearestPlayer` (the nearest player that is no spectator), which runs after the handlers as the getter of NeoForge does, and a decision of `None` follows nobody; the orb still refuses a spectator or a dying player; the experience orb of Pumpkin already followed the nearest player (also in upstream Pumpkin), but picked the nearest player that is alive where vanilla picks the nearest non-spectator and then refuses a dying one, which this change fixes; the orb merges as `ExperienceOrb` does (`scanForMerges` in the tick with `tickCount % 20 == 1`, `tryMergeToExisting` through `ExperienceOrbEntity::spawn_with_direction` (vanilla `award`), `canMerge` with the 40 id groups, `merge` with the lower age, `count` in the NBT key `Count` next to `Age`, `Value` and `Health`, and one award of `value` for each touch of a player until `count` is 0), and the merge scan does not fire the event; tests `an_experience_orb_follows_the_nearest_player`, `a_handler_clears_or_picks_the_target_of_an_experience_orb`, `the_merge_scan_does_not_fire_the_targeting_event`, `two_orbs_of_one_value_merge_on_the_scan_tick`, `orbs_out_of_range_of_another_value_or_of_another_group_do_not_merge`, `a_merged_orb_awards_value_times_count_one_award_for_each_touch`, `the_count_survives_a_save_and_a_load`, `a_missing_or_not_positive_count_loads_as_one`, `an_award_merges_into_an_existing_orb`, `an_award_without_an_orb_to_join_spawns_an_orb` (`crates/pumpkin-core/tests/experience_orb_merge.rs`); WIT v0.2, test `a_plugin_picks_the_player_that_an_experience_orb_follows` (`crates/pumpkin-wasm-host-v0_2/tests`) |
| RegisterCauldronFluidContentEvent (`fluids`) | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: part of the NeoForge transfer API, which has no Pumpkin equivalent |
| RegisterConfigurationTasksEvent (`network.event`) | mod | server | no | - | supported | `ironpumpkin_mods::network::RegisterConfigurationTasksEvent` (`pumpkin_core::plugin::api::events::network`) | fires once per Java connection after the channel negotiation, when the tasks are queued; `register` takes a `CustomConfigurationTask`; parity trace slice 1, boot test `neoforge_network_with_the_headless_client` |
| RegisterPayloadHandlersEvent (`network.event`) | mod | both | no | - | supported | `ironpumpkin_mods::network::RegisterPayloadHandlersEvent` (`pumpkin_core::plugin::api::events::network`) | fires once after `load_complete` and before the synced configs load, as `NetworkRegistry.setup`; `registrar` gives a `PayloadRegistrar`; parity trace slice 1, tests `lifecycle_runs_in_neoforge_order_on_each_mod_and_delivers_imc`, `neoforge_lifecycle_events` |
| ModifyRegistriesEvent (`registries`) | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: registry callbacks need mutable registries; Pumpkin registries are generated |
| NewDatapackRegistryEvent (`registries`) | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: the datapack registry list in `dynamic_registry_loader.rs` is fixed; no custom registry types |
| NewRegistryEvent (`registries`) | mod | both | no | - | planned | engine extension point (M5) | M5 engine extension: new static registries need registry sync for arbitrary types; phase 2 covers block, item and entity type; NeoForge 26.4 has no `DeferredRegister#makeRegistry` any more, so a mod creates each registry here |
| RegisterEvent (`registries`) | mod | both | no | - | supported | `pumpkin_core::plugin::registries::RegisterEvent`; a handler registers through `ironpumpkin_mods::content::RegisterEventExt` | fires after the last `init` and before `common_setup`, for `minecraft:block`, `minecraft:entity_type` and `minecraft:item` only, in that order; test `register_event_fires_once_per_registry_between_init_and_common_setup` |
| DataMapsUpdatedEvent (`registries.datamaps`) | game | both | no | - | supported | `pumpkin_core::plugin::data_maps::DataMapsUpdatedEvent` | fired after each load (startup and `/reload`) for every registry that had a data map file, with cause `ServerReload` |
| RegisterDataMapTypesEvent (`registries.datamaps`) | mod | both | no | - | supported | `NativeMod::register_data_map_types` with `ironpumpkin_mods::data_maps::RegisterDataMapTypesEvent` | called for every mod in load order, host first with the `NeoForgeDataMaps` types, after `RegisterCapabilitiesEvent` and before `ExtendPoiTypesEvent` (`RegistrationEvents.init`); closes after the last mod; tests `register_rejects_a_duplicate_id`, `registration_closes_after_the_event` |
| PermissionGatherEvent (abstract) (`server.permission.events`) | game | server | no | - | supported | shared fields of 2 subclasses | abstract: the bus rejects listeners on abstract events; subclasses: 1 supported, 1 not supported |
| PermissionGatherEvent.Handler (`server.permission.events`) | game | server | no | - | not supported | - | Pumpkin has one permission manager; PlayerPermissionCheckEvent overrides single checks |
| PermissionGatherEvent.Nodes (`server.permission.events`) | game | server | no | - | supported | `Context::register_permission` (API, no event) | API call instead of an event |

#### Client events (174, all client-only)

Every class below lives in the client source set (`src/client/java`) or is posted only from client code, so it never fires on a dedicated server. Status: client-only.

| Event | Package | Bus | Side | Cancel | Status | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| AddClientReloadListenersEvent | client.event | mod | client | no | client-only | client source set |
| AddDebugSubscriptionFlagsEvent | client.event | game | client | no | client-only | client source set |
| AddSectionGeometryEvent | client.event | game | client | no | client-only | client source set |
| AppendDebugScreenProfilesEvent | client.event | mod | client | no | client-only | client source set |
| CalculateDetachedCameraDistanceEvent | client.event | game | client | no | client-only | client source set |
| CalculatePlayerTurnEvent | client.event | game | client | no | client-only | client source set |
| ClientChatEvent | client.event | game | client | yes | client-only | client source set |
| ClientChatReceivedEvent | client.event | game | client | yes | client-only | client source set |
| ClientChatReceivedEvent.Player | client.event | game | client | yes | client-only | client source set |
| ClientChatReceivedEvent.System | client.event | game | client | yes | client-only | client source set |
| ClientPauseChangeEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ClientPauseChangeEvent.Post | client.event | game | client | no | client-only | client source set |
| ClientPauseChangeEvent.Pre | client.event | game | client | yes | client-only | client source set |
| ClientPlayerChangeGameTypeEvent | client.event | game | client | no | client-only | client source set |
| ClientPlayerNetworkEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ClientPlayerNetworkEvent.Clone | client.event | game | client | no | client-only | client source set |
| ClientPlayerNetworkEvent.LoggingIn | client.event | game | client | no | client-only | client source set |
| ClientPlayerNetworkEvent.LoggingOut | client.event | game | client | no | client-only | client source set |
| ClientResourceLoadFinishedEvent | client.event | game | client | no | client-only | client source set |
| ClientTickEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ClientTickEvent.Post | client.event | game | client | no | client-only | client source set |
| ClientTickEvent.Pre | client.event | game | client | no | client-only | client source set |
| ComputeFovModifierEvent | client.event | game | client | no | client-only | client source set |
| ConfigureMainRenderTargetEvent | client.event | mod | client | no | client-only | client source set |
| CustomizeHudOverlayEvent (abstract) | client.event | game | client | no | client-only | client source set |
| CustomizeHudOverlayEvent.BossEventProgress | client.event | game | client | yes | client-only | client source set |
| CustomizeHudOverlayEvent.Chat | client.event | game | client | no | client-only | client source set |
| EntityRenderersEvent (abstract) | client.event | mod | client | no | client-only | client source set |
| EntityRenderersEvent.AddLayers | client.event | mod | client | no | client-only | client source set |
| EntityRenderersEvent.CreateSkullModels | client.event | mod | client | no | client-only | client source set |
| EntityRenderersEvent.RegisterLayerDefinitions | client.event | mod | client | no | client-only | client source set |
| ExtractBlockOutlineRenderStateEvent | client.event | game | client | yes | client-only | client source set |
| ExtractBlockScreenEffectEvent | client.event | game | client | yes | client-only | client source set |
| ExtractLevelRenderStateEvent | client.event | game | client | no | client-only | client source set |
| FlipFrameEvent | client.event | game | client | no | client-only | client source set |
| FrameGraphSetupEvent | client.event | game | client | no | client-only | client source set |
| GatherEffectScreenTooltipsEvent | client.event | game | client | no | client-only | client source set |
| InitializeClientRegistriesEvent | client.event | mod | client | no | client-only | client source set |
| InputEvent (abstract) | client.event | game | client | no | client-only | client source set |
| InputEvent.InteractionKeyMappingTriggered | client.event | game | client | yes | client-only | client source set |
| InputEvent.Key | client.event | game | client | no | client-only | client source set |
| InputEvent.MouseButton (abstract) | client.event | game | client | no | client-only | client source set |
| InputEvent.MouseButton.Post | client.event | game | client | no | client-only | client source set |
| InputEvent.MouseButton.Pre | client.event | game | client | yes | client-only | client source set |
| InputEvent.MouseScrollingEvent | client.event | game | client | yes | client-only | client source set |
| ModelEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ModelEvent.BakingCompleted | client.event | mod | client | no | client-only | client source set |
| ModelEvent.ModifyBakingResult | client.event | mod | client | no | client-only | client source set |
| ModelEvent.RegisterStandalone | client.event | mod | client | no | client-only | client source set |
| MovementInputUpdateEvent | client.event | game | client | no | client-only | client source set |
| PlayerHeartTypeEvent | client.event | game | client | no | client-only | client source set |
| PrepareRenderBuffersEvent | client.event | game | client | no | client-only | client source set |
| RecipesReceivedEvent | client.event | game | client | no | client-only | client source set |
| RegisterBlockModelsEvent | client.event | mod | client | no | client-only | client source set |
| RegisterClientCommandsEvent | client.event | game | client | no | client-only | client source set |
| RegisterClientTooltipComponentFactoriesEvent | client.event | mod | client | no | client-only | client source set |
| RegisterColorHandlersEvent (abstract) | client.event | mod | client | no | client-only | client source set |
| RegisterColorHandlersEvent.BlockTintSources | client.event | mod | client | no | client-only | client source set |
| RegisterColorHandlersEvent.ColorResolvers | client.event | mod | client | no | client-only | client source set |
| RegisterDebugRenderersEvent | client.event | mod | client | no | client-only | client source set |
| RegisterDimensionTransitionScreenEvent | client.event | mod | client | no | client-only | client source set |
| RegisterEntitySpectatorShadersEvent | client.event | mod | client | no | client-only | client source set |
| RegisterFeatureRenderersEvent | client.event | game | client | no | client-only | client source set |
| RegisterFluidModelsEvent | client.event | mod | client | no | client-only | client source set |
| RegisterHudLayersEvent | client.event | mod | client | no | client-only | client source set |
| RegisterItemDecorationsEvent | client.event | mod | client | no | client-only | client source set |
| RegisterKeyMappingsEvent | client.event | mod | client | no | client-only | client source set |
| RegisterParticleGroupsEvent | client.event | mod | client | no | client-only | client source set |
| RegisterPictureInPictureRenderersEvent | client.event | mod | client | no | client-only | client source set |
| RegisterRecipeBookSearchCategoriesEvent | client.event | mod | client | no | client-only | client source set |
| RegisterRenderPipelinesEvent | client.event | mod | client | no | client-only | client source set |
| RegisterTextureAtlasesEvent | client.event | mod | client | no | client-only | client source set |
| RenderArmEvent | client.event | game | client | yes | client-only | client source set |
| RenderFrameEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderFrameEvent.Post | client.event | game | client | no | client-only | client source set |
| RenderFrameEvent.Pre | client.event | game | client | no | client-only | client source set |
| RenderHandEvent | client.event | game | client | yes | client-only | client source set |
| RenderHudEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderHudEvent.Post | client.event | game | client | no | client-only | client source set |
| RenderHudEvent.Pre | client.event | game | client | yes | client-only | client source set |
| RenderHudLayerEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderHudLayerEvent.Post | client.event | game | client | no | client-only | client source set |
| RenderHudLayerEvent.Pre | client.event | game | client | yes | client-only | client source set |
| RenderItemInFrameEvent | client.event | game | client | yes | client-only | client source set |
| RenderLevelStageEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterLevel | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterOpaqueBlocks | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterOpaqueFeatures | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterSky | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterTranslucentBlocks | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterTranslucentFeatures | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterTranslucentParticles | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.AfterWeather | client.event | game | client | no | client-only | client source set |
| RenderLevelStageEvent.OitTranslucent | client.event | game | client | no | client-only | client source set |
| RenderLivingEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderLivingEvent.Post | client.event | game | client | no | client-only | client source set |
| RenderLivingEvent.Pre | client.event | game | client | yes | client-only | client source set |
| RenderNameTagEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderNameTagEvent.CanRender | client.event | game | client | no | client-only | client source set |
| RenderNameTagEvent.DoRender | client.event | game | client | yes | client-only | client source set |
| RenderPlayerEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderPlayerEvent.Post | client.event | game | client | no | client-only | client source set |
| RenderPlayerEvent.Pre | client.event | game | client | yes | client-only | client source set |
| RenderTooltipEvent (abstract) | client.event | game | client | no | client-only | client source set |
| RenderTooltipEvent.GatherComponents | client.event | game | client | yes | client-only | client source set |
| RenderTooltipEvent.Pre | client.event | game | client | yes | client-only | client source set |
| RenderTooltipEvent.Texture | client.event | game | client | no | client-only | client source set |
| ScreenEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.CharacterTyped (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.CharacterTyped.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.CharacterTyped.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.Closing | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Init (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Init.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Init.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.KeyInput (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.KeyPressed (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.KeyPressed.Post | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.KeyPressed.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.KeyReleased (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.KeyReleased.Post | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.KeyReleased.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.MouseButtonPressed (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseButtonPressed.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseButtonPressed.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.MouseButtonReleased (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseButtonReleased.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseButtonReleased.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.MouseDragged (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseDragged.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseDragged.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.MouseInput (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseScrolled (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseScrolled.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.MouseScrolled.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.Opening | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.Preedit (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Preedit.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Preedit.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.Render (abstract) | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Render.Background | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Render.Foreground | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Render.Post | client.event | game | client | no | client-only | client source set |
| ScreenEvent.Render.Pre | client.event | game | client | yes | client-only | client source set |
| ScreenEvent.RenderInventoryMobEffects | client.event | game | client | yes | client-only | client source set |
| ScreenshotEvent | client.event | game | client | yes | client-only | client source set |
| SelectMusicEvent | client.event | game | client | yes | client-only | client source set |
| SubmitCustomGeometryEvent | client.event | game | client | no | client-only | client source set |
| TextureAtlasStitchedEvent | client.event | mod | client | no | client-only | client source set |
| ToastAddEvent | client.event | game | client | yes | client-only | client source set |
| ViewportEvent (abstract) | client.event | game | client | no | client-only | client source set |
| ViewportEvent.ComputeCameraAngles | client.event | game | client | no | client-only | client source set |
| ViewportEvent.ComputeFogColor | client.event | game | client | no | client-only | client source set |
| ViewportEvent.ComputeFov | client.event | game | client | no | client-only | client source set |
| ViewportEvent.RenderFog | client.event | game | client | no | client-only | client source set |
| WindowResizeEvent | client.event | game | client | no | client-only | client source set |
| ClientLifecycleEvent (abstract) | client.event.lifecycle | game | client | no | client-only | client source set |
| ClientStartedEvent | client.event.lifecycle | game | client | no | client-only | client source set |
| ClientStoppedEvent | client.event.lifecycle | game | client | no | client-only | client source set |
| ClientStoppingEvent | client.event.lifecycle | game | client | no | client-only | client source set |
| PlaySoundEvent | client.event.sound | game | client | no | client-only | client source set |
| PlaySoundSourceEvent | client.event.sound | game | client | no | client-only | client source set |
| PlayStreamingSourceEvent | client.event.sound | game | client | no | client-only | client source set |
| SoundEngineLoadEvent | client.event.sound | mod | client | no | client-only | client source set |
| SoundEvent (abstract) | client.event.sound | game | client | no | client-only | client source set |
| SoundEvent.SoundSourceEvent (abstract) | client.event.sound | game | client | no | client-only | client source set |
| RegisterClientExtensionsEvent | client.extensions.common | mod | client | no | client-only | client source set |
| RegisterGameRuleEntryFactoryEvent | client.gamerules | mod | client | no | client-only | client source set |
| RegisterClientPayloadHandlersEvent | client.network.event | mod | client | no | client-only | client source set |
| ModifyClientRegistriesEvent | client.registries | mod | client | no | client-only | client source set |
| NewClientRegistryEvent | client.registries | mod | client | no | client-only | client source set |
| RegisterRenderStateModifiersEvent | client.renderstate | mod | client | no | client-only | client source set |
| TagsUpdatedEvent.ClientPacketReceived | event | game | client | no | client-only | posted only from client code |
| FMLClientSetupEvent | fml.event.lifecycle | mod | client | no | client-only | FML client dist |

### Registries

#### Registration API (`registries`)

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BaseMappedRegistry` | class, 10 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `DataMapLoader` | class, 3 public methods | both | supported | `ironpumpkin_mods::data_maps` loader, run after `DatapackManager::load_all` at startup and on `/reload` | a registry with no data map file keeps its values, as `apply` leaves it |
| `DataPackRegistriesHooks` | class, 7 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `DatapackRegistryBuilder` | class, 5 public methods | both | planned | engine extension point (M5) | M5 engine extension: builds new datapack registries; see NewDatapackRegistryEvent |
| `DeferredBlock` | class, 5 public methods | both | supported | no handle type: the mod keeps the name and looks it up after the freeze with `Block::from_name` or `ironpumpkin_mods::registry` | the lookups answer for vanilla and mod entries; test `lookups_round_trip_vanilla_and_mod_entries` |
| `DeferredHolder` | class, 16 public methods | both | supported | no handle type: the mod keeps the name and looks it up after the freeze with `ironpumpkin_mods::registry` (`id_of`, `key_of`, `is_in_tag`) | the lookups answer for vanilla and mod entries; test `lookups_round_trip_vanilla_and_mod_entries` |
| `DeferredItem` | class, 5 public methods | both | supported | no handle type: the mod keeps the name and looks it up after the freeze with `Item::from_registry_key` or `ironpumpkin_mods::registry` | the lookups answer for vanilla and mod entries; test `lookups_round_trip_vanilla_and_mod_entries` |
| `DeferredRegister#create` | method, 3 overloads | both | supported | `ModInit`, one handle for every backed registry | block, item, entity type, sound event, mob effect, attribute and data component type; tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `the_entries_bind_after_the_vanilla_ids` |
| `DeferredRegister#createItems` | method, 1 overload | both | supported | `ModInit::register_item` with `content::ItemBuilder` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister#createBlocks` | method, 1 overload | both | supported | `ModInit::register_block` with `content::BlockBuilder` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister#createDataComponents` | method, 1 overload | both | supported | `ModInit::register_data_component_type` with `data_components::DataComponentTypeBuilder` | item stacks store mod components next to the generated vanilla ones; tests `a_mod_component_on_an_item_survives_a_save_and_reaches_a_synced_client`, `persistent_mod_components_survive_a_save_and_load` |
| `DeferredRegister#createEntities` | method, 1 overload | both | supported | `ModInit::register_entity_type` with `content::EntityTypeBuilder` | test `a_mod_registers_an_entity_type_with_its_factory` |
| `DeferredRegister#register` | method, 3 overloads | both | supported | `ModInit::register_block`, `register_item`, `register_entity_type`, `register_sound_event`, `register_mob_effect`, `register_attribute`, `register_data_component_type` | tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `a_mod_registers_an_entity_type_with_its_factory`, `the_entries_bind_after_the_vanilla_ids` |
| `DeferredRegister#createTagKey` | method, 2 overloads | both | supported | a tag is its name: `content::TagBuilder`, `registry::is_in_tag`, `registry::tag_entries` | test `tag_lookups_answer_for_generated_and_mod_tags` |
| `DeferredRegister#addAlias` | method, 1 overload | both | planned | aliases in the `frozen_registry` snapshot | M5 engine extension: the content registry has no alias map, so a lookup of an old name does not resolve, and the snapshot sends no aliases (`RegistrySnapshot::aliases` stays empty) |
| `DeferredRegister#getEntries` | method, 1 overload | both | supported | `ModInit::entries` inside `init`, `registry::mod_entries` after it | the names that the mod registered through `ModInit` in a registry, in registration order, without tags and without failed registrations; one list per mod and registry, so two registers of one registry give one merged list; content that a `RegisterEvent` handler registers is not listed; tests `entries_list_what_the_mod_registered_in_registration_order`, `a_mod_reads_its_entries_in_common_setup` |
| `DeferredRegister#getRegistryKey` | method, 1 overload | both | supported | `ModInit::registry_key`, the `ContentKind` of the registry | a registry is its `ContentKind`, so the key is the kind that the lookups take; test `the_registry_getters_name_each_registry` |
| `DeferredRegister#getRegistryName` | method, 1 overload | both | supported | `ModInit::registry_name` | `minecraft:block`, `minecraft:item`, `minecraft:entity_type`, `minecraft:sound_event`, `minecraft:mob_effect`, `minecraft:attribute` and `minecraft:data_component_type`; test `the_registry_getters_name_each_registry` |
| `DeferredRegister#getNamespace` | method, 1 overload | both | supported | `ModInit::namespace` | the `namespace` of `neoforge.mods.toml`, or the mod id; one per mod, not per `DeferredRegister`; after `init`, `ModList` gives it as `ModInfo::namespace`; the registrations take full names, so the mod puts the namespace in front itself; test `the_namespace_is_the_namespace_of_the_mods_toml_or_the_mod_id` |
| `DeferredRegister.Blocks#register` | method, 2 overloads | both | supported | `ModInit::register_block` with `content::BlockBuilder` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister.Blocks#registerBlock` | method, 3 overloads | both | supported | `ModInit::register_block` with `BlockBuilder::behaviour` | tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `the_block_registry_runs_the_behaviour_of_a_custom_block` |
| `DeferredRegister.Blocks#registerSimpleBlock` | method, 3 overloads | both | supported | `ModInit::register_block` with `BlockBuilder::new` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister.DataComponents#registerComponentType` | method, 1 overload | both | supported | `ModInit::register_data_component_type` with `DataComponentTypeBuilder::<T>::new`; the codec is the value type `T` (`pumpkin_codecs` `Encode` and `Decode`) | tests `a_mod_component_on_an_item_survives_a_save_and_reaches_a_synced_client`, `persistent_mod_components_survive_a_save_and_load` |
| `DeferredRegister.Entities#registerEntityType` | method, 2 overloads | both | supported | `ModInit::register_entity_type` with `content::EntityTypeBuilder` | test `a_mod_registers_an_entity_type_with_its_factory` |
| `DeferredRegister.Items#register` | method, 2 overloads | both | supported | `ModInit::register_item` with `content::ItemBuilder` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister.Items#registerSimpleBlockItem` | method, 6 overloads | both | supported | `ModInit::register_item` with `ItemBuilder::places` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `DeferredRegister.Items#registerItem` | method, 3 overloads | both | supported | `ModInit::register_item` with `ItemBuilder::behaviour` | tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `the_item_registry_runs_the_behaviour_of_a_custom_item` |
| `DeferredRegister.Items#registerSimpleItem` | method, 3 overloads | both | supported | `ModInit::register_item` with `ItemBuilder::new` | test `a_mod_registers_a_block_and_an_item_that_the_registry_holds` |
| `IRegistryExtension` | interface, 12 public methods | both | planned | `ironpumpkin_mods::registry` (`contains`, `id_of`, `key_of` for `getKey` and `getKeyOrNull`, `keys`), `data_maps::DataMapType::get_data` for `getDataMap` | M5 engine extension: partial; `addAlias`, `resolve`, `getMaxId`, `doesSync` and `addCallback` have no counterpart because the content registry has no alias map, no id limit and no registration callbacks |
| `NeoForgeRegistries` | class, 0 public methods | both | planned | the registry names of the NeoForge registries table | M5 engine extension: 2 of 10 registries are supported (`attachment_types`, `global_loot_modifier_serializers`); the others have no registration API, see the NeoForge registries table |
| `NeoForgeRegistries.Keys` | class, 0 public methods | both | planned | the registry names of the NeoForge registries table | M5 engine extension: 2 of 12 keys are supported (`attachment_types`, `global_loot_modifier_serializers`); the others have no registration API, see the NeoForge registries table |
| `NeoForgeRegistriesSetup` | class, 1 public method | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `RegisterEvent.RegisterHelper#register` | method, 2 overloads | both | supported | `ironpumpkin_mods::content::RegisterEventExt` (`register_block`, `register_item`, `register_entity_type`) | registers only on the fire of its registry, as `RegisterEvent#register` does; test `register_event_fires_once_per_registry_between_init_and_common_setup` |
| `RegistryBuilder` | class, 11 public methods | both | planned | engine extension point (M5) | M5 engine extension: builds new registries; see NewRegistryEvent |
| `RegistryManager` | class, 13 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `RegistrySnapshot` | class, 3 public methods | both | supported | `pumpkin_protocol::java::neoforge::RegistrySnapshot` (`ids`, `aliases`) | the ids of one synced registry; `aliases` stays empty (see `DeferredRegister#addAlias`), and `getFullBackup` is the Java revert backup; tests `frozen_registry_decodes_java_bytes`, `frozen_registry_writes_java_bytes`; boot test `neoforge_client_syncs_custom_content` |

#### Registries NeoForge adds (`NeoForgeRegistries.Keys`, plus `registry_order.json` entries in `neoforge:`)

| Registry | Constant | Kind | Synced | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|:--|
| `neoforge:entity_data_serializers` | `ENTITY_DATA_SERIALIZERS` | static | yes | both | planned | engine extension point (M5) | M5 engine extension: custom entity data serializers; phase 3 syncs only the built-in entries |
| `neoforge:global_loot_modifier_serializers` | `GLOBAL_LOOT_MODIFIER_SERIALIZERS` | static | no | both | supported | `ModInit::register_loot_modifier_type` (`ironpumpkin_mods::loot`) | the registry is the set of modifier types, each a callback that decodes a data pack file; no `RegisterEvent` fires for it and it is not synced; tests `a_duplicate_type_fails`, `modifiers_load_from_world_data_packs_and_change_the_rolls` (`crates/ironpumpkin-mods/tests`) |
| `neoforge:biome_modifier_serializers` | `BIOME_MODIFIER_SERIALIZERS` | static | no | both | planned | engine extension point (M5) | M5 engine extension: biome modifiers change worldgen data; Pumpkin worldgen is Rust code |
| `neoforge:structure_modifier_serializers` | `STRUCTURE_MODIFIER_SERIALIZERS` | static | no | both | planned | engine extension point (M5) | M5 engine extension: structure modifiers change worldgen data; Pumpkin worldgen is Rust code |
| `neoforge:holder_set_type` | `HOLDER_SET_TYPES` | static | yes | both | planned | engine extension point (M5) | M5 engine extension: custom holder set codecs in data files; the datapack loader reads vanilla holder sets only |
| `neoforge:ingredient_serializer` | `INGREDIENT_TYPES` | static | yes | both | planned | engine extension point (M5) | M5 engine extension: custom ingredient types; the recipe loader reads vanilla ingredients only |
| `neoforge:fluid_ingredient_type` | `FLUID_INGREDIENT_TYPES` | static | yes | both | planned | engine extension point (M5) | M5 engine extension: fluid ingredients belong to the NeoForge fluid API, which has no Pumpkin equivalent |
| `neoforge:condition_codecs` | `CONDITION_CODECS` | static | no | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions` |
| `neoforge:attachment_types` | `ATTACHMENT_TYPES` | static | no | both | supported | `ModInit::register_attachment_type` (`ironpumpkin_mods::attachments`) | frozen after the last `RegisterEvent`; no `RegisterEvent` fires for it; a name in the `minecraft` namespace fails with `AttachmentError::ReservedNamespace`, which `NeoForge` accepts |
| `neoforge:biome_modifier` | `BIOME_MODIFIERS` | datapack | no | both | planned | engine extension point (M5) | M5 engine extension: datapack registry of biome modifiers; Pumpkin worldgen is Rust code |
| `neoforge:structure_modifier` | `STRUCTURE_MODIFIERS` | datapack | no | both | planned | engine extension point (M5) | M5 engine extension: datapack registry of structure modifiers; Pumpkin worldgen is Rust code |
| `neoforge:synced_attachment_types` | `AttachmentSync.SYNCED_ATTACHMENT_TYPES` | static | yes | both | supported | the types with a sync handler, in registration order (`plugin::attachments::SYNCED_ATTACHMENT_TYPES`) | sent by the registry sync, so the ids of `neoforge:sync_attachments` are those of the server |

#### Static registries a `DeferredRegister` can target (97 vanilla, from `registry_order.json`)

Synced = listed in `NeoForgeRegistriesSetup.VANILLA_SYNC_REGISTRIES`, so a NeoForge client expects the M3 NeoForge handshake and registry sync `frozen_registry` snapshot for it.

| Registry | Synced | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `attribute` | yes | both | supported | `ModInit::register_attribute`, `RegisterAttribute::register_attribute` with `entity_attributes::AttributeBuilder`; values through `ironpumpkin_mods::entity_attributes` | ids after the vanilla attributes and the three `NeoForgeMod` attributes, in the `frozen_registry` sync; vanilla clients never get a mod attribute; tests `a_mod_attribute_on_a_mod_entity_has_its_base_value_and_accepts_modifiers`, `neoforge_attributes_take_the_ids_of_a_neoforge_server` |
| `data_component_type` | yes | both | supported | `ModInit::register_data_component_type`, `RegisterDataComponentType::register_data_component_type`; values through `ironpumpkin_mods::data_components` | item stacks store mod components next to the generated vanilla ones, in the `frozen_registry` sync; vanilla clients never receive them; the server writes a value in the NBT form of its codec, so the Java half must keep the default stream codec of the type (`ByteBufCodecs.fromCodecWithRegistries`): a type with its own `networkSynchronized` stream codec needs `DataComponentTypeBuilder::stream_codec` with the bytes of that codec, or it disconnects the client; tests `data_component_stream_codec`, `a_mod_component_on_an_item_survives_a_save_and_reaches_a_synced_client`, `persistent_mod_components_survive_a_save_and_load` |
| `particle_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `game_event` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `sound_event` | yes | both | supported | `ModInit::register_sound_event`, `RegisterSoundEvent::register_sound_event`; played with `sound_events::play_sound` | the sound packet carries the sound inline by name, so clients need no registry entry and the registry is not in the `frozen_registry` sync; the id of a mod sound event from `registry::id_of` is known to no client; test `a_played_mod_sound_reaches_the_players_near_the_position` |
| `fluid` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `mob_effect` | yes | both | supported | `ModInit::register_mob_effect`, `RegisterMobEffect::register_mob_effect` with `mob_effects::MobEffectBuilder` and a `MobEffect` behaviour; applied through `ironpumpkin_mods::mob_effects` | ids after the vanilla effects, in the `frozen_registry` sync; vanilla clients never get the effect packets of a mod effect; test `a_mod_effect_applied_to_a_player_ticks_and_expires` |
| `block` | yes | both | supported | `ModInit::register_block`, `RegisterEventExt::register_block`; lookups in `ironpumpkin_mods::registry` | tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `register_event_fires_once_per_registry_between_init_and_common_setup`, `lookups_round_trip_vanilla_and_mod_entries` |
| `debug_subscription` | yes | both | not supported | - | debug renderer subscriptions; development only |
| `entity_type` | yes | both | supported | `ModInit::register_entity_type`, `RegisterEventExt::register_entity_type`; lookups in `ironpumpkin_mods::registry` | tests `a_mod_registers_an_entity_type_with_its_factory`, `register_event_fires_once_per_registry_between_init_and_common_setup`, `lookups_round_trip_vanilla_and_mod_entries` |
| `item` | yes | both | supported | `ModInit::register_item`, `RegisterEventExt::register_item`; lookups in `ironpumpkin_mods::registry` | tests `a_mod_registers_a_block_and_an_item_that_the_registry_holds`, `register_event_fires_once_per_registry_between_init_and_common_setup`, `lookups_round_trip_vanilla_and_mod_entries` |
| `potion` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `block_entity_type` | yes | both | planned | block entities (phase 6) | M5 engine extension: no registration API for a new block entity type; `BlockEntityTypeAddBlocksEvent` adds mod blocks to the vanilla types, and the block entity reader is a fixed table |
| `custom_stat` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `chunk_status` | no | both | planned | engine extension point (M5) | M5 engine extension: world generation stages are internal to pumpkin-world |
| `rule_test_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `rule_block_entity_modifier` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `pos_rule_test` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `menu` | yes | both | planned | menus and `advanced_open_screen` (phase 6) | M5 engine extension: no registration API for a mod menu type; `ironpumpkin_mods::menus` opens the vanilla menu types |
| `recipe_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin crafts with a fixed set of recipe types; custom types need code in the recipe loader |
| `recipe_serializer` | yes | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin crafts with a fixed set of recipe types; custom types need code in the recipe loader |
| `position_source_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `command_argument_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin command arguments are a fixed set in pumpkin-command; clients need the type to parse the tree |
| `command_suggestion_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: custom suggestion providers; the command tree carries their ids |
| `stat_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `villager_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `villager_profession` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `point_of_interest_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `memory_module_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `sensor_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `activity` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `loot_pool_entry_type` | no | both | planned | engine extension point (M5) | M5 engine extension: loot functions, conditions and entry types are a fixed set in `loot_table_loader.rs` |
| `loot_function_type` | no | both | planned | engine extension point (M5) | M5 engine extension: loot functions, conditions and entry types are a fixed set in `loot_table_loader.rs` |
| `loot_condition_type` | no | both | planned | engine extension point (M5) | M5 engine extension: loot functions, conditions and entry types are a fixed set in `loot_table_loader.rs` |
| `context_float_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `context_int_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `loot_nbt_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: loot functions, conditions and entry types are a fixed set in `loot_table_loader.rs` |
| `loot_score_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: loot functions, conditions and entry types are a fixed set in `loot_table_loader.rs` |
| `float_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `int_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `height_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `block_predicate_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `worldgen/carver_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/feature_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/structure_placement` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/structure_piece` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/structure_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/placement_modifier_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/block_state_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/foliage_placer_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/trunk_placer_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/root_placer_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/tree_decorator_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/feature_size_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/biome_source` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/chunk_generator` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/material_condition_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/material_rule_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/density_function_type` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/structure_processor` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/structure_pool_element` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `worldgen/pool_alias_binding` | no | both | planned | engine extension point (M5) | M5 engine extension: Pumpkin world generation is Rust code; plugins can hook generation phases (`handle-generate-phase`) but not add worldgen types |
| `creative_mode_tab` | no | both | not supported | `ModInit::register_creative_mode_tab` accepts the entry, logs one line and ignores it | creative tabs are client UI; the server never reads them; test `a_creative_mode_tab_is_accepted_and_ignored` |
| `trigger_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `number_format_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `game_rule` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `entity_sub_predicate_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `data_component_predicate_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `map_decoration_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `enchantment_effect_component_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `enchantment_level_based_value_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `enchantment_entity_effect_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `enchantment_location_based_effect_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `enchantment_value_effect_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `enchantment_provider_type` | no | both | planned | engine extension point (M5) | M5 engine extension: enchantment effect types are a fixed set in Pumpkin |
| `consume_effect_type` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `recipe_display` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `slot_display` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `recipe_book_category` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `ticket_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `incoming_rpc_methods` | no | both | planned | management JSON-RPC server (`net/management/rpc.rs`) | M5 engine extension: the management server dispatches a fixed set of methods; no hook adds one |
| `outgoing_rpc_methods` | no | both | planned | management JSON-RPC server (`net/management/rpc.rs`) | M5 engine extension: the management server sends a fixed set of notifications; no hook adds one |
| `test_environment_definition_type` | no | both | not supported | - | game test framework |
| `test_instance_type` | no | both | not supported | - | game test framework |
| `spawn_condition_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `dialog_type` | no | both | not supported | - | dialog codec types are fixed; plugins show dialogs through `java-dialogs.wit` |
| `dialog_action_type` | no | both | not supported | - | dialog codec types are fixed; plugins show dialogs through `java-dialogs.wit` |
| `input_control_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `dialog_body_type` | no | both | not supported | - | dialog codec types are fixed; plugins show dialogs through `java-dialogs.wit` |
| `permission_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `permission_check_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `environment_attribute` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `attribute_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `slot_source_type` | no | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `context_key_set` | yes | both | planned | engine extension point (M5) | M5 engine extension: no registration API; the phase 2 content registry covers block, item and entity type only |
| `dispense_behavior_type` | no | both | planned | engine extension point (M5) | M5 engine extension: custom behaviour types of the `dispense_behavior` data |
| `test_function` | no | both | not supported | - | game test framework |

#### Other registry packages

| Package | Public types | Types | Side | Status | Reason |
|:--|:--|:--|:--|:--|:--|
| `registries.callback` | 4 | AddCallback, BakeCallback, ClearCallback, RegistryCallback | both | planned | M5 engine extension: custom registry callbacks need mutable registries |
| `registries.holdersets` | 11 | AndHolderSet, AndHolderSet.Type, AnyHolderSet, AnyHolderSet.Type, CompositeHolderSet, HolderSetType, ICustomHolderSet, NotHolderSet, NotHolderSet.Type, OrHolderSet, OrHolderSet.Type | both | planned | M5 engine extension: custom holder set types in data files; the datapack loader reads vanilla holder sets only |

### Capabilities

The `capabilities` and `transfer` modules of `ironpumpkin-mods` (task 2.7, #153). The transfer types (`ResourceHandler`, `ItemResource`, `FluidResource`, `EnergyHandler`, `ItemAccess`, `Transaction`, `SnapshotJournal`, `RootCommitJournal`) keep their NeoForge names in `ironpumpkin_mods::transfer`. A transaction belongs to its thread and is `!Send`; a journal belongs to the first root that touched it until that root closes; a rollback of a Pumpkin inventory slot gives back only what the transaction moved. Porting guide: `docs/porting-from-neoforge/capabilities.md`.

#### Built-in capabilities (`Capabilities`)

| Capability | Kind | Type and context | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| `Capabilities.Energy.BLOCK` | BlockCapability | EnergyHandler, @Nullable Direction | both | supported | `capabilities::energy::BLOCK` | no vanilla block provides energy; mods provide it (`SimpleEnergyHandler`) |
| `Capabilities.Energy.ENTITY` | EntityCapability | EnergyHandler, @Nullable Direction | both | supported | `capabilities::energy::ENTITY` | no vanilla entity provides energy; mods provide it |
| `Capabilities.Energy.ITEM` | ItemCapability | EnergyHandler, ItemAccess | both | supported | `capabilities::energy::ITEM` | no vanilla item provides energy; mods provide it |
| `Capabilities.Fluid.BLOCK` | BlockCapability | ResourceHandler<FluidResource>, @Nullable Direction | both | supported | `capabilities::fluid::BLOCK` | mods provide it (`FluidStacksResourceHandler`); no vanilla provider yet: the cauldron needs fluid storage, which Pumpkin lacks |
| `Capabilities.Fluid.ENTITY` | EntityCapability | ResourceHandler<FluidResource>, @Nullable Direction | both | supported | `capabilities::fluid::ENTITY` | mods provide it; vanilla has no provider |
| `Capabilities.Fluid.ITEM` | ItemCapability | ResourceHandler<FluidResource>, ItemAccess | both | supported | `capabilities::fluid::ITEM` | mods provide it; no vanilla provider yet: the bucket handler (`BucketResourceHandler`) is mod-layer work that needs only a table from bucket item to fluid |
| `Capabilities.Item.BLOCK` | BlockCapability | ResourceHandler<ItemResource>, @Nullable Direction | both | supported | `capabilities::item::BLOCK` over block entity `Inventory` (`transfer::inventory`) | vanilla providers for chests (double chests combined), the `WorldlyContainer` faces of furnaces, brewing stands and shulker boxes, and the other containers of `registerVanillaProviders`; the composter has none (Pumpkin has no composter container); hoppers, droppers, crafters and hopper minecarts ask it after the block container and before the container entities, as `HopperBlockEntity.getContainerOrHandlerAt` does; tests `a_crafter_dispenses_into_the_item_capability_of_a_block`, `a_hopper_minecart_pulls_from_the_item_capability_of_a_block`, `a_chest_has_27_slots_and_a_double_chest_54_with_the_right_half_first`, `a_furnace_exposes_the_vanilla_slots_of_each_face`, `the_block_capability_wins_over_a_chest_minecart_for_a_hopper_and_a_dropper`, `a_hopper_pulls_from_the_block_capability_before_a_chest_minecart` |
| `Capabilities.Item.ENTITY` | EntityCapability | ResourceHandler<ItemResource>, @Nullable Void | both | supported | `capabilities::item::ENTITY` | vanilla provider for players; chest boats, chest and hopper minecarts, horses and the hands and armor of living entities have none yet: Pumpkin keeps their inventories private to their modules |
| `Capabilities.Item.ENTITY_AUTOMATION` | EntityCapability | ResourceHandler<ItemResource>, @Nullable Direction | both | supported | `capabilities::item::ENTITY_AUTOMATION` | mods provide it; no vanilla provider yet: Pumpkin hoppers do not reach entities (`getEntityContainer`) |
| `Capabilities.Item.ITEM` | ItemCapability | ResourceHandler<ItemResource>, ItemAccess | both | supported | `capabilities::item::ITEM` | mods provide it; no vanilla provider yet: the shulker box and bundle items need a handler over their container component |

#### Capability API

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BaseCapability` | class, 3 public methods | both | supported | `name` of the capability keys | `typeClass` and `contextClass` are the type parameters `T` and `C` |
| `BlockCapability` | class, 7 public methods | both | supported | `capabilities::BlockCapability` (`create`, `create_sided`, `create_void`, `get_capability`, `is_proxyable`, `capabilities::get_all_proxyable`) | `getAllProxyable` returns names; test `creating_a_name_with_other_types_fails_with_type_mismatch` |
| `BlockCapabilityCache` | class, 6 public methods | both | supported | `capabilities::BlockCapabilityCache` (`create`, `create_with_listener`) | `getCapability` returns `Err(CapabilityError::InvalidCache)` where NeoForge throws; tests `a_cache_listener_runs_when_the_block_entity_goes`, `a_chunk_unload_invalidates_its_caches` |
| `Capabilities` | class, 0 public methods | both | supported | the modules `capabilities::item`, `fluid` and `energy` | holder of the constants in the capability table |
| `Capabilities.Energy` | class, 0 public methods | both | supported | `capabilities::energy` | holder of the constants in the capability table |
| `Capabilities.Fluid` | class, 0 public methods | both | supported | `capabilities::fluid` | holder of the constants in the capability table |
| `Capabilities.Item` | class, 0 public methods | both | supported | `capabilities::item` | holder of the constants in the capability table |
| `CapabilityHooks` | class, 7 public methods | both | not supported | - | internal (`@ApiStatus.Internal`); the host steps run in `RegisterCapabilitiesEvent`, the engine calls go through `pumpkin_core::plugin::capabilities` |
| `CapabilityListenerHolder` | class, 4 public methods | both | not supported | - | internal (`@ApiStatus.Internal`); `register_capability_listener` and `invalidate_capabilities` are the public part |
| `CapabilityRegistry` | class, 2 public methods | both | supported | the `create` functions of the capability keys | one registry per kind of key, with the built-in names first |
| `CapabilityRegistry.CapabilityConstructor` | interface, 1 public method | both | supported | the `create` functions of the capability keys | Rust generics replace the constructor |
| `EntityCapability` | class, 5 public methods | both | supported | `capabilities::EntityCapability` (`create`, `create_sided`, `create_void`, `get_capability`) | `Entity.getCapability` is `get_capability(&entity, context)` |
| `IBlockCapabilityProvider` | interface, 1 public method | both | supported | closure `Fn(&Arc<World>, &BlockPos, &BlockState, Option<&Arc<dyn BlockEntity>>, C)` (`capabilities::BlockProvider`) | test `a_provider_of_one_mod_answers_the_lookup_of_another` |
| `ICapabilityInvalidationListener` | interface, 1 public method | both | supported | `capabilities::CapabilityInvalidationListener` | the host invalidates on block entity placement and removal, chest type changes and chunk load and unload; a plain block calls `invalidate_capabilities` |
| `ICapabilityProvider` | interface, 1 public method | both | supported | closures `capabilities::BlockEntityProvider`, `EntityProvider` and `ItemProvider` | - |
| `ItemCapability` | class, 4 public methods | both | supported | `capabilities::ItemCapability` (`create`, `create_void`, `get_capability`, `get_capability_from`) | `ItemAccess.getCapability` is `get_capability_from(&access)` |
| `RegisterCapabilitiesEvent#registerBlock` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::register_block` | blocks by registry name; event row: see `capabilities` in the event tables |
| `RegisterCapabilitiesEvent#registerBlockEntity` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::register_block_entity` | vanilla block entity types by name; mod block entity types wait for the `block_entity_type` registry |
| `RegisterCapabilitiesEvent#isBlockRegistered` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::is_block_registered` | counts block entity providers through the block entity type of a vanilla block |
| `RegisterCapabilitiesEvent#setProxyable` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::set_proxyable` | test `unknown_targets_and_proxyable_conflicts_fail` |
| `RegisterCapabilitiesEvent#setNonProxyable` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::set_non_proxyable` | test `unknown_targets_and_proxyable_conflicts_fail` |
| `RegisterCapabilitiesEvent#registerEntity` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::register_entity` | entity types by registry name |
| `RegisterCapabilitiesEvent#isEntityRegistered` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::is_entity_registered` | - |
| `RegisterCapabilitiesEvent#registerItem` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::register_item` | items by registry name |
| `RegisterCapabilitiesEvent#isItemRegistered` | method, 1 overload | both | supported | `RegisterCapabilitiesEvent::is_item_registered` | - |

### Attachments

#### Attachment API (`attachment`)

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `AttachmentHolder` | class, 5 public methods | both | supported | `attachments::AttachmentAccess` on `Entity`, `World`, `attachments::block_entity` and `attachments::chunk` | the storage is `pumpkin_world::attachments::Attachments`, with no map until the first attachment |
| `AttachmentHolder.AsField` | class, 2 public methods | both | supported | `attachments::ChunkAttachments` over the `attachments` field of `ChunkData` | the chunk holder; a proto chunk carries the attachments of the chunk it resumed from, so the relight downgrade keeps them |
| `AttachmentInternals` | class, 4 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `AttachmentSync` | class, 9 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `AttachmentSyncHandler` | interface, 3 public methods | both | supported | `attachments::AttachmentSyncHandler` | `sendToPlayer` and `write`; `read` runs on the client |
| `AttachmentType#builder` | method, 2 overloads | both | supported | `AttachmentTypeBuilder::new`, `AttachmentTypeBuilder::with_constructor` | the default value or the default constructor that gets the holder |
| `AttachmentType#serializable` | method, 2 overloads | both | supported | `AttachmentTypeBuilder::serializable`, `serializable_with_constructor` with `attachments::NbtSerializable` | persisted under the `neoforge:attachments` NBT key |
| `AttachmentType.Builder#serialize` | method, 3 overloads | both | supported | `AttachmentTypeBuilder::serialize`, `serialize_codec`, `serialize_codec_if` | persisted under the `neoforge:attachments` NBT key; a second serializer does not compile |
| `AttachmentType.Builder#copyOnDeath` | method, 1 overload | both | supported | `AttachmentTypeBuilder::copy_on_death` | applied by `World::respawn_player` after the respawn position event, and by the mob conversions; only on a builder with a serializer |
| `AttachmentType.Builder#copyHandler` | method, 1 overload | both | supported | `AttachmentTypeBuilder::copy_handler` | only on a builder with a serializer |
| `AttachmentType.Builder#sync` | method, 3 overloads | both | supported | `AttachmentTypeBuilder::sync`, `sync_with`, `sync_to` | the encoder of the stream codec; `neoforge:sync_attachments` |
| `AttachmentType.Builder#build` | method, 1 overload | both | supported | `ModInit::register_attachment_type` | takes the builder and returns the typed `AttachmentType<T>` |
| `IAttachmentCopyHandler` | interface, 1 public method | both | supported | `attachments::AttachmentCopyHandler` | also implemented by closures |
| `IAttachmentHolder#hasAttachments` | method, 1 overload | both | supported | `AttachmentAccess::has_attachments` | - |
| `IAttachmentHolder#hasData` | method, 2 overloads | both | supported | `AttachmentAccess::has_data` | - |
| `IAttachmentHolder#getData` | method, 2 overloads | both | supported | `AttachmentAccess::get_data`, `AttachmentAccess::with_data` | `get_data` returns a clone; a change in place goes through `with_data`, which marks a block entity or a chunk changed, or a shared value; each type has its own lock, and a use of the type of the running `with_data` panics |
| `IAttachmentHolder#getExistingData` | method, 2 overloads | both | supported | `AttachmentAccess::get_existing_data` | - |
| `IAttachmentHolder#getExistingDataOrNull` | method, 2 overloads | both | supported | `AttachmentAccess::get_existing_data` | `Option` covers both |
| `IAttachmentHolder#syncData` | method, 2 overloads | both | supported | `AttachmentAccess::sync_data` | does nothing for a type without a sync handler; the sync handler chooses the players with no lock held |
| `IAttachmentSerializer` | interface, 2 public methods | both | supported | `attachments::AttachmentSerializer`, `attachments::NbtSerializer` | the NBT compound of the attachment is the `ValueInput` and `ValueOutput` |
| `LevelAttachmentsSavedData` | class, 2 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |

#### Attachment holders (from patches and `injected-interfaces.json`)

| Minecraft class | How | Side | Status | Pumpkin type | Reason |
|:--|:--|:--|:--|:--|:--|
| `BlockEntity` | patch: extends AttachmentHolder | both | supported | `attachments::block_entity` over `World::attachments` | stored per world and position with the identity of the block entity; saved in its NBT by `World::save_block_entities` |
| `ChunkAccess` | injected IAttachmentHolder | both | supported | `ChunkData::attachments` (pumpkin-world `chunk/mod.rs`) | saved at the top level of the chunk NBT; the Pump format does not carry it |
| `Entity` | patch: extends AttachmentHolder | both | supported | `Entity::attachments` (pumpkin-core `entity/mod.rs`) | saved in the entity NBT, the player data included |
| `Level` | patch: extends AttachmentHolder | both | supported | `World::attachments` (pumpkin-core `world/mod.rs`) | saved to `data/neoforge/data_attachments.dat` of the dimension |
| `LevelChunk` | injected IAttachmentHolder | both | supported | `attachments::chunk` over `ChunkData::attachments` | the loaded chunk |

### Data maps

#### Data map API (`registries.datamaps`)

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `AdvancedDataMapType` | class, 5 public methods | both | supported | `ironpumpkin_mods::data_maps::AdvancedDataMapType` (`builder`, `no_tags_reason`, dereferences to `DataMapType`) | the merger and the remover type are generic parameters of the builder; test `loader_reads_the_three_removal_forms_of_an_advanced_type` |
| `AdvancedDataMapType.Builder` | class, 5 public methods | both | supported | `AdvancedDataMapTypeBuilder` (`synced`, `merger`, `remover`, `disable_tag_support`, `build`) | `disable_tag_support` panics on a blank reason or a second call, as NeoForge throws; test `a_type_without_tag_support_drops_tag_values_but_not_tag_removals` |
| `DataMapEntry` | record, 1 public method | both | supported | the loader reads `{"value": .., "replace": ..}` or the bare value | internal to `data_maps::loader`; an entry with `neoforge:conditions` is skipped with a warning, because IronPumpkin evaluates no load conditions yet |
| `DataMapEntry.Removal` | record, 1 public method | both | supported | the loader reads a key list, and for an advanced type a list of `{"key", "remover"}` objects or a map from key to remover | internal to `data_maps::loader`; test `loader_reads_the_three_removal_forms_of_an_advanced_type` |
| `DataMapFile` | record, 1 public method | both | supported | the loader reads `replace`, `values` and `remove` of `data/<namespace>/data_maps/<registry>/<path>.json` from every enabled data pack | internal to `data_maps::loader`; the files of mod data packs load once those packs are enabled data packs |
| `DataMapType` | class, 5 public methods | both | supported | `ironpumpkin_mods::data_maps::DataMapType<T>` (`builder`, `id`, `registry_key`, `is_synced`, `mandatory_sync`, `get_data`, `with_data`, `data_map` with a `DataMapView`) | the codec is the value type (`Encode` + `Decode` of `pumpkin_codecs`); `Encode` writes the form of the network codec |
| `DataMapType.Builder` | class, 2 public methods | both | supported | `DataMapTypeBuilder` (`synced(mandatory)`, `build`) | a synced map sends the form that the value type encodes, so a separate network codec is the `Encode` of the value type |
| `DataMapValueMerger` | interface, 8 public methods | both | supported | trait `DataMapValueMerger<T>`; `DefaultMerger`, `ListMerger`, `SetMerger`, `MapMerger`, `WrappedMerger` | test `loader_applies_files_in_pack_order_with_merger_replace_and_removals` |
| `DataMapValueRemover` | interface, 1 public method | both | supported | trait `DataMapValueRemover<T>`: `None` removes the value | the remover type is `Decode`, the codec of the remover objects |
| `DataMapValueRemover.Default` | class, 3 public methods | both | supported | `DefaultRemover` | its codec reads any map, as `MapCodec.unitCodec` used as a `Codec` |
| `DataMapsUpdatedEvent.UpdateCause` | enum, 0 public methods | both | supported | `pumpkin_core::plugin::data_maps::UpdateCause` | the server fires only `ServerReload` |
| `IWithData` | interface, 1 public method | both | supported | `DataMapType::get_data(entry)` | the entry is named by its id; Pumpkin holders have no `getData` |

#### Built-in data maps (`NeoForgeDataMaps`, 13)

| Data map | Registry | Value | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| `ACCEPTABLE_VILLAGER_DISTANCES` | EntityType<?> | AcceptableVillagerDistance | both | supported | `ironpumpkin_mods::data_maps::builtin::ACCEPTABLE_VILLAGER_DISTANCES` | registered, loaded and synced; read by the hostile sensor of villagers with the vanilla distance table as fallback, as `VillagerHostilesSensor` does; the defaults are the vanilla table; tests `a_data_map_distance_makes_an_entity_hostile_and_vanilla_stays_the_fallback`, `a_pack_changes_the_villager_distance` |
| `BLOCK_TRANSFORM_APPENDERS` | BlockTransformer | BlockTransformAppender | both | supported | `ironpumpkin_mods::data_maps::builtin::BLOCK_TRANSFORM_APPENDERS` | registered, loaded and synced; entries join the axe, hoe and shovel transformers after the vanilla entries (`DataMapHooks.appendDatamapTransformers`); a transform with a provider other than `rule_based`, `simple` or `copy_properties`, a predicate other than `true`, `matching_blocks`, `matching_block_tag` or `all_of`, block state properties, or a mod sound is ignored with a warning, and equal transforms share one entry across reloads; no defaults, as NeoForge ships none; tests `a_pack_appends_a_transform_to_a_block_transformer`, `appenders_and_transformables_extend_the_block_transformer_after_the_vanilla_entries` |
| `FLAMMABLE` | Block | Flammable | both | planned | `ironpumpkin_mods::data_maps::builtin::FLAMMABLE` | landed: registered, loaded and synced, with the ignite and burn odds of vanilla as defaults, test `the_default_files_hold_the_vanilla_values_of_neoforge`; planned: the fire behaviour still reads the generated block data, so a value of a data pack does not change how a block burns |
| `FLUID_TEMPERATURES` | Fluid | FluidTemperature | both | supported | `ironpumpkin_mods::data_maps::builtin::FLUID_TEMPERATURES` | registered, loaded and synced; the defaults are 300 K for water and 1300 K for lava; no NeoForge code reads the map; test `the_default_files_hold_the_vanilla_values_of_neoforge` |
| `MONSTER_ROOM_MOBS` | EntityType<?> | MonsterRoomMob | both | supported | `ironpumpkin_mods::data_maps::builtin::MONSTER_ROOM_MOBS` | registered, loaded and synced; read by the dungeon feature of pumpkin-world as a weighted pick (`MonsterRoomHooks`); the default weights keep the vanilla pick, so a seed generates the same dungeons; an empty map keeps the vanilla pick, where NeoForge throws; tests `a_pack_changes_the_monster_room_mobs`, `a_data_pack_weight_changes_the_spawner_mob`, `the_default_data_map_keeps_the_vanilla_pick_for_a_seed` |
| `OXIDIZABLES` | Block | Oxidizable | both | supported | `ironpumpkin_mods::data_maps::builtin::OXIDIZABLES` | registered, loaded and synced; read by the next and previous copper stage (`DataMapHooks.getNextOxidizedStage`); `generate_block_transform` adds a scrape to the axe; defaults from the vanilla weathering data, test `oxidizables_give_the_next_stage_of_copper`; a block outside the copper family gets no random tick, because the engine ticks only blocks with a behaviour; the age and the weathering copper check stay on the vanilla copper family, and the walk back has a cap; tests `a_pack_changes_the_oxidation_of_a_block`, `a_replacing_file_hides_the_defaults`, `a_cyclic_oxidizables_map_cannot_hang_the_walks`, `a_non_copper_entry_does_not_make_a_block_weathering_copper`, `a_pack_that_removes_the_first_link_keeps_the_age_of_the_next_block` |
| `PARROT_IMITATIONS` | EntityType<?> | ParrotImitation | both | supported | `ironpumpkin_mods::data_maps::builtin::PARROT_IMITATIONS` | registered, loaded and synced; read by the nearby imitation and the ambient sound of a parrot (`Parrot.getImitatedSound`); the vanilla table still names the types; only vanilla sounds play; tests `a_data_map_entry_adds_a_type_and_sets_its_sound`, `a_pack_changes_the_parrot_imitations` |
| `RAID_HERO_GIFTS` | VillagerProfession | RaidHeroGift | both | supported | `ironpumpkin_mods::data_maps::builtin::RAID_HERO_GIFTS` | registered, loaded and synced; read by `GiveGiftToHero` with the vanilla gift table as fallback; tests `a_data_map_gift_replaces_the_vanilla_table_but_not_the_baby_gift`, `a_pack_changes_the_hero_gifts` |
| `TRANSFORMABLES` | Block | Transformable | both | supported | `ironpumpkin_mods::data_maps::builtin::TRANSFORMABLES` | registered, loaded and synced; the transforms join the transformer that they name after the generated ones; tag targets are dropped by the loader; no defaults; tests `a_pack_gives_a_block_a_transform_and_drops_what_the_entry_cannot_hold` |
| `VIBRATION_FREQUENCIES` | GameEvent | VibrationFrequency | both | supported | `ironpumpkin_mods::data_maps::builtin::VIBRATION_FREQUENCIES` | registered, loaded and synced; `game_event_frequency` reads the map, the defaults are the vanilla frequencies, and sculk sensors select and answer a vibration with it; tests `the_sensor_reads_the_vibration_frequency_data_map`, `a_data_map_frequency_sets_the_vibration_and_a_missing_event_has_none`, `a_pack_changes_the_vibration_frequencies` |
| `VILLAGER_COMPOSTABLES` | Item | VillagerCompostable | both | supported | `ironpumpkin_mods::data_maps::builtin::VILLAGER_COMPOSTABLES` | registered, loaded and not synced; read by the villager that works at a composter, with no vanilla fallback, as `WorkAtComposter` does; tests `a_data_map_item_is_compostable_by_villagers_and_vanilla_has_no_fallback`, `a_pack_changes_what_villagers_compost` |
| `VILLAGER_TYPES` | Biome | BiomeVillagerType | both | supported | `ironpumpkin_mods::data_maps::builtin::VILLAGER_TYPES` | registered, loaded and synced; read when a villager takes the type of its biome (`VillagerType.byBiome`) with the vanilla biome table as fallback; tests `a_data_map_type_replaces_the_vanilla_type_of_a_biome`, `a_pack_changes_the_villager_type_of_a_biome` |
| `WAXABLES` | Block | Waxable | both | supported | `ironpumpkin_mods::data_maps::builtin::WAXABLES` | registered, loaded and synced; read by the honeycomb (`DataMapHooks.getBlockWaxed`); `generate_block_transform` adds a wax off to the axe; defaults from the vanilla waxing data; tests `a_waxable_with_generate_block_transform_gives_the_axe_a_wax_off`, `a_pack_changes_the_wax_of_a_block` |

| Package | Public types | Types | Side | Status | Reason |
|:--|:--|:--|:--|:--|:--|
| `registries.datamaps.builtin` | 14 | AcceptableVillagerDistance, BiomeVillagerType, BlockTransformAppender, Flammable, FluidTemperature, MonsterRoomMob, Oxidizable, ParrotImitation, RaidHeroGift, Transformable, Transformable.Remover, VibrationFrequency, VillagerCompostable, Waxable | both | supported | value types in `ironpumpkin_mods::data_maps::builtin`; a block transform is kept as its JSON object |

### Config

#### Config API (`common.ModConfigSpec`, `common.config`, FML `config`)

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ModConfigSpec` | class, 15 public methods | both | supported | `ConfigSpec` | `ConfigSpec::builder()` builds the spec; tests `the_default_file_is_modid_type_toml_in_the_config_folder`, `an_out_of_range_value_is_clamped_and_the_file_rewritten` and `set_and_save_write_the_key_under_its_section`; gap: a value is read by path with `ModConfig::get::<T>`, not through a typed handle |
| `ModConfigSpec.BooleanValue` | class, 3 public methods | both | supported | `ModConfig::get::<bool>` | read by path, no typed handle; tests `a_boolean_accepts_the_strings_true_and_false` and `set_and_save_write_the_key_under_its_section` |
| `ModConfigSpec.Builder#define` | method, 12 overloads | both | supported | `ConfigSpecBuilder::define`, `define_validated` | tests `a_boolean_accepts_the_strings_true_and_false`, `a_path_defined_twice_is_an_invalid_spec` |
| `ModConfigSpec.Builder#defineInRange` | method, 16 overloads | both | supported | `ConfigSpecBuilder::define_in_range` | for `i32`, `i64` and `f64`; a number out of range is clamped; test `an_out_of_range_value_is_clamped_and_the_file_rewritten` |
| `ModConfigSpec.Builder#defineInList` | method, 4 overloads | both | supported | `ConfigSpecBuilder::define_in_list` | a value that is not in the list gets the default, which must be in the list; test `define_in_list_keeps_a_listed_value_and_corrects_any_other` |
| `ModConfigSpec.Builder#defineList` | method, 9 overloads | both | supported | `ConfigSpecBuilder::define_list` | elements that fail are removed, and a list with no element left gets the default; test `enums_lists_and_restart_values_follow_the_spec` |
| `ModConfigSpec.Builder#defineListAllowEmpty` | method, 8 overloads | both | supported | `ConfigSpecBuilder::define_list_allow_empty` | the correction of `define_list`: an empty list in the file stays empty, a missing key gets the default; NeoForge `correct` runs only when `test` fails, so the size range of the two list methods only limits the config screen; test `define_list_allow_empty_keeps_an_empty_list_and_defaults_a_missing_key` |
| `ModConfigSpec.Builder#defineEnum` | method, 20 overloads | both | supported | `ConfigSpecBuilder::define_enum` | the type implements `ConfigEnum`; test `enums_lists_and_restart_values_follow_the_spec` |
| `ModConfigSpec.Builder#comment` | method, 2 overloads | both | supported | `ConfigSpecBuilder::comment` | each line of the comment is one `#` line; test `a_comment_with_line_breaks_writes_one_comment_line_each` |
| `ModConfigSpec.Builder#translation` | method, 1 overload | both | supported | `ConfigSpecBuilder::translation` | read back with `ConfigSpec::translation`; test `enums_lists_and_restart_values_follow_the_spec` |
| `ModConfigSpec.Builder#worldRestart` | method, 1 overload | both | supported | `ConfigSpecBuilder::world_restart` | `get` keeps the loaded value until its server stops (`NeoForgeMod.serverStopping` calls `resetCaches(RestartType.WORLD)`), then caches the value of the file at the next `get`; tests `enums_lists_and_restart_values_follow_the_spec` and `a_second_server_reuses_the_mods_loaded_by_the_first` |
| `ModConfigSpec.Builder#gameRestart` | method, 1 overload | both | supported | `ConfigSpecBuilder::game_restart` | a synced config cannot have such a value; test `a_synced_config_cannot_need_a_game_restart` |
| `ModConfigSpec.Builder#push` | method, 2 overloads | both | supported | `ConfigSpecBuilder::push` | test `set_and_save_write_the_key_under_its_section` |
| `ModConfigSpec.Builder#pop` | method, 2 overloads | both | supported | `ConfigSpecBuilder::pop` | test `set_and_save_write_the_key_under_its_section` |
| `ModConfigSpec.Builder#configure` | method, 1 overload | both | supported | `ConfigSpec::configure` | runs the closure on a new builder and returns its result with the built spec, as the `Pair`; test `configure_returns_the_builder_result_and_the_spec` |
| `ModConfigSpec.Builder#build` | method, 1 overload | both | supported | `ConfigSpecBuilder::build` | returns a `Result`; `InvalidSpec` for a malformed definition; test `a_path_defined_twice_is_an_invalid_spec` |
| `ModConfigSpec.ConfigValue` | class, 10 public methods | both | supported | `ModConfig::get`, `set`, `save`, `get_default` | the value methods are on `ModConfig`, addressed by path; tests `set_and_save_write_the_key_under_its_section`, `an_out_of_range_value_is_clamped_and_the_file_rewritten` |
| `ModConfigSpec.DoubleValue` | class, 2 public methods | both | supported | `ModConfig::get::<f64>` | read by path, no typed handle; test `enums_lists_and_restart_values_follow_the_spec` |
| `ModConfigSpec.EnumValue` | class, 1 public method | both | supported | `ConfigEnum`, `ModConfig::get::<E>` | read by path, no typed handle; test `enums_lists_and_restart_values_follow_the_spec` |
| `ModConfigSpec.IntValue` | class, 2 public methods | both | supported | `ModConfig::get::<i32>` | read by path, no typed handle; a number out of range is clamped, also a TOML integer that does not fit in an `i32`, as `Range.correct` compares `doubleValue()`; test `an_i32_value_is_read_and_corrected_into_its_range` |
| `ModConfigSpec.ListValueSpec` | class, 3 public methods | both | not supported | - | its members (`getNewElementSupplier`, `testElement`, `getSizeRange`) serve the config screen only ("Only used by the UI!"); the list is read with `ModConfig::get::<Vec<T>>` |
| `ModConfigSpec.LongValue` | class, 2 public methods | both | supported | `ModConfig::get::<i64>` | read by path, no typed handle; test `an_out_of_range_value_is_clamped_and_the_file_rewritten` |
| `ModConfigSpec.Range` | class, 7 public methods | both | supported | `config::Range` | `new`, `min`, `max`, `test`, `correct` and the `Range:` comment text through `Display`; `Range::new` returns `None` where `Range.of` throws; `define_in_range` uses it; test `a_range_tests_corrects_and_prints_its_bounds` |
| `ModConfigSpec.RestartType` | enum, 1 public method | both | supported | `config::RestartType` (`None`, `World`, `Game`) | set with `world_restart` and `game_restart`, read with `ValueSpec::restart_type`; test `a_value_spec_gives_its_comment_default_restart_and_checks` |
| `ModConfigSpec.ValueSpec` | class, 8 public methods | both | supported | `config::ValueSpec`, `ConfigSpec::value_spec` | `path`, `comment`, `translation_key`, `restart_type`, `default_value`, `test` and `correct`; `getRange` and `getClazz` have no counterpart because the kind and the range are inside `test` and `correct`; test `a_value_spec_gives_its_comment_default_restart_and_checks` |
| `NeoForgeLocalConfig` | class, 0 public methods | both | not supported | - | NeoForge own settings; Pumpkin has its own `pumpkin.toml` |
| `NeoForgeSyncedConfig` | class, 0 public methods | both | not supported | - | NeoForge own settings; Pumpkin has its own `pumpkin.toml` |
| `ConfigTracker` | class, 7 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `IConfigSpec` | interface, 5 public methods | both | not supported | - | a mod implements it to plug its own spec type into FML; `ConfigSpec` is the only spec, and `register_config` takes it; a port that only uses `ModConfigSpec` compiles against `ConfigSpec` |
| `IConfigSpec.ILoadedConfig` | interface, 2 public methods | both | not supported | - | it wraps the `NightConfig` `CommentedConfig` of a loaded file (`config`, `save`); a mod reads and writes values with `ModConfig::get`, `set` and `save` |
| `ModConfig` | class, 6 public methods | both | supported | `ModConfig` | `mod_id`, `config_type`, `file_name`, `path`, `spec`, `get`, `set`, `save` and `get_default`; tests `the_default_file_is_modid_type_toml_in_the_config_folder`, `set_and_save_write_the_key_under_its_section` |
| `ModConfig.Type` | enum, 1 public method | both | supported | `ConfigType::{Local, Synced, Startup}` | `CLIENT` never loads on a server (see the client-only row); tests in the config type table |
| `ModConfigs` | class, 4 public methods | both | supported | `config::ModConfigs` | `get_mod_configs`, `get_config_file_names`, `get_config_set` and `get_file_map` read the configs that `register_config` registered; test `mod_configs_lists_the_configs_of_a_mod_by_type_and_file` |

#### Config types (`ModConfig.Type` in FancyModLoader 12.0.8)

| Type | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|
| `ModConfig.Type.LOCAL` | both | supported | `ConfigType::Local`, file `config/<modid>-local.toml` | one copy per side, never synced; loads after the last `init` and before `common_setup`; test `local_configs_load_before_common_setup_and_synced_after_load_complete` |
| `ModConfig.Type.CLIENT` | client | client-only | - | client-only config, never loaded on a dedicated server |
| `ModConfig.Type.SYNCED` | both | supported | `ConfigType::Synced`, file `config/<modid>-synced.toml`, `neoforge:config_file` sync through a live source | the server sends it to NeoForge clients in the configuration phase; loads after `load_complete`; a reload reaches the next client, not a client already in play; tests `an_edit_reloads_within_the_interval_and_changes_the_synced_body` and `neoforge_client_syncs_custom_content` (`crates/ironpumpkin-test-mod/tests`) |
| `ModConfig.Type.STARTUP` | both | supported | `ConfigType::Startup`, file `config/<modid>-startup.toml` | loads inside `ModInit::register_config`, so `init` reads it; test `init_reads_a_startup_config_from_the_file` |

Config events (`ModConfigEvent.Loading`, `Reloading`, `Unloading`) are in the `fml.event.config` event table. Config sync is the `SyncConfig` configuration task and the `neoforge:config_file` payload in the networking section.

### Networking

#### Payload registration and sending

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `PayloadRegistrar#playToClient` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::play_to_client` (a channel id, raw bytes) | no server handler, as on the server side of NeoForge; tests `play_to_server_takes_part_in_the_negotiation_with_the_registrar_version` and `registration_refuses_what_neoforge_refuses_and_closes_after_the_step` |
| `PayloadRegistrar#playToServer` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::play_to_server` with a handler closure | the payload is raw bytes, the mod decodes it; tests `play_to_server_takes_part_in_the_negotiation_with_the_registrar_version` and `registration_refuses_what_neoforge_refuses_and_closes_after_the_step`, `a_play_payload_reaches_the_handler_of_its_channel_once` |
| `PayloadRegistrar#playBidirectional` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::play_bidirectional` with a handler closure | the client handler stays on the client; boot test `neoforge_network_with_the_headless_client` (channel `test-mod:echo`) |
| `PayloadRegistrar#configurationToClient` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::configuration_to_client` | boot test `neoforge_network_with_the_headless_client` (channel `test-mod:greeting`) |
| `PayloadRegistrar#configurationToServer` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::configuration_to_server` with a handler closure | the handler runs on the connection task: the configuration phase has no world tick; test `common_channels_register_in_both_phases_and_configuration_channels_in_one` |
| `PayloadRegistrar#configurationBidirectional` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::configuration_bidirectional` with a handler closure | test `a_finish_request_while_no_mod_task_waits_disconnects_the_client`, boot test `neoforge_network_with_the_headless_client` (channel `test-mod:licence`) |
| `PayloadRegistrar#commonToClient` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::common_to_client` | registers the channel for play and configuration, as NeoForge does; test `common_channels_register_in_both_phases_and_configuration_channels_in_one` |
| `PayloadRegistrar#commonToServer` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::common_to_server` with a handler closure | registers the channel for play and configuration, as NeoForge does; test `common_channels_register_in_both_phases_and_configuration_channels_in_one` |
| `PayloadRegistrar#commonBidirectional` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::common_bidirectional` with a handler closure | registers the channel for play and configuration, as NeoForge does; test `common_channels_register_in_both_phases_and_configuration_channels_in_one` |
| `PayloadRegistrar#executesOn` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::executes_on(HandlerThread)` | `Main` is the world tick of the sender, `Network` the connection task; test `a_network_thread_handler_runs_on_the_read_loop_and_a_main_handler_waits_for_the_tick` |
| `PayloadRegistrar#versioned` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::versioned`, the version in the `neoforge:network` negotiation | test `play_to_server_takes_part_in_the_negotiation_with_the_registrar_version` |
| `PayloadRegistrar#optional` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadRegistrar::optional`, the optional flag in the `neoforge:network` negotiation | an optional channel is readable without negotiation, as `hasAdhocChannel`; tests `play_to_server_takes_part_in_the_negotiation_with_the_registrar_version`, `a_payload_on_a_required_channel_the_client_did_not_negotiate_disconnects_it` |
| `IPayloadContext#listener` | method, 1 overload | both | not supported | - | returns the Java packet listener; the native API gives the player instead |
| `IPayloadContext#connection` | method, 1 overload | both | not supported | - | returns the Netty connection object |
| `IPayloadContext#player` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::player` | `None` in the configuration phase, where NeoForge throws; test `a_play_payload_reaches_the_handler_of_its_channel_once` |
| `IPayloadContext#reply` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::reply` | fails with `NetworkError::ChannelNotNegotiated` where `checkPacket` throws; test `a_reply_reaches_the_client_of_the_sender` |
| `IPayloadContext#disconnect` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::disconnect` | applied after the handler returns; test `a_handler_disconnects_the_sender` |
| `IPayloadContext#enqueueWork` | method, 2 overloads | both | supported | `ironpumpkin_mods::network::PayloadContext::enqueue_work`, which returns a `PayloadWork` | a handler on `HandlerThread::Network` hands the closure to the world tick of the player, which runs it in order with the packets of that player; a `Main` handler runs it at once, as NeoForge does; in the configuration phase NeoForge schedules it on the server thread and IronPumpkin runs it at once on the connection task, because no world tick exists; the path follows the handler thread of the channel; a task counts as a packet in the cap of 64 per tick; a closure that panics is logged, does not stop the server and gives `None`; a player who leaves drops its queued tasks and the work gives `None`; tests `a_network_handler_hands_work_to_the_tick_in_order_with_the_packets`, `a_main_handler_runs_its_work_at_once` |
| `IPayloadContext#flow` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::flow` | always `PacketFlow::Serverbound` on the server; tests `a_play_payload_reaches_the_handler_of_its_channel_once`, `a_finish_request_while_no_mod_task_waits_disconnects_the_client` |
| `IPayloadContext#protocol` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::protocol` | tests `a_play_payload_reaches_the_handler_of_its_channel_once`, `a_finish_request_while_no_mod_task_waits_disconnects_the_client` |
| `IPayloadContext#handle` | method, 2 overloads | both | not supported | - | re-injects a vanilla packet into the listener; Pumpkin has no re-injection path |
| `IPayloadContext#finishCurrentTask` | method, 1 overload | both | supported | `ironpumpkin_mods::network::PayloadContext::finish_current_task` | a request for a task that is not current disconnects with `disconnect.genericReason` and the text `Internal Exception: java.lang.IllegalStateException: Unexpected request for task finish, current task: X, requested: Y`; NeoForge disconnects with that text for a `Network` handler, and for the default `Main` handler it only logs the exception and the task keeps waiting; tests `a_finish_request_while_no_mod_task_waits_disconnects_the_client`, `a_configuration_payload_on_an_unregistered_channel_reaches_the_plugin_event`, boot test `neoforge_network_with_the_headless_client` |
| `IPayloadContext#channelHandlerContext` | method, 1 overload | both | not supported | - | Netty internals |
| `PacketDistributor#sendToPlayer` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_player` | fails with `NetworkError::ChannelNotNegotiated` for a client without the channel; test `send_to_player_fails_for_a_vanilla_client_and_broadcasts_skip_it` |
| `PacketDistributor#sendToPlayersInDimension` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_players_in_dimension` | skips a client without the channel and returns the count; test `send_to_player_fails_for_a_vanilla_client_and_broadcasts_skip_it` |
| `PacketDistributor#sendToPlayersNear` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_players_near` (`World::for_each_player_near`) | the players of the world strictly closer than the radius, except the excluded one, as `PlayerList.broadcast`; skips a client without the channel and returns the count; test `send_to_players_near_skips_the_excluded_the_far_and_the_vanilla` |
| `PacketDistributor#sendToAllPlayers` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_all_players` | skips a client without the channel and returns the count; test `send_to_player_fails_for_a_vanilla_client_and_broadcasts_skip_it` |
| `PacketDistributor#sendToPlayersTrackingEntity` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_players_tracking_entity` (`TrackedEntity::java_viewers` of the entity tracker) | the viewers of the entity, not the entity; an untracked entity has none; skips a client without the channel and returns the count; test `send_to_players_tracking_entity_reaches_the_viewers_only` |
| `PacketDistributor#sendToPlayersTrackingEntityAndSelf` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_players_tracking_entity_and_self` | the viewers and the entity when it is a player; an untracked entity gets nothing, as in `ChunkMap`; test `send_to_players_tracking_entity_and_self_adds_the_entity_when_it_is_a_player` |
| `PacketDistributor#sendToPlayersTrackingChunk` | method, 1 overload | both | supported | `ironpumpkin_mods::network::send_to_players_tracking_chunk` (`World::for_each_player_tracking_chunk`) | the players with the chunk in their view that the server sent, as `ChunkMap.getPlayers(pos, false)`; test `send_to_players_tracking_chunk_needs_the_chunk_in_view_and_held` |

#### Payloads (`network/payload`, 25 channel ids)

Codec = a codec for the channel exists in `crates/pumpkin-protocol/src/java/neoforge/` (NeoForge-aware networking, #8), or in the module of `ironpumpkin-mods` that sends the payload.

| Channel | Class | Codec | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| `neoforge:advanced_add_entity` | AdvancedAddEntityPayload | no | both | supported | spawn data of a mod entity type (`IEntityWithComplexSpawn`) | `EntityBase::write_spawn_data`; `network_events::spawn_data_packet` builds the entity id and the length-prefixed bytes, which the pairing bundle of `TrackedEntity::add_pairing` holds after the spawn packet and before the entity data, to a client that negotiated the channel; tests `an_entity_with_spawn_data_sends_it_to_a_neoforge_client_that_tracks_it`, `an_entity_without_spawn_data_sends_nothing`, `a_vanilla_client_gets_no_spawn_data` (`crates/ironpumpkin-mods/tests/advanced_add_entity.rs`, a loopback socket; the boot test with the headless client is not written) and `the_pairing_packets_are_one_bundle_in_the_order_of_neoforge` (`crates/ironpumpkin-mods/tests/pairing_bundle.rs`) |
| `neoforge:advanced_container_set_data` | AdvancedContainerSetDataPayload | no | both | planned | 32-bit data slots of a mod menu | M5 engine extension: no codec yet; `ironpumpkin_mods::menus` sends the data slots of a vanilla menu type as 16-bit values, as vanilla does |
| `neoforge:advanced_open_screen` | AdvancedOpenScreenPayload | no | both | planned | extra data of `IMenuProviderExtension#writeClientSideData` and mod menu types | M5 engine extension: no codec yet; `menus::open_menu` opens vanilla menu types, which the client builds itself, and a mod menu type has no registration API |
| `neoforge:auxiliary_light_data` | AuxiliaryLightDataPayload | no | both | planned | engine extension point (M5) | M5 engine extension: no codec yet; per-position light from block entities (AuxiliaryLightManager); Pumpkin lighting has no such hook |
| `c:register` | CommonRegisterPayload | yes | both | supported | `ConfigurationTask::CommonRegister`; codec in `pumpkin-protocol/src/java/neoforge/common.rs` | tests `register_decodes_java_bytes`, `register_writes_java_bytes`, `common_register_reply_keeps_the_client_play_channels`; boot test `neoforge_client_syncs_custom_content` |
| `c:version` | CommonVersionPayload | yes | both | supported | `ConfigurationTask::CommonVersion`; codec in `pumpkin-protocol/src/java/neoforge/common.rs` | tests `version_decodes_java_bytes`, `version_writes_java_bytes`, `common_version_reply_with_version_one_is_accepted`, `common_version_reply_without_version_one_disconnects` |
| `neoforge:config_file` | ConfigFilePayload | yes | both | supported | `ConfigurationTask::SyncConfig`; codec in `pumpkin-protocol/src/java/neoforge/config_file.rs` | tests `decodes_java_bytes`, `writes_java_bytes` (`config_file.rs`), `neoforge_config_is_the_captured_file`, `mod_configs_follow_the_neoforge_config`; boot test `neoforge_client_syncs_custom_content` |
| `neoforge:extensible_enum_ack` | ExtensibleEnumAcknowledgePayload | yes | both | supported | `ConfigurationTask::ExtensibleEnums`; codec in `pumpkin-protocol/src/java/neoforge/extensible_enums.rs` | client acknowledgement, empty; the task waits for it; tests `ack_is_empty`, `each_modded_task_waits_for_its_reply` |
| `neoforge:extensible_enum_data` | ExtensibleEnumDataPayload | yes | both | supported | `ConfigurationTask::ExtensibleEnums`; codec in `pumpkin-protocol/src/java/neoforge/extensible_enums.rs` | the 9 networked enums without extension data; tests `enum_entries_equal_the_captured_payload`, `decodes_captured_payload`, `writes_captured_payload_back` |
| `neoforge:feature_flags_ack` | FeatureFlagAcknowledgePayload | yes | both | supported | `ConfigurationTask::FeatureFlags`; codec in `pumpkin-protocol/src/java/neoforge/feature_flags.rs` | client acknowledgement, empty; the task waits for it; tests `ack_is_empty`, `each_modded_task_waits_for_its_reply` |
| `neoforge:feature_flags` | FeatureFlagDataPayload | yes | both | supported | `ConfigurationTask::FeatureFlags`; codec in `pumpkin-protocol/src/java/neoforge/feature_flags.rs` | the server sends the empty set; tests `the_default_payload_is_the_captured_empty_payload`, `decodes_captured_payload`, `writes_java_bytes` |
| `neoforge:frozen_registry` | FrozenRegistryPayload | yes | both | supported | `ConfigurationTask::RegistrySync`; codec in `pumpkin-protocol/src/java/neoforge/registry.rs` | one snapshot per synced registry; tests `frozen_registry_decodes_java_bytes`, `frozen_registry_writes_java_bytes`; boot test `neoforge_client_syncs_custom_content` (ids of the mod content and the echo before the known packs) |
| `neoforge:frozen_registry_sync_completed` | FrozenRegistrySyncCompletedPayload | yes | both | supported | `ConfigurationTask::RegistrySync`; codec in `pumpkin-protocol/src/java/neoforge/registry.rs` | no body; the client echoes it; tests `known_packs_wait_for_the_registry_sync_echo`; boot test `neoforge_client_syncs_custom_content` (ids of the mod content and the echo before the known packs) |
| `neoforge:frozen_registry_sync_start` | FrozenRegistrySyncStartPayload | yes | both | supported | `ConfigurationTask::RegistrySync`; codec in `pumpkin-protocol/src/java/neoforge/registry.rs` | the names of the synced registries; tests `sync_start_decodes_java_bytes`, `sync_start_writes_java_bytes`; boot test `neoforge_client_syncs_custom_content` (ids of the mod content and the echo before the known packs) |
| `neoforge:known_registry_data_maps` | KnownRegistryDataMapsPayload | yes | both | supported | `pumpkin_protocol::java::neoforge::KnownRegistryDataMapsPayload`, built from the registered data map types | every registry with data map types and its synced types; test `builtin_types_match_the_known_data_maps_of_neoforge` |
| `neoforge:known_registry_data_maps_reply` | KnownRegistryDataMapsReplyPayload | yes | both | supported | `pumpkin_protocol::java::neoforge::KnownRegistryDataMapsReplyPayload`, kept per connection | client reply; the server sends the values of the maps it names |
| `minecraft:register` | MinecraftRegisterPayload | yes | both | supported | `PlayerRegisterChannelEvent` | parsed in play; in configuration with `detect_neoforge_clients` |
| `minecraft:unregister` | MinecraftUnregisterPayload | yes | both | supported | `PlayerUnregisterChannelEvent` | parsed in play; in configuration with `detect_neoforge_clients` |
| `neoforge:network` | ModdedNetworkPayload | yes | both | supported | sent after the channel negotiation (`initialize_neoforge_connection`); codec in `pumpkin-protocol/src/java/neoforge/network.rs` | tests `network_decodes_java_bytes`, `network_writes_java_bytes`, `negotiate_agrees_on_the_same_version`; the expected sequences `pumpkin-neoforge.txt` and `pumpkin-neoforge-test-mod.txt` hold it, checked by boot test `neoforge_client_syncs_custom_content` |
| `neoforge:register` | ModdedNetworkQueryPayload | yes | both | supported | NeoForge client detection (#9, `net/java/pending.rs`) | probe and channel list |
| `neoforge:modded_network_setup_failed` | ModdedNetworkSetupFailedPayload | yes | both | supported | sent when the channel negotiation fails, before the disconnect; codec in `pumpkin-protocol/src/java/neoforge/network.rs` | tests `setup_failed_decodes_java_bytes`, `setup_failed_writes_java_bytes`, `negotiate_fails_on_a_missing_required_channel`, `a_neoforge_client_without_a_required_mod_channel_fails_the_negotiation` (`crates/pumpkin-core/tests`) |
| `neoforge:recipe_content` | RecipeContentPayload | no | both | not supported | - | no codec yet; not in the phase 3 scope; NeoForge clients then lack full recipe data for recipe viewer mods |
| `neoforge:registry_data_map_sync` | RegistryDataMapSyncPayload | yes | both | supported | `pumpkin_protocol::java::neoforge::RegistryDataMapSyncPayload`, sent by `ironpumpkin_mods::data_maps` on join and after `/reload` | one payload per registry with the synced maps the client named; tests `sync_writes_java_bytes`, `sync_sends_the_synced_maps_the_client_knows` |
| `neoforge:split` | SplitPacketPayload | yes | both | supported | split of server packets above the limit and join of client parts; codec in `pumpkin-protocol/src/java/neoforge/split.rs` | both only with a declared channel; tests `splits_a_9_mib_packet`, `never_splits_without_the_channel`, `joins_three_parts_once`, `split_packets_are_joined_only_with_detection_and_a_declared_channel` |
| `neoforge:sync_attachments` | SyncAttachmentsPayload | yes | both | supported | `ironpumpkin_mods::attachments`; the codec is `attachments/sync.rs`, not in `pumpkin-protocol` | sent to a client that negotiated the channel, on a change of a synced attachment and on the first sight of the holder; tests `payload_matches_the_neoforge_codec`, `a_synced_change_reaches_neoforge_clients_only`, `a_new_viewer_gets_the_synced_values` |

#### Configuration tasks and other network types

| Type | Package | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| `CheckExtensibleEnums` | network.configuration | configuration task | both | supported | `ConfigurationTask::ExtensibleEnums` with `configuration_payloads::extensible_enum_data` | sends the 9 networked enums of `NeoForge` 26.3 without extension data and waits for the client acknowledgement; a mod that extends an enum stays excluded (the `enumExtensions` key is not supported); tests `enum_entries_equal_the_captured_payload`, `each_modded_task_waits_for_its_reply`, `neoforge_client_gets_the_modded_tasks_after_the_resource_pack`; boot test `neoforge_client_syncs_custom_content` (`crates/ironpumpkin-test-mod/tests`) |
| `CheckExtensibleEnums.EnumEntry` | network.configuration | record | both | supported | `pumpkin_protocol::java::neoforge::EnumEntry` | one networked enum: class name, `NetworkCheck` and no extension data; tests `decodes_captured_payload`, `writes_captured_payload_back` (`extensible_enums.rs`) |
| `CheckExtensibleEnums.ExtensionData` | network.configuration | record | both | not supported | - | Java-only: member of `CheckExtensibleEnums`, which is `@ApiStatus.Internal`; the server never sends it because extensible enums stay excluded; the codec `pumpkin_protocol::java::neoforge::ExtensionData` reads and writes it, tests `extended_decodes_java_bytes`, `extended_writes_java_bytes` |
| `CheckFeatureFlags` | network.configuration | configuration task | both | supported | `ConfigurationTask::FeatureFlags` | sends the empty set of modded feature flags and waits for the client acknowledgement; mod feature flags stay excluded (the `featureFlags` key is not supported); tests `the_default_payload_is_the_captured_empty_payload`, `each_modded_task_waits_for_its_reply`, `neoforge_connection_without_the_check_channels_skips_their_tasks`; boot test `neoforge_client_syncs_custom_content` |
| `CommonRegisterTask` | network.configuration | configuration task | both | supported | `ConfigurationTask::CommonRegister` | sends `c:register` version 1 with the optional server-bound play channels and keeps the channels of the client; tests `common_register_reply_keeps_the_client_play_channels`, `common_tasks_need_both_common_channels`; boot test `neoforge_client_syncs_custom_content` compares the body with run (b) of the capture |
| `CommonVersionTask` | network.configuration | configuration task | both | supported | `ConfigurationTask::CommonVersion` | sends the supported common versions (1) and disconnects a client that has none; tests `common_version_reply_with_version_one_is_accepted`, `common_version_reply_without_version_one_disconnects`, `malformed_common_version_reply_is_an_error`, `the_version_kick_lists_the_supported_versions` |
| `ICustomConfigurationTask` | network.configuration | interface | both | supported | `ironpumpkin_mods::network::CustomConfigurationTask` with `TaskContext` | the tasks of the mods run after the tasks of NeoForge, in registration order; tests `mod_tasks_run_after_the_neoforge_tasks_in_registration_order`, `a_mod_task_blocks_the_finish_until_its_finish_request`, boot test `neoforge_network_with_the_headless_client` |
| `RegistryDataMapNegotiation` | network.configuration | configuration task | both | supported | `pumpkin_core::plugin::data_maps`: the known maps for a `NeoForge` client, the refusal of a vanilla client and of a `NeoForge` client without the channel when a map is `mandatory_sync`; a mandatory map turns on the client detection | the `NeoForge` client checks the mandatory maps and refuses itself, as on `NeoForge`; test `a_vanilla_client_is_refused_only_for_mandatory_maps` |
| `SyncConfig` | network.configuration | configuration task | both | supported | `ConfigurationTask::SyncConfig` with `configuration_payloads::config_files` | sends `neoforge-synced.toml` and the file of each synced config of the native mods, in mod id order, without a reply; tests `neoforge_config_is_the_captured_file`, `mod_configs_follow_the_neoforge_config`; boot test `neoforge_client_syncs_custom_content` (an edited file reaches the next client) |
| `SyncRegistries` | network.configuration | configuration task | both | supported | `ConfigurationTask::RegistrySync` with `SYNCED_REGISTRIES` | sends the start payload, one snapshot per synced registry and the completed payload, and the known packs wait for the client echo; tests `neoforge_connection_syncs_registries_before_the_known_packs`, `known_packs_wait_for_the_registry_sync_echo`; boot test `neoforge_client_syncs_custom_content` |
| `IPayloadHandler` | network.handling | interface | both | supported | `ironpumpkin_mods::network::PayloadHandler`, a closure `Fn(&[u8], &mut PayloadContext)` | per-channel dispatch; test `a_play_payload_reaches_the_handler_of_its_channel_once` |
| `MainThreadPayloadHandler` | network.handling | record | both | supported | `ironpumpkin_mods::network::HandlerThread::Main` | the world tick of the sender in play, the connection task in configuration; test `a_network_thread_handler_runs_on_the_read_loop_and_a_main_handler_waits_for_the_tick` |
| `QueuedPacket` | network.handling | interface | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `QueuedPacket.CustomPayload` | network.handling | record | both | not supported | - | internal packet queue record |
| `ServerPayloadContext` | network.handling | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `ChannelAttributes` | network.registration | class | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `HandlerThread` | network.registration | enum | both | supported | `ironpumpkin_mods::network::HandlerThread` | test `a_network_thread_handler_runs_on_the_read_loop_and_a_main_handler_waits_for_the_tick` |
| `ModdedConfigurationPayloadRegistration` | network.registration | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `ModdedPlayPayloadRegistration` | network.registration | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `NetworkChannel` | network.registration | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `NetworkPayloadSetup` | network.registration | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `NetworkRegistry` | network.registration | class | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `PayloadRegistration` | network.registration | record | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `ConfigSync` | network | class | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `ConfigurationInitialization` | network | class | both | not supported | - | internal (`@ApiStatus.Internal`); phase 3 reimplements the wire behaviour, see the phase 1 design |
| `DualStackUtils` | network | class | both | not supported | - | IPv4 and IPv6 address helpers for the client connect screen |
| `ExtendedMenuSupplier` | network | interface | both | planned | menus and `advanced_open_screen` | M5 engine extension: builds the client menu from the extra data of `neoforge:advanced_open_screen`; `ironpumpkin_mods::menus` opens vanilla menu types only, and a mod menu type has no registration API |

#### Other network packages

| Package | Public types | Types | Side | Status | Reason |
|:--|:--|:--|:--|:--|:--|
| `network.bundle` | 1 | BundlePacketUtils | both | not supported | bundle packet helpers of the Java pipeline |
| `network.codec` | 1 | NeoForgeStreamCodecs | both | not supported | Java stream codec helpers; the native API uses pumpkin-protocol codecs |
| `network.connection` | 2 | ConnectionType, ConnectionUtils | both | not supported | connection type lookups; phase 1 records the connection type in `pending.rs` |
| `network.filters` | 6 | DynamicChannelHandler, GenericPacketSplitter, GenericPacketSplitter.RemoteCompatibility, NetworkFilters, VanillaConnectionNetworkFilter, VanillaPacketFilter | both | not supported | Netty pipeline filters for vanilla connections |
| `network.handlers` | 1 | ServerPayloadHandler | both | not supported | NeoForge own payload handlers |
| `network.negotiation` | 5 | NegotiableNetworkComponent, NegotiatedNetworkComponent, NegotiationResult, NetworkComponentNegotiator, NetworkComponentNegotiator.ComponentNegotiationResult | both | not supported | Java negotiation code; #31 reimplements the rules in Rust |

### Lifecycle, entry points and metadata

FML lifecycle events (`FMLConstructModEvent`, `FMLCommonSetupEvent`, `FMLDedicatedServerSetupEvent`, `FMLClientSetupEvent`, `FMLLoadCompleteEvent`, `InterModEnqueueEvent`, `InterModProcessEvent`) are in the `fml.event.lifecycle` event table. FancyModLoader version: 12.0.8.

#### Entry point annotations

| Annotation member | Type | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `@Mod(value)` | String | both | supported | `NativeMod` entry point (`register_mod!`) with the mod id | the mod id is `NativeMod::id` or the `modId` of `mods_toml`; tests `collects_registered_mods_in_id_order_and_runs_init`, `the_mods_toml_decides_the_metadata` |
| `@Mod(dist)` | Dist[], default `{ Dist.CLIENT, Dist.DEDICATED_SERVER }` | both | supported | `mod_list::dist()` | always `Dist::DedicatedServer`; client-dist entry points never run; test `mod_list_answers_like_neoforge` |
| `@Mod(depends)` | String[], default `{}` | both | supported | `mods_toml::ModInfo::dependencies` | ids, types, ranges, ordering and side; test `parses_the_client_mod_descriptor` |
| `@EventBusSubscriber(value)` | Dist[], default `{ Dist.CLIENT, Dist.DEDICATED_SERVER }` | both | not supported | - | the annotation drives the scan of `IEventBus#register`; Rust has no scan, and a client-dist handler has no server counterpart because `dist()` is always `DedicatedServer` |
| `@EventBusSubscriber(modid)` | String, default `""` | both | not supported | - | the annotation drives the scan of `IEventBus#register`; Rust has no scan, and every handler of `ModInit::register_event` belongs to the mod of that `ModInit` |
| `@SubscribeEvent(priority)` | EventPriority, default `EventPriority.NORMAL` | both | supported | `ModInit::register_event` `priority` argument (`EventPriority`, same five levels) | blocking handlers run before non-blocking ones, each from Highest to Lowest, in registration order inside one priority; tests `priority_order`, `blocking_before_non_blocking` |
| `@SubscribeEvent(receiveCanceled)` | boolean, default `false` | both | supported | `ModInit::register_event` `receive_canceled` argument | a handler without the flag does not run for a cancelled event; `Context::register_event` (Wasm) always receives cancelled events; tests `receive_canceled`, `register_and_register_event_receive_cancelled_events` |

#### Event bus and mod container (eventbus 8.0.5, FancyModLoader 12.0.8)

| API | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IEventBus#register` | method, 1 overload | both | not supported | - | it scans an object for `@SubscribeEvent` methods; Rust has no annotation scan, so a mod calls `ModInit::register_event` once for each handler |
| `IEventBus#addListener` | method, 8 overloads | both | supported | `ModInit::register_event` (native), `ModInit::register_parent_event` (parent class), `Context::register_event` (Wasm) | each NeoForge event type is a Pumpkin event or maps to one; tests `priority_order`, `blocking_before_non_blocking`, `receive_canceled`, `handler_on_a_parent` |
| `IEventBus#unregister` | method, 1 overload | both | not supported | - | Pumpkin plugins register handlers for the plugin lifetime |
| `IEventBus#post` | method, 2 overloads | both | supported | `PluginManager::fire`, `fire_blocking` (`server.plugin_manager`) | a mod defines its own event with `impl Payload` and posts it; the handlers of every mod receive it by priority; test `a_mod_posts_its_own_event_and_another_mod_handles_it` (`crates/ironpumpkin-mods/tests/mod_event_post.rs`) |
| `IEventBus#start` | method, 1 overload | both | not supported | - | internal FML bus start |
| `EventPriority` | enum: HIGHEST, HIGH, NORMAL, LOW, LOWEST | both | supported | WIT `event-priority` | same five levels |
| `ModContainer#getModId` | method, 1 overload | both | supported | plugin-metadata `name` (`metadata.wit`) | available today |
| `ModContainer#getNamespace` | method, 1 overload | both | supported | `mods_toml::ModInfo::namespace` | the `namespace` key, or the mod id; test `mod_list_answers_like_neoforge` |
| `ModContainer#getModInfo` | method, 1 overload | both | supported | plugin-metadata (`metadata.wit`) | available today |
| `ModContainer#getCustomExtension` | method, 1 overload | both | client-only | - | extension points are client screens (config screen factory) |
| `ModContainer#registerExtensionPoint` | method, 2 overloads | both | client-only | - | extension points are client screens (config screen factory) |
| `ModContainer#registerConfig` | method, 2 overloads | both | supported | `ModInit::register_config`, `ModInit::register_config_with_file_name` | tests `the_default_file_is_modid_type_toml_in_the_config_folder`, `a_second_config_with_the_same_file_is_a_duplicate` |
| `ModContainer#getEventBus` | method, 1 overload | both | not supported | - | a mod has no bus object: the lifecycle events are `NativeMod` methods, and a game event handler registers with `ModInit::register_event` |
| `ModContainer#acceptEvent` | method, 2 overloads | both | not supported | - | internal FML dispatch |
| `ModList#of` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#get` | method, 1 overload | both | supported | `ModList::get()` | returns the process-wide list that `init_mods` builds; test `mod_list_get_lists_the_mods_that_init_mods_loaded` (`crates/ironpumpkin-mods/tests/mod_event_post.rs`) |
| `ModList#getModFiles` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#getModFileById` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#getModContainerById` | method, 1 overload | both | supported | `ModList::get_mod_container_by_id` | test `mod_list_answers_like_neoforge` |
| `ModList#getMods` | method, 1 overload | both | supported | `ModList::get_mods` | test `mod_list_answers_like_neoforge` |
| `ModList#isLoaded` | method, 1 overload | both | supported | `ModList::is_loaded` | the system mods `minecraft` and `neoforge` count as loaded; test `mod_list_answers_like_neoforge` |
| `ModList#size` | method, 1 overload | both | supported | `ModList::size` | test `mod_list_answers_like_neoforge` |
| `ModList#getAllScanData` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#forEachModFile` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#applyForEachModFile` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#applyForEachModFileAlphabetical` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |
| `ModList#forEachModContainer` | method, 1 overload | both | supported | `ModList::get_mods` (iterate) | no callback method: iterate the slice; test `mod_list_answers_like_neoforge` covers the slices |
| `ModList#getSortedMods` | method, 1 overload | both | supported | `ModList::get_sorted_mods` | test `mod_list_answers_like_neoforge` |
| `ModList#forEachModInOrder` | method, 1 overload | both | supported | `ModList::get_sorted_mods` (iterate) | no callback method: iterate the slice; test `mod_list_answers_like_neoforge` covers the slices |
| `ModList#applyForEachModContainer` | method, 1 overload | both | supported | `ModList::get_mods` (iterate) | no callback method: iterate the slice; test `mod_list_answers_like_neoforge` covers the slices |
| `ModList#clear` | method, 1 overload | both | not supported | - | mod files and scan data describe Java jars |

#### `neoforge.mods.toml` keys (44, every `getConfigElement` and `getConfigList` call in FML and NeoForge)

| Section | Key | Read by | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| [[mods]] | `enumExtensions` | FML `FMLLoader` | both | not supported | - | extensible enums stay excluded (risk: feature flags and extensible enums) |
| file | `modLoader` | FML `ModFileInfo` | both | not supported | - | selects the Java language loader; a ported plugin is Rust |
| file | `loaderVersion` | FML `ModFileInfo` | both | not supported | - | FML version range |
| file | `license` | FML `ModFileInfo` | both | supported | `mods_toml::parse` | required: a missing or blank license stops the server with "Missing license", as FML `ModFileInfo` does; the value is not kept; test `a_missing_or_blank_license_is_rejected` |
| file | `showAsResourcePack` | FML `ModFileInfo` | both | not supported | - | pack listing in the client UI |
| file | `showAsDataPack` | FML `ModFileInfo` | both | not supported | - | pack listing in the client UI |
| file | `services` | FML `ModFileInfo` | both | not supported | - | Java ServiceLoader declarations |
| file | `properties` | FML `ModFileInfo` | both | supported | `mods_toml::ModInfo::file_properties` | the `[properties]` table of the file, as a TOML table; test `properties_are_kept_for_the_file` |
| file | `issueTrackerURL` | FML `ModFileInfo`, NeoForge `CrashReportExtender` | both | supported | `mods_toml::ModInfo::file_issue_tracker_url`, `ModInfo::issues_url` | file level, parsed as a URL: a blank or placeholder value is absent and a value without a scheme stops the load, as `StringUtils.toURL`; `issues_url` returns the key of the mod, else the key of the file; test `issue_tracker_urls_are_read_at_file_and_mod_level` |
| file | `mods` | FML `ModFileInfo` | both | supported | `NativeMod::mods_toml`, `mods_toml::parse` | a crate that registers several mods with `register_mod!` gives each the same text, and each picks the `[[mods]]` entry with its id, or the only entry; test `picks_the_entry_of_the_mod` |
| file | `mixins` | FML `ModFileParser` | both | not supported | - | Mixin configuration; Java bytecode patching |
| [[mixins]] | `config` | FML `ModFileParser` | both | not supported | - | Mixin configuration; Java bytecode patching |
| [[mixins]] | `requiredMods` | FML `ModFileParser` | both | not supported | - | Mixin configuration; Java bytecode patching |
| [[mixins]] | `behaviorVersion` | FML `ModFileParser` | both | not supported | - | Mixin configuration; Java bytecode patching |
| file | `accessTransformers` | FML `ModFileParser` | both | not supported | - | access transformers; Java bytecode patching |
| [[accessTransformers]] | `file` | FML `ModFileParser` | both | not supported | - | access transformers; Java bytecode patching |
| [[mods]] | `modId` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::mod_id` | read by `mods_toml::parse`, with the charset of `ModInfo.VALID_MODID`; tests `mod_id_charset_follows_fml`, `rejects_invalid_descriptors` |
| [[mods]] | `namespace` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::namespace` | the registry namespace, the mod id by default, with the charset of `ModInfo.VALID_NAMESPACE`; test `applies_the_fml_defaults` |
| [[mods]] | `version` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::version` | read by `mods_toml::parse`; `${file.jarVersion}` becomes `NativeMod::version`; test `applies_the_fml_defaults` |
| [[mods]] | `displayName` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::display_name` | the mod id by default; test `applies_the_fml_defaults` |
| [[mods]] | `description` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::description` | read by `mods_toml::parse`; "MISSING DESCRIPTION" by default; test `applies_the_fml_defaults` |
| [[mods]] | `logoFile` | FML `ModInfo`, NeoForge `DefaultModDisplayInfo`, NeoForge `LogoFileWarningsHandler` | client | client-only | - | mod list screen |
| [[mods]] | `logoBlur` | FML `ModInfo` | client | client-only | - | mod list screen |
| [[mods]] | `updateJSONURL` | FML `ModInfo` | both | not supported | - | NeoForge version checker |
| [[mods]] | `modUrl` | FML `ModInfo`, NeoForge `DefaultModDisplayInfo` | both | supported | `mods_toml::ModInfo::mod_url` | a blank or placeholder value is absent; test `mod_url_and_url_rules_follow_fml` |
| [[mods]] | `dependencies` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::dependencies` | the `[[dependencies.<modid>]]` entries of the mod; tests `parses_the_client_mod_descriptor`, `a_bad_mods_toml_id_or_dependency_stops_the_load` |
| [[mods]] | `features` | FML `ModInfo` | both | not supported | - | environment checks (Java version, OpenGL version) |
| [[mods]] | `modproperties` | FML `ModInfo` | both | supported | `mods_toml::ModInfo::mod_properties` | the `[modproperties.<modId>]` table of the file; test `modproperties_are_read_for_the_mod_id` |
| [[dependencies.<modid>]] | `modId` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::mod_id` | test `parses_the_client_mod_descriptor` |
| [[dependencies.<modid>]] | `type` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::dependency_type` | required, optional, incompatible or discouraged, case-insensitive; test `checks_version_ranges_types_and_sides` |
| [[dependencies.<modid>]] | `reason` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::reason` | added to the error of an incompatible dependency; test `checks_version_ranges_types_and_sides` |
| [[dependencies.<modid>]] | `versionRange` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::version_range` | Maven ranges, as `ModSorter.verifyDependencyVersions` reads them; tests `checks_version_ranges_types_and_sides`, `ranges_contain_like_maven` |
| [[dependencies.<modid>]] | `ordering` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::ordering` | BEFORE and AFTER order `init` and the lifecycle methods, the mod id breaks ties; tests `before_and_after_order_three_mods`, `id_breaks_ties_and_none_adds_no_order` |
| [[dependencies.<modid>]] | `side` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::side` | a CLIENT dependency is ignored on the server; test `checks_version_ranges_types_and_sides` |
| [[dependencies.<modid>]] | `referralUrl` | FML `ModInfo.ModVersion` | both | supported | `mods_toml::ModDependency::referral_url` | test `referral_url_is_read_on_a_dependency` |
| [[mods]] | `authors` | NeoForge `DefaultModDisplayInfo` | both | supported | `mods_toml::ModInfo::authors` | read by `mods_toml::parse`; `parses_the_client_mod_descriptor` covers a descriptor without the key only |
| [[mods]] | `credits` | NeoForge `DefaultModDisplayInfo` | client | client-only | - | mod list screen |
| [[mods]] | `licenseURL` | NeoForge `DefaultModDisplayInfo` | client | client-only | - | mod list screen |
| [[mods]] | `bannerFile` | NeoForge `DefaultModDisplayInfo`, NeoForge `LogoFileWarningsHandler` | client | client-only | - | mod list screen |
| [[mods]] | `iconFile` | NeoForge `DefaultModDisplayInfo`, NeoForge `LogoFileWarningsHandler` | client | client-only | - | mod list screen |
| [[mods]] | `iconBlur` | NeoForge `DefaultModDisplayInfo` | client | client-only | - | mod list screen |
| [[mods]] | `displayURL` | NeoForge `DefaultModDisplayInfo` | client | client-only | - | mod list screen |
| [[mods]] | `issueTrackerURL` | NeoForge `DefaultModDisplayInfo` | both | supported | `mods_toml::ModInfo::issue_tracker_url`, `ModInfo::issues_url` | mod level; kept as a plain string, as FML never parses it as a URL; test `issue_tracker_urls_are_read_at_file_and_mod_level` |
| [[mods]] | `featureFlags` | NeoForge `FeatureFlagLoader` | both | not supported | - | mod feature flags stay excluded (risk: feature flags and extensible enums) |

### Loot modifiers, loot conditions and data conditions

| API | Package | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|:--|
| `AddTableLootModifier` | common.loot | class, 2 public methods | both | supported | built-in modifier type `neoforge:add_table` of `ironpumpkin_mods::loot`, rolled with `LootContext::roll_loot_table_raw` | task 2.16 (#166) |
| `CanItemPerformAbility` | common.loot | class, 4 public methods | both | planned | engine extension point (M5) | M5 engine extension: item abilities (tool actions) have no Pumpkin equivalent |
| `IGlobalLootModifier` | common.loot | interface, 3 public methods | both | supported | `ironpumpkin_mods::loot::GlobalLootModifier`; the codec is the decode callback of `ModInit::register_loot_modifier_type` | task 2.16 (#166) |
| `LootModifier` | common.loot | class, 2 public methods | both | supported | the host reads `condition` and `priority` and calls `GlobalLootModifier::apply` when the condition passes | task 2.16 (#166) |
| `LootModifierManager` | common.loot | class, 3 public methods | both | supported | loader for `data/<ns>/loot_modifiers/<path>.json` in `DatapackManager`, on startup and `/reload` | task 2.16 (#166) |
| `LootTableIdCondition` | common.loot | class, 3 public methods | both | supported | condition `neoforge:loot_table_id` in modifier conditions | task 2.16 (#166); modifier conditions only, not inside loot tables |
| `LootTableIdCondition.Builder` | common.loot | class, 1 public method | both | not supported | - | builds the condition in Java datagen or `LootTableLoadEvent` code; a data file writes the JSON condition `neoforge:loot_table_id` |
| `NeoForgeLootContextParams` | common.loot | class, 0 public methods | both | planned | engine extension point (M5) | M5 engine extension: extra loot context key (queried stack); Pumpkin loot context is fixed |
| `AlwaysCondition` | common.conditions | class, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `AndCondition` | common.conditions | record, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `ConditionContext` | common.conditions | class, 5 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `ConditionalOps` | common.conditions | class, 7 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `FeatureFlagsEnabledCondition` | common.conditions | record, 2 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `ICondition` | common.conditions | interface, 9 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `ICondition.IContext` | common.conditions | interface, 4 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `ModLoadedCondition` | common.conditions | record, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `NeoForgeConditions` | common.conditions | class, 19 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `NeverCondition` | common.conditions | class, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `NotCondition` | common.conditions | record, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `OrCondition` | common.conditions | record, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `RegisteredCondition` | common.conditions | record, 2 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `TagEmptyCondition` | common.conditions | record, 2 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `WithConditions` | common.conditions | record, 1 public method | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `WithConditions.Builder` | common.conditions | class, 4 public methods | both | planned | engine extension point (M5) | M5 engine extension: the datapack loader does not read `neoforge:conditions`; data with conditions loads as if they were absent |
| `GlobalLootModifierProvider` | common.data | class | both | not supported | - | data generation of loot modifiers |

`LootTableLoadEvent`, `EnchantedBlockLootEvent` and `EnchantedEntityLootEvent` are in the event tables; the two enchanted loot events fire from the enchantment level reads of the loot context (`tool_enchantment_level`, `attacker_enchantment_level`). Pumpkin fires `LootGenerateEvent` (fired, in WIT v0.2) after a loot table rolls.

The global loot modifiers (task 2.16, #166) keep the NeoForge 26.3 behaviour with these deviations:

- Modifiers with the same `priority` run by modifier id. NeoForge leaves their order undefined (the order of a `HashMap`), so a fixed order breaks no mod and keeps the loot the same on each start.
- `neoforge:loot_table_id` works in the `condition` of a modifier, also inside `all_of`, `any_of`, `inverted` and a named predicate. The loot table parser of Pumpkin does not know it, so it does not work inside a loot table.
- `GlobalLootModifier::apply` has no error path: a modifier that cannot act returns the list unchanged. A panic in `apply` or in a decoder is caught and logged by modifier id, as NeoForge catches an exception. After a panic the next modifier gets a copy of the loot from before the failed one; NeoForge goes on with the list object, which the failed modifier may have changed.
- `LootTableHandle` in the upstream file `world/loot.rs` became a struct with the table and its id, and the roll in `world/loot/generation.rs` borrows its random source. The modifiers need the table id at the roll, and the roll and the modifiers share one random source as in NeoForge. An upstream merge that touches these lines fails at compile time and is cheap to fix.
- `neoforge:conditions` in a modifier file is ignored and the file loads, as the data conditions row states. NeoForge skips the file when a condition fails.
- The modifiers run on every roll of a table by its id, through `generate_loot_from_handle`, as `CommonHooks.modifyLoot` runs in `LootTable.getRandomItems`. The rolls of Pumpkin that take a generated table directly (`generate_loot`, `generate_loot_with_context`) have no table id and run no modifiers.

### Extension interfaces NeoForge adds to `net.minecraft`

One row per public method name of each interface, from `net/neoforged/neoforge/common/extensions` (overloads are counted in the Kind column). Targets come from `src/main/resources/META-INF/injected-interfaces.json`. `python3 -I tools/openspec-sync/extension_table.py` writes these tables and the family of `mapping-table.md` from the NeoForge sources and `tools/openspec-sync/extension_rows.tsv`: edit the TSV, not the tables. A `supported` row names the Pumpkin trait method or function and a test. A `planned` row with the prefix `M5 engine extension:` waits for an engine call site; the other `planned` rows wait for a mod API accessor.

516 public methods in 88 interfaces: 474 default, 40 abstract, 2 static. They form 476 rows, one per method name. 2 more rows are types without a public method. The two largest, `IBlockExtension` and `IBlockStateExtension`, hold the block hooks that ported blocks override most.

#### `AABBExtension` (target `AABB`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `AABBExtension#isInfinite` | default method | both | not supported | - | Java box helper; the native API uses pumpkin-util math types |

#### `AdvancementHolderExtension` (target `AdvancementHolder`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `AdvancementHolderExtension#register` | default method | both | not supported | - | Java holder lookup helper |

#### `ArrowItemExtension` (target `ArrowItem`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ArrowItemExtension#isInfinite` | default method | both | planned | ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |

#### `BlockItemExtension` (target `BlockItem`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BlockItemExtension#onBlockPlacedBy` | default method | both | planned | BlockBehaviour placed path, new hook | M5 engine extension: no mod hook or accessor yet |

#### `BootstrapContextAccessExtension` (target `BootstrapContextAccess`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BootstrapContextAccessExtension#holderLookup` | default method | both | not supported | - | data generation of datapack registries |

#### `BootstrapContextExtension` (target `BootstrapContext`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BootstrapContextExtension#register` | default method | both | not supported | - | data generation of datapack registries |

#### `BundlerInfoExtension` (target `BundlerInfo`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BundlerInfoExtension#unbundlePacket` | default method | both | not supported | - | Netty packet pipeline internals |

#### `ClockManagerExtension` (target `ClockManager`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ClockManagerExtension#setRate` | default method | both | planned | world clocks (`world/environment/time.rs`) | M5 engine extension: no mod hook or accessor yet |

#### `ConnectionProtocolExtension` (target `ConnectionProtocol`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ConnectionProtocolExtension#isPlay` | default method | both | not supported | - | Java protocol helper |
| `ConnectionProtocolExtension#isConfiguration` | default method | both | not supported | - | Java protocol helper |

#### `ContainerExtension` (target `Container`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ContainerExtension#setItem` | default method | both | planned | `Inventory` trait (pumpkin-inventory), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `ContainerExtension#onTransfer` | default method | both | planned | `Inventory` trait (pumpkin-inventory), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `CustomPacketPayloadExtension` (target `CustomPacketPayload`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `CustomPacketPayloadExtension#toVanillaClientbound` | default method | both | not supported | - | Java packet wrapper helper |
| `CustomPacketPayloadExtension#toVanillaServerbound` | default method | both | not supported | - | Java packet wrapper helper |

#### `DataComponentGetterExtension` (target `DataComponentGetter`; 3 rows: 3 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `DataComponentGetterExtension#get` | default method | both | planned | `ironpumpkin_mods::components` | M5 engine extension: no mod hook or accessor yet |
| `DataComponentGetterExtension#getOrDefault` | default method | both | planned | `ironpumpkin_mods::components` | M5 engine extension: no mod hook or accessor yet |
| `DataComponentGetterExtension#has` | default method, 2 overloads | both | planned | `ironpumpkin_mods::components` | M5 engine extension: no mod hook or accessor yet |

#### `FeatureFlagRegistryExtension` (target `FeatureFlagRegistry`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `FeatureFlagRegistryExtension#getAllFlags` | abstract method | both | not supported | - | mod feature flags are not supported; Pumpkin has one fixed flag set |
| `FeatureFlagRegistryExtension#getFlag` | default method | both | not supported | - | mod feature flags are not supported; Pumpkin has one fixed flag set |
| `FeatureFlagRegistryExtension#hasAnyModdedFlags` | default method | both | not supported | - | mod feature flags are not supported; Pumpkin has one fixed flag set |

#### `FileToIdConverterExtension` (target `FileToIdConverter`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `FileToIdConverterExtension#listMatchingResourcesFromNamespace` | default method | both | not supported | - | Java resource listing helper; data packs load through DatapackManager |
| `FileToIdConverterExtension#listMatchingResourceStacksFromNamespace` | default method | both | not supported | - | Java resource listing helper; data packs load through DatapackManager |

#### `FireBlockExtension` (target `FireBlock`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `FireBlockExtension#canBurn` | default method | both | planned | fire block, new hook | M5 engine extension: no mod hook or accessor yet |

#### `FlowerPotBlockExtension` (target `FlowerPotBlock`; 3 rows: 3 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `FlowerPotBlockExtension#getEmptyPot` | abstract method | both | planned | flower pot block, new table | M5 engine extension: no mod hook or accessor yet |
| `FlowerPotBlockExtension#getFullPots` | default method | both | planned | flower pot block, new table | M5 engine extension: no mod hook or accessor yet |
| `FlowerPotBlockExtension#getFullPot` | default method | both | planned | flower pot block, new table | M5 engine extension: no mod hook or accessor yet |

#### `FluidPropertiesExtension` (target `Fluid.Properties`; 18 rows: 18 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `FluidPropertiesExtension#descriptionId` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#canPushEntity` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#canDrown` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#canExtinguish` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#supportsBoating` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#itemMovementMultiplier` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#pathType` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#adjacentPathType` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#canHydrate` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#lightEmission` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#rarity` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#dripstoneTransfer` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#soundEvent` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#sound` | default method, 2 overloads | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#applyExtendedEmptyProperties` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#applyExtendedWaterProperties` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#applyExtendedLavaProperties` | default method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |
| `FluidPropertiesExtension#getExtendedProperties` | abstract method | both | planned | mod fluid properties | M5 engine extension: replaces `FluidType.Properties`; Pumpkin fluids are the generated vanilla set |

#### `GameTestHelperExtension` (target `GameTestHelper`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `GameTestHelperExtension#fail` | default method, 2 overloads | both | not supported | - | game test framework |
| `GameTestHelperExtension#getCapability` | default method | both | not supported | - | game test framework |
| `GameTestHelperExtension#requireCapability` | default method | both | not supported | - | game test framework |

#### `HolderGetterExtension` (target `HolderGetter`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `HolderGetterExtension#getCompleteHolderSet` | default method | both | not supported | - | Java holder lookup helper for datapack loading |
| `HolderGetterExtension#getCompleteHolderSetOrThrow` | default method | both | not supported | - | Java holder lookup helper for datapack loading |

#### `HolderGetterProviderExtension` (target `HolderGetter.Provider`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `HolderGetterProviderExtension#getCompleteHolderSet` | default method | both | not supported | - | Java holder lookup helper for datapack loading |
| `HolderGetterProviderExtension#getCompleteHolderSetOrThrow` | default method | both | not supported | - | Java holder lookup helper for datapack loading |

#### `HolderLookupRegistryLookupDelegateExtension` (target `HolderLookup.RegistryLookup.Delegate`; 3 rows: 2 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `HolderLookupRegistryLookupDelegateExtension#getData` | default method | both | planned | `ironpumpkin_mods::data_maps::DataMapType::get_data` | lookup by registry name exists; the accessor on a registry lookup waits |
| `HolderLookupRegistryLookupDelegateExtension#getDataMap` | default method | both | planned | `ironpumpkin_mods::data_maps::DataMapType::get_data` | lookup by registry name exists; the accessor on a registry lookup waits |
| `HolderLookupRegistryLookupDelegateExtension#getCompleteHolderSet` | default method | both | not supported | - | Java holder lookup helper |

#### `HolderLookupRegistryLookupExtension` (target `HolderLookup.RegistryLookup`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `HolderLookupRegistryLookupExtension#getData` | default method | both | planned | `ironpumpkin_mods::data_maps::DataMapType::get_data` | lookup by registry name exists; the accessor on a registry lookup waits |
| `HolderLookupRegistryLookupExtension#getDataMap` | default method | both | planned | `ironpumpkin_mods::data_maps::DataMapType::get_data` | lookup by registry name exists; the accessor on a registry lookup waits |

#### `IAbstractBoatExtension` (target `AbstractBoat`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IAbstractBoatExtension#canBoatInFluid` | default method | both | planned | boat entity, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IAdvancementBuilderExtension` (target `Advancement.Builder`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IAdvancementBuilderExtension#save` | default method, 2 overloads | both | not supported | - | data generation of advancements |

#### `IAttributeExtension` (target `Attribute`; 7 rows: 7 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IAttributeExtension#toValueComponent` | default method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#toComponent` | default method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#getDebugInfo` | default method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#getBaseId` | default method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#toBaseComponent` | default method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#getMergedStyle` | abstract method | both | not supported | - | formats attribute values for tooltips; display only |
| `IAttributeExtension#isNullOrAddition` | static method | both | not supported | - | formats attribute values for tooltips; display only |

#### `IBaseRailBlockExtension` (target `BaseRailBlock`; 4 rows: 4 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBaseRailBlockExtension#isFlexibleRail` | abstract method | both | planned | rail `BlockBehaviour`, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBaseRailBlockExtension#canMakeSlopes` | default method | both | planned | rail `BlockBehaviour`, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBaseRailBlockExtension#getRailShape` | abstract method | both | planned | rail `BlockBehaviour`, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `getRailDirection`) |
| `IBaseRailBlockExtension#isValidRailShape` | default method | both | planned | rail `BlockBehaviour`, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IBlockEntityExtension` (target `BlockEntity`; 9 rows: 1 supported, 3 planned, 4 client-only, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBlockEntityExtension#onDataPacket` | default method | client | client-only | - | the client calls it when it receives block entity data or renders the block entity |
| `IBlockEntityExtension#handleUpdateTag` | default method | client | client-only | - | the client calls it when it receives block entity data or renders the block entity |
| `IBlockEntityExtension#getPersistentData` | abstract method | both | not supported | `attachments::block_entity` | design difference: data attachments hold the persistent data of a block entity |
| `IBlockEntityExtension#onChunkUnloaded` | default method | both | planned | `BlockEntity` trait (pumpkin-core `block/entities/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockEntityExtension#onLoad` | default method | both | planned | `BlockEntity` trait (pumpkin-core `block/entities/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockEntityExtension#requestModelDataUpdate` | default method | client | client-only | - | the client calls it when it receives block entity data or renders the block entity |
| `IBlockEntityExtension#getModelData` | default method | client | client-only | - | the client calls it when it receives block entity data or renders the block entity |
| `IBlockEntityExtension#invalidateCapabilities` | default method | both | supported | `ironpumpkin_mods::capabilities::invalidate_capabilities` | a block entity that goes or arrives invalidates the caches of its position; a plain block calls the function itself |
| `IBlockEntityExtension#applyStructureRotation` | default method | both | planned | `BlockEntity` trait (pumpkin-core `block/entities/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IBlockExtension` (target `Block`; 60 rows: 51 planned, 8 client-only, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBlockExtension#getFriction` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/living.rs:2229` and no hook that a mod can override |
| `IBlockExtension#hasDynamicLightEmission` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the server calls it in vanilla (`ChunkAccess.java:321`, to find light sources); the Pumpkin light engine reads the state luminance at `pumpkin-world/src/lighting/engine.rs:537` and has no hook |
| `IBlockExtension#getLightEmission` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-world/src/lighting/engine.rs:537` and no hook that a mod can override |
| `IBlockExtension#isEmissiveRendering` | default method | client | client-only | - | used by the client only |
| `IBlockExtension#ignitedByLava` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isLadder` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/living.rs:2511` and no hook that a mod can override |
| `IBlockExtension#makesOpenTrapdoorAboveClimbable` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isBurning` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#canHarvestBlock` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/mod.rs:622` and no hook that a mod can override |
| `IBlockExtension#onDestroyedByPlayer` | default method | both | planned | `BlockBehaviour::broken` | M5 engine extension: `BlockBehaviour::broken` runs after the engine removed the block; NeoForge calls the method in place of the removal |
| `IBlockExtension#onDestroyedByPushReaction` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getRespawnPosition` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getExplosionResistance` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `world/explosion.rs:68` and no hook that a mod can override |
| `IBlockExtension#getCloneItemStack` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `net/java/play/pick_item.rs` and no hook that a mod can override |
| `IBlockExtension#addLandingEffects` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#addRunningEffects` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#playFallSound` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#playStepSound` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#canSustainPlant` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#onTreeGrow` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isFertile` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getExpDrop` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#rotate` | default method | both | planned | `BlockBehaviour::rotate` | M5 engine extension: `BlockBehaviour::rotate` is the vanilla state rotation and takes no level or position; `rotate(state, level, pos, rotation)` has no call site |
| `IBlockExtension#getEnchantPowerBonus` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/enchanting_table.rs:105` and no hook that a mod can override |
| `IBlockExtension#shouldCheckWeakPower` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#handlesAnalogSignal` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `onNeighborChange`) |
| `IBlockExtension#getSounds` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/living.rs:2849` and no hook that a mod can override (NeoForge 26.3 `getSoundType`) |
| `IBlockExtension#getBeaconColorMultiplier` | default method | both | not supported | - | sets the colour of the beacon beam; display only |
| `IBlockExtension#getStateAtViewpoint` | default method | client | client-only | - | only the client calls it (`Camera.java`), to pick the fog of the camera block |
| `IBlockExtension#getBlockPathType` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getAdjacentBlockPathType` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isSlimeBlock` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/piston/mod.rs:81` and no hook that a mod can override |
| `IBlockExtension#isStickyBlock` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/piston/mod.rs:81` and no hook that a mod can override |
| `IBlockExtension#canStickTo` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/piston/mod.rs:85` and no hook that a mod can override |
| `IBlockExtension#isFlammable` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/fire/fire.rs:37` and no hook that a mod can override |
| `IBlockExtension#getIgniteOdds` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/fire/fire.rs:37` and no hook that a mod can override (NeoForge 26.3 `getFireSpreadSpeed`) |
| `IBlockExtension#getBurnOdds` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/fire/fire.rs:37` and no hook that a mod can override (NeoForge 26.3 `getFlammability`) |
| `IBlockExtension#onCaughtFire` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isFireSource` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#canEntityDestroy` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/boss/wither.rs:170` and no hook that a mod can override |
| `IBlockExtension#canDropFromExplosion` | default method | both | planned | `BlockBehaviour::should_drop_items_on_explosion` | M5 engine extension: the engine calls the hook in `world/explosion.rs`, but the hook takes no state, position or explosion, and no test covers it |
| `IBlockExtension#onBlockExploded` | default method | both | planned | `BlockBehaviour::explode` | M5 engine extension: the engine calls `explode` after it removes the block; NeoForge calls `onBlockExploded` in place of the removal |
| `IBlockExtension#collisionExtendsVertically` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#shouldDisplayFluidOverlay` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockExtension#getToolModifiedState` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isScaffolding` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/living.rs:1893` and no hook that a mod can override |
| `IBlockExtension#hidesNeighborFace` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockExtension#supportsExternalFaceHiding` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockExtension#onBlockStateChange` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#canBeHydrated` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getMapColor` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `world/map.rs:116` and no hook that a mod can override |
| `IBlockExtension#getAppearance` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockExtension#getPistonPushReaction` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#isEmpty` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getBubbleColumnDirection` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#shouldHideAdjacentFluidFace` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockExtension#getBounceRestitution` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#getRelocability` | default method | both | planned | `BlockBehaviour` (pumpkin-core `block/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockExtension#canBeConnectedTo` | default method | both | planned | fence, pane and wall connections, new hook | M5 engine extension: no mod hook or accessor yet |
| `IBlockExtension#getModelData` | default method | client | client-only | - | used by the client only |

#### `IBlockGetterExtension` (target `BlockGetter`; 2 rows: 1 planned, 1 client-only)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBlockGetterExtension#getAuxLightManager` | default method, 2 overloads | both | planned | `World` light engine | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBlockGetterExtension#getModelData` | default method | client | client-only | - | model data is a client rendering feature |

#### `IBlockStateExtension` (target `BlockState`; 59 rows: 50 planned, 8 client-only, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBlockStateExtension#getFriction` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getFriction`, which has no hook; the engine code is at `entity/living.rs:2229` |
| `IBlockStateExtension#hasDynamicLightEmission` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: the server calls it in vanilla (`ChunkAccess.java:321`, to find light sources); the Pumpkin light engine reads the state luminance at `pumpkin-world/src/lighting/engine.rs:537` and has no hook |
| `IBlockStateExtension#getLightEmission` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getLightEmission`, which has no hook; the engine code is at `pumpkin-world/src/lighting/engine.rs:537` |
| `IBlockStateExtension#isEmissiveRendering` | default method | client | client-only | - | used by the client only |
| `IBlockStateExtension#ignitedByLava` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#isLadder` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#isLadder`, which has no hook; the engine code is at `entity/living.rs:2511` |
| `IBlockStateExtension#canHarvestBlock` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#canHarvestBlock`, which has no hook; the engine code is at `block/mod.rs:622` |
| `IBlockStateExtension#onDestroyedByPlayer` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#onDestroyedByPlayer`, which has no hook that replaces the removal |
| `IBlockStateExtension#onDestroyedByPushReaction` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getRespawnPosition` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getExplosionResistance` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getExplosionResistance`, which has no hook; the engine code is at `world/explosion.rs:68` |
| `IBlockStateExtension#getCloneItemStack` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getCloneItemStack`, which has no hook; the engine code is at `net/java/play/pick_item.rs` |
| `IBlockStateExtension#addLandingEffects` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#addRunningEffects` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#playFallSound` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#playStepSound` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#canSustainPlant` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#onTreeGrow` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#isFertile` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getExpDrop` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#rotate` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#rotate`, which has no hook with a level and a position |
| `IBlockStateExtension#getEnchantPowerBonus` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getEnchantPowerBonus`, which has no hook; the engine code is at `block/blocks/enchanting_table.rs:105` |
| `IBlockStateExtension#shouldCheckWeakPower` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#handlesAnalogSignal` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site (NeoForge 26.3 `onNeighborChange`) |
| `IBlockStateExtension#getSoundsKey` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getSounds`, which has no hook; the engine code is at `entity/living.rs:2849` (NeoForge 26.3 `getSoundType`) |
| `IBlockStateExtension#getSoundsAsHolder` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getSounds`, which has no hook; the engine code is at `entity/living.rs:2849` (NeoForge 26.3 `getSoundType`) |
| `IBlockStateExtension#getSounds` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getSounds`, which has no hook; the engine code is at `entity/living.rs:2849` (NeoForge 26.3 `getSoundType`) |
| `IBlockStateExtension#getBeaconColorMultiplier` | default method | both | not supported | - | sets the colour of the beacon beam; display only |
| `IBlockStateExtension#getStateAtViewpoint` | default method | client | client-only | - | only the client calls it (`Camera.java`), to pick the fog of the camera block |
| `IBlockStateExtension#isSlimeBlock` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#isSlimeBlock`, which has no hook; the engine code is at `block/blocks/piston/mod.rs:81` |
| `IBlockStateExtension#isStickyBlock` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#isStickyBlock`, which has no hook; the engine code is at `block/blocks/piston/mod.rs:81` |
| `IBlockStateExtension#canStickTo` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#canStickTo`, which has no hook; the engine code is at `block/blocks/piston/mod.rs:85` |
| `IBlockStateExtension#isFlammable` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#isFlammable`, which has no hook; the engine code is at `block/blocks/fire/fire.rs:37` |
| `IBlockStateExtension#getIgniteOdds` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getIgniteOdds`, which has no hook; the engine code is at `block/blocks/fire/fire.rs:37` (NeoForge 26.3 `getFireSpreadSpeed`) |
| `IBlockStateExtension#getBurnOdds` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#getBurnOdds`, which has no hook; the engine code is at `block/blocks/fire/fire.rs:37` (NeoForge 26.3 `getFlammability`) |
| `IBlockStateExtension#onCaughtFire` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#isFireSource` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#canEntityDestroy` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#canEntityDestroy`, which has no hook; the engine code is at `entity/boss/wither.rs:170` |
| `IBlockStateExtension#isBurning` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getBlockPathType` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getAdjacentBlockPathType` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#canDropFromExplosion` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#onBlockExploded` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#collisionExtendsVertically` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#shouldDisplayFluidOverlay` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockStateExtension#getToolModifiedState` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#isScaffolding` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to `IBlockExtension#isScaffolding`, which has no hook; the engine code is at `entity/living.rs:1893` |
| `IBlockStateExtension#hidesNeighborFace` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockStateExtension#supportsExternalFaceHiding` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockStateExtension#onBlockStateChange` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#canBeHydrated` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getAppearance` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockStateExtension#isEmpty` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getBubbleColumnDirection` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#shouldHideAdjacentFluidFace` | default method | client | client-only | - | only the client calls it: dynamic light, face culling or the rendered appearance |
| `IBlockStateExtension#getBounceRestitution` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#getRelocability` | default method | both | planned | `BlockState` forwarding to `BlockBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IBlockStateExtension#canBeConnectedTo` | default method | both | planned | fence, pane and wall connections, new hook | M5 engine extension: no mod hook or accessor yet |
| `IBlockStateExtension#getModelData` | default method | client | client-only | - | used by the client only |

#### `IBucketPickupExtension` (target `BucketPickup`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IBucketPickupExtension#getPickupSound` | default method | both | planned | bucket `ItemBehaviour` (pumpkin-core `item/items/bucket.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IBucketPickupExtension#pickupFluid` | default method | both | planned | bucket pickup, returns a fluid stack | M5 engine extension: no mod hook or accessor yet |

#### `IClientCommonPacketListenerExtension` (target `ClientCommonPacketListener`; 3 rows: 3 client-only)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IClientCommonPacketListenerExtension#send` | default method | client | client-only | - | client packet listener; a dedicated server never runs it |
| `IClientCommonPacketListenerExtension#disconnect` | default method | client | client-only | - | client packet listener; a dedicated server never runs it |
| `IClientCommonPacketListenerExtension#enabledFeatures` | default method | client | client-only | - | used by the client only |

#### `ICombinedAppenderExtension` (target `BlockItemTagsProvider.CombinedAppender`; 7 rows: 7 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ICombinedAppenderExtension#addAllOptional` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#addOptionalTag` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#addOptional` | default method | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#replace` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#removeAll` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#removeTag` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ICombinedAppenderExtension#remove` | default method | both | not supported | - | data generation of tags |

#### `ICommandSourceExtension` (target `CommandSource`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ICommandSourceExtension#getGameProfile` | default method | both | planned | `CommandSender` (pumpkin-core `command/mod.rs`) | the Pumpkin type has the data; no mod API reads it yet |

#### `ICommandSourceStackExtension` (target `CommandSourceStack`; 5 rows: 5 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ICommandSourceStackExtension#getScoreboard` | default method | both | planned | `CommandSender`, scoreboard of the server | the Pumpkin type has the data; no mod API reads it yet |
| `ICommandSourceStackExtension#getAdvancement` | default method | both | planned | `CommandSender`, advancement lookup | the Pumpkin type has the data; no mod API reads it yet |
| `ICommandSourceStackExtension#getUnsidedLevel` | default method | both | planned | `CommandSender` world | the Pumpkin type has the data; no mod API reads it yet |
| `ICommandSourceStackExtension#getSourceProfile` | default method | both | planned | `CommandSender` (pumpkin-core `command/mod.rs`) | the Pumpkin type has the data; no mod API reads it yet |
| `ICommandSourceStackExtension#player` | default method | both | planned | `CommandSource` | M5 engine extension: no mod hook or accessor yet |

#### `ICommonPacketListener` (not injected (used through a cast or a patch); 6 rows: 2 supported, 2 planned, 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ICommonPacketListener#send` | abstract method, 2 overloads | both | planned | `pumpkin_core` payload send of the connection | M5 engine extension: a mod sends a payload only through the registrar and the player helpers; the `Packet` overload is Java-only |
| `ICommonPacketListener#disconnect` | abstract method | both | planned | `JavaClient` kick (pumpkin-core `net/java/mod.rs`) | M5 engine extension: no mod API disconnects a connection with a text component |
| `ICommonPacketListener#getConnection` | abstract method | both | not supported | - | Java-only: returns the Netty connection object |
| `ICommonPacketListener#getPacketProcessor` | abstract method | both | not supported | - | Java-only: returns the Netty packet processor |
| `ICommonPacketListener#hasChannel` | default method, 3 overloads | both | supported | `NegotiatedChannels::has_channel` (pumpkin-core `plugin/network_events.rs`) | reads the negotiated channels, the common channels and the ad hoc channels of the connection |
| `ICommonPacketListener#getConnectionType` | abstract method | both | supported | `NegotiatedChannels::connection_type` | the connection is `NeoForge`, `Vanilla` or `Other` after the negotiation |

#### `IDataComponentHolderExtension` (target `DataComponentHolder`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IDataComponentHolderExtension#addToTooltip` | default method, 2 overloads | both | not supported | - | tooltip text is built for display |

#### `IDataComponentMapBuilderExtensions` (target `DataComponentMap.Builder`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IDataComponentMapBuilderExtensions#set` | default method | both | not supported | `ItemBuilder` component calls | Java-only: a `Supplier` overload of the builder `set` |

#### `IDispensibleContainerItemExtension` (target `DispensibleContainerItem`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IDispensibleContainerItemExtension#emptyContents` | default method | both | planned | bucket `ItemBehaviour` (pumpkin-core `item/items/bucket.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IEntityExtension` (target `Entity`; 27 rows: 25 planned, 1 client-only, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IEntityExtension#captureDrops` | abstract method, 2 overloads | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#getPersistentData` | abstract method | both | not supported | `Entity::attachments` | design difference: data attachments hold the persistent data of an entity |
| `IEntityExtension#shouldRiderSit` | default method | client | client-only | - | only the client calls it (`HumanoidMobRenderer.java:62`), for the sitting pose |
| `IEntityExtension#canRiderInteract` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#dismountsUnderFluid` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `canBeRiddenUnderFluidType`) |
| `IEntityExtension#canTrample` | abstract method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/farmland.rs:73` and no hook that a mod can override |
| `IEntityExtension#getClassification` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#isAddedToLevel` | abstract method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#onAddedToLevel` | abstract method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#onRemovedFromLevel` | abstract method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#isMultipartEntity` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#getParts` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#isInFluidMatching` | default method, 2 overloads | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `isInFluidType`) |
| `IEntityExtension#isEyeInFluid` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `isEyeInFluidType`) |
| `IEntityExtension#isEyeInFluidMatching` | default method, 2 overloads | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `isEyeInFluidType`) |
| `IEntityExtension#getFluidHeight` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `getFluidTypeHeight`) |
| `IEntityExtension#getMaxHeightFluid` | default method, 2 overloads | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `getMaxHeightFluidType`) |
| `IEntityExtension#getMaxHeightFluidMatching` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `getMaxHeightFluidType`) |
| `IEntityExtension#getFirstEyeInFluid` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `getFirstEyeInFluidType`) |
| `IEntityExtension#getFluidMotionScale` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#isPushedByFluid` | default method | both | planned | `EntityBase::is_pushed_by_fluids` | M5 engine extension: the hook takes no fluid type, because Pumpkin has no fluid types |
| `IEntityExtension#isInShallowLiquid` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `isInFluidType`) |
| `IEntityExtension#canFluidExtinguish` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#canHydrateInFluidType` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#sendPairingData` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#copyAttachmentsFrom` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IEntityExtension#getBlockBounciness` | default method | both | planned | `EntityBase` trait (pumpkin-core `entity/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/mod.rs:3430` and no hook that a mod can override |

#### `IFallableExtension` (target `Fallable`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IFallableExtension#fallingTick` | default method | both | planned | falling block `BlockBehaviour`, new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IFluidExtension` (target `Fluid`; 26 rows: 25 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IFluidExtension#canPushEntity` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#canDrownIn` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#supportsBoating` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IFluidExtension#move` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#setItemMovement` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getLightEmission` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getRarity` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#isVaporizedOnPlacement` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#onVaporize` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getDripInfo` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#handleCauldronDrip` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getBlockPathType` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IFluidExtension#getAdjacentBlockPathType` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IFluidExtension#canHydrate` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IFluidExtension#canExtinguish` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IFluidExtension#isReducedMiningSpeed` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getBucket` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getStateForPlacement` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#appendHoverText` | default method | both | not supported | - | tooltip text for display |
| `IFluidExtension#getSound` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getDescription` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getDescriptionId` | default method, 2 overloads | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#onPlace` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getFluidTypeFromLevel` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getFluidStackFromItemStack` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidExtension#getExtendedProperties` | abstract method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |

#### `IFluidStateExtension` (target `FluidState`; 6 rows: 6 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IFluidStateExtension#getBlockPathType` | default method | both | planned | `FluidState` forwarding to `FluidBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IFluidStateExtension#getAdjacentBlockPathType` | default method | both | planned | `FluidState` forwarding to `FluidBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IFluidStateExtension#canHydrate` | default method | both | planned | `FluidState` forwarding to `FluidBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IFluidStateExtension#canExtinguish` | default method | both | planned | `FluidState` forwarding to `FluidBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IFluidStateExtension#onPlace` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |
| `IFluidStateExtension#getFluidTypeFromLevel` | default method | both | planned | `FluidBehaviour` (pumpkin-core `block/fluid/mod.rs`), new hook | M5 engine extension: replaces the `FluidType` member; no engine call site |

#### `IFriendlyByteBufExtension` (target `FriendlyByteBuf`; 5 rows: 5 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IFriendlyByteBufExtension#readArray` | default method | both | not supported | - | Java-only: helpers of the Java wire buffer; a payload in `ironpumpkin_mods::network` is a Rust type with its own codec |
| `IFriendlyByteBufExtension#writeArray` | default method | both | not supported | - | Java-only: helpers of the Java wire buffer; a payload in `ironpumpkin_mods::network` is a Rust type with its own codec |
| `IFriendlyByteBufExtension#writeByte` | default method | both | not supported | - | Java-only: helpers of the Java wire buffer; a payload in `ironpumpkin_mods::network` is a Rust type with its own codec |
| `IFriendlyByteBufExtension#readMap` | default method | both | not supported | - | Java-only: helpers of the Java wire buffer; a payload in `ironpumpkin_mods::network` is a Rust type with its own codec |
| `IFriendlyByteBufExtension#writeMap` | default method | both | not supported | - | Java-only: helpers of the Java wire buffer; a payload in `ironpumpkin_mods::network` is a Rust type with its own codec |

#### `IHolderExtension` (target `Holder`; 4 rows: 2 supported, 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IHolderExtension#getDelegate` | default method | both | not supported | `registry::key_of`, `registry::id_of` | Java-only: IronPumpkin has no holder object; the mod keeps the name |
| `IHolderExtension#unwrapLookup` | default method | both | not supported | `registry::key_of`, `registry::id_of` | Java-only: IronPumpkin has no holder object; the mod keeps the name |
| `IHolderExtension#key` | default method | both | supported | `ironpumpkin_mods::registry::key_of` (a holder is a name in IronPumpkin) | answers for vanilla and mod entries; the mod already holds the name, and `key_of` maps an id to it |
| `IHolderExtension#keyOrNull` | default method | both | supported | `ironpumpkin_mods::registry::key_of` (a holder is a name in IronPumpkin) | answers for vanilla and mod entries; the mod already holds the name, and `key_of` maps an id to it |

#### `IHolderLookupProviderExtension` (target `HolderLookup.Provider`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IHolderLookupProviderExtension#holderOrThrow` | default method | both | not supported | `registry::contains`, `registry::id_of` | Java-only: returns a holder object; the mod asks the registry by name |
| `IHolderLookupProviderExtension#holder` | default method | both | not supported | `registry::contains`, `registry::id_of` | Java-only: returns a holder object; the mod asks the registry by name |

#### `IHolderSetExtension` (target `HolderSet`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IHolderSetExtension#addInvalidationListener` | default method | both | not supported | `registry::tag_entries` | Java-only: a holder set is a tag name, and `tag_entries` answers its members |
| `IHolderSetExtension#serializationType` | default method | both | not supported | `registry::tag_entries` | Java-only: a holder set is a tag name, and `tag_entries` answers its members |
| `IHolderSetExtension#isImmediatelyResolvable` | default method | both | not supported | `registry::tag_entries` | Java-only: a holder set is a tag name, and `tag_entries` answers its members |

#### `IItemExtension` (target `Item`; 46 rows: 41 planned, 4 client-only, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IItemExtension#getDefaultAttributeModifiers` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#onDroppedByPlayer` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getHighlightTip` | default method | client | client-only | - | only the client calls it, for the item name above the hotbar |
| `IItemExtension#onItemUseFirst` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#isPiglinCurrency` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/mob/piglin.rs:402` and no hook that a mod can override |
| `IItemExtension#makesPiglinsNeutral` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#isCombineRepairable` | abstract method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getXpRepairRatio` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/player.rs:6759` and no hook that a mod can override |
| `IItemExtension#onStopUsing` | default method | both | planned | `ItemBehaviour::on_stopped_using` | M5 engine extension: `ItemBehaviour::on_stopped_using` is the vanilla `releaseUsing`; NeoForge calls `onStopUsing` on every stop (`LivingEntity.java:3750`), also when the item is not released |
| `IItemExtension#onLeftClickEntity` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#clientInventoryTick` | default method | client | client-only | - | used by the client only |
| `IItemExtension#getCraftingRemainder` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-data/src/item_stack/mod.rs:358` and no hook that a mod can override |
| `IItemExtension#getEntityLifespan` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/item.rs:92` and no hook that a mod can override |
| `IItemExtension#hasCustomEntity` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#createEntity` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#onEntityItemUpdate` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#doesSneakBypassUse` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#canEquip` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-data/src/data_component_impl/combat.rs:670` and no hook that a mod can override |
| `IItemExtension#onEntitySwing` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getDamage` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getMaxDamage` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-data/src/item_stack/mod.rs:363` and no hook that a mod can override |
| `IItemExtension#isDamaged` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#setDamage` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#canPerformAction` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getMaxStackSize` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-data/src/item_stack/mod.rs:351` and no hook that a mod can override |
| `IItemExtension#isPrimaryItemFor` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#supportsEnchantment` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getEnchantmentLevel` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getAllEnchantments` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#shouldCauseReequipAnimation` | default method | client | client-only | - | only the client calls it, for the held item animation |
| `IItemExtension#shouldCauseBlockBreakReset` | default method | client | client-only | - | only the client calls it, to reset the block breaking progress |
| `IItemExtension#canContinueUsing` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getCreatorModId` | default method | both | not supported | - | names the mod of an item for tooltips; display only |
| `IItemExtension#onAnimalArmorTick` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#damageItem` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#onDestroyed` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#isGazeDisguise` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/mob/enderman.rs:371` and no hook that a mod can override |
| `IItemExtension#canWalkOnPowderedSnow` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `block/blocks/powder_snow.rs:26` and no hook that a mod can override |
| `IItemExtension#isDamageable` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#getSweepHitBox` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `entity/player.rs:1848` and no hook that a mod can override |
| `IItemExtension#isNotReplaceableByPickAction` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#canGrindstoneRepair` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#canBeHurtBy` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: the engine has the vanilla code at `pumpkin-data/src/item_stack/mod.rs:450` and no hook that a mod can override |
| `IItemExtension#applyEnchantments` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#canFitInsideContainerItems` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IItemExtension#onGlideDamage` | default method | both | planned | `ItemBehaviour` (pumpkin-core `item/mod.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IItemPropertiesExtensions` (target `Item.Properties`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IItemPropertiesExtensions#component` | default method | both | not supported | `ItemBuilder` component calls | Java-only: a `Supplier` overload of the builder `component` |

#### `IItemStackExtension` (target `ItemStack`; 29 rows: 1 supported, 26 planned, 2 client-only)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IItemStackExtension#onItemUseFirst` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#shouldCauseBlockBreakReset` | default method | client | client-only | - | only the client calls it, to reset the block breaking progress |
| `IItemStackExtension#isPrimaryItemFor` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#supportsEnchantment` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#getAllEnchantments` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#onEntitySwing` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#onStopUsing` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#onStopUsing`, which has no hook for every stop |
| `IItemStackExtension#getEntityLifespan` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#getEntityLifespan`, which has no hook; the engine code is at `entity/item.rs:92` |
| `IItemStackExtension#onEntityItemUpdate` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#getXpRepairRatio` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#getXpRepairRatio`, which has no hook; the engine code is at `entity/player.rs:6759` |
| `IItemStackExtension#onAnimalArmorTick` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#canEquip` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#canEquip`, which has no hook; the engine code is at `pumpkin-data/src/data_component_impl/combat.rs:670` |
| `IItemStackExtension#onDroppedByPlayer` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#getHighlightTip` | default method | client | client-only | - | only the client calls it, for the item name above the hotbar |
| `IItemStackExtension#doesSneakBypassUse` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#isCombineRepairable` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#isPiglinCurrency` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#isPiglinCurrency`, which has no hook; the engine code is at `entity/mob/piglin.rs:402` |
| `IItemStackExtension#makesPiglinsNeutral` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#isGazeDisguise` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#isGazeDisguise`, which has no hook; the engine code is at `entity/mob/enderman.rs:371` |
| `IItemStackExtension#canWalkOnPowderedSnow` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#canWalkOnPowderedSnow`, which has no hook; the engine code is at `block/blocks/powder_snow.rs:26` |
| `IItemStackExtension#getSweepHitBox` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#getSweepHitBox`, which has no hook; the engine code is at `entity/player.rs:1848` |
| `IItemStackExtension#onDestroyed` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#isNotReplaceableByPickAction` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#canGrindstoneRepair` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#getCapability` | default method, 2 overloads | both | supported | `ironpumpkin_mods::capabilities::ItemCapability::get_capability` | an empty stack has no capability; `get_capability_from` answers for an `ItemAccess` |
| `IItemStackExtension#getAttributeModifiers` | default method | both | planned | `ItemStack` attribute modifier component | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#canFitInsideContainerItems` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#onGlideDamage` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `IItemStackExtension#getCreatorModId` | default method | both | planned | ItemStack forwarding to ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |

#### `ILevelExtension` (target `Level`; 6 rows: 2 supported, 1 planned, 1 client-only, 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ILevelExtension#getModelDataManager` | default method | client | client-only | - | model data is a client rendering feature |
| `ILevelExtension#getSessionData` | default method | both | planned | server session attachments | M5 engine extension: no mod hook or accessor yet |
| `ILevelExtension#getCapability` | default method, 4 overloads | both | supported | `ironpumpkin_mods::capabilities::BlockCapability::get_capability` | four overloads; the lookup goes through the providers of the mods and of vanilla blocks |
| `ILevelExtension#invalidateCapabilities` | default method, 2 overloads | both | supported | `ironpumpkin_mods::capabilities::invalidate_capabilities` and `invalidate_capabilities_in_chunk` | a plain block calls it; the host calls it for chunk loads and unloads |
| `ILevelExtension#getDescriptionKey` | default method | both | not supported | - | display name of the dimension |
| `ILevelExtension#getDescription` | default method | both | not supported | - | display name of the dimension |

#### `ILevelReaderExtension` (target `LevelReader`; 3 rows: 1 planned, 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ILevelReaderExtension#isAreaLoaded` | default method | both | planned | `World` chunk loading state | the Pumpkin type has the data; no mod API reads it yet |
| `ILevelReaderExtension#holderOrThrow` | default method | both | not supported | `registry::contains`, `registry::id_of` | Java-only: returns a holder object; the mod asks the registry by name |
| `ILevelReaderExtension#holder` | default method | both | not supported | `registry::contains`, `registry::id_of` | Java-only: returns a holder object; the mod asks the registry by name |

#### `ILivingEntityExtension` (target `LivingEntity`; 6 rows: 5 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ILivingEntityExtension#self` | default method | both | not supported | - | Java-only: returns the receiver of the interface |
| `ILivingEntityExtension#goDownInLiquid` | default method | both | planned | `LivingEntity` (pumpkin-core `entity/living.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `sinkInFluid`) |
| `ILivingEntityExtension#canBreatheUnderFluid` | default method | both | planned | `LivingEntity` (pumpkin-core `entity/living.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `canDrownInFluidType`) |
| `ILivingEntityExtension#moveInFluid` | default method | both | planned | `LivingEntity` (pumpkin-core `entity/living.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `ILivingEntityExtension#jumpInLiquid` | default method | both | planned | `LivingEntity` (pumpkin-core `entity/living.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site (NeoForge 26.3 `jumpInFluid`) |
| `ILivingEntityExtension#onDamageTaken` | default method | both | planned | `LivingEntity` (pumpkin-core `entity/living.rs`), new hook | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |

#### `IMenuProviderExtension` (target `MenuProvider`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IMenuProviderExtension#shouldTriggerClientSideContainerClosingOnOpen` | default method | both | planned | `menus::MenuDefinition` | M5 engine extension: no Pumpkin hook exists for this method and the engine has no call site |
| `IMenuProviderExtension#writeClientSideData` | default method, 2 overloads | both | planned | `menus::MenuDefinition` | M5 engine extension: the extra data of a mod menu waits for `neoforge:advanced_open_screen` |

#### `IMenuTypeExtension` (target `MenuType`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IMenuTypeExtension#create` | abstract and static method, 2 overloads | both | planned | `registration.menu-type-definition.extra-data` | M5 engine extension: mod menu types with extra data wait for `neoforge:advanced_open_screen` |

#### `IMinecraftServerExtension` (target `MinecraftServer`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IMinecraftServerExtension#getSessionData` | abstract method | both | planned | server session attachments | M5 engine extension: no mod hook or accessor yet |
| `IMinecraftServerExtension#handleCustomClickAction` | default method | both | planned | `CustomClickActionEvent` | M5 engine extension: no mod hook or accessor yet |

#### `IMobEffectExtension` (target `MobEffect`; 2 rows: 1 planned, 1 client-only)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IMobEffectExtension#getSortOrder` | default method | client | client-only | - | sorts the effects in GUIs; the server never calls it |
| `IMobEffectExtension#canAffectEntity` | default method | both | planned | mob effect behaviour, new hook | M5 engine extension: no mod hook or accessor yet |

#### `IOwnedSpawner` (target `BaseSpawner, TrialSpawner`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IOwnedSpawner#getOwner` | default method | both | not supported | - | finds the owner entity of a spawner for spawn events; Pumpkin spawners have no owner link |

#### `IPacketFlowExtension` (target `PacketFlow`; 4 rows: 4 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IPacketFlowExtension#self` | default method | both | not supported | - | Java-only: returns the receiver of the interface |
| `IPacketFlowExtension#isClientbound` | default method | both | not supported | `ironpumpkin_mods::network::PacketFlow` match | Java-only: helper of the Java enum; a port matches the Rust `PacketFlow` directly |
| `IPacketFlowExtension#isServerbound` | default method | both | not supported | `ironpumpkin_mods::network::PacketFlow` match | Java-only: helper of the Java enum; a port matches the Rust `PacketFlow` directly |
| `IPacketFlowExtension#getReceptionSide` | default method | both | not supported | `ironpumpkin_mods::network::PacketFlow` match | Java-only: helper of the Java enum; a port matches the Rust `PacketFlow` directly |

#### `IPlayerExtension` (target `Player`; 4 rows: 1 supported, 2 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IPlayerExtension#hasCorrectToolForDrops` | default method | both | planned | `Player::can_harvest` | M5 engine extension: no mod hook or accessor yet |
| `IPlayerExtension#isCloseEnough` | default method | both | planned | `Player` (pumpkin-core `entity/player.rs`) | the Pumpkin type has the data; no mod API reads it yet |
| `IPlayerExtension#mayFly` | default method | both | supported | `Player::may_fly` (pumpkin-core `entity/player/ironpumpkin.rs`, public through `ironpumpkin_mods::entity`) | true for the allow-flying ability or the `neoforge:creative_flight` attribute; the engine calls it in `request_flying` and `stop_flying_unless_may_fly` |
| `IPlayerExtension#isFakePlayer` | default method | both | not supported | - | design difference: Pumpkin has no fake player type, so a player is never a fake player |

#### `IPlayerListExtension` (target `PlayerList`; 3 rows: 2 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IPlayerListExtension#self` | default method | both | not supported | - | Java-only: returns the receiver of the interface |
| `IPlayerListExtension#broadcastAll` | default method, 2 overloads | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete |
| `IPlayerListExtension#broadcast` | default method, 2 overloads | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete |

#### `IRecipeOutputExtension` (target `RecipeOutput`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IRecipeOutputExtension#accept` | abstract method | both | not supported | - | data generation of recipes |
| `IRecipeOutputExtension#withConditions` | default method | both | not supported | - | data generation of recipes |
| `IRecipeOutputExtension#withContext` | default method | both | not supported | - | data generation of recipes |

#### `IServerChunkCacheExtension` (target `ServerChunkCache`; 3 rows: 2 planned, 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IServerChunkCacheExtension#self` | default method | both | not supported | - | Java-only: returns the receiver of the interface |
| `IServerChunkCacheExtension#sendToTrackingPlayersAndSelf` | default method | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete |
| `IServerChunkCacheExtension#sendToTrackingPlayers` | default method | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete |

#### `IServerCommonPacketListenerExtension` (target `ServerCommonPacketListener`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IServerCommonPacketListenerExtension#send` | abstract and default method, 3 overloads | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete; the overload with a Netty `ChannelFutureListener` is Java-only |

#### `IServerConfigurationPacketListenerExtension` (target `ServerConfigurationPacketListener`; 1 row: 1 supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IServerConfigurationPacketListenerExtension#finishCurrentTask` | abstract method | both | supported | `ironpumpkin_mods::network::PayloadContext::finish_current_task` | a request for a task that is not current disconnects the client |

#### `IServerGamePacketListenerExtension` (target `ServerGamePacketListener`; 1 row: 1 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IServerGamePacketListenerExtension#sendBundled` | default method, 2 overloads | both | planned | `ironpumpkin_mods::network` payload send helpers | M5 engine extension: the payload send helpers of the mod API are not complete |

#### `ITagAppenderExtension` (target `TagAppender`; 5 rows: 5 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ITagAppenderExtension#addTags` | default method | both | not supported | - | data generation of tags |
| `ITagAppenderExtension#addOptionalTags` | default method | both | not supported | - | data generation of tags |
| `ITagAppenderExtension#add` | abstract method | both | not supported | - | data generation of tags |
| `ITagAppenderExtension#replace` | abstract and default method, 2 overloads | both | not supported | - | data generation of tags |
| `ITagAppenderExtension#remove` | abstract and default method, 4 overloads | both | not supported | - | data generation of tags |

#### `ITagBuilderExtension` (target `TagBuilder`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ITagBuilderExtension#removeElement` | default method | both | not supported | - | data generation of tags |
| `ITagBuilderExtension#removeTag` | default method | both | not supported | - | data generation of tags |
| `ITagBuilderExtension#replace` | default method | both | not supported | - | data generation of tags |

#### `ITransformationExtension` (target `Transformation`; 7 rows: 7 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ITransformationExtension#isIdentity` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#transformPosition` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#transformNormal` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#rotateTransform` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#blockCenterToCorner` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#blockCornerToCenter` | default method | both | not supported | - | model transformation math for client models |
| `ITransformationExtension#applyOrigin` | default method | both | not supported | - | model transformation math for client models |

#### `IdentifierExtension` (target `Identifier`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IdentifierExtension#compareNamespaced` | default method | both | not supported | - | Java ordering helper |

#### `ItemInstanceExtension` (target `ItemInstance`; 4 rows: 4 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ItemInstanceExtension#canPerformAction` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `ItemInstanceExtension#getTagEnchantments` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `ItemInstanceExtension#getEnchantmentLevel` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to the hook of the block, item or fluid of the same name, which has no call site |
| `ItemInstanceExtension#getCraftingRemainder` | default method | both | planned | `ItemStack` forwarding to `ItemBehaviour`, new hook | M5 engine extension: forwards to `IItemExtension#getCraftingRemainder`, which has no hook; the engine code is at `pumpkin-data/src/item_stack/mod.rs:358` |

#### `LanguageExtension` (target `Language`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `LanguageExtension#getLanguageData` | default method | both | not supported | - | server-side translation internals |
| `LanguageExtension#getComponent` | default method | both | not supported | - | server-side translation internals |

#### `LootTableSubProviderContextExtension` (target `LootTableSubProvider.Context`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `LootTableSubProviderContextExtension#withConditions` | default method | both | not supported | - | data generation of loot tables |

#### `NbtAccounterExtension` (target `NbtAccounter`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `NbtAccounterExtension#readUTF` | default method | both | not supported | - | Java NBT read accounting; pumpkin-nbt bounds reads itself |

#### `PackMetadataResourcesExtension` (target `PackMetadataResources`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `PackMetadataResourcesExtension#isHidden` | default method | both | not supported | - | pack resource internals |

#### `PackOutputExtension` (target `PackOutput`; 4 rows: 4 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `PackOutputExtension#getModId` | default method | both | not supported | - | data generation |
| `PackOutputExtension#getModIdOrThrow` | default method | both | not supported | - | data generation |
| `PackOutputExtension#getModIdOrDefault` | default method | both | not supported | - | data generation |
| `PackOutputExtension#withModId` | default method | both | not supported | - | data generation |

#### `PendingTagsExtension` (target `Registry.PendingTags`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `PendingTagsExtension#contents` | abstract method | both | not supported | - | internal tag loading state |

#### `ProjectileWeaponItemExtension` (target `ProjectileWeaponItem`; 4 rows: 4 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ProjectileWeaponItemExtension#getSupportedHeldProjectiles` | default method | both | planned | ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |
| `ProjectileWeaponItemExtension#getAllSupportedProjectiles` | default method | both | planned | ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |
| `ProjectileWeaponItemExtension#customArrow` | default method | both | planned | ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |
| `ProjectileWeaponItemExtension#getDefaultCreativeAmmo` | default method | both | planned | ItemBehaviour, new hook | M5 engine extension: no mod hook or accessor yet |

#### `RegistrySetBuilderPatchedRegistriesExtension` (target `RegistrySetBuilder.PatchedRegistries`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `RegistrySetBuilderPatchedRegistriesExtension#patchesWithConditions` | default method | both | not supported | - | data generation of datapack registries |

#### `ResourceKeyExtension` (target `ResourceKey`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ResourceKeyExtension#compareTo` | default method | both | not supported | - | Java ordering helper |

#### `RotationExtension` (target `Rotation`; 1 row: 1 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `RotationExtension#getInverse` | default method | both | not supported | - | structure math helper |

#### `ServerPlayerExtension` (target `ServerPlayer`; 5 rows: 5 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ServerPlayerExtension#getTabListHeader` | abstract method | both | planned | `Player` tab list | M5 engine extension: no mod hook or accessor yet |
| `ServerPlayerExtension#getTabListFooter` | abstract method | both | planned | `Player` tab list | M5 engine extension: no mod hook or accessor yet |
| `ServerPlayerExtension#setTabListHeader` | default method | both | planned | `Player::set_tab_list_header_footer` | M5 engine extension: no mod hook or accessor yet |
| `ServerPlayerExtension#setTabListFooter` | default method | both | planned | `Player::set_tab_list_header_footer` | M5 engine extension: no mod hook or accessor yet |
| `ServerPlayerExtension#setTabListHeaderFooter` | abstract method | both | planned | `Player::set_tab_list_header_footer` | M5 engine extension: no mod hook or accessor yet |

#### `StructureProcessorExtension` (target `StructureProcessor`; 2 rows: 2 planned)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `StructureProcessorExtension#processBlock` | default method | both | planned | `pumpkin-world` `processor.rs`, new hook | M5 engine extension: no mod hook or accessor yet |
| `StructureProcessorExtension#processEntity` | default method | both | planned | `pumpkin-world` `processor.rs`, new hook | M5 engine extension: no mod hook or accessor yet |

#### `TooltipFlagExtension` (target `TooltipFlag`; 4 rows: 4 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `TooltipFlagExtension#hasControlDown` | default method | both | not supported | - | tooltip display only |
| `TooltipFlagExtension#hasShiftDown` | default method | both | not supported | - | tooltip display only |
| `TooltipFlagExtension#hasAltDown` | default method | both | not supported | - | tooltip display only |
| `TooltipFlagExtension#shouldDisplayAllInformation` | default method | both | not supported | - | tooltip display only |

#### `TriStateExtension` (target `TriState`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `TriStateExtension#isTrue` | default method | both | not supported | - | Java helper on TriState; Rust Option<bool> covers it |
| `TriStateExtension#isDefault` | default method | both | not supported | - | Java helper on TriState; Rust Option<bool> covers it |
| `TriStateExtension#isFalse` | default method | both | not supported | - | Java helper on TriState; Rust Option<bool> covers it |

#### `TypedInstanceExtension` (target `TypedInstance`; 1 row: 1 supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `TypedInstanceExtension#getData` | default method | both | supported | `ironpumpkin_mods::data_maps::DataMapType::get_data` | a data map entry is read by registry name |

#### `ValueInputExtension` (target `ValueInput`; 3 rows: 3 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ValueInputExtension#keySet` | default method | both | not supported | `NbtCompound` in `EntityBase::read_custom_nbt` | Java-only: reader of the Java codec layer; Rust hooks read an `NbtCompound` |
| `ValueInputExtension#readChild` | default method | both | not supported | `NbtCompound` in `EntityBase::read_custom_nbt` | Java-only: reader of the Java codec layer; Rust hooks read an `NbtCompound` |
| `ValueInputExtension#rawChildOrEmpty` | default method | both | not supported | `NbtCompound` in `EntityBase::read_custom_nbt` | Java-only: reader of the Java codec layer; Rust hooks read an `NbtCompound` |

#### `ValueOutputExtension` (target `ValueOutput`; 2 rows: 2 not supported)

| Method | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `ValueOutputExtension#store` | default method | both | not supported | `NbtCompound` in `EntityBase::write_custom_nbt` | Java-only: writer of the Java codec layer; Rust hooks write an `NbtCompound` |
| `ValueOutputExtension#putChild` | default method | both | not supported | `NbtCompound` in `EntityBase::write_custom_nbt` | Java-only: writer of the Java codec layer; Rust hooks write an `NbtCompound` |

#### Types without a public method (2: 2 not supported)

| Interface | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `IEnchantmentExtension` | interface, no public method | both | not supported | - | declares no methods in 26.4 |
| `IHolderSetExtension.SerializationType` | interface, no public method | both | not supported | - | enum of the Java holder set serialization; a holder set is a tag name in `registry::tag_entries` |

### Client-only subsystems (families with counts)

| Family | Public types | Packages | Side | Status | Reason |
|:--|:--|:--|:--|:--|:--|
| client event helper types | 5 | `client.event` 5 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| rendering | 58 | `client` 31, `client.color.item` 1, `client.entity.animation` 2, `client.entity.animation.json` 5, `client.fluid` 3, `client.pipeline` 3, `client.renderstate` 4, `client.submit` 4, `client.textures` 4, `client.util` 1 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| model loaders | 75 | `client.model` 19, `client.model.ao` 1, `client.model.block` 5, `client.model.generators.blockstate` 5, `client.model.generators.loaders` 3, `client.model.generators.template` 8, `client.model.item` 6, `client.model.obj` 9, `client.model.pipeline` 3, `client.model.quad` 9, `client.model.standalone` 7 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| screens and GUI | 49 | `client.config` 1, `client.gamerules` 4, `client.gui` 24, `client.gui.map` 2, `client.gui.modlist` 6, `client.gui.widget` 8, `client.loading` 2, `client.loading.earlydisplay` 2 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| key mappings and input | 4 | `client.settings` 4 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| client networking | 3 | `client.network` 1, `client.network.handling` 1, `client.network.registration` 1 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| client extension interfaces | 40 | `client.extensions` 34, `client.extensions.common` 6 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| client data generation | 4 | `client.data` 2, `client.data.internal` 2 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |
| client registries and resources | 14 | `client.internal` 2, `client.registries` 10, `client.resources` 2 | client | client-only | client source set (`src/client/java`); never loaded on a dedicated server |

Client events (174) are counted in the event tables, not here.

### Other packages

#### Packages outside the families above (one row per package)

The root `common` package mixes families, so its types have one row each in the next table.

| Package | Public types | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `common.advancements.critereon` | 5 | both | planned | engine extension point (M5) | M5 engine extension: custom advancement predicates; Pumpkin advancement criteria are a fixed set. Types: ItemAbilityPredicate, PiglinCurrencyItemPredicate, PiglinNeutralArmorEntityPredicate, SnowBootsEntityPredicate, TridentEntityPredicate |
| `common.command` | 3 | both | planned | engine extension point (M5) | M5 engine extension: custom entity selector types and suggestion contexts; selectors are parsed by pumpkin-command. Types: CommandSourceSuggestionContext, EntitySelectorManager, IEntitySelectorType |
| `common.crafting` | 13 | both | planned | engine extension point (M5) | M5 engine extension: custom ingredient types; the recipe loader reads vanilla ingredients only. Types: BlockTagIngredient, CompoundIngredient, CustomDisplayIngredient, DataComponentIngredient, DifferenceIngredient, ICustomIngredient, IRecipeContainer, IngredientCodecs, ... |
| `common.damagesource` | 5 | both | planned | `living::DamageContainer` (`pumpkin_core::plugin::api::events::living`), carried by `EntityDamageEvent`, `LivingDamageEventPre` and `LivingDamageEventPost` | landed: `DamageContainer`, `Reduction` and `IReductionFunction` (a closure `Fn(&DamageContainer, f32) -> f32`, added with `add_modifier` in the incoming event); the host passes the container through `LivingEntity::damage_with_context` and `actually_hurt` (the armor, enchantment, mob effect, innate resistance, invulnerability and absorption reductions run the functions, and the new damage, the post attack invulnerability ticks and the side effects apply); tests per reduction kind in `crates/pumpkin-core/tests/damage_container.rs` and the unit tests of `damage_container.rs`. M5 engine extension: `IScalingFunction` and `IDeathMessageProvider` belong to custom `DamageScaling` and `DeathMessageType` values, and the damage type enums of Pumpkin are generated and fixed; the default behaviour is the player damage path and the combat tracker. Types: DamageContainer, DamageContainer.Reduction, IDeathMessageProvider, IReductionFunction, IScalingFunction |
| `common.data` | 17 | both | not supported | - | data generation providers; ported mods ship the generated files. Types: BlockTagsProvider, ConditionalLootTableSubProviderContext, DataMapProvider, DataMapProvider.AdvancedBuilder, DataMapProvider.Builder, DatapackBuiltinEntriesProvider, GeneratingOverlayMetadataSection, ... |
| `common.data.fixes` | 1 | both | not supported | - | internal DataFixer additions. Types: NeoForgeEntityLegacyAttributesFix |
| `common.data.internal` | 17 | both | not supported | - | internal NeoForge data generation. Types: NeoForgeAdvancementProvider, NeoForgeBiomeTagsProvider, NeoForgeBlockItemTagsProvider, NeoForgeBlockTagsProvider, NeoForgeDamageTypeTagsProvider, NeoForgeDataMapsProvider, NeoForgeEnchantmentTagsProvider, NeoForgeEntityTypeTagsProvider, ... |
| `common.enums` | 1 | both | not supported | - | bubble column direction for IBlockExtension; follows that interface. Types: BubbleColumnDirection |
| `common.ticket` | 5 | both | planned | engine extension point (M5) | M5 engine extension: per-mod chunk tickets; not exposed by the pumpkin-world chunk system. Types: AABBTicket, ChunkTicketManager, ITicketGetter, ITicketManager, SimpleTicket |
| `common.tooltip` | 3 | both | not supported | - | tooltip display only. Types: ItemTooltipHandler, TooltipAppender, TooltipLocation |
| `common.util` | 45 | both | not supported | - | Java helpers (Lazy, maps, codecs, FakePlayer); Rust std covers the helpers, Pumpkin has no fake players. Types: AttributeTooltipContext, AttributeUtil, BlockRelocability, BlockRelocability.Multiblock, BlockRelocability.No, BlockRelocability.Yes, BlockSnapshot, CenterChunkPosComparator, ... |
| `common.util.flag` | 1 | both | not supported | - | mod feature flags stay excluded. Types: FeatureFlagLoader |
| `common.util.strategy` | 2 | both | not supported | - | Java hash strategies. Types: BasicStrategy, IdentityStrategy |
| `common.world` | 35 | both | planned | engine extension point (M5) | M5 engine extension: biome and structure modifiers and their builders; Pumpkin worldgen is Rust code. Types: AuxiliaryLightManager, BiomeGenerationSettingsBuilder, BiomeModifier, BiomeModifier.Phase, BiomeModifiers, BiomeModifiers.AddCarversBiomeModifier, BiomeModifiers.AddFeaturesBiomeModifier, BiomeModifiers.AddSpawnCostsBiomeModifier, ... |
| `common.world.chunk` | 7 | both | planned | engine extension point (M5) | M5 engine extension: forced chunk tickets per mod. Types: ForcedChunkManager, ForcedChunkManager.OwnedChunks, ForcedChunkManager.TicketTracker, LoadingValidationCallback, TicketController, TicketHelper, TicketSet |
| `common.world.poi` | 2 | both | supported | `ExtendPoiTypesEvent` (`NativeMod::extend_poi_types`) over the POI storage (pumpkin-world `poi/mod.rs`) | `PoiTypeExtender` fires `ExtendPoiTypesEvent`, and `PoiStateSet` is its internal set of block states; the event row has the gap of a part of the states; tests `the_poi_storage_records_the_mod_poi` (`crates/ironpumpkin-mods/tests/registration_events.rs`), `a_block_joins_one_poi_type_only` and `a_block_of_a_poi_type_without_a_profession_joins_no_other_one` (`registration.rs`). Types: PoiStateSet, PoiTypeExtender |
| `data.event` | 5 | both | not supported | - | data generation. Types: DataGeneratorConfig, GatherDataEvent.GatherDataEventGenerator, PackGatherer, PackGatherer.FactoryWithRegistries, PackGatherer.WithRegistries |
| `data.loading` | 3 | both | not supported | - | data generation. Types: DatagenModLoader, ModIdAwarePackOutput, RegistryPackGatherer |
| `entity` | 2 | both | planned | `EntityBase::write_spawn_data` and `neoforge:advanced_add_entity` | landed: `IEntityWithComplexSpawn` (the server writes the spawn data; the NeoForge client reads it); tests in the `neoforge:advanced_add_entity` row. M5 engine extension: `PartEntity`. Pumpkin has a part entity already: `EnderDragonPart` (`entity/boss/ender_dragon.rs`) forwards its damage to the dragon and the dragon reserves 8 entity ids for its parts. The missing piece is a world call that adds an entity with no spawn packet to the entity lookup and the collision queries: the parts never join the world (the `add_entity_silent` call in `EnderDragonEntity::new` is a TODO), so no tracker, id lookup or hit query reaches a part. Types: IEntityWithComplexSpawn, PartEntity |
| `fluids` | 16 | both | planned | engine extension point (M5) | M5 engine extension: FluidStack and mod fluids; Pumpkin fluids are the generated vanilla set. Types: BaseFlowingFluid, CauldronFluidContent, DripstoneDripInfo, ExtendedFluidProperties, ExtendedFluidProperties.Builder, FluidInstance, FluidInteractionRegistry, FluidInteractionRegistry.FluidInteraction, ... |
| `fluids.crafting` | 10 | both | planned | engine extension point (M5) | M5 engine extension: fluid ingredients. Types: CompoundFluidIngredient, CustomDisplayFluidIngredient, DataComponentFluidIngredient, DifferenceFluidIngredient, FluidIngredient, FluidIngredientCodecs, FluidIngredientType, IntersectionFluidIngredient, ... |
| `fluids.crafting.display` | 5 | both | not supported | - | fluid slot displays for recipe viewers. Types: FluidSlotDisplay, FluidStackContentsFactory, FluidStackSlotDisplay, FluidTagSlotDisplay, ForFluidStacks |
| `gametest` | 2 | both | not supported | - | game test framework. Types: BlockPosValueConverter, GameTestHooks |
| `internal` | 9 | both | not supported | - | internal. Types: BrandingControl, CommonModLoader, DataComponentModifiers, LogoFileWarningsHandler, NeoForgeBindings, NeoForgeProxy, NeoForgeVersionCheck, NonExhaustiveEnum, ... |
| `junit` | 1 | both | not supported | - | test bootstrap. Types: JUnitMain |
| `logging` | 3 | both | not supported | - | internal crash report and packet dump helpers. Types: CrashReportExtender, PacketDump, ThreadInfoUtil |
| `mixins` | 2 | both | not supported | - | internal. Types: BlockEntityTypeAccessor, MappedRegistryAccessor |
| `model.data` | 4 | both | not supported | - | model data for client rendering. Types: ModelData, ModelData.Builder, ModelDataManager, ModelProperty |
| `resource` | 10 | both | supported | `AddServerReloadListenersEvent` (`add_listener`, `add_dependency`) | `ReloadListenerSort` is the dependency sort of `add_dependency`, with the error on a cycle; `NeoForgeReloadListeners` names listeners of NeoForge data (loot modifiers, data maps, recipe priorities, creative tabs) that IronPumpkin loads in host code, so no key exists to depend on and every mod listener runs after them, in registration order; `ListenerKey` and `ContextAwareReloadListener` are the key and the context of a listener of a Java mod; `EmptyPackResources`, `JarContentsPackResources` and `ResourcePackLoader` read the packs of mod jars, which a native mod does not have (data packs come from `include_data_pack`); tests `add_server_reload_listeners_event_runs_the_listeners_in_order`, `a_cycle_of_reload_listener_dependencies_fails_the_sort`. Types: ContextAwareReloadListener, EmptyPackResources, EmptyPackResources.EmptyResourcesSupplier, JarContentsPackResources, JarContentsPackResources.JarContentsResourcesSupplier, ListenerKey, NeoForgeReloadListeners, ReloadListenerSort, ... |
| `server` | 2 | both | not supported | - | internal server lifecycle hooks. Types: LanguageHook, ServerLifecycleHooks |
| `server.command` | 4 | both | not supported | - | the `/neoforge` command tree. Types: CommandHelper, CommandUtils, ModIdArgument, NeoForgeCommand |
| `server.command.generation` | 5 | both | not supported | - | chunk pre-generation command. Types: CoarseOnionIterator, GenerationBar, GenerationTask, GenerationTask.Listener, OnionIterator |
| `server.console` | 1 | both | not supported | - | NeoForge console. Types: TerminalHandler |
| `server.dedicated` | 1 | both | not supported | - | NeoForge dedicated server hooks. Types: DedicatedLanServerPinger |
| `server.jsonrpc` | 5 | both | not supported | - | internal NeoForge methods for the management JSON-RPC server. Types: IMinecraftApiExtension, ModRecord, NeoForgeRpcMethods, NeoForgeSchemas, RegistryInfo |
| `server.loading` | 1 | both | not supported | - | server mod loading. Types: ServerModLoader |
| `server.permission` | 1 | both | supported | `Context::player_has_permission` (API) | PermissionAPI.getPermission. Types: PermissionAPI |
| `server.permission.exceptions` | 1 | both | not supported | - | permission handler errors. Types: UnregisteredPermissionException |
| `server.permission.handler` | 5 | both | not supported | - | custom permission handlers; Pumpkin has one permission manager. Types: DefaultPermissionHandler, IPermissionHandler, IPermissionHandlerFactory, IPermissionSetSupplierExtension, NeoPermissionProviderCheck |
| `server.permission.nodes` | 6 | both | supported | `ironpumpkin_mods::permissions` (`PermissionNode`, `PermissionApi`) over the permission manager of Pumpkin | `PermissionType` and `PermissionTypes` are the value types `bool`, `i32`, `String` and `TextComponent`; `PermissionNode` has the default resolver, the dynamic keys and `set_information`; a boolean node reads an attachment or a wildcard grant of the manager before the resolver; `PermissionApi::register` adds the node to the manager as `modid:path` and `get_permission` and `get_offline_permission` resolve it; gap: a wildcard that denies a node does not win over the resolver, and an integer, string or component node never reads the manager; tests in `permissions.rs` (`a_boolean_node_takes_its_default_resolver`, `an_integer_a_string_and_a_component_node_take_their_default_resolver`, `the_resolver_of_a_node_reads_the_dynamic_contexts`, `an_attachment_of_the_player_wins_over_the_default_of_a_boolean_node`, `a_wildcard_grant_wins_over_the_default_of_a_boolean_node`); an online player goes through `Player::has_permission`, so the permission level of the player and `PlayerPermissionCheckEvent` count, and a denial of that event wins over an attachment that grants the node, tests `a_denial_of_the_permission_check_event_wins_over_a_granting_attachment` and `an_online_check_reads_the_permission_check_event_and_the_level_of_the_player` (`crates/ironpumpkin-mods/tests/permissions_online.rs`); `PermissionApi::of` gives every mod of a server one registry, so a node of one mod resolves through another and a duplicate across mods (the same name and type) is an error, as a node of the same name and another type is another node, tests `the_mods_of_a_server_share_one_registry_of_nodes` and `a_node_of_the_same_name_and_another_type_is_another_node`. Types: PermissionDynamicContext, PermissionDynamicContextKey, PermissionNode, PermissionNode.PermissionResolver, PermissionType, PermissionTypes |
| `server.timings` | 2 | both | not supported | - | NeoForge tick timing statistics. Types: ObjectTimings, TimeTracker |
| `transfer` | 13 | both | planned | `ironpumpkin_mods::transfer` | landed: `ResourceHandler` (indexed `insert_at` and `extract_at`), `CombinedResourceHandler`, `ResourceStacksResourceHandler`, `is_full` (`ResourceHandlerUtil.isFull`), `DelegatingResourceHandler`, `EmptyResourceHandler`, `InfiniteResourceHandler`, `RangedResourceHandler` and `VoidingResourceHandler` (`transfer::handlers`, unit tests of each), and the other `ResourceHandlerUtil` functions in `transfer::util` (`is_empty`, `is_valid`, `get_redstone_signal_from_resource_handler`, `insert_stacking`, `extract_first`, `move_resources`, `move_stacking`, `move_first`, `move_first_stacking`, `contains`, `index_of`, `find_extractable_resource`, a unit test each); planned: the item access resource handler. `IndexModifier` is a callback of the stacks handler that `with_on_contents_changed` covers. Types: CombinedResourceHandler, DelegatingResourceHandler, EmptyResourceHandler, IndexModifier, InfiniteResourceHandler, ItemAccessResourceHandler, RangedResourceHandler, ResourceHandler, ... |
| `transfer.access` | 2 | both | planned | `ironpumpkin_mods::transfer::ItemAccess` | landed: `ItemAccess` and `StackItemAccess` (`ItemAccess.forStack`); planned: the player, handler and one-by-one accesses, which need the player inventory and hand handlers. Types: HandlerItemAccess, ItemAccess |
| `transfer.energy` | 9 | both | planned | `ironpumpkin_mods::transfer::EnergyHandler` | landed: `EnergyHandler`, `SimpleEnergyHandler`, `DelegatingEnergyHandler`, `EmptyEnergyHandler`, `InfiniteEnergyHandler`, `LimitingEnergyHandler`, `VoidingEnergyHandler` and the functions of `EnergyHandlerUtil` (`transfer::energy::{is_full, get_redstone_signal_from_energy_handler, move_energy}`), a unit test each in `transfer/energy.rs`; planned: the item access energy handler; no vanilla energy providers. Types: DelegatingEnergyHandler, EmptyEnergyHandler, EnergyHandler, EnergyHandlerUtil, InfiniteEnergyHandler, ItemAccessEnergyHandler, LimitingEnergyHandler, SimpleEnergyHandler, ... |
| `transfer.fluid` | 7 | both | planned | `ironpumpkin_mods::transfer::FluidResource` | landed: `FluidResource` (Pumpkin fluids have no components), `FluidStacksResourceHandler`, `BUCKET_VOLUME`; mod-layer work, planned: `BucketResourceHandler` (a bucket holds a fixed 1000 mB and needs only an item access resource handler and a table from bucket item to fluid), `CauldronWrapper` (a cauldron level is a block state, and `World::get_block_state` and `set_block_state` are synchronous; only the table of cauldron fluid content is missing), `FluidUtil` and `ItemAccessFluidHandler`; M5 engine extension: `DispenseFluidContainer`, because `DispenserBlock::dispense` picks its behaviour with a fixed chain of item checks, so a mod cannot add a behaviour. Types: BucketResourceHandler, CauldronWrapper, DispenseFluidContainer, FluidResource, FluidStacksResourceHandler, FluidUtil, ItemAccessFluidHandler |
| `transfer.item` | 16 | both | planned | `ironpumpkin_mods::transfer` over `Inventory` (pumpkin-inventory) | landed: `ItemResource`, `ItemStacksResourceHandler`, `VanillaContainerWrapper` (`transfer::inventory::InventoryWrapper`), `WorldlyContainerWrapper` (`SidedInventoryWrapper`), `ItemUtil.insertItemReturnRemaining`, `VanillaInventoryCodeHooks` for hoppers and droppers; planned: the bundle, composter, player inventory, equipment and item access handlers. Types: BundleItemHandler, CarriedSlotWrapper, ComposterWrapper, ContainerOrHandler, ItemAccessItemHandler, ItemResource, ItemStackResourceHandler, ItemStacksResourceHandler, ... |
| `transfer.resource` | 4 | both | planned | `ironpumpkin_mods::transfer::{Resource, ResourceStack}` | landed: `Resource`, `ResourceStack`; planned for `ItemResource`: `DataComponentHolderResource` (`ItemResource` wraps an `ItemStack`, whose patch has `get_data_component`, `set_data_component`, `has_data_component` and `remove_data_component` in `pumpkin-data/src/item_stack/mod.rs`) and `RegisteredResource` (`item()` and `is()` give the registry entry); `FluidResource` stays a gap, because a Pumpkin fluid has no components. Types: DataComponentHolderResource, RegisteredResource, Resource, ResourceStack |
| `transfer.transaction` | 5 | both | supported | `ironpumpkin_mods::transfer::{Transaction, TransactionContext, Journal, SnapshotJournal, RootCommitJournal, Lifecycle}` | one root per thread; `Transaction` is `!Send` and a nested one borrows its parent; a journal belongs to the first root that touched it until that root closes; callbacks are panic safe; tests in `transfer::transaction`. Types: RootCommitJournal, SnapshotJournal, Transaction, Transaction.Lifecycle, TransactionContext |
| `world.inventory` | 1 | both | supported | `ironpumpkin_mods::menus::StackCopyInventory` as the `SlotSource::Container` of a `SlotDefinition` (menus of #154) | an inventory of one slot over a getter and a setter closure: a read returns a copy and each write goes through the setter, which is `StackCopySlot.getStackCopy` and `setStackCopy`; the `cachedReturnedStack` and `setChanged` logic has no counterpart, because a Pumpkin inventory writes each change with `set_stack`; tests `a_read_returns_a_copy_of_the_stack_of_the_callback`, `a_write_goes_through_the_setter`, `a_split_takes_a_part_and_writes_the_rest`, `a_remove_and_a_clear_empty_the_stack_of_the_callback` (`menus/stack_copy.rs`). Types: StackCopySlot |

#### Types in the root `common` package

| Type | Kind | Side | Status | Pumpkin concept | Reason |
|:--|:--|:--|:--|:--|:--|
| `BooleanAttribute` | class, 3 public methods | both | supported | `entity_attributes::AttributeBuilder::boolean`, `AttributeRange::Boolean` | `sanitizeValue` as in `NeoForge`; the tooltip methods are display only; tests `ranged_and_boolean_attributes_sanitize_like_neoforge`, `creative_flight_lets_a_survival_player_fly` |
| `CommonHooks` | class, 97 public methods | both | not supported | - | internal hook class called from patches |
| `CommonHooks.BiomeCallbackFunction` | interface, 1 public method | both | not supported | - | internal hook class called from patches |
| `CreativeModeTabRegistry` | class, 5 public methods | both | not supported | - | creative tabs are client UI |
| `DataMapHooks` | class, 6 public methods | both | not supported | - | internal hook class called from patches |
| `FarmlandWaterManager` | class, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: water sources for farmland outside the vanilla range; no Pumpkin hook |
| `IMinecartCollisionHandler` | interface, 4 public methods | both | planned | engine extension point (M5) | M5 engine extension: custom minecart collision; no Pumpkin hook |
| `IOUtilities` | class, 4 public methods | both | not supported | - | Java file helpers |
| `IOUtilities.WriteCallback` | interface, 1 public method | both | not supported | - | Java file helpers |
| `IShearable` | interface, 3 public methods | both | planned | shears and the `Shearable` trait of the mobs | M5 engine extension: NeoForge calls `isShearable` and `onSheared` of any block or entity from the shears item; Pumpkin shears vanilla mobs through the `Shearable` trait of each mob, and a mod block has no hook |
| `ItemAbilities` | 20 constants | both | planned | engine extension point (M5) | M5 engine extension: item abilities (tool actions); no Pumpkin equivalent |
| `ItemAbility` | class, 4 public methods | both | planned | engine extension point (M5) | M5 engine extension: item abilities (tool actions); no Pumpkin equivalent |
| `LenientUnboundedMapCodec` | class, 8 public methods | both | not supported | - | Java codec helper |
| `ModConfigSpec` | class, 15 public methods | both | supported | `ConfigSpec` | see the config section; tests `the_default_file_is_modid_type_toml_in_the_config_folder`, `an_out_of_range_value_is_clamped_and_the_file_rewritten` and `set_and_save_write_the_key_under_its_section` |
| `MonsterRoomHooks` | class, 2 public methods | both | not supported | - | internal hook class called from patches |
| `MutableDataComponentHolder` | interface, 14 public methods | both | supported | `ItemStack::{get_data_component, set_data_component, remove_data_component, has_data_component}` for vanilla components; `data_components::DataComponentType::{get, set, remove, has}` for mod components | the holder of NeoForge is the item stack; `update`, `copyFrom`, `applyComponents` and `applyComponentsAndValidate` are not provided, a port reads and then writes; tests `a_component_is_set_read_and_removed_over_the_default_of_the_item` (`pumpkin-data`), `a_mod_component_on_an_item_survives_a_save_and_reaches_a_synced_client` |
| `NeoForge` | class, 0 public methods | both | supported | `ModInit::register_event` (`NeoForge.EVENT_BUS`) | the class has one constant, the game bus; handlers register through `ModInit::register_event` and `register_parent_event`; tests `priority_order`, `blocking_before_non_blocking`, `receive_canceled`, `handler_on_a_parent` (`crates/pumpkin-core/tests/neoforge_event_bus.rs`) |
| `NeoForgeBuildType` | enum, 0 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `NeoForgeEventHandler` | class, 11 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `NeoForgeMod` | class, 12 public methods | both | not supported | - | NeoForge own mod class; its registered entries are in the registry tables |
| `OnlyInWarningsHandler` | class, 0 public methods | both | not supported | - | internal (`@ApiStatus.Internal`) |
| `PercentageAttribute` | class, 1 public method | both | supported | `entity_attributes::AttributeBuilder::ranged` | a ranged attribute; the percentage format is display only; tests `ranged_and_boolean_attributes_sanitize_like_neoforge`, `swim_speed_scales_the_swim_speed_of_a_mob_in_water` |
| `SoundAction` | class, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: fluid sound actions of the NeoForge fluid API |
| `SoundActions` | 3 constants | both | planned | engine extension point (M5) | M5 engine extension: fluid sound actions of the NeoForge fluid API |
| `SpecialPlantable` | interface, 3 public methods | both | planned | engine extension point (M5) | M5 engine extension: custom plantable items for villagers and dispensers; no Pumpkin hook |
| `Tags` | class, 0 public methods | both | supported | tag names: `registry::is_in_tag`, `registry::tag_entries` over the generated `c:` and `neoforge:` tags | holder rule: all 11 nested classes are supported; tag names resolve through `registry::is_in_tag` and `registry::tag_entries`, test `tag_lookups_answer_for_generated_and_mod_tags`; ids of the generated tags are checked by `crates/pumpkin-data/tests/neoforge_tags.rs` |
| `Tags.Biomes` | 94 constants, 94 tag ids (94 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; `c:primary_wood_type/poplar` copied from the NeoForge 26.3.x generated tags |
| `Tags.BlockItems` | 130 constants, 129 tag ids (129 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present, each as a block tag and an item tag |
| `Tags.Blocks` | 9 constants, 9 tag ids (4 `c:`, 5 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; `neoforge:` content copied from the NeoForge 26.3.x generated tags; `needs_wood_tool`, `needs_gold_tool` and `needs_netherite_tool` are empty as in NeoForge and no NeoForge code reads them (the tier-to-tag switch in `CommonHooks` is commented out); Pumpkin reads `neoforge:villager_farmlands` in the farmer harvest behaviour and `neoforge:enderman_place_on_blacklist` in `PlaceBlockGoal`; 1 constant is built another way (for example `DyeColor.getTag()`), not checked |
| `Tags.DamageTypes` | 7 constants, 7 tag ids (0 `c:`, 7 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; content copied from the NeoForge 26.3.x generated tags; `neoforge:poison` is a NeoForge damage type that Pumpkin does not have, so `neoforge:is_poison` has no id; NeoForge reads `no_flinch` only on the client; Pumpkin has no reader of the other tags |
| `Tags.Enchantments` | 7 constants, 7 tag ids (7 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present |
| `Tags.EntityTypes` | 6 constants, 6 tag ids (6 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present |
| `Tags.Fluids` | 15 constants, 15 tag ids (13 `c:`, 2 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; content copied from the NeoForge 26.4.x generated tags; `c:lighter_than_air` is empty as in NeoForge; Pumpkin reads none of the two `neoforge:` tags |
| `Tags.Items` | 147 constants, 146 tag ids (142 `c:`, 4 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; content copied from the NeoForge 26.3.x generated tags; NeoForge code reads the bow and crossbow tags in the mob item checks and does not read `enchanting_fuels`; the vanilla preferred weapon tags, which Pumpkin mobs read, reference the usable tags as in NeoForge; 18 constants are built another way (for example `DyeColor.getTag()`), not checked |
| `Tags.Potions` | 1 constants, 1 tag ids (1 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present |
| `Tags.Structures` | 2 constants, 2 tag ids (2 `c:`, 0 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present |
| `Tags.WorldClocks` | 2 constants, 2 tag ids (0 `c:`, 2 `neoforge:`) | both | supported | conventional tags in pumpkin-data (`generated/tag.rs`, from `assets/conventional_tags`) | all ids present; both tags are empty as in NeoForge main (only the NeoForge test mod fills them); Pumpkin has no pause command or advance time rule check that reads them |
| `TranslatableEnum` | interface, 1 public method | both | not supported | - | client display names |
| `UsernameCache` | class, 3 public methods | both | not supported | - | NeoForge username cache file; Pumpkin keeps its own user cache (`server.data.user_cache`) |

## Removed members with demand

NeoForge 26.4.1 does not have these members, and no row carries their demand. **Mods** is the demand in the scan of the 21.1 jars (`modpack-usage.md`).

| Removed member | Mods | Reason |
|:--|--:|:--|
| `IContainerFactory` | 84 | replaced by `ExtendedMenuSupplier`, whose mapping row carries the demand |
| `IPlayerExtension#openMenu` | 84 | a menu opens through the vanilla `openMenu`, and the extra data comes only from `IMenuProviderExtension#writeClientSideData`, a member with its own demand |
| `IHolderExtension#getKey` | 68 | a mod reads the key of a holder through vanilla `Holder#unwrapKey` |
| `IFluidExtension#getFluidType`, `IFluidStateExtension#getFluidType` | 44, 13 | `FluidType` is removed; the fluid properties are on `Fluid.Properties` and `ExtendedFluidProperties` |
| `neoforge:fluid_type` | 16 | `FluidType` is removed; a mod registers only the `fluid`, with its properties |
| `DeferredRegister#makeRegistry`, `DeferredRegister#getRegistry` | 12, 3 | a mod creates a registry with `NewRegistryEvent#create` and `RegistryBuilder`, which have their own rows |
| `IItemExtension#getEquipmentSlot`, `IItemStackExtension#getEquipmentSlot` | 7, 4 | the vanilla component `minecraft:equippable` gives the slot |
| `GameData` | 6 | internal registry code of NeoForge that the version does not have |
| `IFluidExtension#canConvertToSource`, `IFluidStateExtension#canConvertToSource` | 3, 1 | a mod fluid overrides the vanilla `FlowingFluid#canConvertToSource` |
| `IBlockExtension#getWeakChanges`, `IBlockStateExtension#getWeakChanges` | 2, 2 | `handlesAnalogSignal` asks one question for direct and indirect changes (`indirect`) |
| `IFluidExtension#getExplosionResistance`, `IFluidStateExtension#getExplosionResistance` | 1, 2 | a mod fluid overrides the vanilla `Fluid#getExplosionResistance` |
| `IEntityExtension#revive` | 1 | removed with no replacement in the extension interfaces |
