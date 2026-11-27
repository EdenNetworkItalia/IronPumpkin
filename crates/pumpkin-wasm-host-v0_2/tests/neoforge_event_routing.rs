//! `register_neoforge_event`, `register_neoforge_living_event`, `register_neoforge_entity_event`
//! and `register_neoforge_player_event` register a v0.2 handler for the native event that each
//! `EventType` names, and for no other (#131, #136, #137, #138). This file is its own test binary,
//! so no other test registers handlers on the shared server.
#![expect(clippy::expect_used, reason = "a test fails on the first setup error")]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::sync::Arc;

use pumpkin_core::plugin::{
    Context, EventPriority, Payload, PluginManager, PluginMetadata,
    enchantment::PlayerEnchantItemEvent,
    enchantment::{EnchantedBlockLootEvent, EnchantedEntityLootEvent, GetEnchantmentLevelEvent},
    inventory::{ItemAttributeModifierEvent, ItemStackedOnOtherEvent, PlayerBrewedPotionEvent},
    inventory::{
        grindstone_take::GrindstoneEventOnTakeItem, potion_brew_post::PotionBrewEventPost,
    },
    level::{
        BlockEventBlockToolModificationEvent, BlockEventEntityPlaceEvent, ChunkWatchEventUnWatch,
        CreateFluidSourceEvent, CropGrowEventPost, EntityTickEventPost, EntityTickEventPre,
        ExplosionEventDetonate, ExplosionKnockbackEvent, GameRuleChangedEvent,
        LevelEventPotentialSpawns, NoteBlockEventChange, PistonEventPost, PlayerTickEventPost,
        PlayerTickEventPre,
    },
    living::{
        CanContinueSleepingEvent, EffectParticleModificationEvent, LivingConversionEventPost,
        LivingDamageEventPost, LivingDamageEventPre, LivingDestroyBlockEvent, LivingDrownEvent,
        LivingEntityUseItemEventStart, LivingEntityUseItemEventStop, LivingEntityUseItemEventTick,
        LivingEquipmentChangeEvent, LivingEventLivingJumpEvent, LivingEventLivingVisibilityEvent,
        LivingExperienceDropEvent, LivingFallEvent, LivingGetProjectileEvent, LivingKnockBackEvent,
        LivingShieldBlockEvent, MobEffectEventApplicable,
    },
    player::{
        AdvancementEventAdvancementProgressEvent, AnvilCraftEventPost, AnvilCraftEventPre,
        ArrowLooseEvent, ArrowNockEvent, ClientInformationUpdatedEvent, CriticalHitEvent,
        ItemEntityPickupEventPost, ItemEntityPickupEventPre, PermissionsChangedEvent,
        PlayerEventBreakSpeed, PlayerEventClone, PlayerEventHarvestCheck, PlayerEventLoadFromFile,
        PlayerEventNameFormat, PlayerEventSaveToFile, PlayerEventStartTracking,
        PlayerEventStopTracking, PlayerEventTabListNameFormat, PlayerFlyableFallEvent,
        PlayerSwitchHotbarSlotEventPost, PlayerXpEventPickupXp, SweepAttackEvent,
        TradeWithVillagerEvent, use_item_on_block::UseItemOnBlockEvent,
    },
    server::{
        CommandEvent, GameShuttingDownEvent, LootTableLoadEvent, OnDatapackSyncEvent,
        TagsUpdatedEventServerDataLoad,
    },
    startup::create_context,
    world::{
        LevelTickEventPost, LevelTickEventPre, PlayLevelSoundEventAtEntity,
        PlayLevelSoundEventAtPosition,
    },
};

use pumpkin_core::plugin::api::events::network::PlayerNegotiationEvent;
use pumpkin_core::plugin::level::{
    EndermanAngerEvent, EntityInvulnerabilityCheckEvent, EntityLeaveLevelEvent,
    EntityMobGriefingEvent, EntityStruckByLightningEvent, EntityTeleportEventSpreadPlayersCommand,
    MobDespawnEvent, MobSpawnEventPositionCheck, MobSpawnEventSpawnPlacementCheck, MobSplitEvent,
    ProjectileImpactEvent, SpawnClusterSizeEvent, XpOrbTargetingEvent,
};
use pumpkin_wasm_host_common::{
    concurrent_store::{LegacySyncReentry, StoreMode, TokioSpawner, start_legacy_store},
    plugin::{PluginApiVersion, WasmPlugin},
    scheduler::TaskScheduler,
    state::PluginHostState,
};
use pumpkin_wasm_host_v0_2::{
    events::{
        WasmPluginEventHandler, neoforge::register_neoforge_event,
        neoforge_entity::register_neoforge_entity_event,
        neoforge_item::register_neoforge_item_event,
        neoforge_living::register_neoforge_living_event,
        neoforge_player::register_neoforge_player_event,
        neoforge_server::register_neoforge_server_event,
        neoforge_sound::register_neoforge_sound_event,
    },
    pumpkin::plugin::event::EventType,
};
use wasmtime::{Config, Engine, Store};

/// A v0.2 plugin with a store and no component: enough to register a handler.
fn handler() -> Arc<WasmPluginEventHandler> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    let engine = Engine::new(&config).expect("engine");
    let store = support::RUNTIME.block_on(async {
        start_legacy_store(
            Store::new(&engine, PluginHostState::new()),
            LegacySyncReentry::new(),
            Arc::new(TokioSpawner::new(tokio::runtime::Handle::current())),
            StoreMode::Concurrent,
        )
        .await
        .expect("plugin store")
    });
    Arc::new(WasmPluginEventHandler {
        handler_id: 0,
        plugin: Arc::new(WasmPlugin {
            plugin_instance: Arc::new(()),
            api_version: PluginApiVersion::V0_2,
            binding_language: None,
            store,
            task_scheduler: Arc::new(TaskScheduler::new()),
        }),
    })
}

/// Whether the manager has a handler of one event type.
type Listens = fn(&PluginManager) -> bool;

fn listens<E: Payload + 'static>(manager: &PluginManager) -> bool {
    manager.has_handlers::<E>()
}

/// A register function of a module of `NeoForge` events.
type Register = fn(&Context, &Arc<WasmPluginEventHandler>, EventPriority, bool, EventType);

/// Registers the event type of each case in turn with `register`, and checks after each one that
/// exactly the events of the cases so far have a handler.
fn assert_each_registers_its_own_event(
    name: &str,
    cases: &[(EventType, Listens)],
    register: Register,
) {
    let server = support::server();
    let context = create_context(
        server,
        PluginMetadata {
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            authors: Vec::new(),
            description: "v0.2 routing test plugin".to_owned(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        },
    );
    let handler = handler();
    let manager = &server.plugin_manager;
    assert!(cases.iter().all(|(_, listens)| !listens(manager)));

    for (registered, (event_type, _)) in cases.iter().enumerate() {
        register(&context, &handler, EventPriority::Normal, true, *event_type);
        for (index, (other, listens)) in cases.iter().enumerate() {
            assert_eq!(
                listens(manager),
                index <= registered,
                "after {event_type:?}, the handlers of {other:?}"
            );
        }
    }
}

#[test]
fn each_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 19] = [
        (
            EventType::UseItemOnBlockEvent,
            listens::<UseItemOnBlockEvent>,
        ),
        (
            EventType::BlockEventEntityPlaceEvent,
            listens::<BlockEventEntityPlaceEvent>,
        ),
        (
            EventType::BlockEventBlockToolModificationEvent,
            listens::<BlockEventBlockToolModificationEvent>,
        ),
        (EventType::CropGrowEventPost, listens::<CropGrowEventPost>),
        (
            EventType::CreateFluidSourceEvent,
            listens::<CreateFluidSourceEvent>,
        ),
        (
            EventType::NoteBlockEventChange,
            listens::<NoteBlockEventChange>,
        ),
        (EventType::PistonEventPost, listens::<PistonEventPost>),
        (
            EventType::ExplosionEventDetonate,
            listens::<ExplosionEventDetonate>,
        ),
        (
            EventType::ExplosionKnockbackEvent,
            listens::<ExplosionKnockbackEvent>,
        ),
        (
            EventType::ChunkWatchEventUnWatch,
            listens::<ChunkWatchEventUnWatch>,
        ),
        (
            EventType::GameRuleChangedEvent,
            listens::<GameRuleChangedEvent>,
        ),
        (
            EventType::LevelEventPotentialSpawns,
            listens::<LevelEventPotentialSpawns>,
        ),
        (EventType::EntityTickEventPre, listens::<EntityTickEventPre>),
        (
            EventType::EntityTickEventPost,
            listens::<EntityTickEventPost>,
        ),
        (EventType::PlayerTickEventPre, listens::<PlayerTickEventPre>),
        (
            EventType::PlayerTickEventPost,
            listens::<PlayerTickEventPost>,
        ),
        (
            EventType::PotionBrewEventPost,
            listens::<PotionBrewEventPost>,
        ),
        (EventType::LevelTickEventPre, listens::<LevelTickEventPre>),
        (EventType::LevelTickEventPost, listens::<LevelTickEventPost>),
    ];
    assert_each_registers_its_own_event("v0.2-routing-plugin", &cases, register_neoforge_event);
}

/// The player, enchanting and grindstone events of #136 route through
/// `register_neoforge_player_event` the same way.
#[test]
fn each_player_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 25] = [
        (EventType::AnvilCraftEventPre, listens::<AnvilCraftEventPre>),
        (
            EventType::AnvilCraftEventPost,
            listens::<AnvilCraftEventPost>,
        ),
        (EventType::ArrowNockEvent, listens::<ArrowNockEvent>),
        (EventType::ArrowLooseEvent, listens::<ArrowLooseEvent>),
        (EventType::CriticalHitEvent, listens::<CriticalHitEvent>),
        (EventType::SweepAttackEvent, listens::<SweepAttackEvent>),
        (
            EventType::PlayerEventBreakSpeed,
            listens::<PlayerEventBreakSpeed>,
        ),
        (
            EventType::PlayerEventHarvestCheck,
            listens::<PlayerEventHarvestCheck>,
        ),
        (
            EventType::PlayerEventNameFormat,
            listens::<PlayerEventNameFormat>,
        ),
        (
            EventType::PlayerEventTabListNameFormat,
            listens::<PlayerEventTabListNameFormat>,
        ),
        (
            EventType::PlayerEventStartTracking,
            listens::<PlayerEventStartTracking>,
        ),
        (
            EventType::PlayerEventStopTracking,
            listens::<PlayerEventStopTracking>,
        ),
        (
            EventType::AdvancementEventAdvancementProgressEvent,
            listens::<AdvancementEventAdvancementProgressEvent>,
        ),
        (EventType::PlayerEventClone, listens::<PlayerEventClone>),
        (
            EventType::PlayerEventLoadFromFile,
            listens::<PlayerEventLoadFromFile>,
        ),
        (
            EventType::PlayerEventSaveToFile,
            listens::<PlayerEventSaveToFile>,
        ),
        (
            EventType::PlayerFlyableFallEvent,
            listens::<PlayerFlyableFallEvent>,
        ),
        (
            EventType::PlayerXpEventPickupXp,
            listens::<PlayerXpEventPickupXp>,
        ),
        (
            EventType::ItemEntityPickupEventPre,
            listens::<ItemEntityPickupEventPre>,
        ),
        (
            EventType::ItemEntityPickupEventPost,
            listens::<ItemEntityPickupEventPost>,
        ),
        (
            EventType::PlayerSwitchHotbarSlotEventPost,
            listens::<PlayerSwitchHotbarSlotEventPost>,
        ),
        (
            EventType::TradeWithVillagerEvent,
            listens::<TradeWithVillagerEvent>,
        ),
        (
            EventType::ClientInformationUpdatedEvent,
            listens::<ClientInformationUpdatedEvent>,
        ),
        (
            EventType::PlayerEnchantItemEvent,
            listens::<PlayerEnchantItemEvent>,
        ),
        (
            EventType::GrindstoneEventOnTakeItem,
            listens::<GrindstoneEventOnTakeItem>,
        ),
    ];
    assert_each_registers_its_own_event(
        "v0.2-player-routing-plugin",
        &cases,
        register_neoforge_player_event,
    );
}

#[test]
fn each_living_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 19] = [
        (
            EventType::LivingDamageEventPre,
            listens::<LivingDamageEventPre>,
        ),
        (
            EventType::LivingDamageEventPost,
            listens::<LivingDamageEventPost>,
        ),
        (
            EventType::LivingEntityUseItemEventStart,
            listens::<LivingEntityUseItemEventStart>,
        ),
        (
            EventType::LivingEntityUseItemEventTick,
            listens::<LivingEntityUseItemEventTick>,
        ),
        (
            EventType::LivingEntityUseItemEventStop,
            listens::<LivingEntityUseItemEventStop>,
        ),
        (
            EventType::LivingKnockBackEvent,
            listens::<LivingKnockBackEvent>,
        ),
        (EventType::LivingFallEvent, listens::<LivingFallEvent>),
        (EventType::LivingDrownEvent, listens::<LivingDrownEvent>),
        (
            EventType::LivingExperienceDropEvent,
            listens::<LivingExperienceDropEvent>,
        ),
        (
            EventType::LivingShieldBlockEvent,
            listens::<LivingShieldBlockEvent>,
        ),
        (
            EventType::LivingGetProjectileEvent,
            listens::<LivingGetProjectileEvent>,
        ),
        (
            EventType::LivingEventLivingJumpEvent,
            listens::<LivingEventLivingJumpEvent>,
        ),
        (
            EventType::LivingEventLivingVisibilityEvent,
            listens::<LivingEventLivingVisibilityEvent>,
        ),
        (
            EventType::LivingDestroyBlockEvent,
            listens::<LivingDestroyBlockEvent>,
        ),
        (
            EventType::LivingConversionEventPost,
            listens::<LivingConversionEventPost>,
        ),
        (
            EventType::EffectParticleModificationEvent,
            listens::<EffectParticleModificationEvent>,
        ),
        (
            EventType::MobEffectEventApplicable,
            listens::<MobEffectEventApplicable>,
        ),
        (
            EventType::LivingEquipmentChangeEvent,
            listens::<LivingEquipmentChangeEvent>,
        ),
        (
            EventType::CanContinueSleepingEvent,
            listens::<CanContinueSleepingEvent>,
        ),
    ];
    assert_each_registers_its_own_event(
        "v0.2-living-routing-plugin",
        &cases,
        register_neoforge_living_event,
    );
}

/// The entity events of #138 route through `register_neoforge_entity_event` the same way.
#[test]
fn each_entity_event_type_registers_its_own_event() {
    let server = support::server();
    let context = create_context(
        server,
        PluginMetadata {
            name: "v0.2-entity-routing-plugin".to_owned(),
            version: "1.0.0".to_owned(),
            authors: Vec::new(),
            description: "v0.2 entity routing test plugin".to_owned(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        },
    );
    let handler = handler();
    let cases: [(EventType, Listens); 13] = [
        (
            EventType::EntityLeaveLevelEvent,
            listens::<EntityLeaveLevelEvent>,
        ),
        (
            EventType::EntityMobGriefingEvent,
            listens::<EntityMobGriefingEvent>,
        ),
        (
            EventType::EntityStruckByLightningEvent,
            listens::<EntityStruckByLightningEvent>,
        ),
        (
            EventType::EntityTeleportEventSpreadPlayersCommand,
            listens::<EntityTeleportEventSpreadPlayersCommand>,
        ),
        (
            EventType::ProjectileImpactEvent,
            listens::<ProjectileImpactEvent>,
        ),
        (EventType::EndermanAngerEvent, listens::<EndermanAngerEvent>),
        (EventType::MobDespawnEvent, listens::<MobDespawnEvent>),
        (
            EventType::MobSpawnEventPositionCheck,
            listens::<MobSpawnEventPositionCheck>,
        ),
        (
            EventType::MobSpawnEventSpawnPlacementCheck,
            listens::<MobSpawnEventSpawnPlacementCheck>,
        ),
        (EventType::MobSplitEvent, listens::<MobSplitEvent>),
        (
            EventType::SpawnClusterSizeEvent,
            listens::<SpawnClusterSizeEvent>,
        ),
        (
            EventType::EntityInvulnerabilityCheckEvent,
            listens::<EntityInvulnerabilityCheckEvent>,
        ),
        (
            EventType::XpOrbTargetingEvent,
            listens::<XpOrbTargetingEvent>,
        ),
    ];
    let manager = &server.plugin_manager;
    assert!(cases.iter().all(|(_, listens)| !listens(manager)));

    for (registered, (event_type, _)) in cases.iter().enumerate() {
        register_neoforge_entity_event(
            &context,
            &handler,
            EventPriority::Normal,
            true,
            *event_type,
        );
        for (index, (other, listens)) in cases.iter().enumerate() {
            assert_eq!(
                listens(manager),
                index <= registered,
                "after {event_type:?}, the handlers of {other:?}"
            );
        }
    }
}

/// The server, data pack and command events route through `register_neoforge_server_event` the
/// same way.
#[test]
fn each_server_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 7] = [
        (EventType::CommandEvent, listens::<CommandEvent>),
        (
            EventType::PlayerNegotiationEvent,
            listens::<PlayerNegotiationEvent>,
        ),
        (
            EventType::PermissionsChangedEvent,
            listens::<PermissionsChangedEvent>,
        ),
        (
            EventType::TagsUpdatedEventServerDataLoad,
            listens::<TagsUpdatedEventServerDataLoad>,
        ),
        (
            EventType::OnDatapackSyncEvent,
            listens::<OnDatapackSyncEvent>,
        ),
        (EventType::LootTableLoadEvent, listens::<LootTableLoadEvent>),
        (
            EventType::GameShuttingDownEvent,
            listens::<GameShuttingDownEvent>,
        ),
    ];
    assert_each_registers_its_own_event(
        "v0.2-server-routing-plugin",
        &cases,
        register_neoforge_server_event,
    );
}

/// The item, enchantment, loot level, slot stacking and brewing events route through
/// `register_neoforge_item_event` the same way.
#[test]
fn each_item_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 6] = [
        (
            EventType::ItemAttributeModifierEvent,
            listens::<ItemAttributeModifierEvent>,
        ),
        (
            EventType::ItemStackedOnOtherEvent,
            listens::<ItemStackedOnOtherEvent>,
        ),
        (
            EventType::GetEnchantmentLevelEvent,
            listens::<GetEnchantmentLevelEvent>,
        ),
        (
            EventType::EnchantedBlockLootEvent,
            listens::<EnchantedBlockLootEvent>,
        ),
        (
            EventType::EnchantedEntityLootEvent,
            listens::<EnchantedEntityLootEvent>,
        ),
        (
            EventType::PlayerBrewedPotionEvent,
            listens::<PlayerBrewedPotionEvent>,
        ),
    ];
    assert_each_registers_its_own_event(
        "v0.2-item-routing-plugin",
        &cases,
        register_neoforge_item_event,
    );
}

/// The sound events route through `register_neoforge_sound_event` the same way.
#[test]
fn each_sound_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 2] = [
        (
            EventType::PlayLevelSoundEventAtPosition,
            listens::<PlayLevelSoundEventAtPosition>,
        ),
        (
            EventType::PlayLevelSoundEventAtEntity,
            listens::<PlayLevelSoundEventAtEntity>,
        ),
    ];
    assert_each_registers_its_own_event(
        "v0.2-sound-routing-plugin",
        &cases,
        register_neoforge_sound_event,
    );
}
