//! The events of the WIT interface `neoforge-events`
//!
//! `IronPumpkin` fires them with the names, fields and rules of `NeoForge`. A handler registers by
//! the name of the event, so a new event in the server does not affect a plugin that is built
//! already. Each event is its WIT record, such as [`LivingDropsEventData`]. The other types of the
//! records are in [`host::neoforge_events`](crate::host::neoforge_events)
//!
//! * [`NeoForgeEventHandler`] is the trait you implement
//! * [`Context::register_neoforge_event_handler`] registers it
//! * [`unregister_event_handler`](super::unregister_event_handler) drops it again

use std::{marker::PhantomData, sync::Arc};

use super::{
    BlockBreakEvent, BlockMultiPlaceEvent, BlockPlaceEvent, ChunkLoadEvent, EVENT_HANDLERS,
    ErasedEventHandler, Event, EventAccessError, EventPriority, EventRef, PlayerInteractEvent,
};
use crate::{Context, Entity, ItemStack, Server, host::neoforge_events, registry::LocalBoxFuture};

impl Entity {
    /// Removes this item entity from its world and returns the stack that it has at that moment, in
    /// one step
    ///
    /// Use it to pick up an item. With a read of the stack and [`Entity::remove`], a player or a
    /// hopper can take the item between the two calls, and then it exists twice. After a partial
    /// pickup, this returns the rest
    ///
    /// Returns `None`, and changes nothing, when this is no item entity or when somebody took or
    /// removed it before
    #[must_use]
    pub fn take_item_entity(&self) -> Option<ItemStack> {
        neoforge_events::take_item_entity(self)
    }
}

/// An event of `neoforge-events`, implemented by the WIT record of its data
pub trait NeoForgeEventKind: Sized {
    /// The name that the server registers the handler for
    const NAME: &'static str;

    /// Reads the record from the event
    ///
    /// # Errors
    ///
    /// Returns [`EventAccessError`] when the event is a different kind
    fn get(event: &Event) -> Result<Self, EventAccessError>;

    /// Writes the settable fields of the record into the event
    ///
    /// # Errors
    ///
    /// Returns [`EventAccessError`] when the event is a different kind or the handler is a
    /// notification
    fn set(self, event: &Event) -> Result<(), EventAccessError>;
}

/// A handler's view of an event of `neoforge-events`, valid for the length of the callback
pub struct NeoForgeEventRef<'a, E> {
    event: &'a Event,
    _kind: PhantomData<fn() -> E>,
}

impl<'a, E: NeoForgeEventKind> NeoForgeEventRef<'a, E> {
    /// Reads the whole record from the host
    ///
    /// # Errors
    ///
    /// Returns [`EventAccessError`] when the event is a different kind
    pub fn get(&self) -> Result<E, EventAccessError> {
        E::get(self.event)
    }

    /// Writes the settable fields of `data` into the event. The host keeps the other fields
    ///
    /// # Errors
    ///
    /// Returns [`EventAccessError`] when this handler is a notification
    pub fn set(&self, data: E) -> Result<(), EventAccessError> {
        data.set(self.event)
    }

    /// Reads the record, applies `change` and writes it back
    ///
    /// # Errors
    ///
    /// Returns [`EventAccessError`] if the host refuses the read or the write
    pub fn update(&self, change: impl FnOnce(&mut E)) -> Result<(), EventAccessError> {
        let mut data = self.get()?;
        change(&mut data);
        self.set(data)
    }

    /// The host resource, for the functions that this wrapper does not cover, such as
    /// [`player_event_clone_original_state`](neoforge_events::player_event_clone_original_state)
    #[must_use]
    pub const fn raw(&self) -> &'a Event {
        self.event
    }
}

/// A handler for one event of `neoforge-events`
///
/// The rules of [`EventHandler`](super::EventHandler) on reentry hold here too
#[allow(async_fn_in_trait, reason = "guest futures are intentionally not Send")]
pub trait NeoForgeEventHandler<E: NeoForgeEventKind>: Send + Sync + 'static {
    /// Handles one dispatch of the event
    async fn handle(&self, server: Server, event: NeoForgeEventRef<'_, E>);
}

struct Wrapper<E, H> {
    handler: H,
    _kind: PhantomData<fn() -> E>,
}

impl<E: NeoForgeEventKind, H: NeoForgeEventHandler<E>> ErasedEventHandler for Wrapper<E, H> {
    fn handle_erased<'a>(&'a self, server: Server, event: &'a Event) -> LocalBoxFuture<'a, ()> {
        let event = NeoForgeEventRef {
            event,
            _kind: PhantomData,
        };
        Box::pin(self.handler.handle(server, event))
    }
}

impl Context {
    /// Registers a handler for an event of `neoforge-events` and returns its handler id
    ///
    /// `event_priority` and `blocking` have the meaning of
    /// [`register_event_handler`](Self::register_event_handler)
    ///
    /// # Errors
    ///
    /// Returns an error when the server does not know the event, because it is older than this SDK
    pub fn register_neoforge_event_handler<E, H>(
        &self,
        handler: H,
        event_priority: EventPriority,
        blocking: bool,
    ) -> Result<u32, String>
    where
        E: NeoForgeEventKind + 'static,
        H: NeoForgeEventHandler<E>,
    {
        let id = EVENT_HANDLERS.register(Arc::new(Wrapper {
            handler,
            _kind: PhantomData::<fn() -> E>,
        }));
        if let Err(error) =
            neoforge_events::register_event(self, id, E::NAME, event_priority, blocking)
        {
            EVENT_HANDLERS.take(id);
            return Err(error);
        }
        Ok(id)
    }
}

/// The data pack tags are loaded. The event has no data
pub struct TagsUpdatedEventServerDataLoad;

/// The server stops. The event has no data
pub struct GameShuttingDownEvent;

macro_rules! kinds {
    (
        by_value { $($vrecord:ident => $vname:literal, $vget:ident, $vset:ident;)* }
        by_ref { $($rrecord:ident => $rname:literal, $rget:ident, $rset:ident;)* }
        no_data { $($unit:ident;)* }
        details { $($event:ident => $record:ident, $read:ident $(, $write:ident)?;)* }
    ) => {
        $(
            pub use crate::host::neoforge_events::$vrecord;

            impl NeoForgeEventKind for $vrecord {
                const NAME: &'static str = $vname;

                fn get(event: &Event) -> Result<Self, EventAccessError> {
                    neoforge_events::$vget(event).map_err(|()| EventAccessError)
                }

                fn set(self, event: &Event) -> Result<(), EventAccessError> {
                    neoforge_events::$vset(event, self).map_err(|()| EventAccessError)
                }
            }
        )*

        $(
            pub use crate::host::neoforge_events::$rrecord;

            impl NeoForgeEventKind for $rrecord {
                const NAME: &'static str = $rname;

                fn get(event: &Event) -> Result<Self, EventAccessError> {
                    neoforge_events::$rget(event).map_err(|()| EventAccessError)
                }

                fn set(self, event: &Event) -> Result<(), EventAccessError> {
                    neoforge_events::$rset(event, &self).map_err(|()| EventAccessError)
                }
            }
        )*

        $(
            impl NeoForgeEventKind for $unit {
                const NAME: &'static str = stringify!($unit);

                fn get(_event: &Event) -> Result<Self, EventAccessError> {
                    Ok(Self)
                }

                fn set(self, _event: &Event) -> Result<(), EventAccessError> {
                    Ok(())
                }
            }
        )*

        $(
            pub use crate::host::neoforge_events::$record;

            impl EventRef<'_, $event> {
                /// Reads the data that `IronPumpkin` adds to this event
                ///
                /// # Errors
                ///
                /// Returns [`EventAccessError`] when the event is a different kind
                pub fn details(&self) -> Result<$record, EventAccessError> {
                    neoforge_events::$read(self.raw()).map_err(|()| EventAccessError)
                }

                $(
                    /// Writes the settable fields of the data that `IronPumpkin` adds
                    ///
                    /// # Errors
                    ///
                    /// Returns [`EventAccessError`] when this handler is a notification
                    pub fn set_details(&self, data: $record) -> Result<(), EventAccessError> {
                        neoforge_events::$write(self.raw(), data).map_err(|()| EventAccessError)
                    }
                )?
            }
        )*

        #[cfg(test)]
        const NAMES: &[&str] = &[$($vname,)* $($rname,)* $(stringify!($unit),)*];
    };
}

kinds! {
    by_value {
        EntityLeaveLevelEventData => "EntityLeaveLevelEvent", get_entity_leave_level, set_entity_leave_level;
        EntityMobGriefingEventData => "EntityMobGriefingEvent", get_entity_mob_griefing, set_entity_mob_griefing;
        EntityStruckByLightningEventData => "EntityStruckByLightningEvent", get_entity_struck_by_lightning, set_entity_struck_by_lightning;
        EntityTeleportEventSpreadPlayersCommandData => "EntityTeleportEventSpreadPlayersCommand", get_entity_teleport_event_spread_players_command, set_entity_teleport_event_spread_players_command;
        ProjectileImpactEventData => "ProjectileImpactEvent", get_projectile_impact, set_projectile_impact;
        EndermanAngerEventData => "EndermanAngerEvent", get_enderman_anger, set_enderman_anger;
        MobDespawnEventData => "MobDespawnEvent", get_mob_despawn, set_mob_despawn;
        MobSpawnEventPositionCheckData => "MobSpawnEventPositionCheck", get_mob_spawn_event_position_check, set_mob_spawn_event_position_check;
        MobSpawnEventSpawnPlacementCheckData => "MobSpawnEventSpawnPlacementCheck", get_mob_spawn_event_spawn_placement_check, set_mob_spawn_event_spawn_placement_check;
        MobSplitEventData => "MobSplitEvent", get_mob_split, set_mob_split;
        SpawnClusterSizeEventData => "SpawnClusterSizeEvent", get_spawn_cluster_size, set_spawn_cluster_size;
        EntityInvulnerabilityCheckEventData => "EntityInvulnerabilityCheckEvent", get_entity_invulnerability_check, set_entity_invulnerability_check;
        UseItemOnBlockEventData => "UseItemOnBlockEvent", get_use_item_on_block, set_use_item_on_block;
        BlockEventEntityPlaceEventData => "BlockEventEntityPlaceEvent", get_block_event_entity_place, set_block_event_entity_place;
        BlockEventBlockToolModificationEventData => "BlockEventBlockToolModificationEvent", get_block_event_block_tool_modification, set_block_event_block_tool_modification;
        CropGrowEventPostData => "CropGrowEventPost", get_crop_grow_event_post, set_crop_grow_event_post;
        CreateFluidSourceEventData => "CreateFluidSourceEvent", get_create_fluid_source, set_create_fluid_source;
        NoteBlockEventChangeData => "NoteBlockEventChange", get_note_block_event_change, set_note_block_event_change;
        PistonEventPostData => "PistonEventPost", get_piston_event_post, set_piston_event_post;
        ExplosionEventDetonateData => "ExplosionEventDetonate", get_explosion_event_detonate, set_explosion_event_detonate;
        ExplosionKnockbackEventData => "ExplosionKnockbackEvent", get_explosion_knockback, set_explosion_knockback;
        ChunkWatchEventUnWatchData => "ChunkWatchEventUnWatch", get_chunk_watch_event_un_watch, set_chunk_watch_event_un_watch;
        GameRuleChangedEventData => "GameRuleChangedEvent", get_game_rule_changed, set_game_rule_changed;
        LevelEventPotentialSpawnsData => "LevelEventPotentialSpawns", get_level_event_potential_spawns, set_level_event_potential_spawns;
        EntityTickEventPreData => "EntityTickEventPre", get_entity_tick_event_pre, set_entity_tick_event_pre;
        EntityTickEventPostData => "EntityTickEventPost", get_entity_tick_event_post, set_entity_tick_event_post;
        LivingDamageEventPreData => "LivingDamageEventPre", get_living_damage_event_pre, set_living_damage_event_pre;
        LivingDamageEventPostData => "LivingDamageEventPost", get_living_damage_event_post, set_living_damage_event_post;
        LivingEntityUseItemEventStartData => "LivingEntityUseItemEventStart", get_living_entity_use_item_event_start, set_living_entity_use_item_event_start;
        LivingEntityUseItemEventTickData => "LivingEntityUseItemEventTick", get_living_entity_use_item_event_tick, set_living_entity_use_item_event_tick;
        LivingEntityUseItemEventStopData => "LivingEntityUseItemEventStop", get_living_entity_use_item_event_stop, set_living_entity_use_item_event_stop;
        LivingKnockBackEventData => "LivingKnockBackEvent", get_living_knock_back, set_living_knock_back;
        LivingFallEventData => "LivingFallEvent", get_living_fall, set_living_fall;
        LivingDrownEventData => "LivingDrownEvent", get_living_drown, set_living_drown;
        LivingExperienceDropEventData => "LivingExperienceDropEvent", get_living_experience_drop, set_living_experience_drop;
        LivingShieldBlockEventData => "LivingShieldBlockEvent", get_living_shield_block, set_living_shield_block;
        LivingGetProjectileEventData => "LivingGetProjectileEvent", get_living_get_projectile, set_living_get_projectile;
        LivingEventLivingJumpEventData => "LivingEventLivingJumpEvent", get_living_event_living_jump, set_living_event_living_jump;
        LivingEventLivingVisibilityEventData => "LivingEventLivingVisibilityEvent", get_living_event_living_visibility, set_living_event_living_visibility;
        LivingDestroyBlockEventData => "LivingDestroyBlockEvent", get_living_destroy_block, set_living_destroy_block;
        LivingConversionEventPostData => "LivingConversionEventPost", get_living_conversion_event_post, set_living_conversion_event_post;
        EffectParticleModificationEventData => "EffectParticleModificationEvent", get_effect_particle_modification, set_effect_particle_modification;
        MobEffectEventApplicableData => "MobEffectEventApplicable", get_mob_effect_event_applicable, set_mob_effect_event_applicable;
        AnvilCraftEventPreData => "AnvilCraftEventPre", get_anvil_craft_event_pre, set_anvil_craft_event_pre;
        AnvilCraftEventPostData => "AnvilCraftEventPost", get_anvil_craft_event_post, set_anvil_craft_event_post;
        ArrowNockEventData => "ArrowNockEvent", get_arrow_nock, set_arrow_nock;
        ArrowLooseEventData => "ArrowLooseEvent", get_arrow_loose, set_arrow_loose;
        CriticalHitEventData => "CriticalHitEvent", get_critical_hit, set_critical_hit;
        SweepAttackEventData => "SweepAttackEvent", get_sweep_attack, set_sweep_attack;
        PlayerEventNameFormatData => "PlayerEventNameFormat", get_player_event_name_format, set_player_event_name_format;
        PlayerEventTabListNameFormatData => "PlayerEventTabListNameFormat", get_player_event_tab_list_name_format, set_player_event_tab_list_name_format;
        PlayerEventStartTrackingData => "PlayerEventStartTracking", get_player_event_start_tracking, set_player_event_start_tracking;
        PlayerEventStopTrackingData => "PlayerEventStopTracking", get_player_event_stop_tracking, set_player_event_stop_tracking;
        PlayerXpEventPickupXpData => "PlayerXpEventPickupXp", get_player_xp_event_pickup_xp, set_player_xp_event_pickup_xp;
        ItemEntityPickupEventPreData => "ItemEntityPickupEventPre", get_item_entity_pickup_event_pre, set_item_entity_pickup_event_pre;
        ItemEntityPickupEventPostData => "ItemEntityPickupEventPost", get_item_entity_pickup_event_post, set_item_entity_pickup_event_post;
        TradeWithVillagerEventData => "TradeWithVillagerEvent", get_trade_with_villager, set_trade_with_villager;
        PotionBrewEventPostData => "PotionBrewEventPost", get_potion_brew_event_post, set_potion_brew_event_post;
        PlayerEnchantItemEventData => "PlayerEnchantItemEvent", get_player_enchant_item, set_player_enchant_item;
        GrindstoneEventOnTakeItemData => "GrindstoneEventOnTakeItem", get_grindstone_event_on_take_item, set_grindstone_event_on_take_item;
        LevelTickEventPreData => "LevelTickEventPre", get_level_tick_event_pre, set_level_tick_event_pre;
        LevelTickEventPostData => "LevelTickEventPost", get_level_tick_event_post, set_level_tick_event_post;
        PlayLevelSoundEventAtPositionData => "PlayLevelSoundEventAtPosition", get_play_level_sound_event_at_position, set_play_level_sound_event_at_position;
        PlayLevelSoundEventAtEntityData => "PlayLevelSoundEventAtEntity", get_play_level_sound_event_at_entity, set_play_level_sound_event_at_entity;
        ItemAttributeModifierEventData => "ItemAttributeModifierEvent", get_item_attribute_modifier, set_item_attribute_modifier;
        ItemStackedOnOtherEventData => "ItemStackedOnOtherEvent", get_item_stacked_on_other, set_item_stacked_on_other;
        GetEnchantmentLevelEventData => "GetEnchantmentLevelEvent", get_get_enchantment_level, set_get_enchantment_level;
        EnchantedBlockLootEventData => "EnchantedBlockLootEvent", get_enchanted_block_loot, set_enchanted_block_loot;
        EnchantedEntityLootEventData => "EnchantedEntityLootEvent", get_enchanted_entity_loot, set_enchanted_entity_loot;
        PlayerBrewedPotionEventData => "PlayerBrewedPotionEvent", get_player_brewed_potion, set_player_brewed_potion;
        ExplosionEventStartData => "ExplosionEventStart", get_explosion_event_start, set_explosion_event_start;
        BlockEventFarmlandTrampleEventData => "BlockEventFarmlandTrampleEvent", get_block_event_farmland_trample, set_block_event_farmland_trample;
        EntityEventEnteringSectionData => "EntityEventEnteringSection", get_entity_event_entering_section, set_entity_event_entering_section;
        LevelEventCreateSpawnPositionData => "LevelEventCreateSpawnPosition", get_level_event_create_spawn_position, set_level_event_create_spawn_position;
        CropGrowEventPreData => "CropGrowEventPre", get_crop_grow_event_pre, set_crop_grow_event_pre;
        LivingEquipmentChangeEventData => "LivingEquipmentChangeEvent", get_living_equipment_change, set_living_equipment_change;
        CanContinueSleepingEventData => "CanContinueSleepingEvent", get_can_continue_sleeping, set_can_continue_sleeping;
        XpOrbTargetingEventData => "XpOrbTargetingEvent", get_xp_orb_targeting, set_xp_orb_targeting;
        LivingDropsEventData => "LivingDropsEvent", get_living_drops, set_living_drops;
        PlayerTickEventPreData => "PlayerTickEventPre", get_player_tick_event_pre, set_player_tick_event_pre;
        PlayerTickEventPostData => "PlayerTickEventPost", get_player_tick_event_post, set_player_tick_event_post;
        PlayerEventBreakSpeedData => "PlayerEventBreakSpeed", get_player_event_break_speed, set_player_event_break_speed;
        PlayerEventHarvestCheckData => "PlayerEventHarvestCheck", get_player_event_harvest_check, set_player_event_harvest_check;
        PlayerEventLoadFromFileData => "PlayerEventLoadFromFile", get_player_event_load_from_file, set_player_event_load_from_file;
        PlayerEventSaveToFileData => "PlayerEventSaveToFile", get_player_event_save_to_file, set_player_event_save_to_file;
        PlayerFlyableFallEventData => "PlayerFlyableFallEvent", get_player_flyable_fall, set_player_flyable_fall;
        PlayerSwitchHotbarSlotEventPostData => "PlayerSwitchHotbarSlotEventPost", get_player_switch_hotbar_slot_event_post, set_player_switch_hotbar_slot_event_post;
        ClientInformationUpdatedEventData => "ClientInformationUpdatedEvent", get_client_information_updated, set_client_information_updated;
        CommandEventData => "CommandEvent", get_command, set_command;
        PermissionsChangedEventData => "PermissionsChangedEvent", get_permissions_changed, set_permissions_changed;
        OnDatapackSyncEventData => "OnDatapackSyncEvent", get_on_datapack_sync, set_on_datapack_sync;
        PlayerEventCloneData => "PlayerEventClone", get_player_event_clone, set_player_event_clone;
        AdvancementEventAdvancementProgressEventData => "AdvancementEventAdvancementProgressEvent", get_advancement_event_advancement_progress, set_advancement_event_advancement_progress;
    }
    by_ref {
        ConfigCustomPayloadEventData => "ConfigCustomPayloadEvent", get_config_custom_payload, set_config_custom_payload;
        LootTableLoadEventData => "LootTableLoadEvent", get_loot_table_load, set_loot_table_load;
        EntityEventEntityConstructingData => "EntityEventEntityConstructing", get_entity_event_entity_constructing, set_entity_event_entity_constructing;
        PlayerNegotiationEventData => "PlayerNegotiationEvent", get_player_negotiation, set_player_negotiation;
    }
    no_data {
        TagsUpdatedEventServerDataLoad;
        GameShuttingDownEvent;
    }
    details {
        BlockBreakEvent => BlockBreakDetails, get_block_break_details;
        BlockPlaceEvent => BlockPlaceDetails, get_block_place_details;
        BlockMultiPlaceEvent => BlockMultiPlaceDetails, get_block_multi_place_details;
        ChunkLoadEvent => ChunkLoadDetails, get_chunk_load_details;
        PlayerInteractEvent => PlayerInteractDetails, get_player_interact_details, set_player_interact_details;
    }
}

#[cfg(test)]
mod tests {
    use super::NAMES;

    #[test]
    fn every_event_of_the_interface_has_a_kind() {
        let wit = include_str!("../../../pumpkin-plugin-wit/v0.2/neoforge-events.wit");
        let lines: Vec<&str> = wit.lines().map(str::trim).collect();
        let mut documented: Vec<&str> = lines
            .windows(2)
            .filter(|pair| pair[1].starts_with("get-"))
            .filter_map(|pair| pair[0].strip_prefix("/// `")?.strip_suffix('`'))
            .chain(["TagsUpdatedEventServerDataLoad", "GameShuttingDownEvent"])
            .collect();
        let mut names = NAMES.to_vec();
        documented.sort_unstable();
        names.sort_unstable();
        assert_eq!(names, documented);
    }
}
