//! One world goes through a start with its mod, a start without it and a start with it again,
//! with no difference (issue #279). The registries freeze once per process, so each start is a
//! child process that reruns this test binary. The parent compares the files between the starts.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{self, AttachmentAccess, AttachmentType, AttachmentTypeBuilder, NbtSerializer},
    content::{BlockBuilder, ContentKind, EntityTypeBuilder, ItemBuilder},
    data_components::{DataComponentType, DataComponentTypeBuilder},
    pumpkin_core::{
        block::entities::BlockEntity,
        entity::{
            Entity, EntityBase,
            player::{Player, simulated_player::SimulatedPlayer, statistics::StatisticCategory},
            r#type::{load_entity_from_nbt, self_and_passengers},
        },
        plugin::startup::STARTUP_HOOK,
        server::Server,
        world::World,
    },
    pumpkin_data::{
        Block, BlockStateId, dynamic, entity::EntityType, item::Item, item_stack::ItemStack,
    },
    pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    pumpkin_world::{
        chunk::{
            ChunkData,
            format::{anvil::AnvilRegion, pump, pump::PumpFile},
            io::RegionFile,
        },
        tick::TickPriority,
        world::BlockFlags,
    },
    register_mod,
};
use pumpkin_config::{AdvancedConfiguration, chunk::ChunkConfig};
use pumpkin_inventory::{Inventory, screen_handler::ScreenHandler};
use pumpkin_nbt::{
    Nbt,
    compound::NbtCompound,
    deserializer::{NbtReadHelperJava, NbtStreamReader},
    nbt_compress::read_gzip_compound_tag,
    tag::NbtTag,
};
use pumpkin_util::{GameMode, PermissionLvl};
use uuid::Uuid;

const PHASE: &str = "WORLD_PHASE";
const ROOT: &str = "WORLD_ROOT";
const FORMAT: &str = "WORLD_FORMAT";

const NAMESPACE: &str = "failsafeworld";
const MACHINE: &str = "failsafeworld:machine";
const GEM: &str = "failsafeworld:gem";
const GOLEM: &str = "failsafeworld:golem";
const MARK: &str = "failsafeworld:mark";
const CHARGE: DataComponentType<i32> = DataComponentType::new("failsafeworld:charge");
static MARK_TYPE: OnceLock<AttachmentType<i32>> = OnceLock::new();

fn mark() -> AttachmentType<i32> {
    *MARK_TYPE.get().unwrap()
}

fn spawn_golem(entity: Entity) -> Arc<dyn EntityBase> {
    Arc::new(entity)
}

struct WorldMod;

impl NativeMod for WorldMod {
    fn id(&self) -> &'static str {
        NAMESPACE
    }

    fn display_name(&self) -> &'static str {
        "Fail-safe World"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        cx.register_block(
            BlockBuilder::new(MACHINE, Block::REDSTONE_LAMP.default_state.id)
                .bool_property("lit", false)
                .int_property("level", 1, 3, 1),
        )
        .unwrap();
        cx.register_item(ItemBuilder::new(MACHINE, &Item::REDSTONE_LAMP).places(MACHINE))
            .unwrap();
        cx.register_item(ItemBuilder::new(GEM, &Item::STICK))
            .unwrap();
        cx.register_entity_type(
            EntityTypeBuilder::new(GOLEM, &EntityType::ZOMBIE),
            spawn_golem,
        )
        .unwrap();
        cx.register_data_component_type(DataComponentTypeBuilder::<i32>::new(CHARGE.name()))
            .unwrap();
        let mark = cx
            .register_attachment_type(
                MARK,
                AttachmentTypeBuilder::new(|| 0).serialize(NbtSerializer::new(
                    |nbt: &NbtCompound| nbt.get_int("mark").ok_or_else(|| "no mark".to_owned()),
                    |mark: &i32, nbt: &mut NbtCompound| nbt.put_int("mark", *mark),
                )),
            )
            .unwrap();
        MARK_TYPE.set(mark).unwrap();
    }
}

register_mod!(WorldMod);

// The layout. The flat world has bedrock at y -64 and stone up to y -60.
const Y: i32 = -59;
const FLOOR: i32 = Y - 1;
/// The chunk border is between x 15 and x 16.
const CHUNKS: [Vector2<i32>; 2] = [Vector2::new(0, 0), Vector2::new(1, 0)];
/// The mod blocks: position, `lit`, `level`.
const MACHINES: [((i32, i32), &str, &str); 4] = [
    ((15, 8), "false", "1"),
    ((16, 8), "true", "2"),
    ((16, 9), "true", "3"),
    ((15, 9), "false", "3"),
];
/// Scheduled ticks of the mod block: position and delay. The start without the mod runs longer
/// than each delay.
const TICKS: [((i32, i32), u8); 2] = [((15, 8), 200), ((16, 8), 220)];
const CHEST: (i32, i32) = (12, 10);
const HOPPER: (i32, i32) = (14, 10);
const PLAYER: Vector3<f64> = Vector3::new(6.5, Y as f64, 6.5);
const KEEPER: &str = "Keeper";

/// Every stack of the world carries its own charge: `(charge, item, count)`.
const STACKS: [(i32, &str, u8); 16] = [
    (1, GEM, 1),                  // item frame
    (2, GEM, 1),                  // item entity
    (3, GEM, 1),                  // husk, main hand
    (4, GEM, 1),                  // player slot 9
    (5, "minecraft:diamond", 1),  // player slot 10
    (6, MACHINE, 3),              // player slot 11
    (7, GEM, 1),                  // player head
    (8, GEM, 1),                  // player off hand
    (9, GEM, 1),                  // player cursor
    (10, GEM, 1),                 // ender chest slot 0
    (11, "minecraft:diamond", 2), // ender chest slot 1
    (12, GEM, 1),                 // chest slot 0
    (13, MACHINE, 2),             // chest slot 1
    (14, "minecraft:apple", 5),   // chest slot 2
    (15, GEM, 1),                 // hopper slot 0
    (16, "minecraft:stick", 4),   // hopper slot 1
];
const PLAYER_SLOTS: [(usize, i32); 5] = [(9, 4), (10, 5), (11, 6), (39, 7), (40, 8)];
const CURSOR_CHARGE: i32 = 9;
const ENDER_SLOTS: [(usize, i32); 2] = [(0, 10), (1, 11)];
const CHEST_SLOTS: [(usize, i32); 3] = [(0, 12), (1, 13), (2, 14)];
const HOPPER_SLOTS: [(usize, i32); 2] = [(0, 15), (1, 16)];
/// What the start without the mod adds to the chest and to the inventory.
const VANILLA_SLOT: usize = 20;

// The entities, by UUID.
const FRAME: u128 = 1;
const DROPPED: u128 = 2;
const HUSK: u128 = 3;
const LONE_GOLEM: u128 = 4;
const CARRIER_GOLEM: u128 = 5;
const RIDING_PIG: u128 = 6;
const CARRIER_PIG: u128 = 7;
const RIDING_GOLEM: u128 = 8;
const MOD_WORLD_ENTITIES: [u128; 8] = [
    FRAME,
    DROPPED,
    HUSK,
    LONE_GOLEM,
    CARRIER_GOLEM,
    RIDING_PIG,
    CARRIER_PIG,
    RIDING_GOLEM,
];
/// The vanilla entities that live without the mod. The pig on a golem waits inside its record.
const LIVE_WITHOUT_MOD: [u128; 4] = [FRAME, DROPPED, HUSK, CARRIER_PIG];
const ARMOR_STAND: u128 = 900;

// The attachment marks, one per holder.
const CHEST_MARK: i32 = 101;
const HUSK_MARK: i32 = 102;
const CHUNK_MARK: i32 = 103;
const LEVEL_MARK: i32 = 104;
const PLAYER_MARK: i32 = 105;
const GOLEM_MARK: i32 = 106;

const fn pos(at: (i32, i32), y: i32) -> BlockPos {
    BlockPos(Vector3::new(at.0, y, at.1))
}

fn item(name: &str) -> &'static Item {
    Item::from_registry_key(name).unwrap()
}

/// The stack of [`STACKS`] with `charge`. Without the mod the type of the charge does not exist.
fn stack(charge: i32) -> ItemStack {
    let (_, name, count) = STACKS[usize::try_from(charge - 1).unwrap()];
    let mut stack = ItemStack::new(count, item(name));
    CHARGE.set(&mut stack, &charge).unwrap();
    stack
}

fn assert_stack(found: &ItemStack, charge: i32, place: &str) {
    let (_, name, count) = STACKS[usize::try_from(charge - 1).unwrap()];
    assert!(
        std::ptr::eq(found.item, item(name)),
        "{place}: {} is not {name}",
        found.item.registry_key
    );
    assert_eq!(found.item_count, count, "{place}");
    assert_eq!(CHARGE.get(found), Ok(Some(charge)), "{place}");
}

fn machine_state(lit: &str, level: &str) -> BlockStateId {
    let block = Block::from_name(MACHINE).unwrap();
    block
        .states
        .iter()
        .map(|state| state.id)
        .find(|id| {
            let properties = block.string_properties(*id).unwrap();
            properties.contains(&("lit", lit)) && properties.contains(&("level", level))
        })
        .unwrap()
}

fn configure(advanced: &mut AdvancedConfiguration) {
    let java = &mut advanced.networking.java;
    java.view_distance = 3.try_into().unwrap();
    java.simulation_distance = 3.try_into().unwrap();
    // Each file comes from the stop, as after a real run.
    advanced.world.autosave_ticks = 0;
    if std::env::var(FORMAT).unwrap() == "pump" {
        advanced.world.chunk = ChunkConfig::Pump;
    }
}

struct Run {
    server: &'static Arc<Server>,
    world: Arc<World>,
    keeper: Arc<SimulatedPlayer>,
}

impl Run {
    /// Starts the server of `root`, joins the player and loads the chunks of the build.
    fn start(root: &Path, with_mod: bool) -> Self {
        if with_mod {
            STARTUP_HOOK.set(ironpumpkin_mods::init_mods).unwrap();
        }
        support::CONFIGURE.set(configure).unwrap();
        support::DIRECTORY.set(root.join("server")).unwrap();
        let server = support::server();
        let world = support::world();
        let keeper = support::RUNTIME
            .block_on(server.spawn_simulated_player_with_persistence(
                &world,
                KEEPER,
                PLAYER,
                GameMode::Survival,
                true,
            ))
            .unwrap();
        keeper.set_permission_level(PermissionLvl::Four).unwrap();
        // A simulated player alone does not make its chunks tick.
        for chunk in CHUNKS {
            world.set_chunk_forced(chunk, true);
        }
        let run = Self {
            server,
            world,
            keeper,
        };
        run.tick_until("the chunks of the build tick", || {
            let ticking = run.world.block_ticking_chunks.read().unwrap().clone();
            CHUNKS
                .iter()
                .all(|chunk| ticking.contains(chunk) && run.world.level.are_entities_loaded(*chunk))
        });
        run
    }

    fn player(&self) -> &Arc<Player> {
        self.keeper.player()
    }

    fn tick(&self, ticks: usize) {
        let _runtime = support::RUNTIME.enter();
        for _ in 0..ticks {
            self.server.tick();
        }
    }

    fn tick_until(&self, what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + support::SLOW_RUNNER;
        while !ready() {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.tick(1);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn command(&self, command: &str) {
        let _runtime = support::RUNTIME.enter();
        self.keeper
            .run_command(command)
            .unwrap_or_else(|error| panic!("{command}: {error}"));
    }

    fn live(&self, uuid: u128) -> Vec<Arc<dyn EntityBase>> {
        let uuid = Uuid::from_u128(uuid);
        self.world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_uuid == uuid)
            .cloned()
            .collect()
    }

    fn block_entity(&self, at: (i32, i32)) -> Arc<dyn BlockEntity> {
        self.world.get_block_entity(&pos(at, Y)).unwrap()
    }

    fn inventory(&self, at: (i32, i32)) -> Arc<dyn Inventory> {
        self.block_entity(at).get_inventory().unwrap()
    }

    /// Disconnects the player and stops the server.
    fn stop(self) {
        support::RUNTIME.block_on(async {
            self.keeper.disconnect().await.unwrap();
            self.server.shutdown().await;
        });
    }
}

fn entity_nbt(id: &str, uuid: u128) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", id.to_owned());
    nbt.put_uuid("UUID", Uuid::from_u128(uuid));
    nbt
}

/// A mob that stays where it is.
fn still_mob(id: &str, uuid: u128) -> NbtCompound {
    let mut nbt = entity_nbt(id, uuid);
    nbt.put_bool("NoAI", true);
    nbt.put_bool("PersistenceRequired", true);
    nbt
}

fn stack_tag(charge: i32) -> NbtTag {
    NbtTag::Compound(stack(charge).to_nbt().unwrap())
}

fn attachment(mark: i32) -> NbtTag {
    let mut value = NbtCompound::new();
    value.put_int("mark", mark);
    let mut attachments = NbtCompound::new();
    attachments.put_compound(MARK, value);
    NbtTag::Compound(attachments)
}

fn spawn(world: &Arc<World>, nbt: &NbtCompound, x: f64, y: f64, z: f64) {
    let root = load_entity_from_nbt(nbt, Vector3::new(x, y, z), world).unwrap();
    for entity in self_and_passengers(&root) {
        assert!(world.spawn_entity(entity));
    }
}

fn spawn_entities(world: &Arc<World>) {
    let y = f64::from(Y);

    let mut frame = entity_nbt("minecraft:item_frame", FRAME);
    frame.put_byte("Facing", 1);
    frame.put("Item", stack_tag(1));
    spawn(world, &frame, 9.5, y, 12.5);

    let mut dropped = entity_nbt("minecraft:item", DROPPED);
    dropped.put("Item", stack_tag(2));
    // Never picked up and never despawned.
    dropped.put_short("PickupDelay", 32767);
    dropped.put_short("Age", -32768);
    spawn(world, &dropped, 11.5, y, 4.5);

    let mut husk = still_mob("minecraft:husk", HUSK);
    let mut equipment = NbtCompound::new();
    equipment.put("mainhand", stack_tag(3));
    husk.put_compound("equipment", equipment);
    husk.put("neoforge:attachments", attachment(HUSK_MARK));
    spawn(world, &husk, 13.5, y, 4.5);

    let mut golem = entity_nbt(GOLEM, LONE_GOLEM);
    golem.put("neoforge:attachments", attachment(GOLEM_MARK));
    spawn(world, &golem, 17.5, y, 4.5);

    let mut carrier = entity_nbt(GOLEM, CARRIER_GOLEM);
    carrier.put_list(
        "Passengers",
        vec![NbtTag::Compound(still_mob("minecraft:pig", RIDING_PIG))],
    );
    spawn(world, &carrier, 19.5, y, 4.5);

    let mut pig = still_mob("minecraft:pig", CARRIER_PIG);
    pig.put_list(
        "Passengers",
        vec![NbtTag::Compound(entity_nbt(GOLEM, RIDING_GOLEM))],
    );
    spawn(world, &pig, 21.5, y, 4.5);
}

fn build(run: &Run) {
    let world = &run.world;
    // The flat pack is in use.
    assert_eq!(
        world.get_block_state_id(&pos((10, 10), FLOOR)),
        Block::STONE.default_state.id
    );
    for command in [
        "gamerule spawn_mobs false",
        "gamerule advance_time false",
        "gamerule advance_weather false",
        "gamerule random_tick_speed 0",
    ] {
        run.command(command);
    }

    for (at, lit, level) in MACHINES {
        world.set_block_state(&pos(at, Y), machine_state(lit, level), BlockFlags::empty());
    }
    let machine = Block::from_name(MACHINE).unwrap();
    for (at, delay) in TICKS {
        world.schedule_block_tick(machine, pos(at, Y), delay, TickPriority::Normal);
    }

    for (at, block, slots) in [
        (CHEST, &Block::CHEST, CHEST_SLOTS.as_slice()),
        (HOPPER, &Block::HOPPER, HOPPER_SLOTS.as_slice()),
    ] {
        world.set_block_state(&pos(at, Y), block.default_state.id, BlockFlags::empty());
        let inventory = run.inventory(at);
        for (slot, charge) in slots {
            inventory.set_stack(*slot, stack(*charge));
        }
        inventory.mark_dirty();
    }
    attachments::block_entity(world, &run.block_entity(CHEST)).set_data(mark(), CHEST_MARK);
    attachments::chunk(world, CHUNKS[0])
        .unwrap()
        .set_data(mark(), CHUNK_MARK);
    world.set_data(mark(), LEVEL_MARK);

    spawn_entities(world);

    let player = run.player();
    for (slot, charge) in PLAYER_SLOTS {
        player.inventory().set_stack(slot, stack(charge));
    }
    for (slot, charge) in ENDER_SLOTS {
        player.ender_chest_inventory.set_stack(slot, stack(charge));
    }
    let cursor = player
        .player_screen_handler
        .lock()
        .unwrap()
        .get_behaviour()
        .cursor_stack
        .clone();
    *cursor.lock().unwrap() = stack(CURSOR_CHARGE);
    player.get_entity().set_data(mark(), PLAYER_MARK);
    player.increment_stat(StatisticCategory::Used, i32::from(item(GEM).id), 3);
    player.increment_stat(StatisticCategory::Used, i32::from(item(MACHINE).id), 2);
    for command in [
        "scoreboard objectives add gems minecraft.used:failsafeworld.gem",
        "scoreboard objectives add machines minecraft.used:failsafeworld.machine",
        "scoreboard players set Keeper gems 7",
        "scoreboard players set Keeper machines 3",
        "data modify storage failsafeworld:box value set value \"failsafeworld:gem\"",
    ] {
        run.command(command);
    }
}

/// Everything of [`build`] is there and works.
fn verify(run: &Run) {
    let world = &run.world;
    for (at, lit, level) in MACHINES {
        assert_eq!(
            world.get_block_state_id(&pos(at, Y)),
            machine_state(lit, level),
            "the mod block at {at:?}"
        );
    }
    let machine = Block::from_name(MACHINE).unwrap();
    for (at, _) in TICKS {
        assert!(
            world.is_block_tick_scheduled(&pos(at, Y), machine),
            "the scheduled tick at {at:?} is gone"
        );
    }
    for (at, slots) in [
        (CHEST, CHEST_SLOTS.as_slice()),
        (HOPPER, HOPPER_SLOTS.as_slice()),
    ] {
        let inventory = run.inventory(at);
        for (slot, charge) in slots {
            assert_stack(&inventory.get_stack(*slot), *charge, "a container");
        }
    }
    let chest = run.block_entity(CHEST);
    assert_eq!(
        attachments::block_entity(world, &chest).get_existing_data(mark()),
        Some(CHEST_MARK)
    );
    assert_eq!(
        attachments::chunk(world, CHUNKS[0])
            .unwrap()
            .get_existing_data(mark()),
        Some(CHUNK_MARK)
    );
    assert_eq!(world.get_existing_data(mark()), Some(LEVEL_MARK));
    verify_entities(run);
    verify_player(run);
}

fn verify_entities(run: &Run) {
    let one = |uuid: u128| {
        let mut live = run.live(uuid);
        assert_eq!(live.len(), 1, "entity {uuid} is live {} times", live.len());
        live.remove(0)
    };
    for uuid in MOD_WORLD_ENTITIES {
        let entity = one(uuid);
        let golem = [LONE_GOLEM, CARRIER_GOLEM, RIDING_GOLEM].contains(&uuid);
        assert_eq!(
            entity.get_entity().entity_type.resource_name == GOLEM,
            golem,
            "the type of entity {uuid}: {}",
            entity.get_entity().entity_type.resource_name
        );
    }
    let nbt = |uuid| {
        let mut nbt = NbtCompound::new();
        one(uuid).write_nbt(&mut nbt);
        nbt
    };
    let held = |tag: Option<&NbtTag>, charge: i32| {
        let compound = tag.and_then(NbtTag::extract_compound).unwrap();
        assert_stack(
            &ItemStack::read_item_stack(compound).unwrap(),
            charge,
            "an entity",
        );
    };
    held(nbt(FRAME).get("Item"), 1);
    held(nbt(DROPPED).get("Item"), 2);
    held(
        nbt(HUSK).get_compound("equipment").unwrap().get("mainhand"),
        3,
    );
    assert_eq!(
        one(HUSK).get_entity().get_existing_data(mark()),
        Some(HUSK_MARK)
    );
    assert_eq!(
        one(LONE_GOLEM).get_entity().get_existing_data(mark()),
        Some(GOLEM_MARK)
    );
    for (rider, vehicle) in [(RIDING_PIG, CARRIER_GOLEM), (RIDING_GOLEM, CARRIER_PIG)] {
        let found = one(rider).get_entity().get_vehicle().unwrap();
        assert_eq!(found.get_entity().entity_uuid, Uuid::from_u128(vehicle));
    }
}

fn verify_player(run: &Run) {
    let player = run.player();
    for (slot, charge) in PLAYER_SLOTS {
        assert_stack(&player.inventory().get_stack(slot), charge, "the player");
    }
    for (slot, charge) in ENDER_SLOTS {
        assert_stack(
            &player.ender_chest_inventory.get_stack(slot),
            charge,
            "the ender chest",
        );
    }
    // On the cursor before the first stop. The leave puts it into the inventory.
    let cursor = player
        .player_screen_handler
        .lock()
        .unwrap()
        .get_behaviour()
        .cursor_stack
        .lock()
        .unwrap()
        .clone();
    let held: Vec<ItemStack> = (0..=40)
        .map(|slot| player.inventory().get_stack(slot))
        .chain([cursor])
        .filter(|stack| !stack.is_empty() && CHARGE.get(stack) == Ok(Some(CURSOR_CHARGE)))
        .collect();
    assert_eq!(held.len(), 1, "the stack of the cursor");
    assert_stack(&held[0], CURSOR_CHARGE, "the cursor");
    assert_eq!(
        player.get_entity().get_existing_data(mark()),
        Some(PLAYER_MARK)
    );
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(item(GEM).id)),
        3
    );
    assert_eq!(
        player.get_stat(StatisticCategory::Used, i32::from(item(MACHINE).id)),
        2
    );
    {
        let scoreboard = run.server.scoreboard.lock().unwrap();
        assert_eq!(scoreboard.get_score_value(KEEPER, "gems"), Some(7));
        assert_eq!(scoreboard.get_score_value(KEEPER, "machines"), Some(3));
    }
    let storage = run.server.command_storage.lock().unwrap();
    assert_eq!(
        storage
            .get("failsafeworld:box")
            .and_then(|value| value.get_string("value")),
        Some(GEM)
    );
}

fn start_with_mod(root: &Path) {
    let run = Run::start(root, true);
    build(&run);
    run.tick(5);
    verify(&run);
    run.stop();
}

/// Runs the world, then changes something vanilla in each file that holds mod data.
fn start_without_mod(root: &Path) {
    let run = Run::start(root, false);
    assert!(dynamic::is_placeholder(ContentKind::Block, MACHINE));
    run.tick_until("the vanilla entities are live", || {
        LIVE_WITHOUT_MOD
            .iter()
            .all(|uuid| !run.live(*uuid).is_empty())
    });
    // The scheduled ticks of the chunk run in this start: longer than each delay of the mod.
    let floor = pos((10, 10), FLOOR);
    run.world
        .schedule_block_tick(&Block::STONE, floor, 5, TickPriority::Normal);
    run.tick_until("the vanilla scheduled tick runs", || {
        !run.world.is_block_tick_scheduled(&floor, &Block::STONE)
    });
    run.tick(usize::from(TICKS[1].1) + 20);
    // After the ticks: a change marks its chunk, so the save writes the queue as it is now.
    for x in [10, 18] {
        run.world.set_block_state(
            &pos((x, 10), FLOOR),
            Block::GRANITE.default_state.id,
            BlockFlags::empty(),
        );
    }
    let chest = run.inventory(CHEST);
    assert!(chest.get_stack(VANILLA_SLOT).is_empty());
    chest.set_stack(VANILLA_SLOT, ItemStack::new(1, &Item::STICK));
    chest.mark_dirty();
    let inventory = run.player().inventory();
    assert!(inventory.get_stack(VANILLA_SLOT).is_empty());
    inventory.set_stack(VANILLA_SLOT, ItemStack::new(1, &Item::STICK));
    spawn(
        &run.world,
        &entity_nbt("minecraft:armor_stand", ARMOR_STAND),
        12.5,
        f64::from(Y),
        14.5,
    );
    run.command("data modify storage vanilla:note value set value 1");
    run.command("scoreboard objectives add vanilla dummy");
    run.tick(5);
    for uuid in MOD_WORLD_ENTITIES {
        let expected = usize::from(LIVE_WITHOUT_MOD.contains(&uuid));
        assert_eq!(run.live(uuid).len(), expected, "entity {uuid}");
    }
    run.stop();
}

fn start_with_mod_again(root: &Path) {
    let run = Run::start(root, true);
    run.tick_until("the entities are live", || {
        MOD_WORLD_ENTITIES
            .iter()
            .all(|uuid| !run.live(*uuid).is_empty())
    });
    run.tick(10);
    verify(&run);
    assert_eq!(run.live(ARMOR_STAND).len(), 1);
    assert_eq!(
        run.world.get_block_state_id(&pos((10, 10), FLOOR)),
        Block::GRANITE.default_state.id
    );
    assert_eq!(
        run.inventory(CHEST).get_stack(VANILLA_SLOT).item.id,
        Item::STICK.id
    );
    assert_eq!(
        run.player().inventory().get_stack(VANILLA_SLOT).item.id,
        Item::STICK.id
    );
    run.stop();
}

fn read_nbt(bytes: &[u8]) -> NbtCompound {
    let mut cursor = Cursor::new(bytes);
    let mut reader = NbtReadHelperJava::from_file(NbtStreamReader(&mut cursor));
    if bytes.starts_with(&[0x0a, 0x00, 0x00]) {
        Nbt::read(&mut reader)
    } else {
        Nbt::read_unnamed(&mut reader)
    }
    .unwrap()
    .root_tag
}

fn files_of(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_of(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// Each chunk of a region file as NBT. A pump block chunk is not NBT, so it goes through the
/// loader into the Anvil form.
fn dump_region<R: RegionFile>(path: &Path, name: &str, dump: &mut NbtCompound) {
    let mut parts = path.file_name().unwrap().to_str().unwrap().split('.');
    let x: i32 = parts.nth(1).unwrap().parse().unwrap();
    let z: i32 = parts.next().unwrap().parse().unwrap();
    let region = R::open(path, Vector2::new(x, z)).unwrap();
    for index in 0..1024_i32 {
        let Some(raw) = region.read_chunk(usize::try_from(index).unwrap()).unwrap() else {
            continue;
        };
        let chunk = Vector2::new(x * 32 + index % 32, z * 32 + index / 32);
        let mut bytes = R::decode_chunk(raw).unwrap();
        if bytes.starts_with(&pump::PUMP_CHUNK_MAGIC) {
            bytes = ChunkData::internal_from_bytes(&bytes, chunk)
                .unwrap()
                .internal_to_bytes()
                .unwrap();
        }
        dump.put_compound(&format!("{name}#{},{}", chunk.x, chunk.y), read_nbt(&bytes));
    }
}

/// Every file of the world, as one compound per file or chunk. `_old` files are the version
/// before the last save, and the data packs are the input of the test.
fn dump(root: &Path) -> NbtCompound {
    let world = root.join("server/world");
    let mut files = Vec::new();
    files_of(&world, &mut files);
    let mut dump = NbtCompound::new();
    for path in files {
        let name = path
            .strip_prefix(&world)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        assert!(!name.contains("corrupted"), "a damaged copy: {name}");
        if name.starts_with("datapacks/") || name == "session.lock" || name.ends_with("_old") {
            continue;
        }
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("mca") => dump_region::<AnvilRegion>(&path, &name, &mut dump),
            Some("pump") => dump_region::<PumpFile>(&path, &name, &mut dump),
            Some("dat") => dump.put_compound(
                &name,
                read_gzip_compound_tag(File::open(&path).unwrap()).unwrap(),
            ),
            Some("json") => dump.put_string(&name, std::fs::read_to_string(&path).unwrap()),
            _ => dump.put(
                &name,
                NbtTag::ByteArray(
                    std::fs::read(&path)
                        .unwrap()
                        .into_iter()
                        .map(u8::cast_signed)
                        .collect(),
                ),
            ),
        }
    }
    dump
}

/// The palette entry as one string.
fn state_name(entry: &NbtTag) -> String {
    let Some(state) = entry.extract_compound() else {
        return entry.extract_string().unwrap().to_owned();
    };
    let mut name = state.get_string("id").unwrap().to_owned();
    if let Some(properties) = state.get_compound("properties") {
        let properties: BTreeMap<&str, &str> = properties
            .child_tags
            .iter()
            .map(|(key, value)| (key.as_ref(), value.extract_string().unwrap()))
            .collect();
        name = format!("{name}{properties:?}");
    }
    name
}

/// A paletted container as the value of each of its positions, or as its only value. The order of
/// a palette says nothing.
fn unpack(container: &NbtCompound, len: usize, min_bits: u32) -> NbtTag {
    let palette: Vec<String> = container
        .get_list("palette")
        .unwrap()
        .iter()
        .map(state_name)
        .collect();
    if let [only] = palette.as_slice() {
        return NbtTag::String(only.as_str().into());
    }
    let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(min_bits) as usize;
    let data = container.get_long_array("data").unwrap();
    let values = (0..len)
        .map(|index| {
            let per_long = 64 / bits;
            let long = data[index / per_long].cast_unsigned();
            let value = (long >> (index % per_long * bits)) & ((1 << bits) - 1);
            NbtTag::String(palette[usize::try_from(value).unwrap()].as_str().into())
        })
        .collect();
    NbtTag::List(values)
}

/// Where a chunk of the dump holds the state at `index` of the section `y`.
fn unpack_sections(chunk: &mut NbtCompound) {
    let Some(sections) = chunk.get_list("sections") else {
        return;
    };
    let sections: Vec<NbtTag> = sections
        .iter()
        .map(|section| {
            let mut section = section.extract_compound().unwrap().clone();
            for (key, len, min_bits) in [("block_states", 4096, 4), ("biomes", 64, 0)] {
                if let Some(container) = section.get_compound(key) {
                    let values = unpack(container, len, min_bits);
                    section.put(key, values);
                }
            }
            NbtTag::Compound(section)
        })
        .collect();
    chunk.put_list("sections", sections);
}

/// The player file holds what the player wears twice, in `equipment` and as `Inventory` slots 100
/// to 103 and -106, and the load puts both in one slot. Removes the second one, which has to be
/// equal to the first one.
fn drop_equipment_mirror(player: &mut NbtCompound) {
    let equipment = player.get_compound("equipment").unwrap().clone();
    for (name, slot) in [
        ("feet", 100_i8),
        ("legs", 101),
        ("chest", 102),
        ("head", 103),
        ("offhand", -106),
    ] {
        let Some(worn) = equipment.get_compound(name) else {
            continue;
        };
        let mut mirror = worn.clone();
        mirror.put_byte("Slot", slot);
        let mirror = canonical(&NbtTag::Compound(mirror));
        remove_one(list_mut(player, "Inventory"), name, |entry| {
            canonical(&NbtTag::Compound(entry.clone())) == mirror
        });
    }
}

/// What a dump holds of the mod.
#[derive(Debug, Default, PartialEq)]
struct Content {
    /// Charge to `(item, count)` of each stack that carries it. `-1` is a mod item without one.
    stacks: BTreeMap<i32, Vec<(String, i32)>>,
    /// UUID to the types of the entity records that carry it.
    entities: BTreeMap<u128, Vec<String>>,
    /// Attachment mark to the number of holders that have it.
    marks: BTreeMap<i32, usize>,
    /// Mod block state to the number of blocks.
    blocks: BTreeMap<String, usize>,
    /// Position of each scheduled tick of the mod block.
    ticks: Vec<(i32, i32, i32)>,
    /// Each key and string with the namespace of the mod, with its number of places.
    names: BTreeMap<String, usize>,
}

impl Content {
    fn of(dump: &NbtCompound) -> Self {
        let mut content = Self::default();
        for (file, value) in &dump.child_tags {
            let mut value = value.clone();
            if let NbtTag::Compound(chunk) = &mut value {
                if file.contains("players/data/") {
                    drop_equipment_mirror(chunk);
                }
                unpack_sections(chunk);
                content.count_blocks(chunk);
            }
            // The manifest names the content, it does not hold it.
            if !file.ends_with("content_registry.json") {
                content.visit(&value);
            }
        }
        content.ticks.sort_unstable();
        for stacks in content.stacks.values_mut() {
            stacks.sort();
        }
        content
    }

    fn count_blocks(&mut self, chunk: &NbtCompound) {
        for section in chunk.get_list("sections").unwrap_or_default() {
            let section = section.extract_compound().unwrap();
            let states = match section.get("block_states") {
                Some(NbtTag::List(states)) => states.clone(),
                Some(only) => vec![only.clone(); 4096],
                None => continue,
            };
            for state in states {
                let state = state.extract_string().unwrap().to_owned();
                if state.starts_with(NAMESPACE) {
                    *self.blocks.entry(state).or_default() += 1;
                }
            }
        }
    }

    fn name(&mut self, text: &str) {
        if text.contains(NAMESPACE) {
            *self.names.entry(text.to_owned()).or_default() += 1;
        }
    }

    fn visit(&mut self, tag: &NbtTag) {
        match tag {
            // The block states are counted as blocks.
            NbtTag::List(list) if list.len() == 4096 => {}
            NbtTag::List(list) => list.iter().for_each(|tag| self.visit(tag)),
            NbtTag::String(text) => self.name(text),
            NbtTag::Compound(compound) => self.visit_compound(compound),
            _ => {}
        }
    }

    fn visit_compound(&mut self, compound: &NbtCompound) {
        let id = compound.get_string("id");
        let count = compound.get_int("count");
        let charge = compound
            .get_compound("components")
            .and_then(|components| components.get_int(CHARGE.name()));
        if let Some(charge) = charge {
            self.stacks
                .entry(charge)
                .or_default()
                .push((id.unwrap().to_owned(), count.unwrap_or(1)));
        } else if let (Some(id), Some(count)) = (id, count)
            && id.starts_with(NAMESPACE)
        {
            self.stacks
                .entry(-1)
                .or_default()
                .push((id.to_owned(), count));
        }
        if let (Some(id), Some(uuid)) = (id, compound.get_uuid("UUID")) {
            self.entities
                .entry(uuid.as_u128())
                .or_default()
                .push(id.to_owned());
        }
        for (key, value) in &compound.child_tags {
            self.name(key);
            if key.as_ref() == MARK
                && let Some(mark) = value
                    .extract_compound()
                    .and_then(|value| value.get_int("mark"))
            {
                *self.marks.entry(mark).or_default() += 1;
            }
            if key.as_ref() == "block_ticks" {
                for tick in value.extract_list().unwrap() {
                    let tick = tick.extract_compound().unwrap();
                    if tick.get_string("i") == Some(MACHINE) {
                        self.ticks.push((
                            tick.get_int("x").unwrap(),
                            tick.get_int("y").unwrap(),
                            tick.get_int("z").unwrap(),
                        ));
                    }
                }
            }
            self.visit(value);
        }
    }

    /// Each thing of [`build`] exactly once.
    fn assert_complete(&self, start: &str) {
        let stacks: BTreeMap<i32, Vec<(String, i32)>> = STACKS
            .iter()
            .map(|(charge, item, count)| (*charge, vec![((*item).to_owned(), i32::from(*count))]))
            .collect();
        assert_eq!(self.stacks, stacks, "{start}: the stacks");
        for uuid in MOD_WORLD_ENTITIES {
            let records = self.entities.get(&uuid).map_or(0, Vec::len);
            assert_eq!(records, 1, "{start}: the records of entity {uuid}");
        }
        let marks: BTreeMap<i32, usize> = (CHEST_MARK..=GOLEM_MARK).map(|mark| (mark, 1)).collect();
        assert_eq!(self.marks, marks, "{start}: the attachments");
        assert_eq!(
            self.blocks.values().copied().collect::<Vec<_>>(),
            [1; MACHINES.len()],
            "{start}: the blocks {:?}",
            self.blocks
        );
        let mut ticks: Vec<_> = TICKS.iter().map(|((x, z), _)| (*x, Y, *z)).collect();
        ticks.sort_unstable();
        assert_eq!(self.ticks, ticks, "{start}: the scheduled ticks");
    }
}

/// The keys that a start changes by design, by file: `(file, key, reason)`.
const IGNORED: [(&str, &str, &str); 14] = [
    ("region/", "LastUpdate", "the game time of the save"),
    ("region/", "InhabitedTime", "grows while a player is near"),
    ("region/", "t", "the delay of a scheduled tick runs down"),
    ("raids.dat", "tick", "counts the ticks of the world"),
    ("level.dat", "Time", "counts the ticks of the world"),
    ("level.dat", "LastPlayed", "the wall clock of the save"),
    ("players/data/", "minecraft:play_time", "counts ticks"),
    (
        "players/data/",
        "minecraft:total_world_time",
        "counts ticks",
    ),
    (
        "players/data/",
        "minecraft:time_since_death",
        "counts ticks",
    ),
    ("players/data/", "minecraft:time_since_rest", "counts ticks"),
    (
        "players/data/",
        "minecraft:leave_game",
        "each stop disconnects the player",
    ),
    ("players/data/", "ticks_since_last_warning", "counts ticks"),
    // No client moves a simulated player, so gravity adds up in its velocity up to the limit.
    ("players/data/", "Motion", "gravity of each tick"),
    // The dropped item: on the ground it moves every fourth tick, and gravity adds up between.
    ("entity 2", "Motion", "gravity between two moves"),
];

fn json_tag(value: &serde_json::Value) -> NbtTag {
    match value {
        serde_json::Value::Object(entries) => {
            let mut compound = NbtCompound::new();
            for (key, value) in entries {
                compound.put(key, json_tag(value));
            }
            NbtTag::Compound(compound)
        }
        serde_json::Value::Array(values) => NbtTag::List(values.iter().map(json_tag).collect()),
        serde_json::Value::String(text) => NbtTag::String(text.as_str().into()),
        other => NbtTag::String(other.to_string().into()),
    }
}

/// Removes the ignored keys and orders each list of compounds, whose order says nothing.
fn normalize(file: &str, tag: &mut NbtTag) {
    match tag {
        NbtTag::Compound(compound) => {
            compound.child_tags.retain(|key, _| {
                !IGNORED
                    .iter()
                    .any(|(path, ignored, _)| file.contains(path) && *ignored == key.as_ref())
            });
            for value in compound.child_tags.values_mut() {
                normalize(file, value);
            }
        }
        NbtTag::List(list) => {
            for value in list.iter_mut() {
                normalize(file, value);
            }
            if list
                .iter()
                .all(|value| matches!(value, NbtTag::Compound(_)))
            {
                list.sort_by_cached_key(canonical);
            }
        }
        _ => {}
    }
}

/// The text of a tag with sorted keys.
fn canonical(tag: &NbtTag) -> String {
    match tag {
        NbtTag::Compound(compound) => {
            let entries: BTreeMap<&str, String> = compound
                .child_tags
                .iter()
                .map(|(key, value)| (key.as_ref(), canonical(value)))
                .collect();
            format!("{entries:?}")
        }
        NbtTag::List(list) => format!("{:?}", list.iter().map(canonical).collect::<Vec<_>>()),
        other => format!("{other:?}"),
    }
}

/// The dump in the form that two starts compare: the chunks of the block world that are full,
/// and each entity record by its UUID, whatever chunk holds it.
fn comparable(dump: &NbtCompound) -> BTreeMap<String, NbtTag> {
    let mut files = BTreeMap::new();
    for (file, value) in &dump.child_tags {
        let file = file.to_string();
        let mut value = value.clone();
        if let NbtTag::Compound(chunk) = &mut value {
            if file.contains("/entities/") {
                for record in chunk.get_list("Entities").unwrap_or_default() {
                    let mut record = record.clone();
                    let uuid = record
                        .extract_compound()
                        .and_then(|record| record.get_uuid("UUID"))
                        .unwrap();
                    let key = format!("entity {}", uuid.as_u128());
                    normalize(&key, &mut record);
                    let copy = files.insert(key.clone(), record);
                    assert!(copy.is_none(), "DUPLICATION: two records of {key}");
                }
                continue;
            }
            if file.contains("/region/") {
                // A chunk that is not full holds no build, and its generation goes on.
                // A saved chunk without block biomes keeps its stage in `retrogen`.
                let stage = chunk
                    .get_compound("retrogen")
                    .and_then(|retrogen| retrogen.get_string("target_status"))
                    .or_else(|| chunk.get_string("status"));
                if stage != Some("minecraft:full") {
                    continue;
                }
                unpack_sections(chunk);
            }
        }
        if file.ends_with(".json")
            && let NbtTag::String(text) = &value
        {
            value = json_tag(&serde_json::from_str(text).unwrap());
        }
        normalize(&file, &mut value);
        files.insert(file, value);
    }
    files
}

fn differences(path: &str, before: &NbtTag, after: &NbtTag, found: &mut Vec<String>) {
    match (before, after) {
        (NbtTag::Compound(before), NbtTag::Compound(after)) => {
            let keys: BTreeSet<&str> = before
                .child_tags
                .keys()
                .chain(after.child_tags.keys())
                .map(AsRef::as_ref)
                .collect();
            for key in keys {
                let path = format!("{path}/{key}");
                match (before.get(key), after.get(key)) {
                    (Some(before), Some(after)) => differences(&path, before, after, found),
                    (before, after) => found.push(format!("{path}: {before:?} -> {after:?}")),
                }
            }
        }
        (NbtTag::List(before), NbtTag::List(after)) if before.len() == after.len() => {
            for (index, (before, after)) in before.iter().zip(after).enumerate() {
                differences(&format!("{path}/{index}"), before, after, found);
            }
        }
        _ => {
            if canonical(before) != canonical(after) {
                found.push(format!("{path}: {before:?} -> {after:?}"));
            }
        }
    }
}

fn compound_mut(tag: &mut NbtTag) -> &mut NbtCompound {
    match tag {
        NbtTag::Compound(compound) => compound,
        other => panic!("not a compound: {other:?}"),
    }
}

fn list_mut<'a>(compound: &'a mut NbtCompound, key: &str) -> &'a mut Vec<NbtTag> {
    match compound.child_tags.get_mut(key) {
        Some(NbtTag::List(list)) => list,
        other => panic!("{key} is no list: {other:?}"),
    }
}

/// Removes the one element of `list` that `matches` picks.
fn remove_one(list: &mut Vec<NbtTag>, what: &str, matches: impl Fn(&NbtCompound) -> bool) {
    let before = list.len();
    list.retain(|tag| !tag.extract_compound().is_some_and(&matches));
    assert_eq!(list.len() + 1, before, "{what}");
}

fn file_key<'a>(files: &'a BTreeMap<String, NbtTag>, part: &str) -> &'a str {
    let mut keys = files.keys().filter(|key| key.contains(part));
    let key = keys.next().unwrap_or_else(|| panic!("no file {part}"));
    assert!(keys.next().is_none(), "two files {part}");
    key
}

/// Takes the vanilla changes of the start without the mod out of `after`.
fn undo_vanilla_changes(after: &mut BTreeMap<String, NbtTag>) {
    for (chunk, x) in [(0, 10_usize), (1, 2)] {
        let key = file_key(
            after,
            &format!("/region/r.0.0.{}#{chunk},0", extension(after)),
        )
        .to_owned();
        let chunk_nbt = compound_mut(after.get_mut(&key).unwrap());
        let bottom = list_mut(chunk_nbt, "sections")
            .iter_mut()
            .map(compound_mut)
            .find(|section| section.get_byte("Y") == Some(-4))
            .unwrap();
        let states = list_mut(bottom, "block_states");
        let index = (usize::try_from(FLOOR + 64).unwrap() * 16 + 10) * 16 + x;
        assert_eq!(states[index].extract_string(), Some("minecraft:granite"));
        states[index] = NbtTag::String("minecraft:stone".into());

        if chunk == 0 {
            let chest = list_mut(chunk_nbt, "block_entities")
                .iter_mut()
                .map(compound_mut)
                .find(|entity| entity.get_string("id") == Some("minecraft:chest"))
                .unwrap();
            remove_one(list_mut(chest, "Items"), "the stick of the chest", |item| {
                item.get_byte("Slot") == Some(i8::try_from(VANILLA_SLOT).unwrap())
                    && item.get_string("id") == Some("minecraft:stick")
            });
        }
    }

    let key = file_key(after, "players/data/").to_owned();
    let player = compound_mut(after.get_mut(&key).unwrap());
    remove_one(
        list_mut(player, "Inventory"),
        "the stick of the player",
        |item| {
            item.get_byte("Slot") == Some(i8::try_from(VANILLA_SLOT).unwrap())
                && item.get_string("id") == Some("minecraft:stick")
        },
    );

    // The stick in the inventory unlocks the recipes that need one.
    let key = file_key(after, "players/advancements/").to_owned();
    let advancements = compound_mut(after.get_mut(&key).unwrap());
    let count = advancements.child_tags.len();
    advancements.child_tags.retain(|name, advancement| {
        let criteria = advancement
            .extract_compound()
            .and_then(|advancement| advancement.get_compound("criteria"));
        let by_the_stick = criteria
            .is_some_and(|criteria| criteria.child_tags.len() == 1 && criteria.has("has_stick"));
        !(name.starts_with("minecraft:recipes/") && by_the_stick)
    });
    assert!(
        advancements.child_tags.len() < count,
        "the recipes of the stick"
    );

    assert!(after.remove(&format!("entity {ARMOR_STAND}")).is_some());
    let key = file_key(after, "vanilla/command_storage.dat").to_owned();
    after.remove(&key);

    let key = file_key(after, "scoreboard.dat").to_owned();
    let scoreboard = compound_mut(after.get_mut(&key).unwrap());
    let data = compound_mut(scoreboard.child_tags.get_mut("data").unwrap());
    remove_one(
        list_mut(data, "Objectives"),
        "the vanilla objective",
        |objective| objective.get_string("Name") == Some("vanilla"),
    );
}

/// The extension of the region files of the dump.
fn extension(files: &BTreeMap<String, NbtTag>) -> &'static str {
    if files.keys().any(|key| key.contains(".pump#")) {
        "pump"
    } else {
        "mca"
    }
}

/// Reruns `test` in a child process for one start, and returns the files of the world.
fn child(test: &str, format: &str, phase: &str, root: &Path) -> NbtCompound {
    let started = Instant::now();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(PHASE, phase)
        .env(FORMAT, format)
        .env(ROOT, root)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{phase} start failed:\n{log}");
    println!("{format} {phase}: {:?}", started.elapsed());
    read_nbt(&std::fs::read(root.join(phase)).unwrap())
}

fn run_child(phase: &str) {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(std::io::stderr)
        .init();
    let root = PathBuf::from(std::env::var(ROOT).unwrap());
    match phase {
        "with" => start_with_mod(&root),
        "without" => start_without_mod(&root),
        "again" => start_with_mod_again(&root),
        _ => panic!("unknown phase {phase}"),
    }
    let bytes = Nbt::new(String::new(), dump(&root)).try_write().unwrap();
    std::fs::write(root.join(phase), bytes).unwrap();
}

/// A data pack that makes the overworld flat and empty, so no terrain and no mob changes on its
/// own.
fn write_flat_pack(root: &Path) {
    let pack = root.join("server/world/datapacks/flat");
    std::fs::create_dir_all(pack.join("data/minecraft/dimension")).unwrap();
    std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
    let overworld = serde_json::json!({
        "type": "minecraft:overworld",
        "generator": {
            "type": "minecraft:flat",
            "settings": {
                "biome": "minecraft:the_void",
                "features": false,
                "layers": [
                    { "block": "minecraft:bedrock", "height": 1 },
                    { "block": "minecraft:stone", "height": 4 }
                ],
                "structure_overrides": []
            }
        }
    });
    std::fs::write(
        pack.join("data/minecraft/dimension/overworld.json"),
        overworld.to_string(),
    )
    .unwrap();
}

fn world_survives_a_start_without_its_mod(test: &str, format: &str) {
    if let Ok(phase) = std::env::var(PHASE) {
        run_child(&phase);
        return;
    }
    let root = tempfile::tempdir().unwrap();
    write_flat_pack(root.path());

    let first = child(test, format, "with", root.path());
    Content::of(&first).assert_complete("with the mod");
    let without = child(test, format, "without", root.path());
    let content = Content::of(&without);
    content.assert_complete("without the mod");
    assert_eq!(
        content.entities.get(&ARMOR_STAND).map(Vec::len),
        Some(1),
        "the vanilla entity"
    );
    assert_eq!(content.names, Content::of(&first).names, "without the mod");
    // Each file took the vanilla change, so each one was written again.
    // Each file took its vanilla change, so each one was written again.
    undo_vanilla_changes(&mut comparable(&without));
    let again = child(test, format, "again", root.path());
    let content = Content::of(&again);
    content.assert_complete("with the mod again");
    assert_eq!(
        content.names,
        Content::of(&first).names,
        "with the mod again"
    );

    let before = comparable(&first);
    // Without the chunks of the build the comparison says nothing.
    for chunk in CHUNKS {
        let part = format!("/region/r.0.0.{}#{},0", extension(&before), chunk.x);
        file_key(&before, &part);
    }
    let mut after = comparable(&again);
    undo_vanilla_changes(&mut after);
    let mut found = Vec::new();
    for (file, value) in &before {
        match after.get(file) {
            Some(after) => differences(file, value, after, &mut found),
            None => found.push(format!("{file}: gone")),
        }
    }
    // Chunks that the later starts generated are new. Every other new file is a difference.
    for file in after.keys() {
        if !before.contains_key(file) && !file.contains("/region/") {
            found.push(format!("{file}: new"));
        }
    }
    let shown: Vec<String> = found
        .iter()
        .take(60)
        .map(|line| line.chars().take(400).collect())
        .collect();
    assert!(
        found.is_empty(),
        "{} differences:\n{}",
        found.len(),
        shown.join("\n")
    );
}

#[test]
fn an_anvil_world_survives_a_start_without_its_mod() {
    world_survives_a_start_without_its_mod(
        "an_anvil_world_survives_a_start_without_its_mod",
        "anvil",
    );
}

#[test]
fn a_pump_world_survives_a_start_without_its_mod() {
    world_survives_a_start_without_its_mod("a_pump_world_survives_a_start_without_its_mod", "pump");
}
