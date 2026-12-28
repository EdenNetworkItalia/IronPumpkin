//! Host side of the interface `neoforge-events`: registration by name, and the data of an event as
//! free functions on the published `event` resource.

use std::sync::Arc;

use pumpkin_core::plugin::{
    Payload,
    api::events::network::PlayerNegotiationEvent,
    block::{BlockBreakEvent, BlockMultiPlaceEvent, BlockPlaceEvent},
    enchantment::{
        EnchantedBlockLootEvent, EnchantedEntityLootEvent, GetEnchantmentLevelEvent,
        PlayerEnchantItemEvent,
    },
    inventory::{
        ItemAttributeModifierEvent, ItemStackedOnOtherEvent, PlayerBrewedPotionEvent,
        grindstone_take::GrindstoneEventOnTakeItem, potion_brew_post::PotionBrewEventPost,
    },
    level::{
        BlockEventBlockToolModificationEvent, BlockEventEntityPlaceEvent,
        BlockEventFarmlandTrampleEvent, ChunkWatchEventUnWatch, CreateFluidSourceEvent,
        CropGrowEventPost, CropGrowEventPre, EndermanAngerEvent, EntityEventEnteringSection,
        EntityEventEntityConstructing, EntityInvulnerabilityCheckEvent, EntityLeaveLevelEvent,
        EntityMobGriefingEvent, EntityStruckByLightningEvent,
        EntityTeleportEventSpreadPlayersCommand, EntityTickEventPost, EntityTickEventPre,
        ExplosionEventDetonate, ExplosionEventStart, ExplosionKnockbackEvent, GameRuleChangedEvent,
        LevelEventCreateSpawnPosition, LevelEventPotentialSpawns, MobDespawnEvent,
        MobSpawnEventPositionCheck, MobSpawnEventSpawnPlacementCheck, MobSplitEvent,
        NoteBlockEventChange, PistonEventPost, PlayerTickEventPost, PlayerTickEventPre,
        ProjectileImpactEvent, SpawnClusterSizeEvent, XpOrbTargetingEvent,
    },
    living::{
        CanContinueSleepingEvent, EffectParticleModificationEvent, LivingConversionEventPost,
        LivingDamageEventPost, LivingDamageEventPre, LivingDestroyBlockEvent, LivingDropsEvent,
        LivingDrownEvent, LivingEntityUseItemEventStart, LivingEntityUseItemEventStop,
        LivingEntityUseItemEventTick, LivingEquipmentChangeEvent, LivingEventLivingJumpEvent,
        LivingEventLivingVisibilityEvent, LivingExperienceDropEvent, LivingFallEvent,
        LivingGetProjectileEvent, LivingKnockBackEvent, LivingShieldBlockEvent,
        MobEffectEventApplicable,
    },
    player::{
        AdvancementEventAdvancementProgressEvent, AnvilCraftEventPost, AnvilCraftEventPre,
        ArrowLooseEvent, ArrowNockEvent, ClientInformationUpdatedEvent, CriticalHitEvent,
        ItemEntityPickupEventPost, ItemEntityPickupEventPre, PermissionsChangedEvent,
        PlayerEventBreakSpeed, PlayerEventClone, PlayerEventHarvestCheck, PlayerEventLoadFromFile,
        PlayerEventNameFormat, PlayerEventSaveToFile, PlayerEventStartTracking,
        PlayerEventStopTracking, PlayerEventTabListNameFormat, PlayerFlyableFallEvent,
        PlayerSwitchHotbarSlotEventPost, PlayerXpEventPickupXp, SweepAttackEvent,
        TradeWithVillagerEvent, player_interact_event::PlayerInteractEvent,
        use_item_on_block::UseItemOnBlockEvent,
    },
    server::{
        CommandEvent, GameShuttingDownEvent, LootTableLoadEvent, OnDatapackSyncEvent,
        TagsUpdatedEventServerDataLoad, config_custom_payload::ConfigCustomPayloadEvent,
    },
    world::{
        ChunkLoad, LevelTickEventPost, LevelTickEventPre, PlayLevelSoundEventAtEntity,
        PlayLevelSoundEventAtPosition,
    },
};
use pumpkin_data::item_stack::ItemStack as CoreItemStack;
use pumpkin_plugin_host::context::Context;
use tokio::sync::Mutex;
use wasmtime::component::Resource;

use super::{
    EventExtension, PluginHostState, ToFromWasmEvent, WasmEvent, get_event_inner,
    neoforge_support::add_item_stack, set_event_inner,
};
use crate::pumpkin::plugin::{
    context::Context as WitContext,
    event::EventPriority,
    item_stack::ItemStack,
    neoforge_events::{
        BlockBreakDetails, BlockMultiPlaceDetails, BlockPlaceDetails, ChunkLoadDetails,
        CloneInventorySlot, Host, PlayerCloneSnapshot, PlayerInteractDetails,
    },
    world::Entity,
};

macro_rules! neoforge_events {
    (
        events { $($event:ident $(=> $getter:ident, $setter:ident)?;)* }
        details { $($payload:ident, $record:ident, $read:ident $(, $write:ident)?;)* }
    ) => {
        /// The name of an event of this interface, `None` for any other name.
        #[must_use]
        pub fn neoforge_event_name(name: &str) -> Option<&'static str> {
            [$(<$event>::get_name_static()),*]
                .into_iter()
                .find(|known| *known == name)
        }

        impl Host for PluginHostState {
            fn register_event(
                &mut self,
                context: Resource<WitContext>,
                handler_id: u32,
                name: String,
                event_priority: EventPriority,
                blocking: bool,
            ) -> wasmtime::Result<Result<(), String>> {
                let Some(event) = neoforge_event_name(&name) else {
                    return Ok(Err(format!("unknown event {name}")));
                };
                Context(self.get(&context)?.clone())
                    .register_event(handler_id, event, event_priority.into(), blocking)
                    .map_err(wasmtime::Error::msg)?;
                Ok(Ok(()))
            }

            $($(
                fn $getter(
                    &mut self,
                    event: Resource<WasmEvent>,
                ) -> wasmtime::Result<Result<<$event as ToFromWasmEvent>::Wit, ()>> {
                    get_event_inner(self, &event, <$event>::to_wasm_event)
                }

                fn $setter(
                    &mut self,
                    event: Resource<WasmEvent>,
                    data: <$event as ToFromWasmEvent>::Wit,
                ) -> wasmtime::Result<Result<(), ()>> {
                    set_event_inner(self, &event, data, <$event>::apply_wasm_event)
                }
            )?)*

            $(
                fn $read(
                    &mut self,
                    event: Resource<WasmEvent>,
                ) -> wasmtime::Result<Result<$record, ()>> {
                    get_event_inner(
                        self,
                        &event,
                        <$payload as EventExtension<$record>>::to_wasm_extension,
                    )
                }

                $(
                    fn $write(
                        &mut self,
                        event: Resource<WasmEvent>,
                        data: $record,
                    ) -> wasmtime::Result<Result<(), ()>> {
                        set_event_inner(
                            self,
                            &event,
                            data,
                            <$payload as EventExtension<$record>>::apply_wasm_extension,
                        )
                    }
                )?
            )*

            fn take_item_entity(
                &mut self,
                entity: Resource<Entity>,
            ) -> wasmtime::Result<Option<Resource<ItemStack>>> {
                let entity = self.get(&entity)?.clone();
                // The handle comes first: a full table must not cost the item.
                let handle: Resource<ItemStack> =
                    self.add(Arc::new(Mutex::new(CoreItemStack::EMPTY.clone())))?;
                let Some(stack) = pumpkin_plugin_host::item_entity::take_item_entity(&entity)
                else {
                    self.drop(handle)?;
                    return Ok(None);
                };
                *self.get_mut(&handle)? = Arc::new(Mutex::new(stack));
                Ok(Some(handle))
            }

            fn player_event_clone_original_state(
                &mut self,
                event: Resource<WasmEvent>,
            ) -> wasmtime::Result<Result<PlayerCloneSnapshot, ()>> {
                get_event_inner(self, &event, clone_snapshot)
            }
        }
    };
}

neoforge_events! {
    events {
        ConfigCustomPayloadEvent => get_config_custom_payload, set_config_custom_payload;
        EntityLeaveLevelEvent => get_entity_leave_level, set_entity_leave_level;
        EntityMobGriefingEvent => get_entity_mob_griefing, set_entity_mob_griefing;
        EntityStruckByLightningEvent => get_entity_struck_by_lightning, set_entity_struck_by_lightning;
        EntityTeleportEventSpreadPlayersCommand => get_entity_teleport_event_spread_players_command, set_entity_teleport_event_spread_players_command;
        ProjectileImpactEvent => get_projectile_impact, set_projectile_impact;
        EndermanAngerEvent => get_enderman_anger, set_enderman_anger;
        MobDespawnEvent => get_mob_despawn, set_mob_despawn;
        MobSpawnEventPositionCheck => get_mob_spawn_event_position_check, set_mob_spawn_event_position_check;
        MobSpawnEventSpawnPlacementCheck => get_mob_spawn_event_spawn_placement_check, set_mob_spawn_event_spawn_placement_check;
        MobSplitEvent => get_mob_split, set_mob_split;
        SpawnClusterSizeEvent => get_spawn_cluster_size, set_spawn_cluster_size;
        EntityInvulnerabilityCheckEvent => get_entity_invulnerability_check, set_entity_invulnerability_check;
        UseItemOnBlockEvent => get_use_item_on_block, set_use_item_on_block;
        BlockEventEntityPlaceEvent => get_block_event_entity_place, set_block_event_entity_place;
        BlockEventBlockToolModificationEvent => get_block_event_block_tool_modification, set_block_event_block_tool_modification;
        CropGrowEventPost => get_crop_grow_event_post, set_crop_grow_event_post;
        CreateFluidSourceEvent => get_create_fluid_source, set_create_fluid_source;
        NoteBlockEventChange => get_note_block_event_change, set_note_block_event_change;
        PistonEventPost => get_piston_event_post, set_piston_event_post;
        ExplosionEventDetonate => get_explosion_event_detonate, set_explosion_event_detonate;
        ExplosionKnockbackEvent => get_explosion_knockback, set_explosion_knockback;
        ChunkWatchEventUnWatch => get_chunk_watch_event_un_watch, set_chunk_watch_event_un_watch;
        GameRuleChangedEvent => get_game_rule_changed, set_game_rule_changed;
        LevelEventPotentialSpawns => get_level_event_potential_spawns, set_level_event_potential_spawns;
        EntityTickEventPre => get_entity_tick_event_pre, set_entity_tick_event_pre;
        EntityTickEventPost => get_entity_tick_event_post, set_entity_tick_event_post;
        PlayerTickEventPre => get_player_tick_event_pre, set_player_tick_event_pre;
        PlayerTickEventPost => get_player_tick_event_post, set_player_tick_event_post;
        LivingDamageEventPre => get_living_damage_event_pre, set_living_damage_event_pre;
        LivingDamageEventPost => get_living_damage_event_post, set_living_damage_event_post;
        LivingEntityUseItemEventStart => get_living_entity_use_item_event_start, set_living_entity_use_item_event_start;
        LivingEntityUseItemEventTick => get_living_entity_use_item_event_tick, set_living_entity_use_item_event_tick;
        LivingEntityUseItemEventStop => get_living_entity_use_item_event_stop, set_living_entity_use_item_event_stop;
        LivingKnockBackEvent => get_living_knock_back, set_living_knock_back;
        LivingFallEvent => get_living_fall, set_living_fall;
        LivingDrownEvent => get_living_drown, set_living_drown;
        LivingExperienceDropEvent => get_living_experience_drop, set_living_experience_drop;
        LivingShieldBlockEvent => get_living_shield_block, set_living_shield_block;
        LivingGetProjectileEvent => get_living_get_projectile, set_living_get_projectile;
        LivingEventLivingJumpEvent => get_living_event_living_jump, set_living_event_living_jump;
        LivingEventLivingVisibilityEvent => get_living_event_living_visibility, set_living_event_living_visibility;
        LivingDestroyBlockEvent => get_living_destroy_block, set_living_destroy_block;
        LivingConversionEventPost => get_living_conversion_event_post, set_living_conversion_event_post;
        EffectParticleModificationEvent => get_effect_particle_modification, set_effect_particle_modification;
        MobEffectEventApplicable => get_mob_effect_event_applicable, set_mob_effect_event_applicable;
        AnvilCraftEventPre => get_anvil_craft_event_pre, set_anvil_craft_event_pre;
        AnvilCraftEventPost => get_anvil_craft_event_post, set_anvil_craft_event_post;
        ArrowNockEvent => get_arrow_nock, set_arrow_nock;
        ArrowLooseEvent => get_arrow_loose, set_arrow_loose;
        CriticalHitEvent => get_critical_hit, set_critical_hit;
        SweepAttackEvent => get_sweep_attack, set_sweep_attack;
        PlayerEventBreakSpeed => get_player_event_break_speed, set_player_event_break_speed;
        PlayerEventHarvestCheck => get_player_event_harvest_check, set_player_event_harvest_check;
        PlayerEventNameFormat => get_player_event_name_format, set_player_event_name_format;
        PlayerEventTabListNameFormat => get_player_event_tab_list_name_format, set_player_event_tab_list_name_format;
        PlayerEventStartTracking => get_player_event_start_tracking, set_player_event_start_tracking;
        PlayerEventStopTracking => get_player_event_stop_tracking, set_player_event_stop_tracking;
        PlayerEventLoadFromFile => get_player_event_load_from_file, set_player_event_load_from_file;
        PlayerEventSaveToFile => get_player_event_save_to_file, set_player_event_save_to_file;
        PlayerFlyableFallEvent => get_player_flyable_fall, set_player_flyable_fall;
        PlayerXpEventPickupXp => get_player_xp_event_pickup_xp, set_player_xp_event_pickup_xp;
        ItemEntityPickupEventPre => get_item_entity_pickup_event_pre, set_item_entity_pickup_event_pre;
        ItemEntityPickupEventPost => get_item_entity_pickup_event_post, set_item_entity_pickup_event_post;
        PlayerSwitchHotbarSlotEventPost => get_player_switch_hotbar_slot_event_post, set_player_switch_hotbar_slot_event_post;
        TradeWithVillagerEvent => get_trade_with_villager, set_trade_with_villager;
        ClientInformationUpdatedEvent => get_client_information_updated, set_client_information_updated;
        PotionBrewEventPost => get_potion_brew_event_post, set_potion_brew_event_post;
        PlayerEnchantItemEvent => get_player_enchant_item, set_player_enchant_item;
        GrindstoneEventOnTakeItem => get_grindstone_event_on_take_item, set_grindstone_event_on_take_item;
        LevelTickEventPre => get_level_tick_event_pre, set_level_tick_event_pre;
        LevelTickEventPost => get_level_tick_event_post, set_level_tick_event_post;
        CommandEvent => get_command, set_command;
        PermissionsChangedEvent => get_permissions_changed, set_permissions_changed;
        TagsUpdatedEventServerDataLoad;
        OnDatapackSyncEvent => get_on_datapack_sync, set_on_datapack_sync;
        LootTableLoadEvent => get_loot_table_load, set_loot_table_load;
        GameShuttingDownEvent;
        PlayLevelSoundEventAtPosition => get_play_level_sound_event_at_position, set_play_level_sound_event_at_position;
        PlayLevelSoundEventAtEntity => get_play_level_sound_event_at_entity, set_play_level_sound_event_at_entity;
        ItemAttributeModifierEvent => get_item_attribute_modifier, set_item_attribute_modifier;
        ItemStackedOnOtherEvent => get_item_stacked_on_other, set_item_stacked_on_other;
        GetEnchantmentLevelEvent => get_get_enchantment_level, set_get_enchantment_level;
        EnchantedBlockLootEvent => get_enchanted_block_loot, set_enchanted_block_loot;
        EnchantedEntityLootEvent => get_enchanted_entity_loot, set_enchanted_entity_loot;
        PlayerBrewedPotionEvent => get_player_brewed_potion, set_player_brewed_potion;
        ExplosionEventStart => get_explosion_event_start, set_explosion_event_start;
        BlockEventFarmlandTrampleEvent => get_block_event_farmland_trample, set_block_event_farmland_trample;
        EntityEventEnteringSection => get_entity_event_entering_section, set_entity_event_entering_section;
        EntityEventEntityConstructing => get_entity_event_entity_constructing, set_entity_event_entity_constructing;
        LevelEventCreateSpawnPosition => get_level_event_create_spawn_position, set_level_event_create_spawn_position;
        CropGrowEventPre => get_crop_grow_event_pre, set_crop_grow_event_pre;
        LivingEquipmentChangeEvent => get_living_equipment_change, set_living_equipment_change;
        CanContinueSleepingEvent => get_can_continue_sleeping, set_can_continue_sleeping;
        XpOrbTargetingEvent => get_xp_orb_targeting, set_xp_orb_targeting;
        PlayerEventClone => get_player_event_clone, set_player_event_clone;
        AdvancementEventAdvancementProgressEvent => get_advancement_event_advancement_progress, set_advancement_event_advancement_progress;
        PlayerNegotiationEvent => get_player_negotiation, set_player_negotiation;
        LivingDropsEvent => get_living_drops, set_living_drops;
    }
    details {
        BlockBreakEvent, BlockBreakDetails, get_block_break_details;
        BlockPlaceEvent, BlockPlaceDetails, get_block_place_details;
        BlockMultiPlaceEvent, BlockMultiPlaceDetails, get_block_multi_place_details;
        ChunkLoad, ChunkLoadDetails, get_chunk_load_details;
        PlayerInteractEvent, PlayerInteractDetails, get_player_interact_details, set_player_interact_details;
    }
}

neoforge_cleanup!(PlayerCloneSnapshot { inventory });
neoforge_cleanup!(CloneInventorySlot { item });

/// The result of `player-event-clone-original-state`.
pub fn clone_snapshot(
    event: &PlayerEventClone,
    state: &mut PluginHostState,
) -> wasmtime::Result<PlayerCloneSnapshot> {
    let snapshot = &event.original_state;
    Ok(PlayerCloneSnapshot {
        experience_level: snapshot.experience_level,
        experience_progress: snapshot.experience_progress,
        total_experience: snapshot.total_experience,
        inventory: super::map_event_resources(
            state,
            snapshot.inventory.iter(),
            |state, (slot, stack)| {
                Ok(CloneInventorySlot {
                    slot: *slot as u32,
                    item: add_item_stack(state, stack)?,
                })
            },
        )?,
    })
}
