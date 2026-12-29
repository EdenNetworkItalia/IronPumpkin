//! Counts items and entities before and after every kind of move in the world: block breaks,
//! block uses, vehicles, mobs, mounts and containers, with two players or a death in between.
//!
//! `World::tick` handles the packets of one world one after another. Entities, block entities and
//! the tasks of plugins still run on other threads, so the counts must also hold when two actors use
//! one block or one entity at the same time. These tests let two players do that. A [`Gate`] in an
//! event handler holds the first actor until the second one arrives. When the server runs them one
//! after the other, the gate opens after [`GATE_TIMEOUT`] and the test passes.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Barrier, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::{
        BlockBehaviour, OnScheduledTickArgs,
        blocks::redstone::{crafter::CrafterBlock, dispenser::DispenserBlock},
        entities::{
            BlockEntity, brushable_block::BrushableBlockBlockEntity, furnace::FurnaceBlockEntity,
            furnace_like_block_entity::CookingBlockEntityBase, lectern::LecternBlockEntity,
            sculk_catalyst::SculkCatalystBlockEntity,
        },
    },
    command::CommandSender,
    entity::{
        Entity, EntityBase, NBTStorage,
        ai::goal::{Goal, pick_up_block::PickUpBlockGoal, place_block::PlaceBlockGoal},
        experience_orb::ExperienceOrbEntity,
        item::ItemEntity,
        mob::{enderman::EndermanEntity, piglin::PiglinEntity, piglin_ai::PiglinAi},
        passive::allay::AllayEntity,
        player::Player,
        r#type::from_type,
    },
    item::{ItemBehaviour, items::brush::BrushItem},
    net::java::{JavaClient, neoforge::NegotiatedState},
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        block::{
            BlockDispenseLootEvent, SculkBloomEvent, block_cook::BlockCookEvent,
            block_dispense::BlockDispenseEvent, block_drop_item::BlockDropItemEvent,
            block_fertilize::BlockFertilizeEvent, block_place::BlockPlaceEvent,
            crafter_craft::CrafterCraftEvent, entity_block_form::EntityBlockFormEvent,
        },
        entity::{
            entity_change_block::EntityChangeBlockEvent, entity_resurrect::EntityResurrectEvent,
            entity_spawn::EntitySpawnEvent,
        },
        level::block::BlockEventEntityPlaceEvent,
        player::{
            player_bucket_entity::PlayerBucketEntityEvent, player_drop_item::PlayerDropItemEvent,
            player_item_damage::PlayerItemDamageEvent, player_item_mend::PlayerItemMendEvent,
            player_pickup_arrow::PlayerPickupArrowEvent,
        },
        vehicle::vehicle_destroy::VehicleDestroyEvent,
    },
    server::Server,
    world::{ExplosionInteraction, fire_deferral::FireDeferral},
};
use pumpkin_data::{
    Block, BlockDirection, BlockStateId, Enchantment,
    block_properties::{
        AcaciaShelfLikeProperties, BedPart, BeeNestLikeProperties, CaveVinesLikeProperties,
        ChestLikeProperties, ChestType, ComposterLikeProperties, DoubleBlockHalf, HorizontalFacing,
        OakDoorLikeProperties, PistonHeadLikeProperties, RespawnAnchorLikeProperties,
        StickyPistonLikeProperties, TallSeagrassLikeProperties, VaultLikeProperties, VaultState,
        WhiteBedLikeProperties,
    },
    damage::DamageType,
    data_component_impl::{
        BundleContentsImpl, ChargedProjectilesImpl, ContainerImpl, EnchantmentsImpl, EquipmentSlot,
    },
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
};
use pumpkin_inventory::{
    Clearable, Inventory, player::player_inventory::PlayerInventory, screen_handler::ScreenHandler,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::{
    RawPacket,
    codec::{item_stack_seralizer::OptionalItemStackHash, var_int::VarInt},
    java::server::play::{
        SClickSlot, SInteract, SPlayerAction, SUseItemOn, SlotActionType, Status,
    },
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::{
    Hand,
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

/// How long the first actor waits for the second one.
const GATE_TIMEOUT: Duration = Duration::from_secs(5);

/// Rounds of the races that have no event between the read and the write.
const ROUNDS: u32 = 400;

/// Lets its callers pass when two of them arrived.
#[derive(Default)]
struct Gate {
    arrived: Mutex<u32>,
    opened: Condvar,
}

impl Gate {
    fn meet(&self) {
        let mut arrived = self.arrived.lock().unwrap();
        *arrived += 1;
        self.opened.notify_all();
        let _guard = self
            .opened
            .wait_timeout_while(arrived, GATE_TIMEOUT, |arrived| *arrived < 2)
            .unwrap();
    }

    /// Counts an actor that does not wait.
    fn pass(&self) {
        *self.arrived.lock().unwrap() += 1;
        self.opened.notify_all();
    }
}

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

/// Handlers stay registered on the shared server, so each one filters for its own test.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

fn load_chunk(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn set(pos: BlockPos, state: BlockStateId) {
    support::world().set_block_state(&pos, state, BlockFlags::empty());
}

/// A survival player who stands next to `pos` with an empty inventory.
fn player_at(name: &str, pos: BlockPos) -> Arc<Player> {
    let player = support::player_with_writer(name);
    place_player(&player, pos);
    player
}

fn place_player(player: &Player, pos: BlockPos) {
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    player
        .living_entity
        .entity
        .set_pos(pos.to_f64() + Vector3::new(1.5, 0.0, 0.5));
}

fn two_players(pos: BlockPos) -> [Arc<Player>; 2] {
    [player_at("First", pos), player_at("Second", pos)]
}

fn java(player: &Player) -> &JavaClient {
    player.client.java().unwrap()
}

fn matching(stack: &ItemStack, item: &Item) -> u32 {
    if stack.is_empty() || stack.item.id != item.id {
        0
    } else {
        u32::from(stack.item_count)
    }
}

fn in_container(inventory: &dyn Inventory, item: &Item) -> u32 {
    (0..inventory.size())
        .map(|slot| matching(&inventory.get_stack(slot), item))
        .sum()
}

/// What `player` holds: the inventory with the armor, and the cursor.
fn held_by(player: &Player, item: &Item) -> u32 {
    let cursor = with_screen(player, |screen| {
        matching(&screen.get_behaviour().cursor_stack.lock().unwrap(), item)
    });
    cursor + in_container(player.inventory().as_ref(), item)
}

fn with_screen<R>(player: &Player, read: impl FnOnce(&dyn ScreenHandler) -> R) -> R {
    let screen = player.current_screen_handler.lock().unwrap().clone();
    let screen = screen.lock().unwrap();
    read(&*screen)
}

fn on_ground(item: &Item) -> u32 {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| !entity.get_entity().is_removed())
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .map(|entity| matching(&entity.get_item_stack().lock().unwrap(), item))
        .sum()
}

fn live_entities(kind: &EntityType) -> u32 {
    let entities = support::world().entities.load();
    let count = entities
        .iter()
        .filter(|entity| entity.get_entity().entity_type == kind)
        .count();
    u32::try_from(count).unwrap()
}

fn clear_ground() {
    let entities = support::world().entities.load_full();
    for entity in entities.iter() {
        if entity.cast_any().is::<ItemEntity>() {
            entity.get_entity().remove();
        }
    }
}

fn everywhere(players: &[Arc<Player>], item: &Item) -> u32 {
    on_ground(item) + players.iter().map(|p| held_by(p, item)).sum::<u32>()
}

/// Starts the short side of a race later in some rounds: a slot empties in less than a microsecond
/// and a use takes tens, so with equal starts the use hardly ever wins.
fn spread_start(round: u32) {
    let start = Instant::now() + Duration::from_micros(u64::from(round % 16) * 20);
    while Instant::now() < start {
        std::hint::spin_loop();
    }
}

/// Runs `action` for both players at the same time.
fn race(players: &[Arc<Player>; 2], action: impl Fn(&Arc<Player>) + Sync) {
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        for player in players {
            let (start, action) = (&start, &action);
            scope.spawn(move || {
                start.wait();
                action(player);
            });
        }
    });
}

fn use_block(player: &Arc<Player>, pos: BlockPos) {
    use_block_face(player, pos, BlockDirection::Up, Vector3::new(0.5, 1.0, 0.5));
}

fn use_block_face(
    player: &Arc<Player>,
    pos: BlockPos,
    face: BlockDirection,
    cursor_pos: Vector3<f32>,
) {
    let packet = SUseItemOn {
        hand: VarInt(0),
        position: pos,
        face: VarInt(i32::from(face.to_index())),
        cursor_pos,
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(1),
    };
    let _ = java(player).handle_use_item_on(player, &packet, support::server());
}

/// The use tick of a brush in the main hand that strokes the block in view.
fn brush_stroke(player: &Arc<Player>) {
    let brush = player.inventory().get_stack(0);
    player
        .living_entity
        .set_active_hand(Hand::Right, brush.clone(), BrushItem::USE_DURATION);
    BrushItem.on_use_tick(&brush, player.as_ref(), BrushItem::USE_DURATION - 4);
}

fn interact(player: &Arc<Player>, entity_id: i32) {
    let packet = SInteract {
        entity_id: VarInt(entity_id),
        r#type: VarInt(0),
        target_position: None,
        hand: Some(VarInt(0)),
        sneaking: false,
    };
    java(player).handle_interact(player, &packet, support::server());
}

/// A position as the packets have it.
fn packed(pos: BlockPos) -> [u8; 8] {
    let [x, y, z] = [pos.0.x, pos.0.y, pos.0.z].map(i64::from);
    (((x & 0x3FF_FFFF) << 38) | ((z & 0x3FF_FFFF) << 12) | (y & 0xFFF)).to_be_bytes()
}

/// Queues the packet that starts to dig `pos` for both players. The next tick handles it.
fn start_digging(players: &[Arc<Player>; 2], pos: BlockPos) {
    let mut payload = vec![Status::StartedDigging as u8];
    payload.extend_from_slice(&packed(pos));
    payload.extend_from_slice(&[1, 1]);
    for player in players {
        player.inbound_packets.push(RawPacket {
            id: SPlayerAction::to_id(CURRENT_MC_VERSION),
            payload: payload.clone().into(),
        });
    }
}

/// Both players use the block at `pos` with `tool`, [`ROUNDS`] times. Returns the rounds that gave
/// more than `expected` of `item`, and the largest number that one round gave.
fn use_rounds(
    pos: BlockPos,
    state: BlockStateId,
    tool: &ItemStack,
    item: &Item,
    expected: u32,
) -> (u32, u32) {
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        for player in &players {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
            player.inventory().set_stack(0, tool.clone());
            player.hunger_manager.level.store(10);
        }
        clear_ground();
        set(pos, state);
        race(&players, |player| use_block(player, pos));
        let count = everywhere(&players, item);
        assert!(count >= expected, "a use gave {count}, not {expected}");
        copies += u32::from(count > expected);
        most = most.max(count);
    }
    (copies, most)
}

fn hurt(target: &Arc<dyn EntityBase>, amount: f32, kind: DamageType, by: Option<&Arc<Player>>) {
    let by = by.map(|player| player.as_ref() as &dyn EntityBase);
    target.damage_with_context(target.as_ref(), amount, kind, None, by, by);
}

fn spawn(kind: &'static EntityType, pos: BlockPos) -> Arc<dyn EntityBase> {
    let world = support::world();
    let entity = from_type(kind, pos.to_centered_f64(), &world, Uuid::new_v4());
    assert!(world.spawn_entity(entity.clone()));
    entity
}

fn click(player: &Arc<Player>, slot: i16, mode: SlotActionType) {
    let sync_id = with_screen(player, |screen| i32::from(screen.get_behaviour().sync_id));
    let packet = SClickSlot {
        sync_id: VarInt(sync_id),
        revision: VarInt(0),
        slot,
        button: SClickSlot::BUTTON_LEFT,
        mode,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    };
    player.on_slot_click(packet, support::server());
}

/// `ServerPlayerGameMode.destroyBlock` runs for one player at a time in vanilla: the second one
/// finds air.
#[test]
fn two_players_who_break_a_block_in_one_tick_get_one_drop() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_000, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    set(pos, Block::TORCH.default_state.id);
    let players = two_players(pos);
    let gate = Gate::default();
    // The last event before the block goes, after every check of the block.
    on::<BlockDropItemEvent, _>(move |event| {
        if event.block_pos == pos {
            gate.meet();
        }
    });

    start_digging(&players, pos);
    support::world().tick(support::server());

    assert_eq!(
        support::world().get_block_state_id(&pos),
        Block::AIR.default_state.id
    );
    assert_eq!(everywhere(&players, &Item::TORCH), 1);
}

/// The same break without any event handler: only the threads of the tick race.
#[test]
fn two_players_who_break_a_block_without_a_plugin_get_one_drop() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_050, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    // The client end of each socket stays open, else the first tick closes the connection.
    let clients = ["First", "Second"].map(|name| {
        let client = support::player_with_peer(name, NegotiatedState::default());
        place_player(&client.0, pos);
        client
    });
    let players = clients.each_ref().map(|(player, _)| player.clone());
    let (mut copies, mut most) = (0, 0);
    for round in 0..ROUNDS / 4 {
        clear_ground();
        set(pos, Block::TORCH.default_state.id);
        start_digging(&players, pos);
        support::world().tick(support::server());
        let count = everywhere(&players, &Item::TORCH);
        assert!(
            count >= 1,
            "round {round}: no torch, {} is at its place, closed clients: {:?}",
            support::world().get_block(&pos).name,
            players.each_ref().map(|player| player.client.closed())
        );
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most torches)");
}

/// A shulker box keeps its content in the dropped item, so a second drop copies the content.
#[test]
fn two_players_who_break_a_shulker_box_get_one_box() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_100, 150, 0);
    load_chunk(pos);
    set(pos, Block::SHULKER_BOX.default_state.id);
    let world = support::world();
    let entity = world.get_block_entity(&pos).unwrap();
    entity
        .get_inventory()
        .unwrap()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    let players = two_players(pos);
    let gate = Gate::default();
    // The last event before the block goes, after every check of the block.
    on::<BlockDropItemEvent, _>(move |event| {
        if event.block_pos == pos {
            gate.meet();
        }
    });

    race(&players, |player| {
        player.break_block(&player.world(), &pos);
    });

    assert_eq!(everywhere(&players, &Item::SHULKER_BOX), 1);
}

/// A block of two parts drops once, whichever part the player breaks.
#[test]
fn a_block_of_two_parts_drops_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_200, 150, 0);
    load_chunk(pos);
    load_chunk(pos.add(0, 0, -1));
    let player = player_at("Halves", pos);
    let door = |half| {
        let mut props = OakDoorLikeProperties::default(&Block::OAK_DOOR);
        props.half = half;
        props.to_state_id(&Block::OAK_DOOR)
    };
    let flower = |half| {
        let mut props = TallSeagrassLikeProperties::default(&Block::SUNFLOWER);
        props.half = half;
        props.to_state_id(&Block::SUNFLOWER)
    };
    let bed = |part| {
        let mut props = WhiteBedLikeProperties::default(&Block::RED_BED);
        props.part = part;
        props.to_state_id(&Block::RED_BED)
    };
    let mut piston = StickyPistonLikeProperties::default(&Block::PISTON);
    piston.extended = true;
    let head = PistonHeadLikeProperties::default(&Block::PISTON_HEAD);
    let (up, north) = (pos.up(), pos.add(0, 0, -1));
    let cases = [
        (
            door(DoubleBlockHalf::Lower),
            up,
            door(DoubleBlockHalf::Upper),
            &Item::OAK_DOOR,
        ),
        (
            flower(DoubleBlockHalf::Lower),
            up,
            flower(DoubleBlockHalf::Upper),
            &Item::SUNFLOWER,
        ),
        (
            bed(BedPart::Foot),
            north,
            bed(BedPart::Head),
            &Item::RED_BED,
        ),
        (
            piston.to_state_id(&Block::PISTON),
            north,
            head.to_state_id(&Block::PISTON_HEAD),
            &Item::PISTON,
        ),
    ];

    let mut wrong = Vec::new();
    for (first, other_pos, second, item) in cases {
        for (broken, natural) in [
            (pos, false),
            (other_pos, false),
            (pos, true),
            (other_pos, true),
        ] {
            clear_ground();
            for ground in [pos.down(), north.down()] {
                set(ground, Block::GRASS_BLOCK.default_state.id);
            }
            set(pos, first);
            set(other_pos, second);
            if natural {
                player
                    .world()
                    .break_block_naturally(&broken, None, false, BlockFlags::NOTIFY_ALL);
            } else {
                player.break_block(&player.world(), &broken);
            }
            let count = on_ground(item);
            if count != 1 {
                wrong.push((item.registry_key, broken == pos, natural, count));
            }
            for clean in [up, north, pos] {
                set(clean, Block::AIR.default_state.id);
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "(item, first part, without a player, drops) that are not 1: {wrong:?}"
    );
}

/// `AbstractFurnaceBlockEntity.preRemoveSideEffects`: a broken furnace gives the experience of its
/// recipes.
#[test]
fn a_broken_furnace_gives_its_experience() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_250, 150, 0);
    load_chunk(pos);
    let player = player_at("Smelter", pos);
    let mut used = NbtCompound::new();
    used.put_int("minecraft:iron_ingot_from_smelting_raw_iron", 10);
    let mut nbt = NbtCompound::new();
    nbt.put_compound("RecipesUsed", used);
    let stored = FurnaceBlockEntity::from_nbt(&nbt, pos).extract_experience_with(&mut || 0.5);
    assert_eq!(stored, 7, "ten iron ingots hold experience");

    let world = support::world();
    set(pos, Block::FURNACE.default_state.id);
    world.add_block_entity(Arc::new(FurnaceBlockEntity::from_nbt(&nbt, pos)));
    player.break_block(&world, &pos);

    assert_eq!(take_orbs(), stored);
}

/// Removes the experience orbs of the world and returns their experience.
fn take_orbs() -> i32 {
    let entities = support::world().entities.load_full();
    entities
        .iter()
        .filter(|entity| !entity.get_entity().is_removed())
        .filter_map(|entity| {
            let orb = entity.cast_any().downcast_ref::<ExperienceOrbEntity>()?;
            entity.get_entity().remove();
            Some(orb.value() * orb.count())
        })
        .sum()
}

/// `SculkCatalystBlockEntity.CatalystListener`: a death next to catalysts gives its experience
/// once, as charge or as orbs, and gives none again after a reload.
#[test]
fn a_death_next_to_catalysts_gives_its_experience_once() {
    fn saved(pos: BlockPos) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if let Some(entity) = support::world().get_block_entity(&pos) {
            entity.write_nbt(&mut nbt);
        }
        nbt
    }
    fn charge(nbt: &NbtCompound) -> i32 {
        let cursors = nbt.get_list("cursors").unwrap_or_default().iter();
        cursors
            .map(|cursor| {
                cursor
                    .extract_compound()
                    .unwrap()
                    .get_int("charge")
                    .unwrap()
            })
            .sum()
    }
    let _serial = support::serial();
    let pos = BlockPos::new(9_512, 150, 8);
    load_chunk(pos);
    let world = support::world();
    let player = player_at("CatalystKiller", pos);
    let places = [pos.add(-2, 0, 0), pos.add(0, 0, 3)];
    let refusals = Arc::new(Mutex::new(0));
    let left = refusals.clone();
    on::<SculkBloomEvent, _>(move |event| {
        let mut left = left.lock().unwrap();
        event.cancelled |= *left > 0;
        *left -= i32::from(*left > 0);
    });
    let mut wrong = Vec::new();
    for (catalysts, refused, deferred, as_charge) in [
        (0, 0, false, false),
        (1, 0, false, true),
        (2, 0, false, true),
        (2, 1, false, true),
        (2, 2, false, false),
        (2, 0, true, false),
    ] {
        take_orbs();
        for (index, place) in places.iter().enumerate() {
            set(*place, Block::AIR.default_state.id);
            if index < catalysts {
                set(*place, Block::SCULK_CATALYST.default_state.id);
            }
        }
        *refusals.lock().unwrap() = refused;
        let mob = spawn(&EntityType::ZOMBIE, pos);
        let reward = i32::try_from(mob.get_experience_reward(None)).unwrap();
        assert!(reward > 0);
        let fires = deferred.then(FireDeferral::start);
        hurt(&mob, 10_000.0, DamageType::PLAYER_ATTACK, Some(&player));
        drop(fires);
        assert!(mob.get_living_entity().unwrap().health.load() <= 0.0);
        let charges = places.map(|place| charge(&saved(place)));
        let given = (charges.iter().sum::<i32>(), take_orbs());
        let expected = if as_charge { (reward, 0) } else { (0, reward) };

        // The world stops during the death animation and starts again.
        let mut nbt = NbtCompound::new();
        mob.write_nbt(&mut nbt);
        mob.get_entity().remove();
        for place in places.iter().take(catalysts) {
            let reloaded = SculkCatalystBlockEntity::from_nbt(&saved(*place), *place);
            world.add_block_entity(Arc::new(reloaded));
        }
        let mob = from_type(
            &EntityType::ZOMBIE,
            pos.to_centered_f64(),
            &world,
            Uuid::new_v4(),
        );
        mob.read_nbt_non_mut(&nbt);
        assert!(world.spawn_entity(mob.clone()));
        hurt(&mob, 10_000.0, DamageType::PLAYER_ATTACK, Some(&player));
        for _ in 0..25 {
            mob.tick(mob.as_ref(), support::server());
        }
        let again = places.map(|place| charge(&saved(place)));
        let after = (again == charges, take_orbs());
        mob.get_entity().remove();
        if given != expected || after != (true, 0) {
            wrong.push((catalysts, refused, deferred, reward, given, after));
        }
    }
    for place in places {
        set(place, Block::AIR.default_state.id);
    }
    assert!(
        wrong.is_empty(),
        "(catalysts, refusals, deferred, reward, (charge, orbs), after the reload): {wrong:?}"
    );
}

/// `FlowerPotBlock.useWithoutItem`: one plant leaves the pot.
#[test]
fn two_players_take_one_plant_out_of_a_pot() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_300, 150, 0);
    load_chunk(pos);
    let state = Block::POTTED_POPPY.default_state.id;
    let found = use_rounds(pos, state, ItemStack::EMPTY, &Item::POPPY, 1);
    assert_eq!(found, (0, 1), "(rounds with a copy, most poppies)");
}

/// `PumpkinBlock.useItemOn`: one carving gives four seeds.
#[test]
fn two_players_carve_a_pumpkin_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_400, 150, 0);
    load_chunk(pos);
    let state = Block::PUMPKIN.default_state.id;
    let shears = ItemStack::new(1, &Item::SHEARS);
    let found = use_rounds(pos, state, &shears, &Item::PUMPKIN_SEEDS, 4);
    assert_eq!(found, (0, 4), "(rounds with a copy, most seeds)");
}

/// `BeehiveBlock.useItemOn`: one full hive gives three honeycombs.
#[test]
fn two_players_shear_a_full_hive_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_500, 150, 0);
    load_chunk(pos);
    let mut hive = BeeNestLikeProperties::default(&Block::BEEHIVE);
    hive.honey_level = 5;
    let state = hive.to_state_id(&Block::BEEHIVE);
    let shears = ItemStack::new(1, &Item::SHEARS);
    let found = use_rounds(pos, state, &shears, &Item::HONEYCOMB, 3);
    assert_eq!(found, (0, 3), "(rounds with a copy, most honeycombs)");
}

/// `CaveVines.use`: one ripe vine gives one glow berry.
#[test]
fn two_players_pick_a_glow_berry_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_600, 150, 0);
    load_chunk(pos);
    set(pos.up(), Block::STONE.default_state.id);
    let mut vine = CaveVinesLikeProperties::default(&Block::CAVE_VINES);
    vine.berries = true;
    let state = vine.to_state_id(&Block::CAVE_VINES);
    let found = use_rounds(pos, state, ItemStack::EMPTY, &Item::GLOW_BERRIES, 1);
    assert_eq!(found, (0, 1), "(rounds with a copy, most berries)");
}

/// `ComposterBlock.extractProduce`: one full composter gives one bone meal.
#[test]
fn two_players_empty_a_composter_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_700, 150, 0);
    load_chunk(pos);
    let mut composter = ComposterLikeProperties::default(&Block::COMPOSTER);
    composter.level = 8;
    let state = composter.to_state_id(&Block::COMPOSTER);
    let found = use_rounds(pos, state, ItemStack::EMPTY, &Item::BONE_MEAL, 1);
    assert_eq!(found, (0, 1), "(rounds with a copy, most bone meal)");
}

/// `DragonEggBlock.teleport`: the egg leaves its place when it appears at the new one.
#[test]
fn two_players_who_click_a_dragon_egg_leave_one_egg() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_808, 150, 8);
    for x in [-16, 0, 16] {
        for z in [-16, 0, 16] {
            load_chunk(pos.add(x, 0, z));
        }
    }
    let world = support::world();
    let players = two_players(pos);
    let egg = Block::DRAGON_EGG.default_state.id;
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS / 4 {
        set(pos, egg);
        race(&players, |player| use_block(player, pos));
        let mut eggs = 0;
        for x in -16..=16 {
            for y in -8..=8 {
                for z in -16..=16 {
                    let at = pos.add(x, y, z);
                    if world.get_block_state_id(&at) == egg {
                        eggs += 1;
                        set(at, Block::AIR.default_state.id);
                    }
                }
            }
        }
        assert!(eggs >= 1);
        copies += u32::from(eggs > 1);
        most = most.max(eggs);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most eggs)");
}

/// `HorseInventoryMenu.stillValid` asks `LivingEntity.isAlive`: the screen of a dead donkey closes,
/// whose chest `AbstractChestedHorse.dropEquipment` already emptied on the ground.
#[test]
fn a_dead_donkey_gives_its_chest_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(4_900, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    let player = player_at("Rider", pos);
    let donkey = spawn(&EntityType::DONKEY, pos);
    let horse = donkey.get_mob().unwrap().as_abstract_horse().unwrap();
    horse.set_tamed(true);
    horse.set_chest(true);
    horse.create_inventory();
    horse
        .inventory()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    horse.open_custom_inventory_screen(&player);
    let players = [player];
    assert_ne!(
        with_screen(&players[0], |screen| screen.get_behaviour().sync_id),
        0,
        "the donkey screen is open"
    );

    hurt(&donkey, 10_000.0, DamageType::GENERIC_KILL, None);
    assert_eq!(on_ground(&Item::DIAMOND), 64, "the chest drops its content");
    // The player tick closes a screen that is no longer valid.
    players[0].tick(support::server());
    // Slots 0 and 1 are the saddle and the armor.
    click(&players[0], 2, SlotActionType::QuickMove);

    assert_eq!(everywhere(&players, &Item::DIAMOND), 64);
}

/// `VehicleEntity.hurtServer` removes the vehicle for the first hit that breaks it.
#[test]
fn two_players_who_break_a_vehicle_get_one_item() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_000, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let mut wrong = Vec::new();
    for (kind, item) in [
        (&EntityType::OAK_BOAT, &Item::OAK_BOAT),
        (&EntityType::MINECART, &Item::MINECART),
        (&EntityType::CHEST_MINECART, &Item::CHEST_MINECART),
    ] {
        clear_ground();
        let alone = spawn(kind, pos);
        hurt(&alone, 100.0, DamageType::PLAYER_ATTACK, Some(&players[0]));
        let single = on_ground(item);

        clear_ground();
        let vehicle = spawn(kind, pos);
        let id = vehicle.get_entity().entity_id;
        let gate = Gate::default();
        on::<VehicleDestroyEvent, _>(move |event| {
            if event.vehicle_id == id {
                gate.meet();
            }
        });
        race(&players, |player| {
            hurt(&vehicle, 100.0, DamageType::PLAYER_ATTACK, Some(player));
        });
        let double = on_ground(item);
        if (single, double) != (1, 1) {
            wrong.push((item.registry_key, single, double));
        }
    }
    assert!(
        wrong.is_empty(),
        "(item, drops for one player, drops for two) that are not 1: {wrong:?}"
    );
}

/// `ArmorStand.brokenByPlayer` drops the stand and `kill` removes it in one thread.
#[test]
fn two_players_who_break_an_armor_stand_get_one_item() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_100, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        clear_ground();
        let mut stand = spawn(&EntityType::ARMOR_STAND, pos);
        // The first hit shakes the stand. In the first ticks of a world it breaks it.
        hurt(&stand, 1.0, DamageType::PLAYER_ATTACK, Some(&players[0]));
        if stand.get_entity().is_removed() {
            clear_ground();
            stand = spawn(&EntityType::ARMOR_STAND, pos);
        }
        race(&players, |player| {
            hurt(&stand, 1.0, DamageType::PLAYER_ATTACK, Some(player));
        });
        let count = on_ground(&Item::ARMOR_STAND);
        assert!(count >= 1);
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most stands)");
}

/// `Bucketable.bucketMobPickup` discards the mob in the thread that fills the bucket.
#[test]
fn two_players_who_scoop_up_an_axolotl_get_one_bucket() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_200, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    for player in &players {
        player.inventory().set_selected_slot(0);
        player
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::WATER_BUCKET));
    }
    let axolotl = spawn(&EntityType::AXOLOTL, pos);
    let id = axolotl.get_entity().entity_id;
    let gate = Gate::default();
    on::<PlayerBucketEntityEvent, _>(move |event| {
        if event.entity_id == id {
            gate.meet();
        }
    });

    race(&players, |player| interact(player, id));

    assert_eq!(everywhere(&players, &Item::AXOLOTL_BUCKET), 1);
}

/// `Allay.mobInteract`: the item that the allay holds goes to one player.
#[test]
fn two_players_take_one_item_from_an_allay() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_250, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let id = spawn(&EntityType::ALLAY, pos).get_entity().entity_id;
    let (mut copies, mut most) = (0, 0);
    // The window is short: one round of 400 gave a copy.
    for _ in 0..ROUNDS * 20 {
        for player in &players {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
        }
        players[0]
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        interact(&players[0], id);
        assert_eq!(
            everywhere(&players, &Item::DIAMOND),
            0,
            "the allay holds it"
        );
        race(&players, |player| interact(player, id));
        let count = everywhere(&players, &Item::DIAMOND);
        assert!(count >= 1);
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!(
        (copies, most),
        (0, 1),
        "(rounds with a copy, most diamonds)"
    );
}

/// The death takes the whole inventory. The placement still holds a copy of the stack from before.
#[test]
fn a_player_who_dies_while_placing_a_shulker_box_leaves_one_box() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_350, 150, 0);
    load_chunk(pos);
    set(pos, Block::STONE.default_state.id);
    let players = [player_at("Placer", pos)];
    players[0].inventory().set_selected_slot(0);
    players[0]
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::SHULKER_BOX));
    on::<BlockPlaceEvent, _>(|event| {
        if event.player.gameprofile.name != "Placer" {
            return;
        }
        // The attacker is on another thread, as an entity in the entity phase.
        let victim: Arc<dyn EntityBase> = event.player.clone();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            hurt(&victim, 10_000.0, DamageType::GENERIC_KILL, None);
            let _ = done.send(());
        });
        let _ = finished.recv_timeout(GATE_TIMEOUT);
    });

    use_block(&players[0], pos);

    let placed = support::world().get_block(&pos.up()) == &Block::SHULKER_BOX;
    assert_eq!(
        everywhere(&players, &Item::SHULKER_BOX) + u32::from(placed),
        1
    );
}

/// `/clone ... move` of 1024 barrels with a diamond each to the place beside them, while `pass`
/// runs a pass of a hopper again and again on another thread. A hopper holds the inventory that it
/// takes from, and can take from it after the block has left. Counts the diamonds.
fn clone_move_beside_a_hopper(x: i32, pass: fn(&mut (dyn FnMut() + Send))) {
    let from = BlockPos::new(x, 100, 0);
    load_chunk(from);
    let world = support::world();
    let mut sources = Vec::new();
    for x in 0..8 {
        for y in 0..16 {
            for z in 0..8 {
                let pos = from.add(x, y, z);
                set(pos, Block::BARREL.default_state.id);
                let entity = world.get_block_entity(&pos).unwrap();
                let inventory = entity.get_inventory().unwrap();
                inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
                sources.push((pos, inventory));
            }
        }
    }
    let total = u32::try_from(sources.len()).unwrap();
    let moved = AtomicBool::new(false);

    let taken = std::thread::scope(|scope| {
        let taker = scope.spawn(|| {
            let (mut taken, mut passes) = (0, 0);
            while !moved.load(Ordering::Acquire) {
                pass(&mut || {
                    for (_, inventory) in sources.iter().skip(passes % 7).step_by(7) {
                        taken += u32::from(inventory.remove_stack(0).item_count);
                        // Slower than the command, so both want the region at the same time.
                        std::thread::sleep(Duration::from_micros(5));
                    }
                });
                passes += 1;
            }
            taken
        });
        let server = support::server();
        let command = format!("clone {x} 100 0 {} 115 7 {x} 100 8 replace move", x + 7);
        let run = server.run_between_ticks_blocking(|| {
            let source = CommandSender::Console.into_source(server).with_silent();
            let dispatcher = server.command_dispatcher.load();
            dispatcher.handle_command(&source, &command);
        });
        moved.store(true, Ordering::Release);
        run.unwrap();
        taker.join().unwrap()
    });

    let mut arrived = 0;
    for (pos, _) in &sources {
        assert_eq!(world.get_block(pos), &Block::AIR);
        let entity = world.get_block_entity(&pos.add(0, 0, 8)).unwrap();
        arrived += in_container(entity.get_inventory().unwrap().as_ref(), &Item::DIAMOND);
    }
    assert_eq!(taken + arrived + on_ground(&Item::DIAMOND), total);
}

/// The hopper runs in a tick, and the command between two ticks.
#[test]
fn a_clone_move_keeps_the_count_while_a_hopper_takes() {
    let _serial = support::serial();
    clone_move_beside_a_hopper(5_808, |pass| {
        support::server().run_between_ticks_blocking(pass).unwrap();
    });
}

/// A handler that runs in a parallel phase of a tick performs the command, and a hopper on another
/// thread of the same phase takes.
#[test]
fn a_clone_move_inside_a_parallel_phase_keeps_the_count() {
    let _serial = support::serial();
    clone_move_beside_a_hopper(6_208, |pass| pass());
}

/// `ItemStack.hurtAndBreak` changes the live armor stack. A copy that is written back brings the
/// armor again that its wearer took off in the meantime.
#[test]
fn armor_taken_off_during_a_hit_does_not_come_back() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_300, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let victim = players[1].clone();
    let slot = victim
        .inventory()
        .equipment_slot_index(&EquipmentSlot::CHEST)
        .unwrap();
    victim
        .inventory()
        .set_slot(slot, ItemStack::new(1, &Item::DIAMOND_CHESTPLATE));
    let taken_off = AtomicBool::new(false);
    on::<PlayerItemDamageEvent, _>(move |event| {
        if event.player.gameprofile.name != "Second" || taken_off.swap(true, Ordering::Relaxed) {
            return;
        }
        // The click runs on another thread, as the task of a plugin.
        let wearer = event.player.clone();
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            click(&wearer, 6, SlotActionType::QuickMove);
            let _ = done.send(());
        });
        let _ = finished.recv_timeout(GATE_TIMEOUT);
    });

    players[0].last_attacked_ticks.store(100, Ordering::Relaxed);
    let target: Arc<dyn EntityBase> = victim;
    players[0].attack(&target);

    assert_eq!(everywhere(&players, &Item::DIAMOND_CHESTPLATE), 1);
}

/// `Inventory.removeFromSelected` takes the stack before anything else can see it.
#[test]
fn a_player_who_dies_during_a_drop_drops_the_stack_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_400, 150, 0);
    load_chunk(pos);
    let players = [player_at("Dropper", pos)];
    players[0].inventory().set_selected_slot(0);
    players[0]
        .inventory()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    on::<PlayerDropItemEvent, _>(|event| {
        if event.player.gameprofile.name == "Dropper" {
            let player: Arc<dyn EntityBase> = event.player.clone();
            hurt(&player, 10_000.0, DamageType::GENERIC_KILL, None);
        }
    });

    players[0].drop_held_item(true);

    assert_eq!(everywhere(&players, &Item::DIAMOND), 64);
}

/// `DispenserBlock.dispenseFrom` splits the live stack. A copy that is written back brings the
/// stack again that a handler took.
#[test]
fn a_stack_taken_during_a_dispense_does_not_come_back() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_500, 150, 0);
    load_chunk(pos);
    set(pos, Block::DISPENSER.default_state.id);
    let world = support::world();
    let inventory = world
        .get_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap();
    inventory.set_stack(0, ItemStack::new(64, &Item::ARROW));
    let taken = Arc::new(Mutex::new(0));
    let (source, total) = (inventory.clone(), taken.clone());
    on::<BlockDispenseEvent, _>(move |event| {
        if event.block_pos == pos {
            *total.lock().unwrap() += u32::from(source.remove_stack(0).item_count);
        }
    });

    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
        world: &world,
        block: &Block::DISPENSER,
        state_id: world.get_block_state_id(&pos),
        position: &pos,
    });

    let taken = *taken.lock().unwrap();
    assert_eq!(
        taken + in_container(inventory.as_ref(), &Item::ARROW) + live_entities(&EntityType::ARROW),
        64
    );
}

/// `ConversionTracker.tick` and `ZombieVillager.tick` ask `LivingEntity.isAlive`: a mob in its
/// death animation, whose loot is on the ground, does not get up again.
#[test]
fn a_dying_mob_does_not_convert() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_608, 150, 8);
    load_chunk(pos);
    let world = support::world();
    let mut found = Vec::new();
    for (kind, inside, timer, becomes) in [
        (
            &EntityType::ZOMBIE,
            &Block::WATER,
            "DrownedConversionTime",
            &EntityType::DROWNED,
        ),
        (
            &EntityType::ZOMBIE_VILLAGER,
            &Block::AIR,
            "ConversionTime",
            &EntityType::VILLAGER,
        ),
        (
            &EntityType::SKELETON,
            &Block::POWDER_SNOW,
            "StrayConversionTime",
            &EntityType::STRAY,
        ),
    ] {
        for x in -1..=1 {
            for z in -1..=1 {
                set(pos.add(x, -1, z), Block::STONE.default_state.id);
                for y in 0..4 {
                    set(pos.add(x, y, z), inside.default_state.id);
                }
            }
        }
        let converted = [false, true].map(|dies| {
            let mob = spawn(kind, pos);
            let tick = |times| {
                for _ in 0..times {
                    mob.tick(mob.as_ref(), support::server());
                }
            };
            // The first ticks see the water and the snow.
            tick(3);
            let mut nbt = NbtCompound::new();
            mob.write_nbt(&mut nbt);
            nbt.put_int(timer, 5);
            mob.read_nbt_non_mut(&nbt);
            if dies {
                hurt(&mob, 10_000.0, DamageType::GENERIC_KILL, None);
                assert!(mob.get_living_entity().unwrap().health.load() <= 0.0);
            }
            tick(15);
            let count = live_entities(becomes);
            for entity in world.entities.load().iter() {
                let entity = entity.get_entity();
                if entity.entity_type == becomes || entity.entity_type == kind {
                    entity.remove();
                }
            }
            count
        });
        if converted != [1, 0] {
            found.push((kind.resource_name, converted));
        }
    }
    assert!(
        found.is_empty(),
        "(mob, conversions while [alive, dying]) that are not [1, 0]: {found:?}"
    );
}

/// Two hoppers under the halves of one double chest tick in parallel (`World::tick` splits the
/// block entities over the threads), and a third thread fills the chest.
#[test]
fn parallel_hoppers_keep_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(5_700, 150, 0);
    load_chunk(pos);
    let world = support::world();
    let half = |kind| {
        let mut props = ChestLikeProperties::default(&Block::CHEST);
        props.r#type = kind;
        props.to_state_id(&Block::CHEST)
    };
    let columns = [(pos, ChestType::Left), (pos.add(1, 0, 0), ChestType::Right)];
    let mut inventories = Vec::new();
    let mut hoppers: Vec<Arc<dyn BlockEntity>> = Vec::new();
    for (chest, kind) in columns {
        set(chest, half(kind));
        set(chest.down(), Block::HOPPER.default_state.id);
        set(chest.add(0, -2, 0), Block::BARREL.default_state.id);
        hoppers.push(world.get_block_entity(&chest.down()).unwrap());
        for y in 0..3 {
            let entity = world.get_block_entity(&chest.add(0, -y, 0)).unwrap();
            inventories.push(entity.get_inventory().unwrap());
        }
    }
    let chest = inventories[0].clone();
    for slot in 0..10 {
        chest.set_stack(slot, ItemStack::new(64, &Item::DIAMOND));
    }
    let added = 200;

    std::thread::scope(|scope| {
        for hopper in &hoppers {
            let world = &world;
            scope.spawn(move || {
                for _ in 0..12_000 {
                    hopper.tick(world);
                }
            });
        }
        scope.spawn(|| {
            for _ in 0..added {
                chest.update_stack(20, &mut |stack| {
                    if stack.is_empty() {
                        *stack = ItemStack::new(1, &Item::DIAMOND);
                    } else {
                        stack.increment(1);
                    }
                    true
                });
                std::thread::yield_now();
            }
        });
    });

    let count: u32 = inventories
        .iter()
        .map(|inventory| in_container(inventory.as_ref(), &Item::DIAMOND))
        .sum();
    assert_eq!(count, 640 + added);
    assert!(
        in_container(inventories[2].as_ref(), &Item::DIAMOND) > 0
            && in_container(inventories[5].as_ref(), &Item::DIAMOND) > 0,
        "both hoppers moved items"
    );
}

/// A container keeps its content in the dropped box. A player with an open screen does not take
/// the content again.
#[test]
fn a_shulker_box_that_breaks_with_an_open_screen_gives_its_content_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_000, 150, 0);
    load_chunk(pos);
    set(pos, Block::SHULKER_BOX.default_state.id);
    let world = support::world();
    let inventory = world
        .get_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap();
    inventory.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    let players = two_players(pos);
    let viewer = players[1].clone();
    use_block(&viewer, pos);
    assert_ne!(
        with_screen(&viewer, |screen| screen.get_behaviour().sync_id),
        0,
        "the box is open"
    );
    on::<BlockDropItemEvent, _>(move |event| {
        if event.block_pos == pos {
            click(&viewer, 0, SlotActionType::QuickMove);
        }
    });

    assert!(players[0].break_block(&world, &pos));
    click(&players[1], 0, SlotActionType::QuickMove);

    let boxed: u32 = world
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .filter_map(|entity| {
            let stack = entity.get_item_stack().lock().unwrap().clone();
            stack.get_data_component::<ContainerImpl>().cloned()
        })
        .flat_map(|container| container.items)
        .map(|(_, stack)| matching(&stack, &Item::DIAMOND))
        .sum();
    assert_eq!(boxed + everywhere(&players, &Item::DIAMOND), 64);
}

/// `Level.destroyBlock` of a mob or a projectile, and the break of a player.
#[test]
fn a_player_and_a_mob_who_break_a_block_get_one_drop() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_100, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    let world = support::world();
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        clear_ground();
        set(pos, Block::TORCH.default_state.id);
        race(&players, |player| {
            if player.gameprofile.name == "First" {
                player.break_block(&world, &pos);
            } else {
                world.destroy_block(&pos, true, None);
            }
        });
        let count = on_ground(&Item::TORCH);
        assert!(count >= 1);
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most torches)");
}

/// `CandleCakeBlock.useWithoutItem`: one bite gives the candle back.
#[test]
fn two_players_eat_a_candle_cake_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_200, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    let state = Block::CANDLE_CAKE.default_state.id;
    let found = use_rounds(pos, state, ItemStack::EMPTY, &Item::CANDLE, 1);
    assert_eq!(found, (0, 1), "(rounds with a copy, most candles)");
}

/// `BlockTransformer.transformBlock`: one use of a hoe on rooted dirt gives one hanging root.
#[test]
fn two_players_till_rooted_dirt_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_300, 150, 0);
    load_chunk(pos);
    let state = Block::ROOTED_DIRT.default_state.id;
    let hoe = ItemStack::new(1, &Item::IRON_HOE);
    let found = use_rounds(pos, state, &hoe, &Item::HANGING_ROOTS, 1);
    assert_eq!(found, (0, 1), "(rounds with a copy, most roots)");
}

/// Two players put an item in one block. What does not fit stays in the hand, or the second use
/// takes the first item out again.
#[test]
fn two_players_who_fill_one_block_lose_nothing() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_400, 150, 0);
    load_chunk(pos);
    let world = support::world();
    let players = two_players(pos);
    let mut wrong = Vec::new();
    for (block, item) in [
        (&Block::DECORATED_POT, &Item::DIAMOND),
        (&Block::LECTERN, &Item::WRITTEN_BOOK),
        (&Block::CHISELED_BOOKSHELF, &Item::BOOK),
        (&Block::JUKEBOX, &Item::MUSIC_DISC_13),
        (&Block::FLOWER_POT, &Item::POPPY),
    ] {
        let mut filled = 0;
        for _ in 0..ROUNDS / 4 {
            set(pos, Block::AIR.default_state.id);
            clear_ground();
            for player in &players {
                player.inventory().clear();
                player.inventory().set_selected_slot(0);
                player.inventory().set_stack(0, ItemStack::new(1, item));
            }
            set(pos, block.default_state.id);
            race(&players, |player| {
                use_block_face(
                    player,
                    pos,
                    BlockDirection::North,
                    Vector3::new(0.1, 0.9, 0.0),
                );
            });
            let potted = world.get_block(&pos) == &Block::POTTED_POPPY;
            let entity = world.get_block_entity(&pos);
            let lectern = entity
                .as_ref()
                .and_then(|entity| entity.as_any().downcast_ref::<LecternBlockEntity>())
                .map(|lectern| in_container(lectern, item));
            let inside = lectern
                .or_else(|| Some(in_container(entity?.get_inventory()?.as_ref(), item)))
                .unwrap_or_else(|| u32::from(potted));
            // The second use can take the first item out again, so the block can be empty here.
            filled += u32::from(players.iter().any(|player| held_by(player, item) != 1));
            let count = everywhere(&players, item) + inside;
            if count != 2 {
                wrong.push((item.registry_key, count, inside));
                break;
            }
        }
        assert!(filled > 0, "nothing went in the {}", block.name);
    }
    assert!(wrong.is_empty(), "(item, all, inside) of 2: {wrong:?}");
}

/// Two players equip one animal or one frame. What does not fit stays, or drops.
#[test]
fn two_players_who_equip_one_entity_lose_nothing() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_500, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let mut wrong = Vec::new();
    for (kind, item) in [
        (&EntityType::ITEM_FRAME, &Item::DIAMOND),
        (&EntityType::HORSE, &Item::IRON_HORSE_ARMOR),
        (&EntityType::DONKEY, &Item::CHEST),
    ] {
        for _ in 0..ROUNDS / 4 {
            clear_ground();
            for player in &players {
                player.inventory().clear();
                player.inventory().set_selected_slot(0);
                player.inventory().set_stack(0, ItemStack::new(1, item));
            }
            let entity = spawn(kind, pos);
            if let Some(horse) = entity.get_mob().and_then(|mob| mob.as_abstract_horse()) {
                horse.set_tamed(true);
            }
            let id = entity.get_entity().entity_id;
            race(&players, |player| interact(player, id));
            hurt(&entity, 10_000.0, DamageType::GENERIC_KILL, None);
            let count = everywhere(&players, item);
            entity.get_entity().remove();
            if count != 2 {
                wrong.push((item.registry_key, count));
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "(item, count) of 2: {wrong:?}");
}

/// `Bucketable.bucketMobPickup` of a sulfur cube with an empty bucket.
#[test]
fn two_players_who_scoop_up_a_sulfur_cube_get_one_bucket() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_600, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        clear_ground();
        for player in &players {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
            player
                .inventory()
                .set_stack(0, ItemStack::new(1, &Item::BUCKET));
        }
        let cube = spawn(&EntityType::SULFUR_CUBE, pos);
        let id = cube.get_entity().entity_id;
        race(&players, |player| interact(player, id));
        let count = everywhere(&players, &Item::SULFUR_CUBE_BUCKET);
        cube.get_entity().remove();
        assert!(count >= 1, "a cube goes in the bucket");
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most buckets)");
}

/// `Allay.duplicateAllay`: one shard gives one more allay.
#[test]
fn two_players_duplicate_an_allay_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_700, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        let entities = support::world().entities.load_full();
        for entity in entities.iter() {
            if entity.get_entity().entity_type == &EntityType::ALLAY {
                entity.get_entity().remove();
            }
        }
        for player in &players {
            player.inventory().set_selected_slot(0);
            player
                .inventory()
                .set_stack(0, ItemStack::new(1, &Item::AMETHYST_SHARD));
        }
        let allay = spawn(&EntityType::ALLAY, pos);
        allay
            .cast_any()
            .downcast_ref::<AllayEntity>()
            .unwrap()
            .set_dancing(true);
        let id = allay.get_entity().entity_id;
        race(&players, |player| interact(player, id));
        let count = live_entities(&EntityType::ALLAY);
        assert!(count >= 2);
        copies += u32::from(count > 2);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 2), "(rounds with a copy, most allays)");
}

/// `PiglinAi.stopHoldingOffHandItem` after a hit: the admired item drops once.
#[test]
fn two_hits_on_an_admiring_piglin_drop_its_item_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_800, 150, 0);
    load_chunk(pos);
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        clear_ground();
        let entity = spawn(&EntityType::PIGLIN, pos);
        let piglin = entity.cast_any().downcast_ref::<PiglinEntity>().unwrap();
        piglin.mob_entity.set_item_slot(
            &EquipmentSlot::OFF_HAND,
            ItemStack::new(1, &Item::GOLD_INGOT),
        );
        PiglinAi::admire_gold_item(piglin);
        race(&players, |_| PiglinAi::cancel_admiring(piglin));
        let count = on_ground(&Item::GOLD_INGOT);
        entity.get_entity().remove();
        assert!(count >= 1);
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most ingots)");
}

/// The totem that saves a player is the one in the hand, not a copy of it.
#[test]
fn a_totem_moved_during_the_death_saves_nobody() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_900, 150, 0);
    load_chunk(pos);
    let player = player_at("Undying", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::TOTEM_OF_UNDYING));
    let id = player.entity_id();
    let owner = player.clone();
    on::<EntityResurrectEvent, _>(move |event| {
        if event.entity_id == id {
            let totem = owner.inventory().remove_stack(0);
            owner.inventory().set_stack(20, totem);
        }
    });

    let target: Arc<dyn EntityBase> = player.clone();
    hurt(&target, 10_000.0, DamageType::PLAYER_ATTACK, None);

    assert_eq!(
        everywhere(std::slice::from_ref(&player), &Item::TOTEM_OF_UNDYING),
        1
    );
    assert!(player.living_entity.health.load() <= 0.0, "the totem stays");
}

/// `ExperienceOrb.repairPlayerItems` repairs the live stack.
#[test]
fn an_item_moved_during_its_mending_does_not_come_back() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_000, 150, 0);
    load_chunk(pos);
    let player = player_at("Mender", pos);
    player.inventory().set_selected_slot(0);
    let mut pickaxe = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
    pickaxe.set_data_component(EnchantmentsImpl {
        enchantment: vec![(&Enchantment::MENDING, 1)].into(),
    });
    let _ = pickaxe.damage_item(100);
    player.inventory().set_stack(0, pickaxe);
    on::<PlayerItemMendEvent, _>(|event| {
        if event.player.gameprofile.name == "Mender" {
            let inventory = event.player.inventory();
            let pickaxe = inventory.remove_stack(0);
            inventory.set_stack(20, pickaxe);
        }
    });

    player.apply_mending_from_xp(10);

    assert_eq!(everywhere(&[player], &Item::DIAMOND_PICKAXE), 1);
}

/// The use of an entity writes the hand back. A handler that moved the stack keeps it.
#[test]
fn a_bucket_moved_during_a_pickup_does_not_come_back() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_100, 150, 0);
    load_chunk(pos);
    let player = player_at("Scooper", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::WATER_BUCKET));
    on::<PlayerBucketEntityEvent, _>(|event| {
        if event.player.gameprofile.name == "Scooper" {
            let inventory = event.player.inventory();
            let bucket = inventory.remove_stack(0);
            inventory.set_stack(20, bucket);
        }
    });

    let axolotl = spawn(&EntityType::AXOLOTL, pos);
    interact(&player, axolotl.get_entity().entity_id);

    let players = [player];
    let found = [
        everywhere(&players, &Item::WATER_BUCKET),
        everywhere(&players, &Item::AXOLOTL_BUCKET),
    ];
    assert_eq!(found, [1, 0], "[water buckets, axolotl buckets]");
    assert!(!axolotl.get_entity().is_removed(), "the axolotl stays");
}

/// `CrafterBlock.dispenseFrom`: a grid that a handler emptied crafts nothing.
#[test]
fn a_crafter_whose_grid_was_emptied_makes_nothing() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_200, 150, 0);
    load_chunk(pos);
    set(pos, Block::CRAFTER.default_state.id);
    let world = support::world();
    let grid = world
        .get_block_entity(&pos)
        .unwrap()
        .get_inventory()
        .unwrap();
    grid.set_stack(0, ItemStack::new(1, &Item::OAK_LOG));
    let (source, taken) = (grid.clone(), Arc::new(Mutex::new(0)));
    let total = taken.clone();
    on::<CrafterCraftEvent, _>(move |event| {
        if event.block_pos == pos {
            *total.lock().unwrap() += u32::from(source.remove_stack(0).item_count);
        }
    });

    CrafterBlock.on_scheduled_tick(OnScheduledTickArgs {
        world: &world,
        block: &Block::CRAFTER,
        state_id: world.get_block_state_id(&pos),
        position: &pos,
    });

    assert_eq!(*taken.lock().unwrap(), 1, "the crafter found its recipe");
    assert_eq!(on_ground(&Item::OAK_PLANKS), 0);
}

/// `CampfireBlockEntity.cookTick`: a campfire that a handler broke dropped the raw item already.
#[test]
fn a_campfire_that_breaks_during_the_cooking_drops_one_item() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_300, 150, 0);
    load_chunk(pos);
    set(pos, Block::CAMPFIRE.default_state.id);
    let world = support::world();
    let player = player_at("Cook", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::BEEF));
    use_block(&player, pos);
    assert_eq!(everywhere(&[player], &Item::BEEF), 0, "the beef cooks");
    on::<BlockCookEvent, _>(move |event| {
        if event.block_pos == pos {
            set(pos, Block::AIR.default_state.id);
        }
    });

    let campfire = world.get_block_entity(&pos).unwrap();
    for _ in 0..700 {
        campfire.tick(&world);
    }

    let found = [on_ground(&Item::BEEF), on_ground(&Item::COOKED_BEEF)];
    assert_eq!(found, [1, 0], "[raw, cooked]");
}

/// `AbstractArrow.playerTouch` and `ThrownTrident.playerTouch` pick up what is in the world.
#[test]
fn a_projectile_removed_during_its_pickup_is_not_picked_up() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_400, 150, 0);
    load_chunk(pos);
    let world = support::world();
    let player = player_at("Archer", pos);
    on::<PlayerPickupArrowEvent, _>(|event| {
        if event.player.gameprofile.name == "Archer" {
            let world = support::world();
            world
                .get_entity_by_id(event.arrow_id)
                .unwrap()
                .get_entity()
                .remove();
        }
    });
    for (kind, item) in [
        (&EntityType::ARROW, &Item::ARROW),
        (&EntityType::TRIDENT, &Item::TRIDENT),
    ] {
        let projectile = from_type(kind, player.position(), &world, Uuid::new_v4());
        let mut nbt = NbtCompound::new();
        nbt.put_bool("inGround", true);
        nbt.put_byte("pickup", 1);
        projectile.read_nbt_non_mut(&nbt);
        assert!(world.spawn_entity(projectile.clone()));
        projectile.on_player_collision(&player);
        assert!(projectile.get_entity().is_removed(), "the pickup ran");
        assert_eq!(held_by(&player, item), 0, "{}", item.registry_key);
    }
}

/// `ArmorStand.brokenByAnything` drops the equipment.
#[test]
fn a_broken_armor_stand_drops_its_equipment() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_500, 150, 0);
    load_chunk(pos);
    let players = [player_at("Breaker", pos)];
    let stand = spawn(&EntityType::ARMOR_STAND, pos);
    stand
        .get_living_entity()
        .unwrap()
        .entity_equipment
        .lock()
        .unwrap()
        .put(
            &EquipmentSlot::HEAD,
            ItemStack::new(1, &Item::DIAMOND_HELMET),
        );
    for _ in 0..2 {
        hurt(&stand, 1.0, DamageType::PLAYER_ATTACK, Some(&players[0]));
    }
    assert!(stand.get_entity().is_removed());
    let found = [
        on_ground(&Item::ARMOR_STAND),
        on_ground(&Item::DIAMOND_HELMET),
    ];
    assert_eq!(found, [1, 1], "[stands, helmets]");
}

/// The screen of a dead nautilus closes, like the one of a dead donkey.
#[test]
fn the_screen_of_a_dead_nautilus_closes() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_600, 150, 0);
    load_chunk(pos);
    let player = player_at("Diver", pos);
    let nautilus = spawn(&EntityType::NAUTILUS, pos);
    let mut nbt = NbtCompound::new();
    nautilus.write_nbt(&mut nbt);
    nbt.put_uuid("Owner", player.gameprofile.id);
    nautilus.read_nbt_non_mut(&nbt);
    let mob = nautilus.get_mob().unwrap();
    assert!(mob.is_tamed(), "the owner tames it");
    assert!(mob.mob_open_custom_inventory_screen(&player));
    let open = |player: &Player| with_screen(player, |screen| screen.get_behaviour().sync_id) != 0;
    assert!(open(&player), "the screen opens");

    hurt(&nautilus, 10_000.0, DamageType::GENERIC_KILL, None);
    player.tick(support::server());

    assert!(!open(&player));
}

/// An item that places an entity stays in the hand when a plugin refuses the entity.
#[test]
fn a_refused_entity_leaves_its_item_in_the_hand() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_700, 150, 0);
    load_chunk(pos);
    load_chunk(pos.add(0, 0, -1));
    let player = player_at("Refused", pos);
    let active = Arc::new(AtomicBool::new(true));
    let refuses = active.clone();
    on::<EntitySpawnEvent, _>(move |event| {
        if refuses.load(Ordering::Relaxed) {
            event.cancelled = true;
        }
    });
    let mut lost = Vec::new();
    for (item, ground, face) in [
        (&Item::PAINTING, &Block::STONE, BlockDirection::North),
        (&Item::ITEM_FRAME, &Block::STONE, BlockDirection::North),
        (&Item::ARMOR_STAND, &Block::STONE, BlockDirection::Up),
        (&Item::MINECART, &Block::RAIL, BlockDirection::Up),
        (&Item::FIREWORK_ROCKET, &Block::STONE, BlockDirection::Up),
        (&Item::SNOWBALL, &Block::STONE, BlockDirection::Up),
        (&Item::EXPERIENCE_BOTTLE, &Block::STONE, BlockDirection::Up),
    ] {
        set(pos, ground.default_state.id);
        player.inventory().clear();
        player.inventory().set_selected_slot(0);
        player.inventory().set_stack(0, ItemStack::new(1, item));
        let cursor = Vector3::new(0.5, if face == BlockDirection::Up { 1.0 } else { 0.5 }, 0.0);
        use_block_face(&player, pos, face, cursor);
        let held = player.inventory().get_stack(0);
        support::server()
            .item_registry
            .on_use(&held, &player, Hand::Right);
        let held = held_by(&player, item);
        if held != 1 {
            lost.push((item.registry_key, held));
        }
    }
    player
        .inventory()
        .set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    player.drop_held_item(false);
    lost.extend((held_by(&player, &Item::DIAMOND) != 64).then_some(("diamond", 0)));

    active.store(false, Ordering::Relaxed);
    let zombie = spawn(&EntityType::ZOMBIE_VILLAGER, pos.up());
    active.store(true, Ordering::Relaxed);
    let equipment = &zombie.get_living_entity().unwrap().entity_equipment;
    equipment.lock().unwrap().put(
        &EquipmentSlot::HEAD,
        ItemStack::new(1, &Item::DIAMOND_HELMET),
    );
    let mut nbt = NbtCompound::new();
    zombie.write_nbt(&mut nbt);
    nbt.put_int("ConversionTime", 2);
    zombie.read_nbt_non_mut(&nbt);
    for _ in 0..5 {
        zombie.tick(zombie.as_ref(), support::server());
    }
    active.store(false, Ordering::Relaxed);
    let helmet = zombie
        .get_living_entity()
        .unwrap()
        .entity_equipment
        .lock()
        .unwrap()
        .get(&EquipmentSlot::HEAD);
    if zombie.get_entity().is_removed() || helmet.is_empty() {
        lost.push(("the refused villager", 0));
    }
    assert!(lost.is_empty(), "(item, left of 1): {lost:?}");
}

/// Two worlds tick at the same time, and a player can change from one to the other. While one
/// thread handles the packets of a player, another one leaves them alone.
#[test]
fn one_thread_at_a_time_handles_the_packets_of_a_player() {
    let _serial = support::serial();
    let pos = BlockPos::new(7_800, 150, 0);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    set(pos, Block::TORCH.default_state.id);
    let (player, _peer) = support::player_with_peer("Traveller", NegotiatedState::default());
    place_player(&player, pos);
    let left = Arc::new(Mutex::new(None));
    let seen = left.clone();
    on::<BlockDropItemEvent, _>(move |event| {
        if event.block_pos != pos {
            return;
        }
        let traveller = support::world().get_player_by_name("Traveller").unwrap();
        let before = traveller.inbound_packets.len();
        std::thread::scope(|scope| {
            scope.spawn(|| traveller.process_inbound_packets(&support::world()));
        });
        *seen.lock().unwrap() = Some((before, traveller.inbound_packets.len()));
    });
    let players = [player.clone(), player.clone()];
    start_digging(&players, pos);
    player.process_inbound_packets(&support::world());
    assert_eq!(*left.lock().unwrap(), Some((1, 1)), "(queued, left)");
}

/// `ServerExplosion.interactWithBlocks`: of an explosion and a player, or of two explosions, one
/// gets the block.
#[test]
fn an_explosion_and_another_break_give_one_drop() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_000, 150, 8);
    load_chunk(pos);
    let world = support::world();
    let players = two_players(pos);
    let mut wrong = Vec::new();
    for with_player in [true, false] {
        let mut drops = 0;
        for _ in 0..ROUNDS {
            clear_ground();
            set(pos.down(), Block::OBSIDIAN.default_state.id);
            set(pos, Block::TORCH.default_state.id);
            race(&players, |player| {
                if with_player && player.gameprofile.name == "First" {
                    player.break_block(&world, &pos);
                } else {
                    let center = pos.to_centered_f64();
                    world.explode(center, 1.0, ExplosionInteraction::Tnt);
                }
            });
            let count = on_ground(&Item::TORCH);
            drops += count;
            if count > 1 {
                wrong.push((with_player, count));
            }
        }
        assert!(drops > 0, "no round dropped a torch");
    }
    assert!(wrong.is_empty(), "(with a player, torches): {wrong:?}");
}

/// Of two explosions, one gets the chest and its content. The blast of the other one can destroy
/// the chest on the ground, but no explosion hurts a nether star.
#[test]
fn a_chest_in_two_explosions_scatters_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_100, 150, 8);
    load_chunk(pos);
    let world = support::world();
    let players = two_players(pos);
    let (mut most_chests, mut wrong) = (0, Vec::new());
    for _ in 0..ROUNDS {
        clear_ground();
        set(pos, Block::AIR.default_state.id);
        set(pos, Block::CHEST.default_state.id);
        let chest = world.get_block_entity(&pos).unwrap();
        chest
            .get_inventory()
            .unwrap()
            .set_stack(0, ItemStack::new(64, &Item::NETHER_STAR));
        race(&players, |_| {
            world.explode(pos.to_centered_f64(), 2.0, ExplosionInteraction::Tnt);
        });
        most_chests = most_chests.max(on_ground(&Item::CHEST));
        let stars = on_ground(&Item::NETHER_STAR);
        if stars != 64 {
            wrong.push(stars);
        }
    }
    assert_eq!(most_chests, 1, "the most chests of a round");
    assert!(wrong.is_empty(), "stars of 64: {wrong:?}");
}

/// Calls `take` for the spawn of the first entity of the type `kind`. The result says whether it
/// ran.
fn when_spawned(
    kind: &'static EntityType,
    take: impl Fn() + Send + Sync + 'static,
) -> Arc<AtomicBool> {
    let ran = Arc::new(AtomicBool::new(false));
    let first = ran.clone();
    on::<EntitySpawnEvent, _>(move |event| {
        if event.entity_type == kind.id.to_string() && !first.swap(true, Ordering::Relaxed) {
            take();
        }
    });
    ran
}

/// Lets go of the held item after `ticks` of its use.
fn release(player: &Arc<Player>, ticks: i32) {
    let registry = &support::server().item_registry;
    let stack = player.inventory().held_item();
    let duration = registry.get_use_duration(stack.item.id).unwrap();
    player
        .living_entity
        .set_active_hand(Hand::Right, stack.clone(), duration);
    player
        .living_entity
        .item_use_time
        .store(duration - ticks, Ordering::Relaxed);
    registry.on_stopped_using(&stack, player);
}

/// `BowItem.releaseUsing` and `ProjectileWeaponItem.useAmmo`: the arrow is in the inventory or in
/// the air.
#[test]
fn an_arrow_taken_during_the_shot_of_a_bow_flies_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_200, 150, 8);
    load_chunk(pos);
    let player = player_at("Bowman", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::BOW));
    player
        .inventory()
        .set_stack(9, ItemStack::new(1, &Item::ARROW));
    let taken = Arc::new(Mutex::new(0));
    let (total, owner) = (taken.clone(), player.clone());
    let ran = when_spawned(&EntityType::ARROW, move || {
        *total.lock().unwrap() += u32::from(owner.inventory().remove_stack(9).item_count);
    });

    release(&player, 30);

    let flying = live_entities(&EntityType::ARROW);
    assert_eq!(flying, 1, "the bow shot");
    assert!(ran.load(Ordering::Relaxed), "the handler ran");
    let taken = *taken.lock().unwrap();
    assert_eq!(taken + flying + held_by(&player, &Item::ARROW), 1);
}

/// `CrossbowItem.performShooting`: the arrow leaves the crossbow, and the crossbow stays one.
#[test]
fn a_crossbow_moved_during_its_shot_stays_one() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_300, 150, 8);
    load_chunk(pos);
    let player = player_at("Crossbowman", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::CROSSBOW));
    player
        .inventory()
        .set_stack(9, ItemStack::new(1, &Item::ARROW));
    let loaded = |player: &Player| -> u32 {
        (0..36)
            .map(|slot| player.inventory().get_stack(slot))
            .filter_map(|stack| {
                stack
                    .get_data_component::<ChargedProjectilesImpl>()
                    .cloned()
            })
            .flat_map(|charged| charged.projectiles)
            .map(|projectile| matching(&projectile, &Item::ARROW))
            .sum()
    };

    release(&player, 60);
    assert_eq!(
        (loaded(&player), held_by(&player, &Item::ARROW)),
        (1, 0),
        "(loaded, in the inventory)"
    );

    let owner = player.clone();
    let ran = when_spawned(&EntityType::ARROW, move || {
        let crossbow = owner.inventory().remove_stack(0);
        owner.inventory().set_stack(20, crossbow);
    });
    let held = player.inventory().held_item();
    support::server()
        .item_registry
        .on_use(&held, &player, Hand::Right);

    let flying = live_entities(&EntityType::ARROW);
    assert!(ran.load(Ordering::Relaxed), "the handler ran");
    assert_eq!((flying, loaded(&player)), (1, 0), "(flying, loaded)");
    assert_eq!(held_by(&player, &Item::CROSSBOW), 1);
}

/// `TridentItem.releaseUsing`: the trident is in the hand or in the air.
#[test]
fn a_trident_taken_during_its_throw_flies_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_400, 150, 8);
    load_chunk(pos);
    let player = player_at("Thrower", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::TRIDENT));
    let taken = Arc::new(Mutex::new(0));
    let (total, owner) = (taken.clone(), player.clone());
    let ran = when_spawned(&EntityType::TRIDENT, move || {
        *total.lock().unwrap() += u32::from(owner.inventory().remove_stack(0).item_count);
    });

    release(&player, 30);

    let flying = live_entities(&EntityType::TRIDENT);
    assert_eq!(flying, 1, "the trident flies");
    assert!(ran.load(Ordering::Relaxed), "the handler ran");
    let taken = *taken.lock().unwrap();
    assert_eq!(taken + flying + held_by(&player, &Item::TRIDENT), 1);
}

/// `BundleItem.dropContent`: the item is in the bundle or on the ground.
#[test]
fn a_bundle_moved_while_it_drops_an_item_keeps_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_500, 150, 8);
    load_chunk(pos);
    let player = player_at("Packer", pos);
    player.inventory().set_selected_slot(0);
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    bundle.set_data_component(BundleContentsImpl {
        items: vec![
            ItemStack::new(5, &Item::DIAMOND),
            ItemStack::new(7, &Item::DIAMOND),
        ],
        selected_item: -1,
    });
    player.inventory().set_stack(0, bundle.clone());
    let owner = player.clone();
    let ran = when_spawned(&EntityType::ITEM, move || {
        let bundle = owner.inventory().remove_stack(0);
        owner.inventory().set_stack(20, bundle);
    });

    let registry = &support::server().item_registry;
    let duration = registry.get_use_duration(Item::BUNDLE.id).unwrap();
    player
        .living_entity
        .set_active_hand(Hand::Right, bundle.clone(), duration);
    registry.on_use_tick(&bundle, player.as_ref(), duration);

    let packed: u32 = (0..36)
        .map(|slot| player.inventory().get_stack(slot))
        .filter_map(|stack| stack.get_data_component::<BundleContentsImpl>().cloned())
        .flat_map(|contents| contents.items)
        .map(|stack| matching(&stack, &Item::DIAMOND))
        .sum();
    let dropped = on_ground(&Item::DIAMOND);
    assert!(dropped > 0, "the bundle dropped an item");
    assert!(ran.load(Ordering::Relaxed), "the handler ran");
    assert_eq!(packed + dropped, 12);
    assert_eq!(held_by(&player, &Item::BUNDLE), 1);
}

/// `MapItem.use`: a plugin task that takes the map from the slot at the same time has the map, or
/// the player has the drawn one.
#[test]
fn a_map_taken_during_its_use_is_drawn_or_taken() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_600, 150, 8);
    load_chunk(pos);
    let players = two_players(pos);
    let owner = &players[0];
    let (mut wrong, mut drawn) = (Vec::new(), 0);
    for round in 0..ROUNDS {
        clear_ground();
        owner.inventory().clear();
        owner.inventory().set_selected_slot(0);
        let map = ItemStack::new(1, &Item::MAP);
        owner.inventory().set_stack(0, map.clone());
        let taken = Mutex::new(ItemStack::EMPTY.clone());
        race(&players, |player| {
            if Arc::ptr_eq(player, owner) {
                support::server()
                    .item_registry
                    .on_use(&map, player, Hand::Right);
            } else {
                spread_start(round);
                *taken.lock().unwrap() = owner.inventory().remove_stack(0);
            }
        });
        let taken = taken.into_inner().unwrap();
        let count: u32 = [&Item::MAP, &Item::FILLED_MAP]
            .map(|item| everywhere(&players, item) + matching(&taken, item))
            .iter()
            .sum();
        drawn += everywhere(&players, &Item::FILLED_MAP) + matching(&taken, &Item::FILLED_MAP);
        if count != 1 {
            wrong.push(count);
        }
    }
    assert!(drawn > 0, "no round drew the map");
    assert!(wrong.is_empty(), "maps in a round: {wrong:?}");
}

/// `ShelfBlock.useItemOn` swaps the hand with a slot of the shelf.
#[test]
fn two_players_who_swap_with_one_shelf_slot_keep_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_700, 150, 8);
    load_chunk(pos);
    let world = support::world();
    let players = two_players(pos);
    let items = [&Item::DIAMOND, &Item::EMERALD, &Item::GOLD_INGOT];
    let mut wrong = Vec::new();
    let mut swapped = 0;
    for _ in 0..ROUNDS {
        set(pos, Block::AIR.default_state.id);
        clear_ground();
        set(pos, Block::OAK_SHELF.default_state.id);
        let shelf = world
            .get_block_entity(&pos)
            .unwrap()
            .get_inventory()
            .unwrap();
        shelf.set_stack(1, ItemStack::new(3, items[2]));
        for (player, item) in players.iter().zip(items) {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
            player.inventory().set_stack(0, ItemStack::new(3, item));
        }
        race(&players, |player| {
            use_block_face(
                player,
                pos,
                BlockDirection::North,
                Vector3::new(0.5, 0.5, 0.0),
            );
        });
        let counts =
            items.map(|item| everywhere(&players, item) + in_container(shelf.as_ref(), item));
        swapped += u32::from(in_container(shelf.as_ref(), items[2]) == 0);
        if counts != [3, 3, 3] {
            wrong.push(counts);
        }
    }
    assert!(swapped > 0, "no round used the shelf");
    assert!(
        wrong.is_empty(),
        "[diamonds, emeralds, gold] of 3: {wrong:?}"
    );
}

/// `CopperGolemStatueBlock.useItemOn`: an axe turns one statue into one golem.
#[test]
fn two_players_wake_a_copper_golem_statue_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(8_800, 150, 8);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    let world = support::world();
    let players = two_players(pos);
    let (mut copies, mut most) = (0, 0);
    for _ in 0..ROUNDS {
        for player in &players {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
            player
                .inventory()
                .set_stack(0, ItemStack::new(1, &Item::IRON_AXE));
        }
        set(pos, Block::COPPER_GOLEM_STATUE.default_state.id);
        race(&players, |player| use_block(player, pos));
        let statue = u32::from(world.get_block(&pos) == &Block::COPPER_GOLEM_STATUE);
        let count = live_entities(&EntityType::COPPER_GOLEM) + statue;
        for entity in world.entities.load().iter() {
            if entity.get_entity().entity_type == &EntityType::COPPER_GOLEM {
                entity.get_entity().remove();
            }
        }
        assert!(count >= 1);
        copies += u32::from(count > 1);
        most = most.max(count);
    }
    assert_eq!((copies, most), (0, 1), "(rounds with a copy, most golems)");
}

/// The block that a dispenser changes, against a player who uses the same block: each of the
/// two items goes in the block once, or stays.
#[test]
fn a_dispenser_and_a_player_who_use_one_block_keep_the_count() {
    let _serial = support::serial();
    // The dispenser faces north.
    let target = BlockPos::new(8_900, 150, 8);
    let dispenser = target.add(0, 0, 1);
    load_chunk(target);
    let world = support::world();
    let players = two_players(target);
    let mut hive = BeeNestLikeProperties::default(&Block::BEEHIVE);
    hive.honey_level = 5;
    let hive = hive.to_state_id(&Block::BEEHIVE);
    let anchor = Block::RESPAWN_ANCHOR.default_state.id;
    let dirt = Block::DIRT.default_state.id;
    // Charges of an anchor and blocks count as the item that made them.
    let in_block = |item: &Item| -> u32 {
        let block = world.get_block(&target);
        if block == &Block::RESPAWN_ANCHOR && item.id == Item::GLOWSTONE.id {
            let state = world.get_block_state_id(&target);
            return u32::from(RespawnAnchorLikeProperties::from_state_id(state).charges);
        }
        u32::from(block.item_id == item.id)
    };
    let mut wrong = Vec::new();
    for (state, tool, held, result, expected) in [
        (hive, &Item::SHEARS, 1, &Item::HONEYCOMB, 3),
        (hive, &Item::GLASS_BOTTLE, 1, &Item::HONEY_BOTTLE, 1),
        (anchor, &Item::GLOWSTONE, 1, &Item::GLOWSTONE, 2),
        (dirt, &Item::SHEARS, 0, &Item::DIRT, 1),
    ] {
        for _ in 0..ROUNDS / 4 {
            set(target, Block::AIR.default_state.id);
            set(dispenser, Block::AIR.default_state.id);
            clear_ground();
            set(target, state);
            set(dispenser, Block::DISPENSER.default_state.id);
            let inventory = world
                .get_block_entity(&dispenser)
                .unwrap()
                .get_inventory()
                .unwrap();
            inventory.set_stack(0, ItemStack::new(1, tool));
            for player in &players {
                player.inventory().clear();
                player.inventory().set_selected_slot(0);
            }
            if held > 0 {
                players[0]
                    .inventory()
                    .set_stack(0, ItemStack::new(held, tool));
            }
            race(&players, |player| {
                if player.gameprofile.name == "First" {
                    use_block(player, target);
                } else {
                    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
                        world: &world,
                        block: &Block::DISPENSER,
                        state_id: world.get_block_state_id(&dispenser),
                        position: &dispenser,
                    });
                }
            });
            let count = everywhere(&players, result)
                + in_container(inventory.as_ref(), result)
                + in_block(result);
            if count != expected {
                wrong.push((result.registry_key, count));
                break;
            }
        }
    }
    assert!(wrong.is_empty(), "(item, count) with a copy: {wrong:?}");
}

/// A dispenser that places a shulker box where a player places a stone.
#[test]
fn a_dispenser_and_a_player_who_place_one_block_keep_the_count() {
    let _serial = support::serial();
    let target = BlockPos::new(9_000, 150, 8);
    let dispenser = target.add(0, 0, 1);
    load_chunk(target);
    let world = support::world();
    let players = two_players(target);
    let mut wrong = Vec::new();
    let mut boxes = 0;
    for _ in 0..ROUNDS {
        for pos in [target, dispenser] {
            set(pos, Block::AIR.default_state.id);
        }
        clear_ground();
        set(target.down(), Block::STONE.default_state.id);
        set(dispenser, Block::DISPENSER.default_state.id);
        let inventory = world
            .get_block_entity(&dispenser)
            .unwrap()
            .get_inventory()
            .unwrap();
        inventory.set_stack(0, ItemStack::new(1, &Item::SHULKER_BOX));
        players[0].inventory().clear();
        players[0].inventory().set_selected_slot(0);
        players[0]
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::COBBLESTONE));
        race(&players, |player| {
            if player.gameprofile.name == "First" {
                use_block(player, target.down());
            } else {
                DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
                    world: &world,
                    block: &Block::DISPENSER,
                    state_id: world.get_block_state_id(&dispenser),
                    position: &dispenser,
                });
            }
        });
        let block = world.get_block(&target);
        boxes += u32::from(block == &Block::SHULKER_BOX);
        let counts = [
            (&Item::SHULKER_BOX, &Block::SHULKER_BOX),
            (&Item::COBBLESTONE, &Block::COBBLESTONE),
        ]
        .map(|(item, placed)| {
            everywhere(&players, item)
                + in_container(inventory.as_ref(), item)
                + u32::from(block == placed)
        });
        if counts != [1, 1] {
            wrong.push(counts);
        }
    }
    assert!(boxes > 0, "no round placed the box");
    assert!(wrong.is_empty(), "[boxes, cobblestones] of 1: {wrong:?}");
}

/// An enderman above a floor of stone, and the blocks around it.
fn enderman_at(pos: BlockPos) -> (Arc<EndermanEntity>, Vec<BlockPos>) {
    let world = support::world();
    let enderman = EndermanEntity::new(Entity::new(
        world.clone(),
        pos.to_centered_f64(),
        &EntityType::ENDERMAN,
    ));
    assert!(world.spawn_entity(enderman.clone()));
    let around: Vec<_> = (-2..=2)
        .flat_map(|x| (-2..=2).map(move |z| pos.add(x, 0, z)))
        .collect();
    for ground in &around {
        load_chunk(*ground);
        set(ground.down(), Block::STONE.default_state.id);
    }
    (enderman, around)
}

/// Runs a goal, which picks a random block on each tick, until its event has run `handled`.
fn run_goal(mut goal: impl Goal, enderman: &Arc<EndermanEntity>, handled: &AtomicBool) {
    for _ in 0..20_000 {
        if handled.load(Ordering::Relaxed) {
            return;
        }
        goal.tick(enderman.as_ref());
    }
    assert!(handled.load(Ordering::Relaxed), "the goal fired no event");
}

/// `EnderMan.EndermanTakeBlockGoal.tick` removes the block and carries it. A handler of the event
/// can break the block or kill the enderman first.
#[test]
fn an_enderman_carries_only_a_block_that_it_removed() {
    let _serial = support::serial();
    for (x, kills) in [(9_100, false), (9_132, true)] {
        let pos = BlockPos::new(x, 150, 8);
        load_chunk(pos);
        clear_ground();
        let (enderman, around) = enderman_at(pos);
        for block in &around {
            set(*block, Block::DIRT.default_state.id);
        }
        let handled = Arc::new(AtomicBool::new(false));
        let (first, victim) = (handled.clone(), enderman.clone());
        on::<EntityChangeBlockEvent, _>(move |event| {
            if event.entity_id != victim.get_entity().entity_id
                || first.swap(true, Ordering::Relaxed)
            {
                return;
            }
            if kills {
                let victim: Arc<dyn EntityBase> = victim.clone();
                hurt(&victim, 10_000.0, DamageType::GENERIC_KILL, None);
            } else {
                support::world().break_block(&event.block_pos, None, BlockFlags::NOTIFY_ALL);
            }
        });

        let goal = PickUpBlockGoal::new(Arc::downgrade(&enderman));
        run_goal(goal, &enderman, &handled);

        let left = around
            .iter()
            .filter(|pos| support::world().get_block(pos) == &Block::DIRT)
            .count() as u32;
        assert_eq!(enderman.get_carried_block(), None, "kills: {kills}");
        assert_eq!(left + on_ground(&Item::DIRT), 25, "kills: {kills}");
    }
}

/// `EnderMan.EndermanLeaveBlockGoal.tick` places the block. A handler of the event can put its own
/// block there or kill the enderman, which drops its block then.
#[test]
fn an_enderman_places_its_block_once_and_over_nothing() {
    let _serial = support::serial();
    for (x, kills) in [(9_164, false), (9_196, true)] {
        let pos = BlockPos::new(x, 150, 8);
        load_chunk(pos);
        clear_ground();
        let (enderman, around) = enderman_at(pos);
        enderman.set_carried_block(Some(Block::DIRT.default_state.id));
        let handled = Arc::new(AtomicBool::new(false));
        let (first, victim) = (handled.clone(), enderman.clone());
        on::<BlockEventEntityPlaceEvent, _>(move |event| {
            if event.entity.get_entity().entity_id != victim.get_entity().entity_id
                || first.swap(true, Ordering::Relaxed)
            {
                return;
            }
            if kills {
                let victim: Arc<dyn EntityBase> = victim.clone();
                hurt(&victim, 10_000.0, DamageType::GENERIC_KILL, None);
            } else {
                set(event.pos, Block::GOLD_BLOCK.default_state.id);
            }
        });

        let goal = PlaceBlockGoal::new(Arc::downgrade(&enderman));
        run_goal(goal, &enderman, &handled);

        let placed = |block: &Block| {
            around
                .iter()
                .filter(|pos| support::world().get_block(pos) == block)
                .count() as u32
        };
        let carried = u32::from(enderman.get_carried_block().is_some());
        assert_eq!(
            carried + placed(&Block::DIRT) + on_ground(&Item::DIRT),
            1,
            "kills: {kills}"
        );
        assert_eq!(placed(&Block::GOLD_BLOCK), u32::from(!kills));
    }
}

/// `SnowGolem.aiStep` leaves snow. A handler of the event can put its own block there.
#[test]
fn a_snow_golem_keeps_the_block_of_a_handler() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_228, 150, 8);
    load_chunk(pos);
    for x in -1..=1 {
        for z in -1..=1 {
            set(pos.add(x, -1, z), Block::STONE.default_state.id);
        }
    }
    let golem = spawn(&EntityType::SNOW_GOLEM, pos);
    let placed = Arc::new(Mutex::new(Vec::new()));
    let (log, id) = (placed.clone(), golem.get_entity().entity_id);
    on::<EntityBlockFormEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            set(event.block_pos, Block::GOLD_BLOCK.default_state.id);
            log.lock().unwrap().push(event.block_pos);
        }
    });

    golem.tick(golem.as_ref(), support::server());

    let placed = placed.lock().unwrap();
    assert!(!placed.is_empty(), "the golem fired no event");
    for pos in placed.iter() {
        assert_eq!(support::world().get_block(pos), &Block::GOLD_BLOCK);
    }
}

/// `BrushableBlockEntity.brushingCompleted`: one brush gets the item.
#[test]
fn two_players_brush_one_item_out_of_a_block() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_260, 150, 8);
    load_chunk(pos);
    set(pos.down(), Block::STONE.default_state.id);
    let world = support::world();
    let players = two_players(pos);
    for player in &players {
        let entity = player.get_entity();
        entity.set_pos(pos.up().to_f64());
        entity.set_rotation(0.0, 90.0);
    }
    let sand = Block::SUSPICIOUS_SAND.default_state.id;
    let mut wrong = Vec::new();
    for has_item in [true, false] {
        for _ in 0..ROUNDS {
            clear_ground();
            set(pos, Block::AIR.default_state.id);
            set(pos, sand);
            if has_item {
                let mut nbt = NbtCompound::new();
                nbt.put_compound("item", ItemStack::new(1, &Item::DIAMOND).to_nbt().unwrap());
                world.add_block_entity(Arc::new(BrushableBlockBlockEntity::from_nbt(&nbt, pos)));
            }
            for player in &players {
                player.inventory().clear();
                player.inventory().set_selected_slot(0);
                player
                    .inventory()
                    .set_stack(0, ItemStack::new(1, &Item::BRUSH));
            }
            // Ten strokes, with the cooldown of the block between them.
            for _ in 0..10 {
                assert_eq!(world.get_block(&pos), &Block::SUSPICIOUS_SAND);
                race(&players, brush_stroke);
                world.level_time.lock().unwrap().world_age += 10;
            }
            assert_eq!(world.get_block(&pos), &Block::SAND);
            let items = live_entities(&EntityType::ITEM);
            let diamonds = on_ground(&Item::DIAMOND);
            if (items, diamonds) != (u32::from(has_item), u32::from(has_item)) {
                wrong.push((has_item, items, diamonds));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "(block has an item, items, diamonds): {wrong:?}"
    );
}

/// A plugin refuses the golem and puts its own block in the place of the statue.
#[test]
fn a_statue_without_its_place_drops() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_300, 150, 8);
    load_chunk(pos);
    clear_ground();
    let player = player_at("Waker", pos);
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::IRON_AXE));
    set(pos, Block::COPPER_GOLEM_STATUE.default_state.id);
    let refused = Arc::new(AtomicBool::new(false));
    let first = refused.clone();
    on::<EntitySpawnEvent, _>(move |event| {
        if event.entity_type == EntityType::COPPER_GOLEM.id.to_string()
            && !first.swap(true, Ordering::Relaxed)
        {
            set(pos, Block::GOLD_BLOCK.default_state.id);
            event.cancelled = true;
        }
    });

    use_block(&player, pos);

    assert!(refused.load(Ordering::Relaxed), "the handler ran");
    assert_eq!(support::world().get_block(&pos), &Block::GOLD_BLOCK);
    assert_eq!(live_entities(&EntityType::COPPER_GOLEM), 0);
    assert_eq!(on_ground(&Item::COPPER_GOLEM_STATUE), 1);
}

/// `VaultBlockEntity.Server.tryInsertKey`: a plugin task that takes the key from the slot at the
/// same time has the key, or the vault gives its loot.
#[test]
fn a_key_taken_during_its_use_opens_no_vault() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_400, 150, 8);
    load_chunk(pos);
    let players = two_players(pos);
    let owner = &players[0];
    let mut props = VaultLikeProperties::default(&Block::VAULT);
    props.vault_state = VaultState::Active;
    let vault = props.to_state_id(&Block::VAULT);
    let (mut opened, mut wrong) = (0, Vec::new());
    for round in 0..ROUNDS {
        clear_ground();
        set(pos, Block::AIR.default_state.id);
        set(pos, vault);
        owner.inventory().clear();
        owner.inventory().set_selected_slot(0);
        owner
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::TRIAL_KEY));
        let taken = Mutex::new(0);
        race(&players, |player| {
            if Arc::ptr_eq(player, owner) {
                use_block(player, pos);
            } else {
                spread_start(round);
                let key = owner.inventory().remove_stack(0);
                *taken.lock().unwrap() = matching(&key, &Item::TRIAL_KEY);
            }
        });
        let loot = u32::from(support::world().get_block_state_id(&pos) != vault);
        let keys = *taken.lock().unwrap() + held_by(owner, &Item::TRIAL_KEY);
        opened += loot;
        let (rewarded, items) = vault_rewards(pos);
        if keys + loot != 1 || rewarded != loot || (items > 0) != (loot > 0) {
            wrong.push((keys, loot));
        }
    }
    assert!(opened > 0, "no round opened the vault");
    assert!(wrong.is_empty(), "(keys, vault opened): {wrong:?}");
}

/// The players that the vault rewarded and the number of its stacks to eject.
fn vault_rewards(pos: BlockPos) -> (u32, usize) {
    let mut nbt = NbtCompound::new();
    let vault = support::world().get_block_entity(&pos).unwrap();
    vault.write_nbt(&mut nbt);
    let server = nbt.get_compound("server_data");
    let count = |key| {
        server
            .and_then(|data| data.get_list(key))
            .map_or(0, <[_]>::len)
    };
    (
        u32::try_from(count("rewarded_players")).unwrap(),
        count("items_to_eject"),
    )
}

/// Two players put their keys in one vault in one tick: one key is used and one reward exists. A
/// refused reward keeps both keys.
#[test]
fn two_players_open_a_vault_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_600, 150, 8);
    load_chunk(pos);
    let players = two_players(pos);
    let mut props = VaultLikeProperties::default(&Block::VAULT);
    props.vault_state = VaultState::Active;
    let vault = props.to_state_id(&Block::VAULT);
    let refuses = Arc::new(AtomicBool::new(false));
    // The first player waits in the event until the second one is there or is done.
    let gate = Arc::new(Gate::default());
    let (refuse, meeting) = (refuses.clone(), gate.clone());
    on::<BlockDispenseLootEvent, _>(move |event| {
        if event.block_pos == pos {
            meeting.meet();
            event.cancelled |= refuse.load(Ordering::Relaxed);
        }
    });
    let mut wrong = Vec::new();
    for round in 0..40 {
        let refused = round % 2 == 0;
        refuses.store(refused, Ordering::Relaxed);
        *gate.arrived.lock().unwrap() = 0;
        set(pos, Block::AIR.default_state.id);
        set(pos, vault);
        for player in &players {
            player.inventory().clear();
            player.inventory().set_selected_slot(0);
            player
                .inventory()
                .set_stack(0, ItemStack::new(1, &Item::TRIAL_KEY));
        }
        race(&players, |player| {
            use_block(player, pos);
            gate.pass();
        });
        let keys: u32 = players.iter().map(|p| held_by(p, &Item::TRIAL_KEY)).sum();
        let opened = support::world().get_block_state_id(&pos) != vault;
        let (rewarded, items) = vault_rewards(pos);
        let expected = u32::from(!refused);
        if keys != 2 - expected
            || opened == refused
            || rewarded != expected
            || (items > 0) == refused
        {
            wrong.push((refused, keys, opened, rewarded, items));
        }
    }
    assert!(
        wrong.is_empty(),
        "(refused, keys, opened, rewarded players, stacks): {wrong:?}"
    );
}

/// `BoneMealItem.useOn` shrinks the stack, also when a handler moved it to another slot.
#[test]
fn a_stack_moved_during_its_use_is_used_up() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_500, 150, 8);
    load_chunk(pos);
    let player = player_at("Farmer", pos);
    player.inventory().set_selected_slot(0);
    let moved = Arc::new(AtomicBool::new(false));
    let (first, owner) = (moved.clone(), player.clone());
    on::<BlockFertilizeEvent, _>(move |event| {
        if event.block_pos == pos && !first.swap(true, Ordering::Relaxed) {
            let stack = owner.inventory().remove_stack(0);
            owner.inventory().set_stack(20, stack);
        }
    });
    for (count, left) in [(10, 9), (1, 0)] {
        moved.store(false, Ordering::Relaxed);
        player.inventory().clear();
        player
            .inventory()
            .set_stack(0, ItemStack::new(count, &Item::BONE_MEAL));
        set(pos.down(), Block::FARMLAND.default_state.id);
        set(pos, Block::WHEAT.default_state.id);

        use_block(&player, pos);

        assert!(moved.load(Ordering::Relaxed), "the handler ran");
        assert_ne!(
            support::world().get_block_state_id(&pos),
            Block::WHEAT.default_state.id,
            "the crop grew"
        );
        assert_eq!(held_by(&player, &Item::BONE_MEAL), left);
    }
}

/// Queues `times` clicks of the main hand on the top left of the north face of `pos`.
fn queue_clicks(player: &Player, pos: BlockPos, times: usize) {
    let mut payload = vec![0];
    payload.extend_from_slice(&packed(pos));
    payload.push(BlockDirection::North.to_index());
    for part in [0.9f32, 0.9, 0.0] {
        payload.extend_from_slice(&part.to_be_bytes());
    }
    payload.extend_from_slice(&[0, 0, 1]);
    for _ in 0..times {
        player.inbound_packets.push(RawPacket {
            id: SUseItemOn::to_id(CURRENT_MC_VERSION),
            payload: payload.clone().into(),
        });
    }
}

/// Fills the slots after the first one, so an item that comes back finds no other place.
fn fill_inventory(player: &Player, hand: ItemStack) {
    player.inventory().clear();
    player.inventory().set_selected_slot(0);
    player.inventory().set_stack(0, hand);
    for slot in 1..PlayerInventory::MAIN_SIZE {
        player
            .inventory()
            .set_stack(slot, ItemStack::new(64, &Item::COBBLESTONE));
    }
}

/// What one round of [`race_of_a_click`] left.
struct Round {
    stays: Arc<Player>,
    save: NbtCompound,
    containers: Vec<Arc<dyn Inventory>>,
}

impl Round {
    fn in_containers(&self, item: &Item) -> u32 {
        let containers = self.containers.iter();
        containers.map(|c| in_container(c.as_ref(), item)).sum()
    }

    /// The items of the player that stays, of the save of the other one, of the containers and of
    /// the ground.
    fn count(&self, item: &Item) -> u32 {
        let id = format!("minecraft:{}", item.registry_key);
        let saved: i32 = self
            .save
            .get_list("Inventory")
            .into_iter()
            .flatten()
            .filter_map(|tag| tag.extract_compound())
            .filter(|stack| stack.get_string("id") == Some(id.as_str()))
            .map(|stack| stack.get_int("count").unwrap_or(1))
            .sum();
        on_ground(item)
            + held_by(&self.stays, item)
            + u32::try_from(saved).unwrap()
            + self.in_containers(item)
    }
}

impl Drop for Round {
    fn drop(&mut self) {
        support::RUNTIME.block_on(self.stays.remove(false));
    }
}

/// Waits until `player` handles the first of its `clicks` packets.
fn wait_for_a_click(player: &Player, clicks: usize) {
    let deadline = Instant::now() + GATE_TIMEOUT;
    while player.inbound_packets.len() == clicks {
        assert!(Instant::now() < deadline, "nobody handles the packets");
        std::hint::spin_loop();
    }
}

/// Two players click `clicked` in one tick, `times` times each. A hopper under it takes items, at
/// once or after the first click of the first player starts, and the connection of the second
/// player ends: in even rounds during its first click, in odd rounds at any moment. `prepare` sets the blocks and gives the items. `containers` are the positions of
/// the inventories, without the one of the hopper.
fn race_of_a_click(
    clicked: BlockPos,
    containers: &[BlockPos],
    times: usize,
    round: u32,
    prepare: impl FnOnce(&[Arc<Player>; 2]),
) -> Round {
    let world = support::world();
    // The peers stay open: a player with a closed connection handles no packets.
    let joined =
        ["Stays", "Leaves"].map(|name| support::player_with_peer(name, NegotiatedState::default()));
    let players = [joined[0].0.clone(), joined[1].0.clone()];
    for player in &players {
        place_player(player, clicked);
    }
    for pos in containers.iter().copied().chain([clicked.down()]) {
        set(pos, Block::AIR.default_state.id);
    }
    clear_ground();
    set(clicked.down(), Block::HOPPER.default_state.id);
    prepare(&players);
    for player in &players {
        queue_clicks(player, clicked, times);
    }
    let entities = containers.iter().copied().chain([clicked.down()]);
    let entities: Vec<_> = entities
        .map(|pos| world.get_block_entity(&pos).unwrap())
        .collect();
    let hopper = entities.last().unwrap();

    let [stays, leaves] = &players;
    let start = Barrier::new(4);
    let save = std::thread::scope(|scope| {
        for player in &players {
            let (start, world) = (&start, &world);
            scope.spawn(move || {
                start.wait();
                player.process_inbound_packets(world);
            });
        }
        scope.spawn(|| {
            start.wait();
            if round % 8 >= 4 {
                wait_for_a_click(stays, times);
                spread_start(round);
            }
            for _ in 0..40 {
                hopper.tick(&world);
            }
        });
        let leave = scope.spawn(|| {
            start.wait();
            if round.is_multiple_of(2) {
                wait_for_a_click(leaves, times);
            }
            support::RUNTIME.block_on(leaves.remove(false));
            let mut save = NbtCompound::new();
            leaves.inventory().write_nbt(&mut save);
            save
        });
        leave.join().unwrap()
    });
    Round {
        stays: stays.clone(),
        save,
        containers: entities
            .into_iter()
            .map(|entity| entity.get_inventory().unwrap())
            .collect(),
    }
}

/// Rounds of [`race_of_a_click`]: each one joins two players.
const CLICK_ROUNDS: u32 = 100;

/// `ShelfBlock.swapHotbar`: a row of three powered shelves swaps with the whole hotbar.
#[test]
fn a_hotbar_swap_beside_a_hopper_and_a_leave_keeps_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_700, 150, 8);
    load_chunk(pos);
    let row = [0, 1, 2].map(|x| pos.add(x, 0, 0));
    let items = [&Item::DIAMOND, &Item::EMERALD, &Item::GOLD_INGOT];
    for part in row {
        set(part.add(0, 0, 1), Block::REDSTONE_BLOCK.default_state.id);
    }
    let mut powered = AcaciaShelfLikeProperties::default(&Block::OAK_SHELF);
    powered.facing = HorizontalFacing::North;
    powered.powered = true;
    let powered = powered.to_state_id(&Block::OAK_SHELF);
    let mut wrong = Vec::new();
    for round in 0..CLICK_ROUNDS {
        let result = race_of_a_click(pos.add(1, 0, 0), &row, 1, round, |players| {
            for part in row {
                set(part, powered);
            }
            for part in row {
                let shelf = support::world().get_block_entity(&part).unwrap();
                let shelf = shelf.get_inventory().unwrap();
                for slot in 0..shelf.size() {
                    shelf.set_stack(slot, ItemStack::new(3, items[2]));
                }
            }
            for (player, item) in players.iter().zip(items) {
                player.inventory().clear();
                player.inventory().set_selected_slot(0);
                for slot in 0..9 {
                    player.inventory().set_stack(slot, ItemStack::new(3, item));
                }
            }
        });
        let shelves = &result.containers[..row.len()];
        let gold: u32 = shelves
            .iter()
            .map(|shelf| in_container(shelf.as_ref(), items[2]))
            .sum();
        assert_eq!(gold, 0, "a swap takes all nine stacks of the row");
        let counts = items.map(|item| result.count(item));
        if counts != [27; 3] {
            wrong.push((round, counts));
        }
    }
    assert!(
        wrong.is_empty(),
        "(round, [diamonds, emeralds, gold] of 27): {wrong:?}"
    );
}

/// `ChiseledBookShelfBlock.addBook` and `removeBook` with an inventory that has no place left.
#[test]
fn a_book_moved_beside_a_hopper_and_a_leave_stays_one() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_900, 150, 8);
    load_chunk(pos);
    let mut wrong = Vec::new();
    let mut moved = [0, 0];
    for round in 0..CLICK_ROUNDS {
        let is_take = round % 4 < 2;
        let result = race_of_a_click(pos, &[pos], 1, round, |players| {
            set(pos, Block::CHISELED_BOOKSHELF.default_state.id);
            if is_take {
                let shelf = support::world().get_block_entity(&pos).unwrap();
                let shelf = shelf.get_inventory().unwrap();
                for slot in 0..shelf.size() {
                    shelf.set_stack(slot, ItemStack::new(1, &Item::BOOK));
                }
            }
            for player in players {
                let hand = if is_take {
                    ItemStack::new(64, &Item::COBBLESTONE)
                } else {
                    ItemStack::new(1, &Item::BOOK)
                };
                fill_inventory(player, hand);
            }
        });
        moved[usize::from(is_take)] += if is_take {
            on_ground(&Item::BOOK)
        } else {
            result.in_containers(&Item::BOOK)
        };
        let count = result.count(&Item::BOOK);
        if count != if is_take { 6 } else { 2 } {
            wrong.push((round, is_take, count));
        }
    }
    assert!(
        moved.iter().all(|&n| n > 0),
        "[put, taken] books: {moved:?}"
    );
    assert!(wrong.is_empty(), "(round, is a take, books): {wrong:?}");
}

/// `DecoratedPotBlock.useItemOn` puts one item in the pot for each click.
#[test]
fn a_pot_filled_beside_a_hopper_and_a_leave_keeps_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_100, 150, 8);
    load_chunk(pos);
    let mut wrong = Vec::new();
    let mut filled = 0;
    for round in 0..CLICK_ROUNDS {
        let result = race_of_a_click(pos, &[pos], 3, round, |players| {
            set(pos, Block::DECORATED_POT.default_state.id);
            let pot = support::world().get_block_entity(&pos).unwrap();
            let pot = pot.get_inventory().unwrap();
            pot.set_stack(0, ItemStack::new(2, &Item::DIAMOND));
            for player in players {
                fill_inventory(player, ItemStack::new(3, &Item::DIAMOND));
            }
        });
        filled += u32::from(result.in_containers(&Item::DIAMOND) > 2);
        let count = result.count(&Item::DIAMOND);
        if count != 8 {
            wrong.push((round, count));
        }
    }
    assert!(filled > 0, "no click filled the pot");
    assert!(wrong.is_empty(), "(round, diamonds of 8): {wrong:?}");
}
