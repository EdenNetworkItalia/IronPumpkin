//! A v0.2 handler that is registered with a name of `neoforge-events` listens to the native event
//! with that name, and to no other (#131, #136, #137, #138). This file is its own test binary, so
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
use pumpkin_wasm_host::events::{WasmPluginEventHandler, neoforge_event_name};
use pumpkin_wasm_host::{
    concurrent_store::{LegacySyncReentry, TokioSpawner, start_legacy_store},
    plugin::WasmPlugin,
    scheduler::TaskScheduler,
    state::PluginHostState,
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

/// Registers `handler` for the event `name` as the `register-event` import of the host does.
fn register(context: &Context, handler: &Arc<dyn DynEventHandler>, name: &str) {
    let name = neoforge_event_name(name).expect("the host knows the name");
    context.register_event_dyn(name, handler);
}

/// Registers the event type of each case in turn, and checks after each one that
/// exactly the events of the cases so far have a handler.
fn assert_each_registers_its_own_event(name: &str, cases: &[(&str, Listens)]) {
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

    for (registered, (event, _)) in cases.iter().enumerate() {
        register(&context, &handler, event);
        for (index, (other, listens)) in cases.iter().enumerate() {
            assert_eq!(
                listens(manager),
                index <= registered,
                "after {event:?}, the handlers of {other:?}"
            );
        }
    }
}

#[test]
fn each_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 21] = [
        ("UseItemOnBlockEvent", listens::<UseItemOnBlockEvent>),
        (
            "BlockEventEntityPlaceEvent",
            listens::<BlockEventEntityPlaceEvent>,
        ),
        (
            "BlockEventBlockToolModificationEvent",
            listens::<BlockEventBlockToolModificationEvent>,
        ),
        ("CropGrowEventPre", listens::<CropGrowEventPre>),
        ("CropGrowEventPost", listens::<CropGrowEventPost>),
        ("CreateFluidSourceEvent", listens::<CreateFluidSourceEvent>),
        ("NoteBlockEventChange", listens::<NoteBlockEventChange>),
        ("PistonEventPost", listens::<PistonEventPost>),
        ("ExplosionEventDetonate", listens::<ExplosionEventDetonate>),
        ("ExplosionEventStart", listens::<ExplosionEventStart>),
        (
            "ExplosionKnockbackEvent",
            listens::<ExplosionKnockbackEvent>,
        ),
        ("ChunkWatchEventUnWatch", listens::<ChunkWatchEventUnWatch>),
        ("GameRuleChangedEvent", listens::<GameRuleChangedEvent>),
        (
            "LevelEventPotentialSpawns",
            listens::<LevelEventPotentialSpawns>,
        ),
        ("EntityTickEventPre", listens::<EntityTickEventPre>),
        ("EntityTickEventPost", listens::<EntityTickEventPost>),
        ("PlayerTickEventPre", listens::<PlayerTickEventPre>),
        ("PlayerTickEventPost", listens::<PlayerTickEventPost>),
        ("PotionBrewEventPost", listens::<PotionBrewEventPost>),
        ("LevelTickEventPre", listens::<LevelTickEventPre>),
        ("LevelTickEventPost", listens::<LevelTickEventPost>),
    ];
    assert_each_registers_its_own_event("v0.2-routing-plugin", &cases);
}

/// The player, enchanting and grindstone events of #136 route by name the same way.
#[test]
fn each_player_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 25] = [
        ("AnvilCraftEventPre", listens::<AnvilCraftEventPre>),
        ("AnvilCraftEventPost", listens::<AnvilCraftEventPost>),
        ("ArrowNockEvent", listens::<ArrowNockEvent>),
        ("ArrowLooseEvent", listens::<ArrowLooseEvent>),
        ("CriticalHitEvent", listens::<CriticalHitEvent>),
        ("SweepAttackEvent", listens::<SweepAttackEvent>),
        ("PlayerEventBreakSpeed", listens::<PlayerEventBreakSpeed>),
        (
            "PlayerEventHarvestCheck",
            listens::<PlayerEventHarvestCheck>,
        ),
        ("PlayerEventNameFormat", listens::<PlayerEventNameFormat>),
        (
            "PlayerEventTabListNameFormat",
            listens::<PlayerEventTabListNameFormat>,
        ),
        (
            "PlayerEventStartTracking",
            listens::<PlayerEventStartTracking>,
        ),
        (
            "PlayerEventStopTracking",
            listens::<PlayerEventStopTracking>,
        ),
        (
            "AdvancementEventAdvancementProgressEvent",
            listens::<AdvancementEventAdvancementProgressEvent>,
        ),
        ("PlayerEventClone", listens::<PlayerEventClone>),
        (
            "PlayerEventLoadFromFile",
            listens::<PlayerEventLoadFromFile>,
        ),
        ("PlayerEventSaveToFile", listens::<PlayerEventSaveToFile>),
        ("PlayerFlyableFallEvent", listens::<PlayerFlyableFallEvent>),
        ("PlayerXpEventPickupXp", listens::<PlayerXpEventPickupXp>),
        (
            "ItemEntityPickupEventPre",
            listens::<ItemEntityPickupEventPre>,
        ),
        (
            "ItemEntityPickupEventPost",
            listens::<ItemEntityPickupEventPost>,
        ),
        (
            "PlayerSwitchHotbarSlotEventPost",
            listens::<PlayerSwitchHotbarSlotEventPost>,
        ),
        ("TradeWithVillagerEvent", listens::<TradeWithVillagerEvent>),
        (
            "ClientInformationUpdatedEvent",
            listens::<ClientInformationUpdatedEvent>,
        ),
        ("PlayerEnchantItemEvent", listens::<PlayerEnchantItemEvent>),
        (
            "GrindstoneEventOnTakeItem",
            listens::<GrindstoneEventOnTakeItem>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-player-routing-plugin", &cases);
}

#[test]
fn each_living_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 20] = [
        ("LivingDamageEventPre", listens::<LivingDamageEventPre>),
        ("LivingDamageEventPost", listens::<LivingDamageEventPost>),
        (
            "LivingEntityUseItemEventStart",
            listens::<LivingEntityUseItemEventStart>,
        ),
        (
            "LivingEntityUseItemEventTick",
            listens::<LivingEntityUseItemEventTick>,
        ),
        (
            "LivingEntityUseItemEventStop",
            listens::<LivingEntityUseItemEventStop>,
        ),
        ("LivingKnockBackEvent", listens::<LivingKnockBackEvent>),
        ("LivingFallEvent", listens::<LivingFallEvent>),
        ("LivingDrownEvent", listens::<LivingDrownEvent>),
        (
            "LivingExperienceDropEvent",
            listens::<LivingExperienceDropEvent>,
        ),
        ("LivingDropsEvent", listens::<LivingDropsEvent>),
        ("LivingShieldBlockEvent", listens::<LivingShieldBlockEvent>),
        (
            "LivingGetProjectileEvent",
            listens::<LivingGetProjectileEvent>,
        ),
        (
            "LivingEventLivingJumpEvent",
            listens::<LivingEventLivingJumpEvent>,
        ),
        (
            "LivingEventLivingVisibilityEvent",
            listens::<LivingEventLivingVisibilityEvent>,
        ),
        (
            "LivingDestroyBlockEvent",
            listens::<LivingDestroyBlockEvent>,
        ),
        (
            "LivingConversionEventPost",
            listens::<LivingConversionEventPost>,
        ),
        (
            "EffectParticleModificationEvent",
            listens::<EffectParticleModificationEvent>,
        ),
        (
            "MobEffectEventApplicable",
            listens::<MobEffectEventApplicable>,
        ),
        (
            "LivingEquipmentChangeEvent",
            listens::<LivingEquipmentChangeEvent>,
        ),
        (
            "CanContinueSleepingEvent",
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
    let cases: [(&str, Listens); 13] = [
        ("EntityLeaveLevelEvent", listens::<EntityLeaveLevelEvent>),
        ("EntityMobGriefingEvent", listens::<EntityMobGriefingEvent>),
        (
            "EntityStruckByLightningEvent",
            listens::<EntityStruckByLightningEvent>,
        ),
        (
            "EntityTeleportEventSpreadPlayersCommand",
            listens::<EntityTeleportEventSpreadPlayersCommand>,
        ),
        ("ProjectileImpactEvent", listens::<ProjectileImpactEvent>),
        ("EndermanAngerEvent", listens::<EndermanAngerEvent>),
        ("MobDespawnEvent", listens::<MobDespawnEvent>),
        (
            "MobSpawnEventPositionCheck",
            listens::<MobSpawnEventPositionCheck>,
        ),
        (
            "MobSpawnEventSpawnPlacementCheck",
            listens::<MobSpawnEventSpawnPlacementCheck>,
        ),
        ("MobSplitEvent", listens::<MobSplitEvent>),
        ("SpawnClusterSizeEvent", listens::<SpawnClusterSizeEvent>),
        (
            "EntityInvulnerabilityCheckEvent",
            listens::<EntityInvulnerabilityCheckEvent>,
        ),
        ("XpOrbTargetingEvent", listens::<XpOrbTargetingEvent>),
    ];
    let manager = &server.plugin_manager;
    assert!(cases.iter().all(|(_, listens)| !listens(manager)));

    for (registered, (event, _)) in cases.iter().enumerate() {
        register(&context, &handler, event);
        for (index, (other, listens)) in cases.iter().enumerate() {
            assert_eq!(
                listens(manager),
                index <= registered,
                "after {event:?}, the handlers of {other:?}"
            );
        }
    }
}

/// The server, data pack and command events route by name the same way.
#[test]
fn each_server_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 7] = [
        ("CommandEvent", listens::<CommandEvent>),
        ("PlayerNegotiationEvent", listens::<PlayerNegotiationEvent>),
        (
            "PermissionsChangedEvent",
            listens::<PermissionsChangedEvent>,
        ),
        (
            "TagsUpdatedEventServerDataLoad",
            listens::<TagsUpdatedEventServerDataLoad>,
        ),
        ("OnDatapackSyncEvent", listens::<OnDatapackSyncEvent>),
        ("LootTableLoadEvent", listens::<LootTableLoadEvent>),
        ("GameShuttingDownEvent", listens::<GameShuttingDownEvent>),
    ];
    assert_each_registers_its_own_event("v0.2-server-routing-plugin", &cases);
}

/// The item, enchantment, loot level, slot stacking and brewing events route by name the same way.
#[test]
fn each_item_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 6] = [
        (
            "ItemAttributeModifierEvent",
            listens::<ItemAttributeModifierEvent>,
        ),
        (
            "ItemStackedOnOtherEvent",
            listens::<ItemStackedOnOtherEvent>,
        ),
        (
            "GetEnchantmentLevelEvent",
            listens::<GetEnchantmentLevelEvent>,
        ),
        (
            "EnchantedBlockLootEvent",
            listens::<EnchantedBlockLootEvent>,
        ),
        (
            "EnchantedEntityLootEvent",
            listens::<EnchantedEntityLootEvent>,
        ),
        (
            "PlayerBrewedPotionEvent",
            listens::<PlayerBrewedPotionEvent>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-item-routing-plugin", &cases);
}

/// The sound events route by name the same way.
#[test]
fn each_sound_event_type_registers_its_own_event() {
    let cases: [(&str, Listens); 2] = [
        (
            "PlayLevelSoundEventAtPosition",
            listens::<PlayLevelSoundEventAtPosition>,
        ),
        (
            "PlayLevelSoundEventAtEntity",
            listens::<PlayLevelSoundEventAtEntity>,
        ),
    ];
    assert_each_registers_its_own_event("v0.2-sound-routing-plugin", &cases);
}
