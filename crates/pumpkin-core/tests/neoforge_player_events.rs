//! The `NeoForge` player events (`event.entity.player`, task 2.12 of
//! `openspec/changes/archive/2026-12-29-neoforge-shaped-plugin-api`) as Pumpkin events: one test per row that
//! fires from its `NeoForge` fire site, the cancel and write-back tests of the player family and
//! the concrete parent `PlayerContainerEvent`, against a server of the support module.
//!
//! Each test filters its handlers by the names of its own players, because the handlers stay
//! registered on the shared server.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use pumpkin_core::world::{BlockCapture, portal::PortalType};
use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        experience_orb::ExperienceOrbEntity,
        item::ItemEntity,
        mob::Mob,
        passive::{
            villager::{GossipType, VillagerEntity},
            wandering_trader::WanderingTraderEntity,
        },
        player::Player,
        player::advancement::PlayerAdvancement,
        r#type::from_type,
    },
    item::{ItemBehaviour, items::bow::BowItem},
    net::{ClientPlatform, java::neoforge::NegotiatedState},
    plugin::{
        BoxFuture, Cancellable, EventHandler, EventPriority, ParentEventHandler, Payload,
        PluginMetadata,
        block::{
            block_damage::BlockDamageEvent, block_multi_place::BlockMultiPlaceEvent,
            block_place::BlockPlaceEvent,
        },
        entity::item_spawn::ItemSpawnEvent,
        inventory::inventory_open::InventoryOpenEvent,
        living::{ItemDrop, LivingDropsEvent},
        player::{
            AdvancementEventAdvancementProgressEvent, AnvilCraftEventPost, AnvilCraftEventPre,
            ArrowLooseEvent, ArrowNockEvent, ClientInformationUpdatedEvent, CriticalHitEvent,
            InventoryCloseEvent, ItemEntityPickupEventPost, ItemEntityPickupEventPre,
            PlayerContainerEvent, PlayerEventBreakSpeed, PlayerEventClone, PlayerEventHarvestCheck,
            PlayerEventLoadFromFile, PlayerEventNameFormat, PlayerEventSaveToFile,
            PlayerEventStartTracking, PlayerEventStopTracking, PlayerEventTabListNameFormat,
            PlayerFlyableFallEvent, PlayerRespawnEvent, PlayerSwitchHotbarSlotEventPost,
            PlayerXpEventPickupXp, SweepAttackEvent, TradeWithVillagerEvent, UseItemOnBlockEvent,
            item_held::PlayerItemHeldEvent,
            player_interact_event::{InteractAction, PlayerInteractEvent},
            player_spawn_location::PlayerSpawnLocationEvent,
            use_item_on_block::UsePhase,
        },
        results::{InteractionResult, TriState},
        startup::create_context,
    },
    server::Server,
    world::entity_tracker::TrackedEntity,
};
use pumpkin_data::{
    Block, Enchantment,
    block_properties::{AttachFace, LeverLikeProperties},
    damage::DamageType,
    data_component_impl::{EnchantmentsImpl, EquipmentSlot},
    dimension::Dimension,
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
    statistic::StatisticCategory,
};
use pumpkin_inventory::{
    SimpleInventory,
    anvil::AnvilScreenHandler,
    inventory::Inventory,
    merchant::merchant_screen_handler::MerchantScreenHandler,
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler},
};
use pumpkin_protocol::{
    codec::{
        item_stack_seralizer::{ItemStackSerializer, OptionalItemStackHash},
        var_int::VarInt,
    },
    java::{
        client::play::{CAcknowledgeBlockChange, CBlockUpdate, CSetPlayerInventory, MerchantOffer},
        packet_decoder::TCPNetworkDecoder,
        server::play::{
            SClickSlot, SClientInformationPlay, SPlayerAction, SSetHeldItem, SUseItem, SUseItemOn,
            SlotActionType, Status,
        },
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
    text::TextComponent,
};
use pumpkin_world::world::BlockFlags;

type Log = Arc<Mutex<Vec<String>>>;

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

/// A blocking handler that runs a closure on the event.
struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// Registers a blocking handler for `E` with priority `Normal` and without receive-canceled.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    on_with::<E, F>(EventPriority::Normal, false, handler);
}

fn on_with<E, F>(priority: EventPriority, receive_canceled: bool, handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        priority,
        true,
        receive_canceled,
    );
}

fn named(player: &Player, name: &str) -> bool {
    player.gameprofile.name == name
}

/// Moves `player` to its own spot, away from the players of the other tests.
/// Puts `player` at `x`, with its client loaded: nothing hurts a player still loading in.
fn place(player: &Player, x: f64) {
    player.set_client_loaded(true);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 100.0, 0.0));
}

/// Runs `action` on another thread and waits for it: a handler that deadlocks fails the test
/// instead of hanging it.
fn finish_within(player: &Arc<Player>, action: impl FnOnce(&Arc<Player>) + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let player = player.clone();
    std::thread::spawn(move || {
        action(&player);
        let _ = done.send(());
    });
    finished
        .recv_timeout(support::SLOW_RUNNER)
        .unwrap_or_else(|_| panic!("the action did not finish: a handler deadlocked or panicked"));
}

/// Left-clicks `slot` of the open screen with the sync id `sync_id`.
fn click(player: &Arc<Player>, sync_id: i32, slot: i16) {
    let packet = SClickSlot {
        sync_id: VarInt(sync_id),
        revision: VarInt(0),
        slot,
        button: SClickSlot::BUTTON_LEFT,
        mode: SlotActionType::Pickup,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    };
    finish_within(player, move |player| {
        player.on_slot_click(packet, support::server());
    });
}

fn java_client(player: &Player) -> &pumpkin_core::net::java::JavaClient {
    let ClientPlatform::Java(client) = player.client.as_ref() else {
        panic!("the support players are Java players");
    };
    client
}

fn health(player: &Player) -> f32 {
    player.living_entity.health.load()
}

/// Lets `attacker` attack `victim` with a full attack cooldown.
fn attack(attacker: &Arc<Player>, victim: &Arc<Player>) {
    attacker.last_attacked_ticks.store(100, Ordering::Relaxed);
    let victim: Arc<dyn EntityBase> = victim.clone();
    let attacker = attacker.clone();
    finish_within(&attacker, move |attacker| attacker.attack(&victim));
}

#[test]
fn change_a_settable_field_critical_hit_event() {
    let _serial = support::serial();
    let attacker = support::player("CritAttacker");
    let victim = support::player("CritVictim");
    place(&attacker, 1000.0);
    place(&victim, 1000.0);
    let seen = log();
    let seen_by_handler = seen.clone();
    let victim_id = victim.living_entity.entity.entity_id;
    on::<CriticalHitEvent, _>(move |event| {
        if !named(&event.player, "CritAttacker") {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {} {}",
                event.target.get_entity().entity_id == victim_id,
                event.vanilla_critical,
                event.vanilla_multiplier
            ),
        );
        event.critical_hit = true;
        event.damage_multiplier = 3.0;
    });

    let before = health(&victim);
    attack(&attacker, &victim);

    // A fist deals 1 damage; the handler made the hit critical with a multiplier of 3.
    assert_eq!(entries(&seen), ["true false 1"]);
    assert!(
        (before - health(&victim) - 3.0).abs() < 1e-4,
        "{before} -> {}",
        health(&victim)
    );
}

#[test]
fn forced_critical_hit_keeps_the_sprint_knockback_and_the_mace_smash() {
    let _serial = support::serial();
    let sprinter = support::player("CritSprinter");
    let macer = support::player("CritMacer");
    let victim = support::player("CritTarget");
    let smashed = support::player("SmashTarget");
    for player in [&sprinter, &macer, &victim, &smashed] {
        place(player, 1500.0);
    }
    on::<CriticalHitEvent, _>(|event| {
        if named(&event.player, "CritSprinter") || named(&event.player, "CritMacer") {
            // A falling mace hit is critical in vanilla `Player.attack`, a sprint hit is not.
            assert_eq!(event.vanilla_critical, named(&event.player, "CritMacer"));
            event.critical_hit = true;
            event.damage_multiplier = 2.0;
        }
    });

    // A sprint hit pushes the victim (`combat::handle_knockback`), which slows the attacker.
    let entity = &sprinter.living_entity.entity;
    entity.set_sprinting(true);
    entity.velocity.store(Vector3::new(1.0, 0.0, 1.0));
    attack(&sprinter, &victim);
    let velocity = entity.velocity.load();
    assert!((velocity.x - 0.6).abs() < 1e-6, "{velocity:?}");

    // A falling mace hit smashes: 1.5 damage per fallen block, and the fall distance resets.
    macer
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::MACE));
    macer
        .living_entity
        .entity
        .on_ground
        .store(false, Ordering::Relaxed);
    macer.living_entity.entity.fall_distance.store(8.0);
    let before = health(&smashed);
    attack(&macer, &smashed);
    let dealt = before - health(&smashed);
    assert!(dealt >= 12.0, "{before} -> {}", health(&smashed));
    assert!(macer.living_entity.entity.fall_distance.load().abs() < 1e-6);
}

#[test]
fn cancel_sweep_attack_event() {
    let _serial = support::serial();
    let attacker = support::player("SweepAttacker");
    let victim = support::player("SweepVictim");
    let neighbour = support::player("SweepNeighbour");
    for player in [&attacker, &victim, &neighbour] {
        place(player, 2000.0);
    }
    let later = Arc::new(AtomicBool::new(false));
    let later_ran = later.clone();
    on_with::<SweepAttackEvent, _>(EventPriority::High, false, |event| {
        if !named(&event.player, "SweepAttacker") {
            return;
        }
        assert!(!event.vanilla_sweep, "a fist never sweeps in vanilla");
        // A cancel keeps the value of `sweeping`, as in NeoForge.
        event.sweeping = true;
        event.set_cancelled(true);
    });
    on_with::<SweepAttackEvent, _>(EventPriority::Low, false, move |event| {
        if named(&event.player, "SweepAttacker") {
            later_ran.store(true, Ordering::Relaxed);
            event.sweeping = false;
        }
    });

    let before = health(&neighbour);
    attack(&attacker, &victim);

    assert!(!later.load(Ordering::Relaxed));
    assert!(
        health(&neighbour) < before,
        "the sweep reached the neighbour"
    );
}

#[test]
fn one_event_per_fire_site_break_speed_and_harvest_check() {
    let _serial = support::serial();
    let player = support::player("Miner");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    on::<PlayerEventBreakSpeed, _>(move |event| {
        if !named(&event.player, "Miner") {
            return;
        }
        assert_eq!(event.pos, Some(BlockPos::new(3, 64, 3)));
        event.new_speed = event.original_speed * 2.0;
        if cancel_flag.load(Ordering::Relaxed) {
            event.set_cancelled(true);
        }
    });
    on::<PlayerEventHarvestCheck, _>(|event| {
        if named(&event.player, "Miner") && event.pos == BlockPos::new(3, 64, 3) {
            assert!(!event.can_harvest, "a fist does not harvest stone");
            event.can_harvest = true;
        }
    });

    let state = Block::STONE.default_state;
    let pos = BlockPos::new(3, 64, 3);
    assert!(player.can_harvest(state, &Block::STONE, &pos));
    assert!(!player.can_harvest(state, &Block::STONE, &BlockPos::new(4, 64, 4)));
    let speed = pumpkin_core::block::calc_block_breaking(&player, state, &Block::STONE, &pos);
    // The handler doubles the speed; stone has hardness 1.5, and the harvest check makes the
    // divisor 30.
    let expected = 2.0 * player.get_mining_speed(&Block::STONE) / 1.5 / 30.0;
    assert!((speed - expected).abs() < 1e-6, "{speed}");

    cancel.store(true, Ordering::Relaxed);
    let speed = pumpkin_core::block::calc_block_breaking(&player, state, &Block::STONE, &pos);
    assert!(speed < 0.0, "a cancel makes the block unbreakable: {speed}");
}

/// Gives `player` a bow in the selected slot and `arrows` arrows in the slot next to it.
fn bow_and_arrows(player: &Player, arrows: u8) {
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(1, &Item::BOW));
    inventory.set_stack(1, ItemStack::new(arrows, &Item::ARROW));
}

fn arrows(player: &Player) -> u8 {
    player.inventory().get_stack(1).item_count
}

#[test]
fn cancel_arrow_nock_event() {
    let _serial = support::serial();
    let player = support::player("Archer");
    bow_and_arrows(&player, 4);
    on::<ArrowNockEvent, _>(|event| {
        if named(&event.player, "Archer") {
            assert!(event.has_ammo);
            assert_eq!(event.bow.item, &Item::BOW);
            event.set_cancelled(true);
        }
    });

    player
        .living_entity
        .item_use_time
        .store(0, Ordering::Relaxed);
    BowItem.normal_use(&Item::BOW, &player);

    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        0,
        "a cancelled nock does not draw the bow"
    );
}

#[test]
fn change_a_settable_field_arrow_loose_event() {
    let _serial = support::serial();
    let player = support::player("Looser");
    place(&player, 3000.0);
    bow_and_arrows(&player, 4);
    let charge = Arc::new(Mutex::new(None::<i32>));
    let cancel = Arc::new(AtomicBool::new(false));
    let (charge_set, cancel_flag) = (charge.clone(), cancel.clone());
    on::<ArrowLooseEvent, _>(move |event| {
        if !named(&event.player, "Looser") {
            return;
        }
        assert_eq!(event.charge, 20);
        let set = *charge_set.lock().unwrap();
        if let Some(charge) = set {
            event.charge = charge;
        }
        if cancel_flag.load(Ordering::Relaxed) {
            event.set_cancelled(true);
        }
    });
    let release = || {
        player
            .living_entity
            .item_use_time
            .store(BowItem::USE_DURATION - 20, Ordering::Relaxed);
        BowItem::release_bow(&player, &ItemStack::new(1, &Item::BOW));
    };

    release();
    assert_eq!(arrows(&player), 3, "a full draw shoots an arrow");

    // A charge under 3 ticks shoots nothing.
    *charge.lock().unwrap() = Some(1);
    release();
    assert_eq!(arrows(&player), 3);

    *charge.lock().unwrap() = None;
    cancel.store(true, Ordering::Relaxed);
    release();
    assert_eq!(arrows(&player), 3, "a cancel shoots nothing");
}

fn count_of(player: &Player, item: &'static Item) -> u32 {
    let inventory = player.inventory();
    (0..36)
        .map(|slot| inventory.get_stack(slot))
        .filter(|stack| stack.item == item)
        .map(|stack| u32::from(stack.item_count))
        .sum()
}

fn spawn_item(player: &Player, stack: ItemStack) -> Arc<ItemEntity> {
    let world = player.world();
    let entity = Entity::new(
        world.clone(),
        player.living_entity.entity.pos.load(),
        &EntityType::ITEM,
    );
    let item = Arc::new(ItemEntity::new(entity, stack));
    world.spawn_entity(item.clone());
    item
}

#[test]
fn one_event_per_fire_site_item_entity_pickup_events() {
    let _serial = support::serial();
    let player = support::player("Picker");
    let decision = Arc::new(Mutex::new(TriState::False));
    let decided = decision.clone();
    let posts = log();
    let (pre, posted) = (posts.clone(), posts.clone());
    on::<ItemEntityPickupEventPre, _>(move |event| {
        if named(&event.player, "Picker") {
            push(&pre, "pre");
            event.can_pickup = *decided.lock().unwrap();
        }
    });
    on::<ItemEntityPickupEventPost, _>(move |event| {
        if named(&event.player, "Picker") {
            push(
                &posted,
                format!(
                    "{} {} {}",
                    event.original_stack.item.registry_key,
                    event.original_stack.item_count,
                    event.current_stack.item_count
                ),
            );
        }
    });

    // Vanilla calls `playerTouch` only for a living player that is not a spectator: the world
    // tick touches nothing for a spectator.
    let item = spawn_item(&player, ItemStack::new(5, &Item::EMERALD));
    player.gamemode.store(GameMode::Spectator);
    support::world().tick(support::server());
    player.gamemode.store(GameMode::Survival);
    assert!(entries(&posts).is_empty());

    // `False` refuses the pickup, `True` ignores the pickup delay of a new item entity.
    assert!(item.get_pickup_delay() > 0);
    item.on_player_collision(&player);
    assert_eq!(count_of(&player, &Item::EMERALD), 0);

    *decision.lock().unwrap() = TriState::True;
    item.on_player_collision(&player);
    assert_eq!(count_of(&player, &Item::EMERALD), 5);
    assert_eq!(entries(&posts), ["pre", "pre", "emerald 5 0"]);
}

#[test]
fn cancel_pickup_xp_event() {
    let _serial = support::serial();
    let player = support::player("XpPicker");
    let cancel = Arc::new(AtomicBool::new(true));
    let cancel_flag = cancel.clone();
    on::<PlayerXpEventPickupXp, _>(move |event| {
        if named(&event.player, "XpPicker") {
            assert_eq!(event.amount, 5);
            event.set_cancelled(cancel_flag.load(Ordering::Relaxed));
        }
    });
    let world = player.world();
    let orb = Arc::new(ExperienceOrbEntity::new(
        Entity::new(
            world.clone(),
            player.living_entity.entity.pos.load(),
            &EntityType::EXPERIENCE_ORB,
        ),
        5,
    ));
    world.spawn_entity(orb.clone());
    *player.experience_pick_up_delay.lock().unwrap() = 0;

    orb.on_player_collision(&player);
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 0);
    assert_eq!(*player.experience_pick_up_delay.lock().unwrap(), 0);

    cancel.store(false, Ordering::Relaxed);
    orb.on_player_collision(&player);
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 5);
}

#[test]
fn one_event_per_fire_site_switch_hotbar_slot_event_post() {
    let _serial = support::serial();
    let player = support::player("SlotSwitcher");
    player.inventory().set_selected_slot(2);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<PlayerSwitchHotbarSlotEventPost, _>(move |event| {
        if named(&event.player, "SlotSwitcher") {
            push(
                &seen_by_handler,
                format!(
                    "{} {} {}",
                    event.old_slot_index,
                    event.new_slot_index,
                    event.player.inventory().get_selected_slot()
                ),
            );
        }
    });

    // The second packet selects the selected slot: `NeoForge` fires only on a change.
    for _ in 0..2 {
        java_client(&player).handle_set_held_item(
            support::server(),
            &player,
            &SSetHeldItem { slot: 5 },
        );
    }

    assert_eq!(entries(&seen), ["2 5 5"]);
}

/// Loads the chunk of `pos` for the rest of the process and sets `pos` to stone, so a dig has
/// a block to break.
fn stone_at(pos: BlockPos) {
    block_at(pos, &Block::STONE);
    assert!(is_stone(pos));
}

/// Loads the chunk of `pos` for the rest of the process and sets `pos` to the default state of
/// `block`.
fn block_at(pos: BlockPos, block: &Block) {
    let world = support::world();
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
}

fn is_stone(pos: BlockPos) -> bool {
    support::world().get_block_state_id(&pos) == Block::STONE.default_state.id
}

type Peer = TCPNetworkDecoder<tokio::io::BufReader<tokio::net::TcpStream>>;

/// Sends the block change ack of `player` and reads its packets until the ack. Returns the
/// state ids of the block updates at `pos` before the ack, and the acked sequence.
fn block_updates_until_ack(player: &Player, peer: &mut Peer, pos: BlockPos) -> (Vec<u16>, i32) {
    player.process_inbound_packets(&player.world());
    support::RUNTIME.block_on(async {
        let mut updates = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), peer.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            let mut body = &packet.payload[..];
            if packet.id == CBlockUpdate::to_id(CURRENT_MC_VERSION) {
                if BlockPos::from_i64(body.get_i64_be().unwrap()) == pos {
                    let state = body.get_var_int().unwrap().0;
                    updates.push(u16::try_from(state).unwrap());
                }
            } else if packet.id == CAcknowledgeBlockChange::to_id(CURRENT_MC_VERSION) {
                return (updates, body.get_var_int().unwrap().0);
            }
        }
    })
}

/// A survival dig action of `status` at `pos`.
const fn dig(status: Status, pos: BlockPos, sequence: i32) -> SPlayerAction {
    SPlayerAction {
        status: VarInt(status as i32),
        position: pos,
        face: 1,
        sequence: VarInt(sequence),
    }
}

/// `PlayerInteractEvent.LeftClickBlock` fires first for each dig action (start, abort, stop)
/// with the action, the face and the main hand, as `ServerPlayerGameMode.handleBlockBreakAction`
/// of `NeoForge` 26.3, and a cancel at the start stops the dig before `BlockDamageEvent`. After a
/// cancelled start, the finish of the dig that the client still sends breaks nothing and
/// re-syncs the block.
#[test]
fn left_click_block_fires_at_the_dig_start() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("Digger", NegotiatedState::default());
    player.set_client_loaded(true);
    // The block is next to the spawn.
    player.permission_lvl.store(PermissionLvl::Four);
    let pos = player
        .get_entity()
        .block_pos
        .load()
        .offset(Vector3::new(1, -1, 0));
    stone_at(pos);
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = log();
    let (clicks, cancel_flag) = (seen.clone(), cancel.clone());
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Digger") && event.action == InteractAction::LeftClickBlock {
            push(
                &clicks,
                format!(
                    "{:?} {:?} {:?} {}",
                    event.left_click_action.unwrap(),
                    event.clicked_face.unwrap(),
                    event.hand,
                    event.clicked_pos.unwrap()
                ),
            );
            event.set_cancelled(cancel_flag.load(Ordering::Relaxed));
        }
    });
    let damage = seen.clone();
    on::<BlockDamageEvent, _>(move |event| {
        if named(&event.player, "Digger") {
            push(&damage, "damage".to_owned());
            event.set_cancelled(true);
        }
    });

    let client = java_client(&player);
    let server = support::server();
    client.handle_player_action(&player, &dig(Status::StartedDigging, pos, 1), server);
    client.handle_player_action(&player, &dig(Status::CancelledDigging, pos, 1), server);
    cancel.store(true, Ordering::Relaxed);
    client.handle_player_action(&player, &dig(Status::StartedDigging, pos, 1), server);
    let start = format!("Start Up Right {pos}");
    let abort = format!("Abort Up Right {pos}");
    assert_eq!(
        entries(&seen),
        [start.as_str(), "damage", abort.as_str(), start.as_str()]
    );
    let stone = Block::STONE.default_state.id.as_u16();
    let (updates, acked) = block_updates_until_ack(&player, &mut peer, pos);
    assert_eq!(
        (updates.last(), acked),
        (Some(&stone), 1),
        "the cancel re-syncs the block"
    );

    client.handle_player_action(&player, &dig(Status::FinishedDigging, pos, 2), server);
    assert!(
        is_stone(pos),
        "the finish after a cancelled start broke the block"
    );
    assert_eq!(
        block_updates_until_ack(&player, &mut peer, pos),
        (vec![stone], 2),
        "the finish re-syncs the block and acks"
    );
    assert_eq!(
        entries(&seen).last().map(String::as_str),
        Some(format!("Stop Up Right {pos}").as_str())
    );
}

/// A finish breaks only the block of the started dig, as `STOP_DESTROY_BLOCK` breaks only at
/// `destroyPos` in `ServerPlayerGameMode.handleBlockBreakAction`.
#[test]
fn finished_digging_breaks_only_the_started_dig() {
    let _serial = support::serial();
    let player = support::player("Finisher");
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    let feet = player.get_entity().block_pos.load();
    // The spawn is at x 0, z 0: only offsets of zero or more keep both blocks in one chunk.
    let (started, other) = (
        feet.offset(Vector3::new(0, -1, 1)),
        feet.offset(Vector3::new(1, -1, 0)),
    );
    stone_at(started);
    stone_at(other);

    let client = java_client(&player);
    let server = support::server();
    client.handle_player_action(&player, &dig(Status::FinishedDigging, other, 1), server);
    assert!(
        is_stone(other),
        "a finish with no started dig broke the block"
    );

    client.handle_player_action(&player, &dig(Status::StartedDigging, started, 2), server);
    client.handle_player_action(&player, &dig(Status::FinishedDigging, other, 3), server);
    assert!(
        is_stone(other),
        "a finish away from the started dig broke the block"
    );

    // Vanilla breaks on a finish once the progress of the dig reaches 0.7: a bare hand on
    // stone, off the ground as this player is, needs 525 ticks.
    player.tick_counter.fetch_add(1000, Ordering::Relaxed);
    client.handle_player_action(&player, &dig(Status::FinishedDigging, started, 4), server);
    assert!(
        !is_stone(started),
        "the finish of the started dig kept the block"
    );
}

/// `ServerGamePacketListenerImpl.handlePlayerAction` sends `CHANGE_DESTROY_DIRECTION` through
/// `handleBlockBreakAction` as well, and `NeoForge` maps it to the `START` action of
/// `PlayerInteractEvent.LeftClickBlock`: the event fires, and a cancel re-syncs the block.
#[test]
fn left_click_block_fires_for_the_change_of_the_destroy_direction() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("Redirector", NegotiatedState::default());
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    let pos = player
        .get_entity()
        .block_pos
        .load()
        .offset(Vector3::new(1, -1, 1));
    stone_at(pos);
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let seen = log();
    let clicks = seen.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Redirector") && event.action == InteractAction::LeftClickBlock {
            push(
                &clicks,
                format!(
                    "{:?} {:?} {}",
                    event.left_click_action.unwrap(),
                    event.clicked_face.unwrap(),
                    event.clicked_pos.unwrap()
                ),
            );
            event.set_cancelled(true);
        }
    });

    let client = java_client(&player);
    client.handle_player_action(
        &player,
        &dig(Status::ChangeDestroyDirection, pos, 1),
        support::server(),
    );

    assert_eq!(entries(&seen), [format!("Start Up {pos}")]);
    let stone = Block::STONE.default_state.id.as_u16();
    assert_eq!(
        block_updates_until_ack(&player, &mut peer, pos),
        (vec![stone], 1),
        "the cancel re-syncs the block and acks"
    );
    assert_eq!(
        player.mining_face.load(Ordering::Relaxed),
        0,
        "a cancel leaves the stored face as it was"
    );
}

/// `handleBlockBreakAction` posts `LeftClickBlock` before it stores the new face of
/// `CHANGE_DESTROY_DIRECTION`: a handler that does not cancel sees the old face stored, and the
/// new face is stored after it.
#[test]
fn the_change_of_the_destroy_direction_stores_the_face_after_the_event() {
    let _serial = support::serial();
    let player = support::player("Facer");
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    let pos = player
        .get_entity()
        .block_pos
        .load()
        .offset(Vector3::new(1, -1, 1));
    stone_at(pos);
    let seen = log();
    let clicks = seen.clone();
    let watched = player.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Facer") && event.action == InteractAction::LeftClickBlock {
            push(
                &clicks,
                format!("stored {}", watched.mining_face.load(Ordering::Relaxed)),
            );
        }
    });

    java_client(&player).handle_player_action(
        &player,
        &dig(Status::ChangeDestroyDirection, pos, 1),
        support::server(),
    );

    assert_eq!(entries(&seen), ["stored 0"]);
    assert_eq!(player.mining_face.load(Ordering::Relaxed), 1);
}

/// A right click of the main hand on the top face of `pos`, at the middle of the face.
const fn use_on_top(pos: BlockPos, sequence: i32) -> SUseItemOn {
    SUseItemOn {
        hand: VarInt(0),
        position: pos,
        face: VarInt(1),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(sequence),
    }
}

/// A survival player named `name` next to the spawn, with a stack of stone in the main hand.
fn stone_holder(name: &str) -> Arc<Player> {
    let player = support::player(name);
    player.set_client_loaded(true);
    // The blocks are next to the spawn.
    player.permission_lvl.store(PermissionLvl::Four);
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(64, &Item::STONE));
    player
}

/// The block at `offset` from the block of the feet of `player`.
fn near_feet(player: &Player, offset: Vector3<i32>) -> BlockPos {
    player.get_entity().block_pos.load().offset(offset)
}

fn use_item_on(player: &Arc<Player>, packet: &SUseItemOn) {
    assert!(
        java_client(player)
            .handle_use_item_on(player, packet, support::server())
            .is_ok()
    );
}

/// Sends the block change ack of `player` and reads its packets until the ack. Returns the
/// slots of the `CSetPlayerInventory` packets before the ack.
fn slot_updates_until_ack(player: &Player, peer: &mut Peer) -> Vec<i32> {
    player.process_inbound_packets(&player.world());
    support::RUNTIME.block_on(async {
        let mut slots = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), peer.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            let mut body = &packet.payload[..];
            if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION) {
                slots.push(body.get_var_int().unwrap().0);
            } else if packet.id == CAcknowledgeBlockChange::to_id(CURRENT_MC_VERSION) {
                return slots;
            }
        }
    })
}

/// A cancelled `BlockPlaceEvent` re-sends the slot of the hand to the client, as
/// `CommonHooks.onPlaceItemIntoWorld` does: the client predicted that the stack shrinks.
#[test]
fn a_cancelled_placement_resyncs_the_slot_of_the_hand() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("Resyncer", NegotiatedState::default());
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(64, &Item::STONE));
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let target = near_feet(&player, Vector3::new(1, -2, 1));
    let (placed, cancelled) = (
        near_feet(&player, Vector3::new(1, -1, 1)),
        near_feet(&player, Vector3::new(2, -1, 1)),
    );
    stone_at(target);
    stone_at(target.offset(Vector3::new(1, 0, 0)));
    block_at(placed, &Block::AIR);
    block_at(cancelled, &Block::AIR);
    on::<BlockPlaceEvent, _>(move |event| {
        if event.block_position == cancelled {
            event.set_cancelled(true);
        }
    });

    // A placement that goes through sends the slot with its new count, which clears the pipe.
    use_item_on(&player, &use_on_top(target, 1));
    assert!(is_stone(placed));
    assert_eq!(slot_updates_until_ack(&player, &mut peer), [0]);

    use_item_on(
        &player,
        &use_on_top(target.offset(Vector3::new(1, 0, 0)), 2),
    );
    assert!(!is_stone(cancelled), "the cancel placed the stone");
    assert_eq!(
        slot_updates_until_ack(&player, &mut peer),
        [0],
        "the cancel re-sends the slot of the hand"
    );
}

/// A position of the item use test `slot`, in the air above y = 120 away from the other tests.
const fn use_spot(slot: i32) -> BlockPos {
    BlockPos::new(8 + 16 * slot, 120, 8)
}

/// A player named `name` that holds `stack` in the main hand, next to `target`.
fn item_user(name: &str, stack: ItemStack, target: BlockPos) -> Arc<Player> {
    let player = support::player(name);
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, stack);
    player.living_entity.entity.set_pos(Vector3::new(
        f64::from(target.0.x) - 2.5,
        f64::from(target.0.y),
        f64::from(target.0.z) + 0.5,
    ));
    player
}

/// Logs the place events of the player `name`: `place <placed> <replaced> <against> <pos>` for
/// `BlockPlaceEvent` and `multi <count>` for `BlockMultiPlaceEvent`. A handler cancels when
/// `cancel` is set.
fn log_place_events(name: &'static str, cancel: bool) -> Log {
    let seen = log();
    let single = seen.clone();
    on::<BlockPlaceEvent, _>(move |event| {
        if named(&event.player, name) {
            push(
                &single,
                format!(
                    "place {} {} {} {}",
                    event.block_placed.name,
                    Block::from_state_id(event.replaced_state.id).name,
                    event.block_placed_against.name,
                    event.block_position
                ),
            );
            event.set_cancelled(cancel);
        }
    });
    let multi = seen.clone();
    on::<BlockMultiPlaceEvent, _>(move |event| {
        if named(&event.player, name) {
            push(&multi, format!("multi {}", event.placed_blocks.len()));
            event.set_cancelled(cancel);
        }
    });
    seen
}

/// Flint and steel on the top of stone sets fire above it: `NeoForge` posts `EntityPlaceEvent`
/// for it, as `ItemStack.useOn` runs through `CommonHooks.onPlaceItemIntoWorld`.
#[test]
fn flint_and_steel_posts_the_place_event_for_the_fire() {
    let _serial = support::serial();
    let target = use_spot(1);
    block_at(target, &Block::STONE);
    block_at(target.up(), &Block::AIR);
    let player = item_user(
        "FlintUser",
        ItemStack::new(1, &Item::FLINT_AND_STEEL),
        target,
    );
    let seen = log_place_events("FlintUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place fire air stone {}", target.up())]
    );
    assert_eq!(support::world().get_block(&target.up()), &Block::FIRE);
}

/// A fire charge sets fire as a flint and steel does.
#[test]
fn fire_charge_posts_the_place_event_for_the_fire() {
    let _serial = support::serial();
    let target = use_spot(2);
    block_at(target, &Block::STONE);
    block_at(target.up(), &Block::AIR);
    let player = item_user("ChargeUser", ItemStack::new(1, &Item::FIRE_CHARGE), target);
    let seen = log_place_events("ChargeUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place fire air stone {}", target.up())]
    );
}

/// An axe strips a log: the stripped log is the placed block.
#[test]
fn axe_posts_the_place_event_for_the_stripped_block() {
    let _serial = support::serial();
    let target = use_spot(3);
    block_at(target.down(), &Block::DIRT);
    block_at(target, &Block::OAK_LOG);
    let player = item_user("AxeUser", ItemStack::new(1, &Item::IRON_AXE), target);
    let seen = log_place_events("AxeUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place stripped_oak_log oak_log dirt {target}")]
    );
    assert_eq!(
        support::world().get_block(&target),
        &Block::STRIPPED_OAK_LOG
    );
}

/// A hoe tills dirt into farmland.
#[test]
fn hoe_posts_the_place_event_for_the_farmland() {
    let _serial = support::serial();
    let target = use_spot(4);
    block_at(target.down(), &Block::STONE);
    block_at(target, &Block::DIRT);
    block_at(target.up(), &Block::AIR);
    let player = item_user("HoeUser", ItemStack::new(1, &Item::IRON_HOE), target);
    let seen = log_place_events("HoeUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place farmland dirt stone {target}")]
    );
}

/// A shovel flattens grass into a dirt path.
#[test]
fn shovel_posts_the_place_event_for_the_path() {
    let _serial = support::serial();
    let target = use_spot(5);
    block_at(target.down(), &Block::DIRT);
    block_at(target, &Block::GRASS_BLOCK);
    block_at(target.up(), &Block::AIR);
    let player = item_user("ShovelUser", ItemStack::new(1, &Item::IRON_SHOVEL), target);
    let seen = log_place_events("ShovelUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place dirt_path grass_block dirt {target}")]
    );
}

/// Bone meal on a crop sets the grown crop.
#[test]
fn bone_meal_posts_the_place_event_for_a_crop() {
    let _serial = support::serial();
    let target = use_spot(6);
    block_at(target.down(), &Block::FARMLAND);
    block_at(target, &Block::WHEAT);
    let player = item_user("CropMealUser", ItemStack::new(8, &Item::BONE_MEAL), target);
    let seen = log_place_events("CropMealUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place wheat wheat farmland {target}")]
    );
}

/// Bone meal on grass sets many blocks around it: `BlockMultiPlaceEvent` fires once and no
/// `BlockPlaceEvent`, as `onPlaceItemIntoWorld` does for more than one snapshot.
#[test]
fn bone_meal_posts_the_multi_place_event_for_grass() {
    let _serial = support::serial();
    let target = use_spot(7);
    for dx in -4..=4 {
        for dz in -4..=4 {
            let at = target.offset(Vector3::new(dx, 0, dz));
            block_at(at.down(), &Block::DIRT);
            block_at(at, &Block::GRASS_BLOCK);
            block_at(at.up(), &Block::AIR);
        }
    }
    let player = item_user("GrassMealUser", ItemStack::new(8, &Item::BONE_MEAL), target);
    let seen = log_place_events("GrassMealUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    let logged = entries(&seen);
    assert_eq!(logged.len(), 1, "{logged:?}");
    let count: usize = logged[0].strip_prefix("multi ").unwrap().parse().unwrap();
    assert!(count >= 2, "{logged:?}");
}

/// Shears on a growing plant trim it: the trimmed plant is the placed block.
#[test]
fn shears_post_the_place_event_for_the_trimmed_plant() {
    let _serial = support::serial();
    let target = use_spot(8);
    block_at(target.down(), &Block::SAND);
    block_at(target, &Block::KELP);
    let player = item_user("ShearsUser", ItemStack::new(1, &Item::SHEARS), target);
    let seen = log_place_events("ShearsUser", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(entries(&seen), [format!("place kelp kelp sand {target}")]);
}

/// A cancelled place event restores the blocks and the stack of the use, as
/// `onPlaceItemIntoWorld` does: the log stays a log and the axe takes no damage.
#[test]
fn a_cancelled_item_use_restores_the_blocks_and_the_stack() {
    let _serial = support::serial();
    let target = use_spot(9);
    block_at(target.down(), &Block::DIRT);
    block_at(target, &Block::OAK_LOG);
    let player = item_user("CancelAxeUser", ItemStack::new(1, &Item::IRON_AXE), target);
    let seen = log_place_events("CancelAxeUser", true);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place stripped_oak_log oak_log dirt {target}")]
    );
    assert_eq!(support::world().get_block(&target), &Block::OAK_LOG);
    assert_eq!(player.inventory().held_item().get_damage(), 0);
}

/// `PlayerInteractEvent.RightClickBlock` fires first with the hand, the face, the item and the
/// hit vector, then `UseItemOnBlockEvent` once per phase, as `ServerPlayerGameMode.useItemOn`
/// of `NeoForge` 26.3. The item phase after the block places the stone.
#[test]
fn right_click_block_and_use_item_on_block_fire_each_phase() {
    let _serial = support::serial();
    let player = stone_holder("Placer");
    // The spawn is at x 0, z 0: only offsets of zero or more keep the blocks in one chunk.
    let target = near_feet(&player, Vector3::new(1, -2, 0));
    let above = near_feet(&player, Vector3::new(1, -1, 0));
    stone_at(target);
    block_at(above, &Block::AIR);
    let seen = log();
    let (clicks, phases) = (seen.clone(), seen.clone());
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Placer") && event.action == InteractAction::RightClickBlock {
            let hit = event.hit_vector.unwrap();
            push(
                &clicks,
                format!(
                    "click {:?} {:?} {} {} {} {} {}",
                    event.hand,
                    event.clicked_face.unwrap(),
                    event.item_stack().item.registry_key,
                    event.clicked_pos.unwrap(),
                    hit.x,
                    hit.y,
                    hit.z
                ),
            );
        }
    });
    on::<UseItemOnBlockEvent, _>(move |event| {
        if named(&event.player, "Placer") {
            push(
                &phases,
                format!(
                    "{:?} {:?} {:?} {} {}",
                    event.phase, event.hand, event.face, event.item.item.registry_key, event.pos
                ),
            );
        }
    });

    use_item_on(&player, &use_on_top(target, 1));

    let (x, y, z) = (target.0.x, target.0.y, target.0.z);
    let click = format!(
        "click Right Up stone {target} {} {} {}",
        f64::from(x) + 0.5,
        y + 1,
        f64::from(z) + 0.5
    );
    let phase = |name: &str| format!("{name} Right Up stone {target}");
    assert_eq!(
        entries(&seen),
        [
            click,
            phase("ItemBeforeBlock"),
            phase("Block"),
            phase("ItemAfterBlock")
        ]
    );
    assert!(is_stone(above), "the item phase did not place the stone");
}

/// The decisions of a `RightClickBlock` handler, as `NeoForge` `CommonHooks` reads them in
/// `ServerPlayerGameMode.useItemOn`: `use_block` set to `False` skips the block use (the lever
/// stays off) and still uses the item (the stone goes on the lever); `use_item` set to `False`
/// skips both item phases, so nothing goes on a block without a use.
#[test]
fn use_block_and_use_item_denials_follow_common_hooks() {
    let _serial = support::serial();
    let player = stone_holder("Denier");
    let under_lever = near_feet(&player, Vector3::new(2, -2, 0));
    let lever = near_feet(&player, Vector3::new(2, -1, 0));
    let on_lever = near_feet(&player, Vector3::new(2, 0, 0));
    let stone = near_feet(&player, Vector3::new(3, -1, 0));
    let on_stone = near_feet(&player, Vector3::new(3, 0, 0));
    let decision = Arc::new(Mutex::new((TriState::Default, TriState::Default)));
    let decided = decision.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Denier") && event.action == InteractAction::RightClickBlock {
            (event.use_block, event.use_item) = *decided.lock().unwrap();
        }
    });
    let seen = log();
    let phases = seen.clone();
    on::<UseItemOnBlockEvent, _>(move |event| {
        if named(&event.player, "Denier") {
            push(&phases, format!("{:?}", event.phase));
        }
    });
    let world = support::world();
    let mut floor_lever = LeverLikeProperties::from_state_id(Block::LEVER.default_state.id);
    floor_lever.face = AttachFace::Floor;
    let lever_off = floor_lever.to_state_id(&Block::LEVER);
    let reset = || {
        stone_at(under_lever);
        world.set_block_state(&lever, lever_off, BlockFlags::empty());
        block_at(on_lever, &Block::AIR);
        stone_at(stone);
        block_at(on_stone, &Block::AIR);
        seen.lock().unwrap().clear();
    };

    reset();
    use_item_on(&player, &use_on_top(lever, 1));
    assert_ne!(
        world.get_block_state_id(&lever),
        lever_off,
        "the lever flips"
    );
    assert!(!is_stone(on_lever), "the lever use consumes the click");
    assert_eq!(entries(&seen), ["ItemBeforeBlock", "Block"]);

    reset();
    *decision.lock().unwrap() = (TriState::False, TriState::Default);
    use_item_on(&player, &use_on_top(lever, 2));
    assert_eq!(world.get_block_state_id(&lever), lever_off);
    assert!(is_stone(on_lever), "a block denial still uses the item");
    assert_eq!(entries(&seen), ["ItemBeforeBlock", "ItemAfterBlock"]);

    reset();
    *decision.lock().unwrap() = (TriState::Default, TriState::False);
    use_item_on(&player, &use_on_top(stone, 3));
    assert!(!is_stone(on_stone), "an item denial placed the stone");
    assert_eq!(entries(&seen), ["Block"]);
}

/// A cancel of `UseItemOnBlockEvent` ends its phase with `cancellation_result`, as
/// `ServerPlayerGameMode.useItemOn` of `NeoForge` 26.3: a cancel of `ItemAfterBlock` places no
/// stone; a cancel of `Block` with `TryWithEmptyHand` still runs the use without the item (the
/// lever flips), and with `Pass` it goes on to the item (the stone goes on the lever).
#[test]
fn cancel_use_item_on_block_event_ends_its_phase() {
    let _serial = support::serial();
    let player = stone_holder("PhaseCanceller");
    let target = near_feet(&player, Vector3::new(1, -1, 2));
    let above = near_feet(&player, Vector3::new(1, 0, 2));
    let under_lever = near_feet(&player, Vector3::new(2, -2, 2));
    let lever = near_feet(&player, Vector3::new(2, -1, 2));
    let on_lever = near_feet(&player, Vector3::new(2, 0, 2));
    let cancel = Arc::new(Mutex::new((
        UsePhase::ItemAfterBlock,
        InteractionResult::TryWithEmptyHand,
    )));
    let (seen, decided) = (log(), cancel.clone());
    let phases = seen.clone();
    on::<UseItemOnBlockEvent, _>(move |event| {
        if named(&event.player, "PhaseCanceller") {
            push(&phases, format!("{:?}", event.phase));
            let (phase, result) = *decided.lock().unwrap();
            if event.phase == phase {
                event.cancellation_result = result;
                event.set_cancelled(true);
            }
        }
    });
    let world = support::world();
    let mut floor_lever = LeverLikeProperties::from_state_id(Block::LEVER.default_state.id);
    floor_lever.face = AttachFace::Floor;
    let lever_off = floor_lever.to_state_id(&Block::LEVER);
    let reset_lever = || {
        stone_at(under_lever);
        world.set_block_state(&lever, lever_off, BlockFlags::empty());
        block_at(on_lever, &Block::AIR);
        seen.lock().unwrap().clear();
    };

    stone_at(target);
    block_at(above, &Block::AIR);
    use_item_on(&player, &use_on_top(target, 1));
    assert!(!is_stone(above), "a cancelled item phase placed the stone");
    assert_eq!(
        entries(&seen),
        ["ItemBeforeBlock", "Block", "ItemAfterBlock"]
    );

    reset_lever();
    *cancel.lock().unwrap() = (UsePhase::Block, InteractionResult::TryWithEmptyHand);
    use_item_on(&player, &use_on_top(lever, 2));
    assert_ne!(
        world.get_block_state_id(&lever),
        lever_off,
        "the lever flips"
    );
    assert!(
        !is_stone(on_lever),
        "the use without the item consumes the click"
    );
    assert_eq!(entries(&seen), ["ItemBeforeBlock", "Block"]);

    reset_lever();
    *cancel.lock().unwrap() = (UsePhase::Block, InteractionResult::Pass);
    use_item_on(&player, &use_on_top(lever, 3));
    assert_eq!(world.get_block_state_id(&lever), lever_off);
    assert!(is_stone(on_lever), "a passed block phase skipped the item");
    assert_eq!(
        entries(&seen),
        ["ItemBeforeBlock", "Block", "ItemAfterBlock"]
    );
}

/// A cancel of `RightClickBlock` or `RightClickItem` with the cancellation result `Success`
/// skips the use and swings the arm, as `handleUseItemOn` and `handleUseItem` do with the result
/// that `CommonHooks` returns.
#[test]
fn a_success_cancellation_result_swings_the_arm_without_the_action() {
    let _serial = support::serial();
    let player = stone_holder("Swinger");
    let target = near_feet(&player, Vector3::new(4, -1, 0));
    let above = near_feet(&player, Vector3::new(4, 0, 0));
    stone_at(target);
    block_at(above, &Block::AIR);
    let seen = log();
    let clicks = seen.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Swinger") {
            push(&clicks, format!("{:?}", event.hand));
            event.cancellation_result = InteractionResult::Success;
            event.set_cancelled(true);
        }
    });
    let phases = seen.clone();
    on::<UseItemOnBlockEvent, _>(move |event| {
        if named(&event.player, "Swinger") {
            push(&phases, "phase");
        }
    });

    // A swing that starts resets the attack strength. `tests/swing.rs` checks who sees it.
    let swung = || player.last_attacked_ticks.swap(30, Ordering::Relaxed) == 0;
    player.last_attacked_ticks.store(30, Ordering::Relaxed);
    use_item_on(&player, &use_on_top(target, 1));
    assert!(swung(), "the click on the block");
    let use_item = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(2),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &use_item, support::server());
    assert!(swung(), "the click in the air");

    assert_eq!(entries(&seen), ["Right", "Right"], "no phase runs");
    assert!(!is_stone(above), "a cancelled click placed the stone");
    assert_eq!(player.inventory().held_item().item_count, 64);
}

/// A swing for the result of a use resets the attack strength, as `swingAndResetAttackStrength`
/// does in `handleUseItem`: a `Success` result resets it, a `Fail` result swings nothing and
/// keeps it.
#[test]
fn swinging_for_a_use_resets_the_attack_strength() {
    let _serial = support::serial();
    let player = stone_holder("StrengthSwinger");
    let result = Arc::new(Mutex::new(InteractionResult::Fail));
    let chosen = result.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "StrengthSwinger") {
            event.cancellation_result = *chosen.lock().unwrap();
            event.set_cancelled(true);
        }
    });
    let use_item = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };

    player.last_attacked_ticks.store(30, Ordering::Relaxed);
    java_client(&player).handle_use_item(&player, &use_item, support::server());
    assert_eq!(player.last_attacked_ticks.load(Ordering::Relaxed), 30);

    *result.lock().unwrap() = InteractionResult::Success;
    java_client(&player).handle_use_item(&player, &use_item, support::server());
    assert_eq!(player.last_attacked_ticks.load(Ordering::Relaxed), 0);
}

/// `RightClickItem` does not fire while the item waits on its use cooldown:
/// `ServerPlayerGameMode.useItem` returns `PASS` before `CommonHooks.onItemRightClick`.
#[test]
fn right_click_item_skips_an_item_on_cooldown() {
    let _serial = support::serial();
    let player = stone_holder("Cooler");
    player
        .inventory()
        .set_stack(0, ItemStack::new(16, &Item::ENDER_PEARL));
    let seen = log();
    let clicks = seen.clone();
    on::<PlayerInteractEvent, _>(move |event| {
        if named(&event.player, "Cooler") && event.action == InteractAction::RightClickAir {
            push(&clicks, event.item_stack().item.registry_key);
            event.set_cancelled(true);
        }
    });
    let use_item = |sequence| SUseItem {
        hand: VarInt(0),
        sequence: VarInt(sequence),
        yaw: 0.0,
        pitch: 0.0,
    };

    java_client(&player).handle_use_item(&player, &use_item(1), support::server());
    player.start_cooldown("ender_pearl".to_owned(), 100);
    java_client(&player).handle_use_item(&player, &use_item(2), support::server());

    assert_eq!(entries(&seen), ["ender_pearl"]);
}

/// `PlayerSwitchHotbarSlotEvent.Pre` (`PlayerItemHeldEvent`) fires only when the slot changes,
/// as in `ServerGamePacketListenerImpl.handleSetCarriedItem` of `NeoForge` 26.3.
#[test]
fn switch_hotbar_slot_event_pre_fires_only_on_a_change() {
    let _serial = support::serial();
    let player = support::player("SlotHolder");
    player.inventory().set_selected_slot(3);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<PlayerItemHeldEvent, _>(move |event| {
        if named(&event.player, "SlotHolder") {
            push(
                &seen_by_handler,
                format!("{} {}", event.previous_slot, event.new_slot),
            );
        }
    });

    for slot in [3, 6, 6] {
        java_client(&player).handle_set_held_item(
            support::server(),
            &player,
            &SSetHeldItem { slot },
        );
    }

    assert_eq!(entries(&seen), ["3 6"]);
    assert_eq!(player.inventory().get_selected_slot(), 6);
}

#[test]
fn one_event_per_fire_site_tracking_events() {
    let _serial = support::serial();
    let viewer = support::player("TrackViewer");
    let target = support::player("TrackTarget");
    let seen = log();
    let (start, stop) = (seen.clone(), seen.clone());
    on::<PlayerEventStartTracking, _>(move |event| {
        if named(&event.player, "TrackViewer") {
            push(
                &start,
                format!("start {}", event.target.get_entity().entity_id),
            );
        }
    });
    on::<PlayerEventStopTracking, _>(move |event| {
        if named(&event.player, "TrackViewer") {
            push(
                &stop,
                format!("stop {}", event.target.get_entity().entity_id),
            );
        }
    });
    let target_entity: Arc<dyn EntityBase> = target.clone();
    let tracked = Arc::new(TrackedEntity::new(target_entity, 10, 3, true));
    let id = target.living_entity.entity.entity_id;

    tracked.add_pairing(&viewer);
    tracked.remove_player(&viewer);
    tracked.mark_seen_by(&viewer);
    tracked.forget_player(&viewer);

    assert_eq!(
        entries(&seen),
        [
            format!("start {id}"),
            format!("stop {id}"),
            format!("stop {id}")
        ]
    );
}

#[test]
fn tracking_events_fire_after_the_entity_map_iteration() {
    let _serial = support::serial();
    let viewer = support::player("TrackRepairer");
    let world = support::world();
    let item = spawn_item(&viewer, ItemStack::new(1, &Item::STICK));
    let id = item.get_entity().entity_id;
    let seen = log();
    let stopped = seen.clone();
    on::<PlayerEventStopTracking, _>(move |event| {
        if named(&event.player, "TrackRepairer") {
            let target = event.target.get_entity().entity_id;
            // A write to the shard that the iteration of the entity map reads.
            support::world().entity_tracker.entity_map.remove(&target);
            push(&stopped, format!("stop {target}"));
        }
    });
    world
        .entity_tracker
        .get_tracked_entity(id)
        .unwrap()
        .mark_seen_by(&viewer);

    finish_within(&viewer, move |viewer| {
        world.entity_tracker.repair_respawned_player(viewer, &world);
    });

    assert_eq!(entries(&seen), [format!("stop {id}")]);
    assert!(
        support::world()
            .entity_tracker
            .get_tracked_entity(id)
            .is_none()
    );
}

#[test]
fn one_event_per_fire_site_logout_save_and_stop_tracking() {
    let _serial = support::serial();
    let leaver = support::player("Leaver");
    let world = support::world();
    let item = spawn_item(&leaver, ItemStack::new(1, &Item::STICK));
    let id = item.get_entity().entity_id;
    let seen = log();
    let (saved, stopped) = (seen.clone(), seen.clone());
    on::<PlayerEventSaveToFile, _>(move |event| {
        if named(&event.player, "Leaver") {
            push(&saved, "save");
        }
    });
    on::<PlayerEventStopTracking, _>(move |event| {
        if named(&event.player, "Leaver") {
            push(
                &stopped,
                format!("stop {}", event.target.get_entity().entity_id),
            );
        }
    });
    world
        .entity_tracker
        .get_tracked_entity(id)
        .unwrap()
        .mark_seen_by(&leaver);

    // The disconnect of `lib.rs`: the world drops the player, and the next save writes its data.
    support::RUNTIME.block_on(world.remove_player(&leaver, false));
    assert!(world.get_player_by_uuid(leaver.gameprofile.id).is_none());
    let server = support::server();
    let storage = &server.player_data_storage;
    support::RUNTIME
        .block_on(storage.handle_player_leave(server, &leaver))
        .unwrap();
    assert_eq!(entries(&seen), [format!("stop {id}")]);

    // A handler of the load needs the files of the mods, so the event fires before it.
    let id_of_leaver = leaver.gameprofile.id;
    assert!(storage.load_data(&id_of_leaver).unwrap().is_some());
    support::RUNTIME.block_on(server.save_all()).unwrap();
    support::RUNTIME.block_on(server.save_all()).unwrap();
    assert_eq!(entries(&seen), [format!("stop {id}"), "save".to_owned()]);
}

#[test]
fn change_a_settable_field_name_format_events() {
    let _serial = support::serial();
    let player = support::player("Formatted");
    on::<PlayerEventNameFormat, _>(|event| {
        if named(&event.player, "Formatted") {
            assert_eq!(event.username.clone().get_text(), "Formatted");
            event.display_name = TextComponent::text("Sir Formatted");
        }
    });
    on::<PlayerEventTabListNameFormat, _>(|event| {
        if named(&event.player, "Formatted") {
            event.display_name = Some(TextComponent::text("[tab] Formatted"));
        }
    });

    assert_eq!(player.get_display_name().get_text(), "Sir Formatted");
    assert_eq!(
        player.get_tab_list_name().map(TextComponent::get_text),
        Some("[tab] Formatted".to_owned())
    );
    // A name set through the API wins, and the event does not fire.
    player.set_tab_list_name(Some(TextComponent::text("set")));
    assert_eq!(
        player.get_tab_list_name().map(TextComponent::get_text),
        Some("set".to_owned())
    );
}

#[test]
fn change_a_settable_field_respawn_position_event() {
    let _serial = support::serial();
    let player = support::player_with_writer("Respawner");
    on::<PlayerSpawnLocationEvent, _>(|event| {
        if named(&event.player, "Respawner") {
            assert!(!event.from_end_fight);
            assert_eq!(event.original_spawn_pos, event.spawn_pos);
            event.spawn_pos = Vector3::new(8.5, 120.0, 8.5);
            event.yaw = 90.0;
        }
    });

    let world = support::world();
    let respawned = player.clone();
    // The respawn then waits for the client to take the center chunk, which no client does
    // here; the position is set before that wait.
    support::RUNTIME.spawn(async move { world.respawn_player(&respawned, false).await });
    let expected = Vector3::new(8.5, 120.0, 8.5);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while player.living_entity.entity.pos.load() != expected && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }

    assert_eq!(player.living_entity.entity.pos.load(), expected);
    assert!((player.living_entity.entity.yaw.load() - 90.0).abs() < 1e-4);
}

#[test]
fn one_event_per_fire_site_player_file_events() {
    let _serial = support::serial();
    let server = support::server();
    let seen = log();
    let (saved, loaded) = (seen.clone(), seen.clone());
    on::<PlayerEventSaveToFile, _>(move |event| {
        if named(&event.player, "FileSaver") {
            assert_eq!(event.player_file("dat"), None);
            let file = event.player_file("mymod").unwrap();
            assert!(file.ends_with(format!("{}.mymod", event.player.gameprofile.id)));
            push(&saved, "save");
        }
    });
    on::<PlayerEventLoadFromFile, _>(move |event| {
        if named(&event.player, "FileLoader") {
            assert_eq!(event.player_uuid, event.player.gameprofile.id.to_string());
            push(&loaded, "load");
        }
    });

    let saver = support::player("FileSaver");
    support::RUNTIME.block_on(server.save_all()).unwrap();
    drop(saver);

    // `Server::add_player` loads the data of a joining player.
    let template = support::player("FileTemplate");
    let profile = pumpkin_core::net::GameProfile {
        id: uuid::Uuid::new_v4(),
        name: "FileLoader".to_owned(),
        properties: arc_swap::ArcSwap::from_pointee(Vec::new()),
        profile_actions: None,
    };
    let client = template.client.clone();
    let joined = server.add_player(client, profile, None);
    assert!(joined.is_some());

    assert_eq!(entries(&seen), ["save", "load"]);
}

/// Opens an anvil with a damaged sword and 3 diamonds, and gives the player levels to pay.
fn anvil(player: &Player) -> Arc<SimpleInventory> {
    let inventory = Arc::new(SimpleInventory::new(3));
    let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
    sword.set_damage(1000);
    inventory.set_stack(0, sword);
    inventory.set_stack(1, ItemStack::new(3, &Item::DIAMOND));
    let handler = AnvilScreenHandler::new(1, &player.inventory, inventory.clone());
    *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(handler));
    player.add_experience_levels(30);
    inventory
}

/// What the handler of `cancel_anvil_craft_event_pre` does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnvilCancel {
    No,
    Yes,
    /// The handler uses the sword and one diamond, and puts the other two back.
    WithRest,
    /// As `WithRest`, and the handler closes the anvil.
    WithRestAndClose,
}

#[test]
fn cancel_anvil_craft_event_pre() {
    let _serial = support::serial();
    let player = support::player("AnvilCrafter");
    let cancel = Arc::new(Mutex::new(AnvilCancel::No));
    let seen = log();
    let (mode, pre, post) = (cancel.clone(), seen.clone(), seen.clone());
    on::<AnvilCraftEventPre, _>(move |event| {
        if !named(&event.player, "AnvilCrafter") {
            return;
        }
        push(
            &pre,
            format!(
                "pre {} {} {}",
                event.left.item.registry_key,
                event.right.item_count,
                event.output.item.registry_key
            ),
        );
        let mode = *mode.lock().unwrap();
        event.set_cancelled(mode != AnvilCancel::No);
        if matches!(mode, AnvilCancel::WithRest | AnvilCancel::WithRestAndClose) {
            event.new_right = event.right.copy_with_count(2);
        }
        if mode == AnvilCancel::WithRestAndClose {
            event.player.close_handled_screen();
        }
    });
    on::<AnvilCraftEventPost, _>(move |event| {
        if named(&event.player, "AnvilCrafter") {
            push(&post, format!("post {}", event.right.item_count));
        }
    });

    // The swords on the cursor, the diamonds left in the anvil, the swords and the diamonds in the
    // inventory.
    let cases = [
        (AnvilCancel::No, [1, 0, 0, 0]),
        (AnvilCancel::Yes, [1, 0, 0, 0]),
        (AnvilCancel::WithRest, [1, 2, 0, 0]),
        (AnvilCancel::WithRestAndClose, [0, 0, 1, 2]),
    ];
    for (mode, expected) in cases {
        *cancel.lock().unwrap() = mode;
        seen.lock().unwrap().clear();
        for slot in 0..36 {
            player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
        }
        // The first click computes the result, the second takes it.
        let inventory = anvil(&player);
        let screen = player.current_screen_handler.lock().unwrap().clone();
        click(&player, 1, 2);
        let before = levels(&player);
        click(&player, 1, 2);

        assert!(inventory.get_stack(0).is_empty(), "the take used the sword");
        let cursor = screen.lock().unwrap().get_behaviour().cursor_stack.clone();
        let cursor = cursor.lock().unwrap().clone();
        assert!(cursor.is_empty() || cursor.item == &Item::DIAMOND_SWORD);
        let found = [
            u32::from(cursor.item_count),
            u32::from(inventory.get_stack(1).item_count),
            count_of(&player, &Item::DIAMOND_SWORD),
            count_of(&player, &Item::DIAMOND),
        ];
        assert_eq!(found, expected);
        if mode == AnvilCancel::No {
            assert!(levels(&player) < before);
            assert_eq!(
                entries(&seen),
                ["pre diamond_sword 3 diamond_sword", "post 3"]
            );
        } else {
            assert_eq!(levels(&player), before, "a cancel pays nothing");
            assert_eq!(entries(&seen), ["pre diamond_sword 3 diamond_sword"]);
        }
    }
}

/// Whether the open screen of `player` is its inventory.
fn inventory_screen_open(player: &Player) -> bool {
    let current = player.current_screen_handler.lock().unwrap().clone();
    let inventory: SharedScreenHandler = player.player_screen_handler.clone();
    Arc::ptr_eq(&current, &inventory)
}

fn levels(player: &Player) -> i32 {
    player.experience_level.load(Ordering::Relaxed)
}

#[test]
fn anvil_craft_events_handler_closes_the_screen_or_changes_the_inputs() {
    const NAMES: [&str; 3] = ["AnvilPreCloser", "AnvilPostCloser", "AnvilChanger"];
    let _serial = support::serial();
    let seen = log();
    let (pre, post) = (seen.clone(), seen.clone());
    on::<AnvilCraftEventPre, _>(move |event| {
        let name = event.player.gameprofile.name.clone();
        if !NAMES.contains(&name.as_str()) {
            return;
        }
        push(&pre, format!("pre {name}"));
        if name == "AnvilPreCloser" {
            // It locks the screen handler: the event fires outside that lock.
            event.player.close_handled_screen();
        } else if name == "AnvilChanger" {
            let screen = event.player.current_screen_handler.lock().unwrap().clone();
            let mut screen = screen.lock().unwrap();
            let anvil = screen
                .as_any_mut()
                .downcast_mut::<AnvilScreenHandler>()
                .unwrap();
            anvil
                .inventory
                .set_stack(0, ItemStack::new(1, &Item::STICK));
        }
    });
    on::<AnvilCraftEventPost, _>(move |event| {
        let name = event.player.gameprofile.name.clone();
        if NAMES.contains(&name.as_str()) {
            push(&post, format!("post {name}"));
            if name == "AnvilPostCloser" {
                event.player.close_handled_screen();
            }
        }
    });

    // Closed during the Pre: the take goes on, so the player pays and gets the output without the
    // inputs.
    let player = support::player("AnvilPreCloser");
    let inventory = anvil(&player);
    click(&player, 1, 2);
    let before = levels(&player);
    click(&player, 1, 2);
    assert!(inventory_screen_open(&player));
    assert!(levels(&player) < before);
    assert!(inventory.get_stack(0).is_empty() && inventory.get_stack(1).is_empty());
    assert_eq!(count_of(&player, &Item::DIAMOND), 0);
    assert_eq!(count_of(&player, &Item::DIAMOND_SWORD), 1);

    // Closed during the Post: the take was paid and used the inputs first.
    let player = support::player("AnvilPostCloser");
    let inventory = anvil(&player);
    click(&player, 1, 2);
    let before = levels(&player);
    click(&player, 1, 2);
    assert!(inventory_screen_open(&player));
    assert!(levels(&player) < before);
    assert!(inventory.get_stack(0).is_empty() && inventory.get_stack(1).is_empty());
    assert_eq!(count_of(&player, &Item::DIAMOND), 0);

    // The handler puts an item in the empty input slot: the anvil keeps it.
    let player = support::player("AnvilChanger");
    let inventory = anvil(&player);
    click(&player, 1, 2);
    let before = levels(&player);
    click(&player, 1, 2);
    assert!(levels(&player) < before);
    assert_eq!(inventory.get_stack(0).item, &Item::STICK);
    assert!(inventory.get_stack(1).is_empty());

    assert_eq!(
        entries(&seen),
        [
            "pre AnvilPreCloser",
            "post AnvilPreCloser",
            "pre AnvilPostCloser",
            "post AnvilPostCloser",
            "pre AnvilChanger",
            "post AnvilChanger"
        ]
    );
}

/// Opens the trade screen of a new villager, or of a new wandering trader, with one offer and
/// pays it, and returns the sync id and the villager.
fn open_trade(player: &Arc<Player>, villager: bool) -> (i32, Option<Arc<VillagerEntity>>) {
    let world = player.world();
    let pos = player.living_entity.entity.pos.load();
    let offer = MerchantOffer {
        base_cost_a: ItemStackSerializer(std::borrow::Cow::Owned(ItemStack::new(
            1,
            &Item::EMERALD,
        ))),
        output: ItemStackSerializer(std::borrow::Cow::Owned(ItemStack::new(1, &Item::BREAD))),
        cost_b: None,
        reward_exp: false,
        uses: 0,
        max_uses: 12,
        xp: 1,
        special_price: 0,
        price_multiplier: 0.5,
        demand: 0,
    };
    let (sync_id, inventory, villager) = if villager {
        let merchant = VillagerEntity::new(Entity::new(world.clone(), pos, &EntityType::VILLAGER));
        world.spawn_entity(merchant.clone());
        merchant.offers.lock().unwrap().push(offer);
        let sync_id = player.open_handled_screen(merchant.as_ref(), None).unwrap();
        let inventory = merchant.merchant_inventory.clone();
        (sync_id, inventory, Some(merchant))
    } else {
        let merchant = WanderingTraderEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::WANDERING_TRADER,
        ));
        world.spawn_entity(merchant.clone());
        merchant.offers.lock().unwrap().push(offer);
        let sync_id = player.open_handled_screen(merchant.as_ref(), None).unwrap();
        (sync_id, merchant.merchant_inventory.clone(), None)
    };
    inventory.set_stack(0, ItemStack::new(1, &Item::EMERALD));
    let screen = player.current_screen_handler.lock().unwrap().clone();
    screen
        .lock()
        .unwrap()
        .as_any_mut()
        .downcast_mut::<MerchantScreenHandler>()
        .unwrap()
        .update_result_slot();
    (i32::from(sync_id), villager)
}

#[test]
fn one_event_per_fire_site_trade_with_villager_event() {
    let _serial = support::serial();
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<TradeWithVillagerEvent, _>(move |event| {
        if ["Trader", "VillagerTrader", "TradeCloser"]
            .iter()
            .any(|name| named(&event.player, name))
        {
            push(
                &seen_by_handler,
                format!(
                    "{} {} {}",
                    event.player.gameprofile.name,
                    event.offer.output.0.item.registry_key,
                    event.villager.get_entity().entity_type.resource_name
                ),
            );
        }
        if named(&event.player, "TradeCloser") {
            // It locks the trade screen: the event fires after the click released it.
            event.player.close_handled_screen();
        }
    });

    let player = support::player("Trader");
    let (sync_id, _) = open_trade(&player, false);
    click(&player, sync_id, 2);

    let player = support::player("VillagerTrader");
    let (sync_id, villager) = open_trade(&player, true);
    let villager = villager.unwrap();
    click(&player, sync_id, 2);
    // The villager refreshes the offers from its next server AI step, outside the click
    // (issue #115).
    let ticked = villager.clone();
    finish_within(&player, move |_| {
        ticked.custom_server_ai_step(ticked.as_ref());
    });
    assert_eq!(
        villager
            .gossips
            .lock()
            .unwrap()
            .get_reputation(player.gameprofile.id, |kind| kind == GossipType::Trading),
        2
    );
    // The gossip of 2 makes the special price -floor(2 x 0.5), and only the resend of the
    // offers brings it to the open trade screen.
    let screen = player.current_screen_handler.lock().unwrap().clone();
    let special_price = screen
        .lock()
        .unwrap()
        .as_any_mut()
        .downcast_mut::<MerchantScreenHandler>()
        .unwrap()
        .offers[0]
        .special_price;
    assert_eq!(
        special_price, -1,
        "the tick did not resend the refreshed offers"
    );

    let closer = support::player("TradeCloser");
    let (sync_id, _) = open_trade(&closer, false);
    click(&closer, sync_id, 2);
    assert!(inventory_screen_open(&closer));

    assert_eq!(
        entries(&seen),
        [
            "Trader bread wandering_trader",
            "VillagerTrader bread villager",
            "TradeCloser bread wandering_trader"
        ]
    );
}

#[test]
fn one_event_per_fire_site_client_information_updated_event() {
    let _serial = support::serial();
    let player = support::player("Configured");
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<ClientInformationUpdatedEvent, _>(move |event| {
        if named(&event.player, "Configured") {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    event.old_information.locale, event.updated_information.locale
                ),
            );
        }
    });
    let packet = SClientInformationPlay {
        locale: "it_it",
        view_distance: 8,
        chat_mode: VarInt(0),
        chat_colors: true,
        skin_parts: 0,
        main_hand: VarInt(1),
        text_filtering: false,
        server_listing: true,
        particle_status: VarInt(0),
    };

    java_client(&player).handle_client_information(support::server(), &player, &packet);

    assert_eq!(entries(&seen), ["en_us it_it"]);
}

#[test]
fn one_event_per_fire_site_player_flyable_fall_event() {
    let _serial = support::serial();
    let player = support::player("Flyer");
    player.abilities.lock().unwrap().allow_flying = true;
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<PlayerFlyableFallEvent, _>(move |event| {
        if named(&event.player, "Flyer") {
            push(
                &seen_by_handler,
                format!("{} {}", event.distance, event.multiplier),
            );
        }
    });
    let before = health(&player);

    player
        .living_entity
        .handle_fall_damage(player.as_ref(), 10.0, 1.0);

    assert_eq!(entries(&seen), ["10 1"]);
    assert!((health(&player) - before).abs() < f32::EPSILON);
}

/// A single chest screen. `PlayerContainerEvent.Open` fires only for a menu that opens.
struct ChestScreen;

impl ScreenHandlerFactory for ChestScreen {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<pumpkin_inventory::player::player_inventory::PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let handler = pumpkin_inventory::generic_container_screen_handler::create_generic_9x3(
            sync_id,
            player_inventory,
            Arc::new(SimpleInventory::new(27)),
            player,
        );
        Some(Arc::new(std::sync::Mutex::new(handler)))
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::text("chest")
    }
}

struct ContainerProbe(Log);

impl ParentEventHandler for ContainerProbe {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut (dyn Payload + Send + Sync),
    ) -> BoxFuture<'a, ()> {
        let name = event.get_name();
        let player = <dyn Payload>::downcast_ref::<InventoryOpenEvent>(event).map_or_else(
            || {
                <dyn Payload>::downcast_ref::<InventoryCloseEvent>(event)
                    .map(|close| close.player.gameprofile.name.clone())
                    .unwrap_or_default()
            },
            |open| open.player.gameprofile.name.clone(),
        );
        if player == "ContainerUser" {
            push(&self.0, name);
        }
        Box::pin(async {})
    }
}

#[test]
fn handler_on_a_parent_player_container_event() {
    let _serial = support::serial();
    let player = support::player("ContainerUser");
    let seen = log();
    let manager = &support::server().plugin_manager;
    manager.register_parent::<PlayerContainerEvent, _>(
        Arc::new(ContainerProbe(seen.clone())),
        EventPriority::Normal,
        true,
        false,
    );
    assert!(manager.has_handlers::<InventoryOpenEvent>());
    assert!(manager.has_handlers::<InventoryCloseEvent>());

    let _ = player.open_handled_screen(&ChestScreen, None);
    player.close_handled_screen();

    assert_eq!(
        entries(&seen),
        ["InventoryOpenEvent", "InventoryCloseEvent"]
    );
}

/// `PlayerEvent.Clone` fires on a respawn after a death, with `was_death` true, before the
/// `PlayerRespawnEvent` (`PlayerEvent.PlayerRespawnEvent`), and `original` is the player itself:
/// Pumpkin keeps the one `Arc<Player>`.
#[test]
fn player_event_clone_fires_on_a_death_respawn_before_the_respawn_event() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneOnDeath");
    let seen = log();
    let (clone_log, respawn_log) = (seen.clone(), seen.clone());
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneOnDeath") {
            push(
                &clone_log,
                format!(
                    "clone death {} same {}",
                    event.was_death,
                    Arc::ptr_eq(&event.player, &event.original)
                ),
            );
        }
    });
    on::<PlayerRespawnEvent, _>(move |event| {
        if named(&event.player, "CloneOnDeath") {
            push(&respawn_log, "respawn");
        }
    });

    let world = support::world();
    let respawned = player;
    support::RUNTIME.spawn(async move { world.respawn_player(&respawned, false).await });
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while entries(&seen).len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    assert_eq!(entries(&seen), ["clone death true same true", "respawn"]);
}

/// The exit of the End fires it with `was_death` false when the credits end: vanilla 26.4
/// `ServerGamePacketListenerImpl.handleClientCommand(PERFORM_RESPAWN)` with `wonGame` calls
/// `PlayerList.respawn(player, true)`. The portal teleport of a player who has seen the credits
/// (`EndPortalBlock.entityInside` with `seenCredits`) keeps the player and fires none.
#[test]
fn player_event_clone_fires_on_the_end_exit_without_a_death() {
    let _serial = support::serial();
    let player = support::player("CloneOnEndExit");
    let seen = log();
    let sink = seen.clone();
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneOnEndExit") {
            push(&sink, format!("clone death {}", event.was_death));
        }
    });
    // The world starts tasks on the runtime.
    let _runtime = support::RUNTIME.enter();
    let end = support::server().create_world("clone_end_exit".to_owned(), Dimension::THE_END);
    end.players.rcu(|players| {
        let mut players = (**players).clone();
        players.push(player.clone());
        players
    });

    let transition = support::RUNTIME.block_on(PortalType::end_destination(
        &end,
        support::world(),
        player.as_ref(),
    ));
    assert!(transition.is_some());
    assert!(entries(&seen).is_empty(), "{:?}", entries(&seen));

    // The credits roll: the client ends them.
    player
        .won_game
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(player.finish_end_credits());
    assert_eq!(entries(&seen), ["clone death false"]);
}

/// `AdvancementEvent.AdvancementProgressEvent` fires for each criterion that is granted and
/// revoked, with the progress after the change, and a handler finds the advancement lock of the
/// player free.
#[test]
fn advancement_progress_event_fires_for_a_grant_and_a_revoke_after_the_lock() {
    let _serial = support::serial();
    let player = support::player("AdvancementProgress");
    player.advancements.lock().unwrap().player = Arc::downgrade(&player);
    let advancement = pumpkin_data::advancement::Advancement::STORY_MINE_STONE;
    let seen = log();
    let (sink, probe) = (seen.clone(), player.clone());
    on::<AdvancementEventAdvancementProgressEvent, _>(move |event| {
        if named(&event.player, "AdvancementProgress") {
            push(
                &sink,
                format!(
                    "{:?} {} {} done {} remaining {} lock free {}",
                    event.progress_type,
                    event.advancement_id,
                    event.criterion_name,
                    event.advancement_progress.done,
                    event.advancement_progress.remaining_criteria.len(),
                    probe.advancements.try_lock().is_ok()
                ),
            );
        }
    });

    player.trigger_advancement_criterion(advancement, "get_stone");
    let revoked = player
        .advancements
        .lock()
        .unwrap()
        .revoke(advancement, "get_stone");
    assert!(revoked);
    PlayerAdvancement::finish_progress(&player);

    assert_eq!(
        entries(&seen),
        [
            "Grant minecraft:story/mine_stone get_stone done true remaining 0 lock free true",
            "Revoke minecraft:story/mine_stone get_stone done false remaining 1 lock free true",
        ]
    );
}

/// Builds an empty nether portal frame of obsidian in the x/y plane, with its bottom left
/// corner at `corner`. Returns the bottom block of obsidian under the left interior column.
fn portal_frame(corner: BlockPos) -> BlockPos {
    for dx in 0..4 {
        for dy in 0..5 {
            let at = corner.offset(Vector3::new(dx, dy, 0));
            let frame = dx == 0 || dx == 3 || dy == 0 || dy == 4;
            block_at(at, if frame { &Block::OBSIDIAN } else { &Block::AIR });
        }
    }
    corner.offset(Vector3::new(1, 0, 0))
}

/// `NeoForge` defers `onPlace` while it captures the snapshots of an item use, so the fire that
/// lights a portal is the only captured block: one `EntityPlaceEvent` for the fire.
#[test]
fn flint_and_steel_in_a_portal_frame_posts_one_place_event_for_the_fire() {
    let _serial = support::serial();
    let target = portal_frame(use_spot(11));
    let player = item_user(
        "PortalLighter",
        ItemStack::new(1, &Item::FLINT_AND_STEEL),
        target,
    );
    let seen = log_place_events("PortalLighter", false);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(
        entries(&seen),
        [format!("place fire air obsidian {}", target.up())]
    );
}

/// A cancelled portal lighting leaves no fire and no portal block in the frame.
#[test]
fn a_cancelled_portal_lighting_restores_the_frame() {
    let _serial = support::serial();
    let target = portal_frame(use_spot(12));
    let player = item_user(
        "PortalCanceller",
        ItemStack::new(1, &Item::FLINT_AND_STEEL),
        target,
    );
    let seen = log_place_events("PortalCanceller", true);

    use_item_on(&player, &use_on_top(target, 1));

    assert!(!entries(&seen).is_empty());
    for dx in 1..3 {
        for dy in 1..4 {
            let at = use_spot(12).offset(Vector3::new(dx, dy, 0));
            assert_eq!(support::world().get_block(&at), &Block::AIR, "{at}");
        }
    }
}

/// A cancelled honeycomb use on a copper chest restores the chest with its contents.
#[test]
fn a_cancelled_wax_keeps_the_chest_contents() {
    let _serial = support::serial();
    let target = use_spot(13);
    block_at(target.down(), &Block::STONE);
    block_at(target, &Block::COPPER_CHEST);
    let world = support::world();
    let inventory = world
        .get_block_entity(&target)
        .unwrap()
        .get_inventory()
        .unwrap();
    inventory.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    let player = item_user("WaxCanceller", ItemStack::new(4, &Item::HONEYCOMB), target);
    // A chest opens on a plain right click: the wax needs a sneak, as vanilla.
    player.get_entity().set_sneaking(true);
    let seen = log_place_events("WaxCanceller", true);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(entries(&seen).len(), 1, "{:?}", entries(&seen));
    assert_eq!(world.get_block(&target), &Block::COPPER_CHEST);
    let inventory = world
        .get_block_entity(&target)
        .unwrap()
        .get_inventory()
        .unwrap();
    assert_eq!(inventory.get_stack(0).item_count, 5);
    assert_eq!(player.inventory().held_item().item_count, 4);
}

/// A cancelled item use re-sends the slot of the hand, as `onPlaceItemIntoWorld` does.
#[test]
fn a_cancelled_item_use_resyncs_the_slot_of_the_hand() {
    let _serial = support::serial();
    let target = use_spot(14);
    block_at(target.down(), &Block::DIRT);
    block_at(target, &Block::OAK_LOG);
    let (player, peer) = support::player_with_peer("AxeResyncer", NegotiatedState::default());
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::IRON_AXE));
    player.living_entity.entity.set_pos(Vector3::new(
        f64::from(target.0.x) - 2.5,
        f64::from(target.0.y),
        f64::from(target.0.z) + 0.5,
    ));
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let seen = log_place_events("AxeResyncer", true);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(entries(&seen).len(), 1);
    assert_eq!(slot_updates_until_ack(&player, &mut peer), [0]);
}

/// A powder snow bucket is a `BlockItem` in vanilla: `NeoForge` captures its placement and posts
/// `EntityPlaceEvent`, as it does for any item but a `BucketItem`.
#[test]
fn a_powder_snow_bucket_posts_the_place_event() {
    let _serial = support::serial();
    let (wall, front) = powder_snow_wall(use_spot(16));
    let player = item_user(
        "SnowPlacer",
        ItemStack::new(1, &Item::POWDER_SNOW_BUCKET),
        wall.down(),
    );
    let seen = log_place_events("SnowPlacer", false);

    use_item_facing_east(&player);

    assert_eq!(
        entries(&seen),
        [format!("place powder_snow air stone {front}")]
    );
    assert_eq!(support::world().get_block(&front), &Block::POWDER_SNOW);
    assert_eq!(player.inventory().held_item().item, &Item::BUCKET);
}

/// A cancel of the place event of a powder snow bucket removes the snow and keeps the bucket
/// full.
#[test]
fn a_cancelled_powder_snow_bucket_keeps_the_air_and_the_bucket() {
    let _serial = support::serial();
    let (wall, front) = powder_snow_wall(use_spot(17));
    let player = item_user(
        "SnowCanceller",
        ItemStack::new(1, &Item::POWDER_SNOW_BUCKET),
        wall.down(),
    );
    let seen = log_place_events("SnowCanceller", true);

    use_item_facing_east(&player);

    assert_eq!(
        entries(&seen),
        [format!("place powder_snow air stone {front}")]
    );
    assert_eq!(support::world().get_block(&front), &Block::AIR);
    assert_eq!(
        player.inventory().held_item().item,
        &Item::POWDER_SNOW_BUCKET
    );
}

/// `SolidBucketItem` extends `BlockItem`: on a replaceable block (a plant) `BlockItem.place`
/// overwrites it with one `setBlock`, and `onPlaceItemIntoWorld` posts one `EntityPlaceEvent`
/// whose replaced state is the plant. A break before the placement would add a second snapshot
/// and post `EntityMultiPlaceEvent`.
#[test]
fn a_powder_snow_bucket_on_a_plant_posts_one_place_event() {
    let _serial = support::serial();
    let (wall, front) = powder_snow_wall(use_spot(18));
    block_at(front.down(), &Block::GRASS_BLOCK);
    block_at(front, &Block::SHORT_GRASS);
    let player = item_user(
        "SnowOnPlant",
        ItemStack::new(1, &Item::POWDER_SNOW_BUCKET),
        wall.down(),
    );
    let seen = log_place_events("SnowOnPlant", false);

    use_item_facing_east(&player);

    assert_eq!(
        entries(&seen),
        [format!("place powder_snow short_grass stone {front}")]
    );
    assert_eq!(support::world().get_block(&front), &Block::POWDER_SNOW);
    assert_eq!(player.inventory().held_item().item, &Item::BUCKET);
}

/// A cancel of the place event restores the plant that the powder snow replaced and keeps the
/// bucket full.
#[test]
fn a_cancelled_powder_snow_bucket_keeps_the_plant() {
    let _serial = support::serial();
    let (wall, front) = powder_snow_wall(use_spot(19));
    block_at(front.down(), &Block::GRASS_BLOCK);
    block_at(front, &Block::SHORT_GRASS);
    let player = item_user(
        "SnowPlantCanceller",
        ItemStack::new(1, &Item::POWDER_SNOW_BUCKET),
        wall.down(),
    );
    let seen = log_place_events("SnowPlantCanceller", true);

    use_item_facing_east(&player);

    assert_eq!(entries(&seen).len(), 1, "{:?}", entries(&seen));
    assert_eq!(support::world().get_block(&front), &Block::SHORT_GRASS);
    assert_eq!(
        player.inventory().held_item().item,
        &Item::POWDER_SNOW_BUCKET
    );
}

/// `onPlaceItemIntoWorld` awards `Stats.ITEM_USED` only when no handler cancelled the placement:
/// a stripped log counts one use, a cancelled strip counts none.
#[test]
fn a_cancelled_item_use_does_not_count_as_used() {
    let _serial = support::serial();
    let used =
        |player: &Player| player.get_stat(StatisticCategory::Used, i32::from(Item::IRON_AXE.id));
    for (name, slot, cancel, expected) in [
        ("AxeCounter", 20, false, 1),
        ("AxeCancelCounter", 21, true, 0),
    ] {
        let target = use_spot(slot);
        block_at(target.down(), &Block::DIRT);
        block_at(target, &Block::OAK_LOG);
        let player = item_user(name, ItemStack::new(1, &Item::IRON_AXE), target);
        let seen = log_place_events(name, cancel);

        use_item_on(&player, &use_on_top(target, 1));

        assert_eq!(entries(&seen).len(), 1, "{name}: {:?}", entries(&seen));
        assert_eq!(used(&player), expected, "{name}");
    }
}

/// `ServerPlayerGameMode.useItemOn` returns the cancellation result of a cancelled
/// `RightClickBlock` before any item use, so the item counts no use.
#[test]
fn a_cancelled_right_click_block_does_not_count_as_used() {
    let _serial = support::serial();
    let target = use_spot(22);
    block_at(target.down(), &Block::DIRT);
    block_at(target, &Block::OAK_LOG);
    let player = item_user("ClickCanceller", ItemStack::new(1, &Item::IRON_AXE), target);
    on::<PlayerInteractEvent, _>(|event| {
        if named(&event.player, "ClickCanceller") && event.action == InteractAction::RightClickBlock
        {
            event.set_cancelled(true);
        }
    });

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(support::world().get_block(&target), &Block::OAK_LOG);
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(Item::IRON_AXE.id)),
        0
    );
}

fn used_count(player: &Player, item: &Item) -> i32 {
    player.get_stat(StatisticCategory::Used, i32::from(item.id))
}

/// `ServerPlayerGameMode.useItemOn` awards no `Stats.ITEM_USED` for a consumed block use;
/// `CauldronInteractions.emptyBucket` awards it once, so the filled cauldron counts one use.
#[test]
fn a_cauldron_use_counts_the_used_statistic_once() {
    let _serial = support::serial();
    let target = use_spot(30);
    block_at(target.down(), &Block::STONE);
    block_at(target, &Block::CAULDRON);
    let player = item_user(
        "CauldronUser",
        ItemStack::new(1, &Item::WATER_BUCKET),
        target,
    );

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(support::world().get_block(&target), &Block::WATER_CAULDRON);
    assert_eq!(used_count(&player, &Item::WATER_BUCKET), 1);
}

/// `SpawnEggItem.use` awards `Stats.ITEM_USED` itself, and `ServerPlayerGameMode.useItem` awards
/// nothing: a spawn egg used on water counts one use.
#[test]
fn a_spawn_egg_used_on_water_counts_the_used_statistic_once() {
    let _serial = support::serial();
    let spot = use_spot(31);
    // The player stands 2.5 blocks west of `spot` and looks east at eye height.
    let water = BlockPos::new(spot.0.x - 1, spot.0.y + 1, spot.0.z);
    block_at(water.down(), &Block::STONE);
    block_at(water, &Block::WATER);
    let player = item_user("EggUser", ItemStack::new(1, &Item::PIG_SPAWN_EGG), spot);

    use_item_facing_east(&player);

    assert!(
        player.inventory().held_item().is_empty(),
        "the egg spawned its mob"
    );
    assert_eq!(used_count(&player, &Item::PIG_SPAWN_EGG), 1);
}

/// An item with no use of its own awards nothing: `ServerPlayerGameMode.useItem` counts no use
/// for a stick.
#[test]
fn an_item_without_a_use_counts_no_used_statistic() {
    let _serial = support::serial();
    let spot = use_spot(32);
    let player = item_user("StickUser", ItemStack::new(1, &Item::STICK), spot);

    use_item_facing_east(&player);

    assert_eq!(used_count(&player, &Item::STICK), 0);
}

/// `Consumable.onConsume` awards `Stats.ITEM_USED` when the player finishes eating, not when the
/// use starts.
#[test]
fn a_consumed_item_counts_the_used_statistic_when_it_finishes() {
    let _serial = support::serial();
    let spot = use_spot(33);
    let player = item_user("Eater", ItemStack::new(1, &Item::APPLE), spot);
    let apple = player.inventory().held_item();
    player
        .living_entity
        .set_active_hand(pumpkin_util::Hand::Right, apple, 32);
    assert_eq!(used_count(&player, &Item::APPLE), 0, "the use only started");

    player
        .living_entity
        .item_use_time
        .store(1, Ordering::Relaxed);
    EntityBase::tick(player.as_ref(), player.as_ref(), support::server());

    assert_eq!(used_count(&player, &Item::APPLE), 1);
}

/// `TntBlock.useItemOn` awards `Stats.ITEM_USED` for the flint and steel that primes the TNT.
#[test]
fn a_primed_tnt_counts_the_used_statistic_of_the_igniter() {
    let _serial = support::serial();
    let target = use_spot(34);
    block_at(target.down(), &Block::STONE);
    block_at(target, &Block::TNT);
    let player = item_user("Igniter", ItemStack::new(1, &Item::FLINT_AND_STEEL), target);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(support::world().get_block(&target), &Block::AIR, "primed");
    assert_eq!(used_count(&player, &Item::FLINT_AND_STEEL), 1);
}

/// `ComposterBlock.useItemOn` awards `Stats.ITEM_USED` for the compostable item.
#[test]
fn a_composter_use_counts_the_used_statistic_once() {
    let _serial = support::serial();
    let target = use_spot(35);
    block_at(target.down(), &Block::STONE);
    block_at(target, &Block::COMPOSTER);
    let player = item_user("Composter", ItemStack::new(1, &Item::WHEAT_SEEDS), target);

    use_item_on(&player, &use_on_top(target, 1));

    assert_eq!(used_count(&player, &Item::WHEAT_SEEDS), 1);
}

/// `CommonHooks.onPlaceItemIntoWorld` calls `onPlace` for every snapshot, also for a block set
/// with `UPDATE_SKIP_ON_PLACE`. `IronPumpkin` keeps the difference: its callers set
/// `SKIP_BLOCK_ADDED_CALLBACK` to avoid work of their own `placed` (the restore of a TNT after a
/// cancelled priming must not prime it again), so the replay skips `placed` for that flag. A
/// powered TNT set without the flag primes in the replay, which shows the setup works.
#[test]
fn the_replay_of_a_capture_keeps_skipping_placed_for_the_skip_flag() {
    let _serial = support::serial();
    let world = support::world();
    for (spot, flags, primed) in [
        (23, BlockFlags::NOTIFY_ALL, true),
        (
            24,
            BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
            false,
        ),
    ] {
        let tnt = use_spot(spot);
        block_at(tnt.down(), &Block::STONE);
        block_at(tnt, &Block::AIR);
        block_at(tnt.east(), &Block::REDSTONE_BLOCK);

        let capture = BlockCapture::start();
        world.set_block_state(&tnt, Block::TNT.default_state.id, flags);
        let snapshots = capture.finish();
        assert_eq!(snapshots.len(), 1);
        world.apply_captured_block_updates(&snapshots);

        assert_eq!(world.get_block(&tnt) == &Block::AIR, primed, "{flags:?}");
    }
}

/// Stone at eye height of a player that stands 2.5 blocks west of it, with air in front of it.
/// Returns the stone and the air.
fn powder_snow_wall(spot: BlockPos) -> (BlockPos, BlockPos) {
    let wall = spot.up();
    block_at(wall, &Block::STONE);
    let front = wall.offset(Vector3::new(-1, 0, 0));
    block_at(front, &Block::AIR);
    block_at(wall.down(), &Block::STONE);
    (wall, front)
}

/// A use of the held item toward east, level.
fn use_item_facing_east(player: &Arc<Player>) {
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: -90.0,
        pitch: 0.0,
    };
    java_client(player).handle_use_item(player, &packet, support::server());
}

/// Runs `respawn_player` of a player that died, on the runtime, and waits for it.
fn respawn_after_death(player: &Arc<Player>) {
    let world = support::world();
    let respawned = player.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    support::RUNTIME.spawn(async move {
        world.respawn_player(&respawned, false).await;
        let _ = done_tx.send(());
    });
    done_rx.recv_timeout(support::SLOW_RUNNER).unwrap();
}

/// `PlayerEvent.Clone` fires on the new player after `restoreFrom`, and `PlayerList.respawn`
/// resets nothing after it: what a handler gives the new player (experience, an item) stays.
#[test]
fn a_clone_handler_write_survives_the_respawn() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneWrite");
    on::<PlayerEventClone, _>(|event| {
        if named(&event.player, "CloneWrite") {
            event.player.set_experience(7, 0.0, 0);
            let mut stack = ItemStack::new(1, &Item::DIAMOND);
            event.player.inventory.insert_stack_anywhere(&mut stack);
        }
    });

    respawn_after_death(&player);

    let has_diamond =
        (0..36).any(|slot| player.inventory.get_slot(slot).item.id == Item::DIAMOND.id);
    assert_eq!((player.get_experience_level(), has_diamond), (7, true));
}

/// `PlayerList.respawn` sends the health again and does not change it, so the health that a
/// `PlayerEvent.Clone` handler gives the new player stays.
#[test]
fn a_clone_handler_health_write_survives_the_respawn() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneHealth");
    on::<PlayerEventClone, _>(|event| {
        if named(&event.player, "CloneHealth") {
            event.player.set_health(7.0);
        }
    });

    respawn_after_death(&player);

    assert_eq!(health(&player), 7.0);
}

/// A death respawn gives the maximum health from the respawn reset, not a fixed 20 from the
/// world info.
#[test]
fn a_death_respawn_restores_the_maximum_health() {
    let _serial = support::serial();
    let player = support::player_with_writer("RespawnMax");
    player.living_entity.set_max_health(30.0);
    player.living_entity.health.store(0.0);

    respawn_after_death(&player);

    assert_eq!(health(&player), 30.0);
}

/// `PlayerList.respawn` fires `PlayerRespawnEvent` as its last step, after the teleport and the
/// world info, so what a handler writes to the player (here the health) stays.
#[test]
fn a_respawn_event_handler_write_survives_the_respawn() {
    let _serial = support::serial();
    let player = support::player_with_writer("RespawnWrite");
    on::<PlayerRespawnEvent, _>(|event| {
        if named(&event.player, "RespawnWrite") {
            event.player.set_health(7.0);
        }
    });

    respawn_after_death(&player);

    assert_eq!(player.living_entity.health.load(), 7.0);
}

/// A handler sees the new player as `NeoForge` shows the fresh `ServerPlayer`: no experience.
#[test]
fn a_clone_handler_sees_the_player_after_the_respawn_reset() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneSeesReset");
    player.set_experience(5, 0.0, 0);
    let seen = log();
    let sink = seen.clone();
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneSeesReset") {
            push(
                &sink,
                format!("level {}", event.player.get_experience_level()),
            );
        }
    });

    respawn_after_death(&player);

    assert_eq!(entries(&seen), ["level 0"]);
}

/// The reset of the respawn runs before the handlers, so a handler reads the experience of the
/// old player from the snapshot of the event.
#[test]
fn a_clone_handler_reads_the_old_experience_from_the_snapshot() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneSnapshot");
    player.set_experience(12, 0.5, 400);
    let seen = log();
    let sink = seen.clone();
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneSnapshot") {
            let old = &event.original_state;
            push(
                &sink,
                format!(
                    "old {} {} {}",
                    old.experience_level, old.experience_progress, old.total_experience
                ),
            );
        }
    });

    respawn_after_death(&player);

    assert_eq!(entries(&seen), ["old 12 0.5 400"]);
}

/// Sets the `keepInventory` game rule of the shared world, and restores it on drop.
struct KeepInventory;

impl KeepInventory {
    fn on() -> Self {
        Self::set(true);
        Self
    }

    fn set(value: bool) {
        support::world().level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.keep_inventory = value;
            info
        });
    }
}

impl Drop for KeepInventory {
    fn drop(&mut self) {
        Self::set(false);
    }
}

/// The damage source of a death without an entity.
fn out_of_world() -> pumpkin_core::plugin::living::DamageSource {
    pumpkin_core::plugin::living::DamageSource {
        damage_type: pumpkin_data::damage::DamageType::OUT_OF_WORLD,
        direct_entity: None,
        causing_entity: None,
        source_position: None,
    }
}

/// Puts a stack in the main inventory, in the armor and in the off hand of `player`.
fn fill_inventory(player: &Player) {
    player
        .inventory
        .set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    player.inventory.set_slot(
        PlayerInventory::OFF_HAND_SLOT,
        ItemStack::new(1, &Item::SHIELD),
    );
    player
        .inventory
        .set_slot(39, ItemStack::new(1, &Item::IRON_HELMET));
}

/// `Player.dropEquipment` drops every slot, so the death leaves nothing for the respawn reset to
/// clear, and a handler of `PlayerEvent.Clone` reads an empty inventory from the snapshot.
#[test]
fn a_clone_handler_reads_an_empty_inventory_after_a_death_that_dropped_everything() {
    let _serial = support::serial();
    let player = support::player_with_writer("CloneInventory");
    fill_inventory(&player);
    let seen = log();
    let sink = seen.clone();
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneInventory") {
            push(
                &sink,
                format!("{} stacks", event.original_state.inventory.len()),
            );
        }
    });

    player.handle_killed(
        &pumpkin_util::text::TextComponent::text("dead"),
        out_of_world,
    );
    respawn_after_death(&player);

    assert_eq!(entries(&seen), ["0 stacks"]);
    assert!(
        (0..=PlayerInventory::OFF_HAND_SLOT).all(|slot| player.inventory.get_slot(slot).is_empty())
    );
}

/// With `keepInventory` the death drops nothing and the respawn reset keeps the inventory, so
/// the snapshot repeats it.
#[test]
fn a_clone_handler_reads_the_kept_inventory_with_keep_inventory() {
    let _serial = support::serial();
    let _keep = KeepInventory::on();
    let player = support::player_with_writer("CloneKept");
    fill_inventory(&player);
    let seen = log();
    let sink = seen.clone();
    on::<PlayerEventClone, _>(move |event| {
        if named(&event.player, "CloneKept") {
            let slots: Vec<String> = event
                .original_state
                .inventory
                .iter()
                .map(|(slot, stack)| format!("{slot} {}", stack.item.registry_key))
                .collect();
            push(&sink, slots.join(","));
        }
    });

    player.handle_killed(
        &pumpkin_util::text::TextComponent::text("dead"),
        out_of_world,
    );
    respawn_after_death(&player);

    assert_eq!(entries(&seen), ["0 diamond,39 iron_helmet,40 shield"]);
    assert_eq!(player.inventory.get_slot(39).item.id, Item::IRON_HELMET.id);
}

/// `Player.dropEquipment` drops every slot with no chance, destroys the stacks with the
/// vanishing curse, and a player does not roll the mob drop chance of its equipment. Each
/// dropped stack spawns one item entity, so `ItemSpawnEvent` sees it once.
#[test]
fn a_death_drops_every_slot_once() {
    let _serial = support::serial();
    let player = support::player_with_writer("DropAll");
    place(&player, 6200.0);
    fill_inventory(&player);
    player
        .inventory
        .set_slot(1, vanishing(&Item::DIAMOND_SWORD));
    player
        .inventory
        .set_slot(38, vanishing(&Item::LEATHER_BOOTS));
    let seen = log();
    let sink = seen.clone();
    on::<ItemSpawnEvent, _>(move |event| {
        if (event.position.x - 6200.0).abs() < 2.0 && event.position.z.abs() < 2.0 {
            push(&sink, event.item_name.clone());
        }
    });

    player
        .living_entity
        .on_death(pumpkin_data::damage::DamageType::OUT_OF_WORLD, None, None);

    let mut dropped = entries(&seen);
    dropped.sort();
    assert_eq!(dropped, ["diamond", "iron_helmet", "shield"]);
    assert!(
        (0..=PlayerInventory::OFF_HAND_SLOT).all(|slot| player.inventory.get_slot(slot).is_empty())
    );
}

/// The names of the items of `stacks`, sorted.
fn item_names<'a>(stacks: impl IntoIterator<Item = &'a ItemStack>) -> String {
    let mut names: Vec<_> = stacks
        .into_iter()
        .map(|stack| stack.item.registry_key)
        .collect();
    names.sort_unstable();
    names.join(",")
}

/// Logs each `LivingDropsEvent` of the player `name` as `drops <items> <damage type> <recently
/// hit>`, and each `ItemSpawnEvent` near `x` as `spawn <item>`, and runs `handle` on the drops.
fn log_player_drops(name: &'static str, x: f64, handle: fn(&mut LivingDropsEvent)) -> Log {
    let seen = log();
    let sink = seen.clone();
    on::<LivingDropsEvent, _>(move |event| {
        if event
            .entity
            .get_player()
            .is_some_and(|player| player.gameprofile.name == name)
        {
            push(
                &sink,
                format!(
                    "drops {} {} {}",
                    item_names(event.drops.iter().map(|drop| &drop.stack)),
                    event.source.damage_type.message_id,
                    event.recently_hit
                ),
            );
            handle(event);
        }
    });
    let sink = seen.clone();
    on::<ItemSpawnEvent, _>(move |event| {
        if (event.position.x - x).abs() < 2.0 && event.position.z.abs() < 2.0 {
            push(&sink, format!("spawn {}", event.item_name));
        }
    });
    seen
}

/// `LivingEntity.dropAllDeathLoot` holds the drops of `Player.dropEquipment` and fires
/// `LivingDropsEvent` once, with every inventory slot: the main slots, the armor and the off
/// hand. A handler removes a drop and adds one, and the item entities that join the level are the
/// list as the handler left it, each after the event.
#[test]
fn a_player_death_fires_the_drops_event_once_with_every_stack() {
    let _serial = support::serial();
    let player = support::player_with_writer("DropsOnce");
    place(&player, 6300.0);
    fill_inventory(&player);
    let seen = log_player_drops("DropsOnce", 6300.0, |event| {
        event
            .drops
            .retain(|drop| drop.stack.item.id != Item::SHIELD.id);
        event.drops.push(ItemDrop {
            stack: ItemStack::new(3, &Item::EMERALD),
            position: Vector3::new(6300.0, 100.0, 0.0),
            velocity: Vector3::new(0.0, 0.2, 0.0),
            extended_lifetime: false,
        });
    });

    player
        .living_entity
        .on_death(pumpkin_data::damage::DamageType::OUT_OF_WORLD, None, None);

    let mut seen = entries(&seen);
    let mut spawned = seen.split_off(1);
    spawned.sort();
    assert_eq!(seen, ["drops diamond,iron_helmet,shield outOfWorld false"]);
    assert_eq!(
        spawned,
        ["spawn diamond", "spawn emerald", "spawn iron_helmet"]
    );
}

/// A cancel of `LivingDropsEvent` drops nothing, and the inventory is gone.
#[test]
fn a_cancel_of_the_drops_event_drops_nothing_of_a_player() {
    let _serial = support::serial();
    let player = support::player_with_writer("DropsCancel");
    place(&player, 6310.0);
    fill_inventory(&player);
    let seen = log_player_drops("DropsCancel", 6310.0, |event| event.set_cancelled(true));

    player
        .living_entity
        .on_death(pumpkin_data::damage::DamageType::OUT_OF_WORLD, None, None);

    assert_eq!(
        entries(&seen),
        ["drops diamond,iron_helmet,shield outOfWorld false"]
    );
    assert!(
        (0..=PlayerInventory::OFF_HAND_SLOT).all(|slot| player.inventory.get_slot(slot).is_empty())
    );
}

/// `dropAllDeathLoot` runs with `keepInventory` too, so the event fires once with an empty list.
#[test]
fn the_drops_event_fires_with_an_empty_list_when_the_player_keeps_the_inventory() {
    let _serial = support::serial();
    let _keep = KeepInventory::on();
    let player = support::player_with_writer("DropsKept");
    place(&player, 6320.0);
    fill_inventory(&player);
    let seen = log_player_drops("DropsKept", 6320.0, |_| {});

    player
        .living_entity
        .on_death(pumpkin_data::damage::DamageType::OUT_OF_WORLD, None, None);

    assert_eq!(entries(&seen), ["drops  outOfWorld false"]);
    assert_eq!(player.inventory.get_slot(39).item.id, Item::IRON_HELMET.id);
}

/// Logs `<tag> <items>` into `sink` for each `LivingDropsEvent` of the entity `entity_id`.
fn log_drops_of(entity_id: i32, tag: &'static str, sink: &Log) {
    let sink = sink.clone();
    on::<LivingDropsEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == entity_id {
            push(
                &sink,
                format!(
                    "{tag} {}",
                    item_names(event.drops.iter().map(|drop| &drop.stack))
                ),
            );
        }
    });
}

/// Logs `spawn <item>` for each `ItemSpawnEvent` within 3 blocks of `x` on the axis z = 0.
fn log_spawns(x: f64) -> Log {
    let seen = log();
    let sink = seen.clone();
    on::<ItemSpawnEvent, _>(move |event| {
        if (event.position.x - x).abs() < 3.0 && event.position.z.abs() < 3.0 {
            push(&sink, format!("spawn {}", event.item_name));
        }
    });
    seen
}

/// A death inside a player's death (the handler of its drops kills a villager) fires its own
/// `LivingDropsEvent` with its own drops, and the list of the player holds only the stacks of the
/// player.
#[test]
fn a_death_inside_a_player_drop_window_gets_its_own_list() {
    let _serial = support::serial();
    let player = support::player_with_writer("NestOuter");
    place(&player, 7020.0);
    player
        .inventory
        .set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    let world = support::world();
    let villager = from_type(
        &EntityType::VILLAGER,
        Vector3::new(7030.5, 120.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(villager.clone());
    villager
        .get_mob()
        .unwrap()
        .get_mob_entity()
        .set_item_slot_and_drop_when_killed(
            &EquipmentSlot::MAIN_HAND,
            ItemStack::new(1, &Item::DIAMOND_SWORD),
        );
    let seen = log();
    log_drops_of(player.entity_id(), "player", &seen);
    log_drops_of(villager.get_entity().entity_id, "villager", &seen);
    let spawned = log_spawns(7030.5);
    let own_id = player.entity_id();
    let victim = villager.clone();
    on::<LivingDropsEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == own_id {
            victim.get_living_entity().unwrap().damage_with_context(
                victim.as_ref(),
                1000.0,
                DamageType::OUT_OF_WORLD,
                None,
                None,
                None,
            );
        }
    });

    player
        .living_entity
        .on_death(DamageType::OUT_OF_WORLD, None, None);

    let mut seen = entries(&seen);
    seen.sort();
    assert_eq!(seen, ["player diamond", "villager diamond_sword"]);
    assert_eq!(entries(&spawned), ["spawn diamond_sword"]);
}

/// An item that a handler of the death of a player drops into the world (here the handler of its
/// drops) is not a drop of the death: `Entity.captureDrops` of `NeoForge` takes only the drops of
/// the dying entity. A cancel of the event keeps the item of the handler.
#[test]
fn an_item_that_a_handler_drops_inside_the_drop_window_is_not_a_drop_of_the_death() {
    let _serial = support::serial();
    let player = support::player_with_writer("LeakOuter");
    place(&player, 7040.0);
    player
        .inventory
        .set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    let seen = log();
    log_drops_of(player.entity_id(), "player", &seen);
    let own_id = player.entity_id();
    on::<LivingDropsEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == own_id {
            event.set_cancelled(true);
            event.entity.get_entity().world.load().drop_stack(
                &BlockPos::new(7060, 100, 0),
                ItemStack::new(1, &Item::GOLD_INGOT),
            );
        }
    });
    let spawned = log_spawns(7060.5);

    player
        .living_entity
        .on_death(DamageType::OUT_OF_WORLD, None, None);

    assert_eq!(entries(&seen), ["player diamond"]);
    assert_eq!(entries(&spawned), ["spawn gold_ingot"]);
}

fn vanishing(item: &'static Item) -> ItemStack {
    let mut stack = ItemStack::new(1, item);
    stack.set_data_component(EnchantmentsImpl {
        enchantment: std::borrow::Cow::Owned(vec![(&Enchantment::VANISHING_CURSE, 1)]),
    });
    stack
}

/// A trigger that grants one criterion of an advancement with more criteria (`balanced_diet`)
/// fires the progress event at once, as `PlayerAdvancements.award`.
#[test]
fn a_partial_trigger_award_fires_the_progress_event() {
    let _serial = support::serial();
    let player = support::player("PartialAward");
    player.advancements.lock().unwrap().player = Arc::downgrade(&player);
    let diet = pumpkin_data::advancement::Advancement::HUSBANDRY_BALANCED_DIET;
    let target = {
        let advancements = player.advancements.lock().unwrap();
        advancements.active_listeners["minecraft:consume_item"]
            .iter()
            .find(|listener| listener.advancement.id == diet.id)
            .unwrap_or_else(|| panic!("a balanced diet listener"))
            .conditions
            .clone()
    };
    let seen = log();
    let sink = seen.clone();
    on::<AdvancementEventAdvancementProgressEvent, _>(move |event| {
        if named(&event.player, "PartialAward") {
            push(
                &sink,
                format!(
                    "{:?} {} {}",
                    event.progress_type, event.advancement_id, event.criterion_name
                ),
            );
        }
    });

    player.trigger_criterion_event("minecraft:consume_item", |conditions| {
        std::ptr::eq(conditions, target.as_ref())
    });

    assert_eq!(entries(&seen).len(), 1, "{:?}", entries(&seen));
}

/// With no handler of `AdvancementProgressEvent`, `finish_progress` has nothing to fire and
/// takes no advancement lock, so the trigger path does not wait for a player that another
/// thread holds the advancement state of.
#[test]
fn finishing_the_progress_without_a_handler_takes_no_advancement_lock() {
    let _serial = support::serial();
    let player = support::player("NoProgressHandler");
    let held = player.advancements.lock().unwrap();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let finishing = player.clone();
    std::thread::spawn(move || {
        PlayerAdvancement::finish_progress(&finishing);
        let _ = done_tx.send(());
    });

    let finished = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();
    drop(held);

    assert!(finished, "finish_progress waited for the advancement lock");
}

/// A handler that leaves between `award` and `finish_progress` takes the notes of that call with
/// it: a handler that registers later gets no progress event for them.
#[test]
fn the_progress_notes_of_a_handler_that_left_are_dropped() {
    let _serial = support::serial();
    let player = support::player("ProgressNoteLeft");
    player.advancements.lock().unwrap().player = Arc::downgrade(&player);
    let diet = pumpkin_data::advancement::Advancement::HUSBANDRY_BALANCED_DIET;
    create_context(
        support::server(),
        PluginMetadata {
            name: "progress-note-left".to_owned(),
            version: "1.0.0".to_owned(),
            authors: Vec::new(),
            description: String::new(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        },
    )
    .register_event_with::<AdvancementEventAdvancementProgressEvent, _>(
        Arc::new(Blocking(
            |_: &mut AdvancementEventAdvancementProgressEvent| {},
            PhantomData,
        )),
        EventPriority::Normal,
        true,
        false,
    );
    {
        let mut advancements = player.advancements.lock().unwrap();
        let criterion = advancements
            .progress
            .get_mut_or_start_progress(diet)
            .get_remaining_criteria()
            .next()
            .unwrap();
        let _ = advancements.award(diet, &criterion);
    }
    support::server()
        .plugin_manager
        .unregister_handlers("progress-note-left");
    PlayerAdvancement::finish_progress(&player);

    let seen = log();
    let sink = seen.clone();
    on::<AdvancementEventAdvancementProgressEvent, _>(move |event| {
        if named(&event.player, "ProgressNoteLeft") {
            push(&sink, event.criterion_name.clone());
        }
    });
    PlayerAdvancement::finish_progress(&player);

    assert!(entries(&seen).is_empty(), "{:?}", entries(&seen));
}

/// Vanilla `ServerPlayer.tick` fires `CriteriaTriggers.TICK` in each tick, so the recipe of the
/// crafting table does not wait for the 20th tick.
#[test]
fn the_tick_criterion_fires_in_the_first_tick() {
    let _serial = support::serial();
    let player = support::player("TickCriterion");
    player.advancements.lock().unwrap().player = Arc::downgrade(&player);
    let recipe = pumpkin_data::advancement::Advancement::RECIPES_DECORATIONS_CRAFTING_TABLE;
    let done =
        || {
            let advancements = player.advancements.lock().unwrap();
            advancements.progress.map.get(recipe).is_some_and(
                pumpkin_core::entity::player::advancement::AdvancementProgress::is_done,
            )
        };
    assert!(!done());

    player.tick(support::server());

    assert!(done());
}
