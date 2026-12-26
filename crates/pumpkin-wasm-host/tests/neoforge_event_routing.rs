//! A v0.2 handler that is registered for an `EventType` by name listens to the native event that
//! the type names, and to no other (#131, #136, #137, #138). This file is its own test binary, so
//! no other test registers handlers on the shared server.
#![expect(clippy::expect_used, reason = "a test fails on the first setup error")]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::sync::Arc;

use pumpkin_core::plugin::{
    Context, DynEventHandler, EventPriority, Payload, PluginManager, PluginMetadata,
    enchantment::PlayerEnchantItemEvent,
    enchantment::{EnchantedBlockLootEvent, EnchantedEntityLootEvent, GetEnchantmentLevelEvent},
    inventory::{ItemAttributeModifierEvent, ItemStackedOnOtherEvent, PlayerBrewedPotionEvent},
    inventory::{
        grindstone_take::GrindstoneEventOnTakeItem, potion_brew_post::PotionBrewEventPost,
    },
    level::{
        BlockEventBlockToolModificationEvent, BlockEventEntityPlaceEvent, ChunkWatchEventUnWatch,
        CreateFluidSourceEvent, CropGrowEventPost, CropGrowEventPre, EntityTickEventPost,
        EntityTickEventPre, ExplosionEventDetonate, ExplosionEventStart, ExplosionKnockbackEvent,
        GameRuleChangedEvent, LevelEventPotentialSpawns, NoteBlockEventChange, PistonEventPost,
        PlayerTickEventPost, PlayerTickEventPre,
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
use pumpkin_wasm_host::{
    concurrent_store::{LegacySyncReentry, TokioSpawner, start_legacy_store},
    plugin::WasmPlugin,
    scheduler::TaskScheduler,
    state::PluginHostState,
};
use pumpkin_wasm_host::{
    context::event_type_to_name, events::WasmPluginEventHandler, pumpkin::plugin::event::EventType,
};
use wasmtime::{Config, Engine, Store};

/// A v0.2 plugin with a store and no component: enough to register a handler.
fn handler() -> Arc<dyn DynEventHandler> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    let engine = Engine::new(&config).expect("engine");
    let store = support::RUNTIME.block_on(async {
        start_legacy_store(
            "test".to_owned(),
            Store::new(&engine, PluginHostState::new()),
            LegacySyncReentry::new(),
            Arc::new(TokioSpawner::new(tokio::runtime::Handle::current())),
        )
        .await
        .expect("plugin store")
    });
    Arc::new(WasmPluginEventHandler {
        handler_id: 0,
        priority: EventPriority::Normal,
        blocking: true,
        source: "v0.2-routing-test".to_owned(),
        item_hook_event: false,
        plugin: Arc::new(WasmPlugin {
            plugin_instance: Arc::new(()),
            api_version: "0.2.1".to_owned(),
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

/// Registers `handler` for `event_type` as the `register-event` import of the host does.
fn register(context: &Context, handler: &Arc<dyn DynEventHandler>, event_type: EventType) {
    context.register_event_dyn(event_type_to_name(event_type), handler);
}

/// Registers the event type of each case in turn, and checks after each one that
/// exactly the events of the cases so far have a handler.
fn assert_each_registers_its_own_event(name: &str, cases: &[(EventType, Listens)]) {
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
        register(&context, &handler, *event_type);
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
    let cases: [(EventType, Listens); 21] = [
        (EventType::UseItemOnBlock, listens::<UseItemOnBlockEvent>),
        (
            EventType::BlockEventEntityPlace,
            listens::<BlockEventEntityPlaceEvent>,
        ),
        (
            EventType::BlockEventBlockToolModification,
            listens::<BlockEventBlockToolModificationEvent>,
        ),
        (EventType::CropGrowEventPre, listens::<CropGrowEventPre>),
        (EventType::CropGrowEventPost, listens::<CropGrowEventPost>),
        (
            EventType::CreateFluidSource,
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
            EventType::ExplosionEventStart,
            listens::<ExplosionEventStart>,
        ),
        (
            EventType::ExplosionKnockback,
            listens::<ExplosionKnockbackEvent>,
        ),
        (
            EventType::ChunkWatchEventUnWatch,
            listens::<ChunkWatchEventUnWatch>,
        ),
        (EventType::GameRuleChanged, listens::<GameRuleChangedEvent>),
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
    assert_each_registers_its_own_event("v0.2-routing-plugin", &cases);
}

/// The player, enchanting and grindstone events of #136 route by name the same way.
#[test]
fn each_player_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 25] = [
        (EventType::AnvilCraftEventPre, listens::<AnvilCraftEventPre>),
        (
            EventType::AnvilCraftEventPost,
            listens::<AnvilCraftEventPost>,
        ),
        (EventType::ArrowNock, listens::<ArrowNockEvent>),
        (EventType::ArrowLoose, listens::<ArrowLooseEvent>),
        (EventType::CriticalHit, listens::<CriticalHitEvent>),
        (EventType::SweepAttack, listens::<SweepAttackEvent>),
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
            EventType::AdvancementEventAdvancementProgress,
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
            EventType::PlayerFlyableFall,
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
            EventType::TradeWithVillager,
            listens::<TradeWithVillagerEvent>,
        ),
        (
            EventType::ClientInformationUpdated,
            listens::<ClientInformationUpdatedEvent>,
        ),
        (
            EventType::PlayerEnchantItem,
            listens::<PlayerEnchantItemEvent>,
        ),
        (
            EventType::GrindstoneEventOnTakeItem,
            listens::<GrindstoneEventOnTakeItem>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-player-routing-plugin", &cases);
}

#[test]
fn each_living_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 20] = [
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
        (EventType::LivingKnockBack, listens::<LivingKnockBackEvent>),
        (EventType::LivingFall, listens::<LivingFallEvent>),
        (EventType::LivingDrown, listens::<LivingDrownEvent>),
        (
            EventType::LivingExperienceDrop,
            listens::<LivingExperienceDropEvent>,
        ),
        (EventType::LivingDrops, listens::<LivingDropsEvent>),
        (
            EventType::LivingShieldBlock,
            listens::<LivingShieldBlockEvent>,
        ),
        (
            EventType::LivingGetProjectile,
            listens::<LivingGetProjectileEvent>,
        ),
        (
            EventType::LivingEventLivingJump,
            listens::<LivingEventLivingJumpEvent>,
        ),
        (
            EventType::LivingEventLivingVisibility,
            listens::<LivingEventLivingVisibilityEvent>,
        ),
        (
            EventType::LivingDestroyBlock,
            listens::<LivingDestroyBlockEvent>,
        ),
        (
            EventType::LivingConversionEventPost,
            listens::<LivingConversionEventPost>,
        ),
        (
            EventType::EffectParticleModification,
            listens::<EffectParticleModificationEvent>,
        ),
        (
            EventType::MobEffectEventApplicable,
            listens::<MobEffectEventApplicable>,
        ),
        (
            EventType::LivingEquipmentChange,
            listens::<LivingEquipmentChangeEvent>,
        ),
        (
            EventType::CanContinueSleeping,
            listens::<CanContinueSleepingEvent>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-living-routing-plugin", &cases);
}

/// The entity events of #138 route by name the same way.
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
            EventType::EntityLeaveLevel,
            listens::<EntityLeaveLevelEvent>,
        ),
        (
            EventType::EntityMobGriefing,
            listens::<EntityMobGriefingEvent>,
        ),
        (
            EventType::EntityStruckByLightning,
            listens::<EntityStruckByLightningEvent>,
        ),
        (
            EventType::EntityTeleportEventSpreadPlayersCommand,
            listens::<EntityTeleportEventSpreadPlayersCommand>,
        ),
        (
            EventType::ProjectileImpact,
            listens::<ProjectileImpactEvent>,
        ),
        (EventType::EndermanAnger, listens::<EndermanAngerEvent>),
        (EventType::MobDespawn, listens::<MobDespawnEvent>),
        (
            EventType::MobSpawnEventPositionCheck,
            listens::<MobSpawnEventPositionCheck>,
        ),
        (
            EventType::MobSpawnEventSpawnPlacementCheck,
            listens::<MobSpawnEventSpawnPlacementCheck>,
        ),
        (EventType::MobSplit, listens::<MobSplitEvent>),
        (
            EventType::SpawnClusterSize,
            listens::<SpawnClusterSizeEvent>,
        ),
        (
            EventType::EntityInvulnerabilityCheck,
            listens::<EntityInvulnerabilityCheckEvent>,
        ),
        (EventType::XpOrbTargeting, listens::<XpOrbTargetingEvent>),
    ];
    let manager = &server.plugin_manager;
    assert!(cases.iter().all(|(_, listens)| !listens(manager)));

    for (registered, (event_type, _)) in cases.iter().enumerate() {
        register(&context, &handler, *event_type);
        for (index, (other, listens)) in cases.iter().enumerate() {
            assert_eq!(
                listens(manager),
                index <= registered,
                "after {event_type:?}, the handlers of {other:?}"
            );
        }
    }
}

/// The server, data pack and command events route by name the same way.
#[test]
fn each_server_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 7] = [
        (EventType::Command, listens::<CommandEvent>),
        (
            EventType::PlayerNegotiation,
            listens::<PlayerNegotiationEvent>,
        ),
        (
            EventType::PermissionsChanged,
            listens::<PermissionsChangedEvent>,
        ),
        (
            EventType::TagsUpdatedEventServerDataLoad,
            listens::<TagsUpdatedEventServerDataLoad>,
        ),
        (EventType::OnDatapackSync, listens::<OnDatapackSyncEvent>),
        (EventType::LootTableLoad, listens::<LootTableLoadEvent>),
        (
            EventType::GameShuttingDown,
            listens::<GameShuttingDownEvent>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-server-routing-plugin", &cases);
}

/// The item, enchantment, loot level, slot stacking and brewing events route by name the same way.
#[test]
fn each_item_event_type_registers_its_own_event() {
    let cases: [(EventType, Listens); 6] = [
        (
            EventType::ItemAttributeModifier,
            listens::<ItemAttributeModifierEvent>,
        ),
        (
            EventType::ItemStackedOnOther,
            listens::<ItemStackedOnOtherEvent>,
        ),
        (
            EventType::GetEnchantmentLevel,
            listens::<GetEnchantmentLevelEvent>,
        ),
        (
            EventType::EnchantedBlockLoot,
            listens::<EnchantedBlockLootEvent>,
        ),
        (
            EventType::EnchantedEntityLoot,
            listens::<EnchantedEntityLootEvent>,
        ),
        (
            EventType::PlayerBrewedPotion,
            listens::<PlayerBrewedPotionEvent>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-item-routing-plugin", &cases);
}

/// The sound events route by name the same way.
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
    assert_each_registers_its_own_event("v0.2-sound-routing-plugin", &cases);
}
