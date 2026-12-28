use crate::block::blocks::beehive::BeehiveBlock;
use crate::block::blocks::infested::InfestedBlock;
use crate::block::entities::beacon::BeaconBlockEntity;
use crate::block::entities::command_block::CommandBlockEntity;
use crate::block::entities::piston::PistonBlockEntity;
use crate::block::entities::trial_spawner::TrialSpawnerBlockEntity;
use crate::block::entities::{
    BlockEntity, UpdateTagSource, block_entity_from_nbt, take_content, take_data, update_tag_source,
};
use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::world::redstone::moving_blocks::MovingBlocks;
use crossbeam::channel::Receiver;
use dashmap::DashMap;
use pumpkin_data::chunk::Biome;
use pumpkin_data::item::{BedrockItem, BedrockItemVersion};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::structures::StructureKeys;
use pumpkin_protocol::bedrock::client::item_registry::{CItemRegistry, ItemData};
use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
use pumpkin_protocol::bedrock::client::{
    CBiomeDefinitionList, CJigsawStructureData, CUpdateBlock, CVoxelShapes,
    block_actor_data::CBlockActorData,
};
use pumpkin_protocol::bedrock::network_item::NetworkItemDescriptor;
use pumpkin_protocol::codec::data_component::data_to_proto_sound;
use pumpkin_world::generation::generator::WorldGenerator;
use pumpkin_world::generation::proto_chunk::GenerationCache;
use pumpkin_world::generation::structure::start::StructureStart;
use pumpkin_world::poi::{PoiStorage, SectionPos};
use pumpkin_world::tick::OrderedTick;
use pumpkin_world::world_info::data_files::{read_forced_chunks, read_raids};
use rayon::prelude::*;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, RwLock, Weak};
use std::{
    collections::{BTreeMap, HashMap},
    sync::atomic::Ordering,
    time::Duration,
};
use tracing::{debug, error, info, trace, warn};

pub mod chunks;
pub use chunks::{chunker, generation_cache};
pub mod collision_context;
pub mod entities;
pub(crate) use entities::EntityIndex;
pub use entities::{entity_islands, entity_tracker};
mod custom_data;
mod ironpumpkin;
pub(crate) use ironpumpkin::LoadedRide;
pub(crate) mod snapshot;
pub(crate) use ironpumpkin::hold_back_item_drop;
pub use ironpumpkin::{
    BlockCapture, BlockSnapshot, SuspendedItemDropCapture, capture_item_drops,
    suspend_item_drop_capture,
};
mod block_update;
pub mod explosion;
pub mod fire_deferral;
pub mod game_event;
pub(crate) use game_event::vibration;
pub mod loot;
pub mod map;
pub mod poi;
pub use poi::poi_scan;
pub mod portal;
mod post_processing;
pub mod raid;
pub mod random_sequences;
pub mod redstone;
mod serial_edits;
pub mod sound;
pub mod spawner;
pub use spawner::{
    cat_spawner, natural_spawner, patrol_spawner, phantom_spawner, village_siege,
    wandering_trader_spawner,
};
pub mod stopwatches;
mod unread_blocks;
pub use unread_blocks::UnreadBlock;
pub(crate) use unread_blocks::is_placeholder_at;

use crate::block::RandomTickArgs;
use crate::plugin::level_events::TickEventHandlers;
use crate::world::chunker::is_within_chebyshev_distance;
use crate::{block::BlockEvent, entity::item::ItemEntity};
use crate::{
    block::{OnScheduledTickArgs, registry::BlockRegistry},
    command::client_suggestions,
    entity::{
        Entity, EntityBase, RemovalReason,
        player::Player,
        r#type::{load_entity_from_nbt, load_static_entity_from_nbt, self_and_passengers},
    },
    error::PumpkinError,
    net::{ClientPlatform, bedrock::BedrockClient, java::JavaClient},
    plugin::{
        block::block_break::BlockBreakEvent,
        player::{
            player_change_world::PlayerChangeWorldEvent, player_join::PlayerJoinEvent,
            player_leave::PlayerLeaveEvent, player_respawn::PlayerRespawnEvent,
        },
    },
    server::Server,
};
use arc_swap::ArcSwap;
use border::Worldborder;
use bytes::BufMut;
use chunks::active_chunks::{ActiveChunkTracker, ActivePlayerArea, TickingSets};
pub use explosion::{
    BlockInteraction, DefaultExplosionDamageCalculator, Explosion, ExplosionDamageCalculator,
    ExplosionInteraction, SimpleExplosionDamageCalculator,
};
use pumpkin_config::BasicConfiguration;
use pumpkin_data::block_properties::{blocks_movement, is_air};
use pumpkin_data::block_rotation::{Mirror, Rotation};
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::dynamic_registries;
use pumpkin_data::entity::MobCategory;
use pumpkin_data::fluid::FluidState;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_data::noise_settings::NoiseSettings;
use pumpkin_data::{
    Block, BlockStateId,
    entity::{EntityStatus, EntityType},
    fluid::Fluid,
    item_stack::ItemStack,
    particle::Particle,
    sound::{Sound, SoundCategory},
    world::{RAW, WorldEvent},
};
use pumpkin_data::{BlockDirection, BlockId, BlockState, HorizontalFacingExt, translation};
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::{compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};
use pumpkin_protocol::EncodingKey;
use pumpkin_protocol::bedrock::client::set_actor_data::{
    CCreakingPropertySchema, CSetActorData, PropertySyncData,
};
use pumpkin_protocol::bedrock::client::start_game::{
    BlockProperty, CStartGame, ServerTelemetryData,
};
use pumpkin_protocol::java::client::play::{
    CBlockUpdate, CDisguisedChatMessage, CExplosion, CRespawn, CSetBlockDestroyStage, CWorldEvent,
    PlayerSpawnData,
};
use pumpkin_protocol::java::client::play::{
    CPlayerSpawnPosition, CRecipeBookSettings, CSystemChatMessage,
};
use pumpkin_protocol::java::client::play::{CSetEntityMetadata, Metadata};
use pumpkin_protocol::{
    BClientPacket, ClientPacket, IdOr, SoundEvent,
    bedrock::{
        client::{
            block_event::CBlockEvent as CBedrockBlockEvent,
            creative_content::{
                CCreativeContent, CreativeCategory, CreativeGroupInfoPayload,
                CreativeItemEntryPayload,
            },
            level_sound_event::CLevelSoundEvent,
            player_list::CPlayerList,
            remove_actor::CRemoveActor,
            start_game::{Experiments, GamePublishSetting, LevelSettings},
            update_attributes::{AttributeData, CUpdateAttributes},
        },
        server::{
            actor_event::{ActorEventID, SActorEvent},
            text::SText,
        },
    },
    codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
    java::{
        self,
        client::play::{
            CBlockEntityData, CDamageEvent, CEntityStatus, CGameEvent, CLogin, CMultiBlockUpdate,
            CPlayerInfoUpdate, CRemoveEntities, CRemovePlayerInfo, CSetSelectedSlot, GameEvent,
            InitChat, PlayerAction, PlayerInfoFlags,
        },
        server::play::SChatMessage,
    },
};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{
        CBlockEvent, CParticle, CRemoveMobEffect, CSetEquipment, CUpdateMobEffect,
    },
};
use pumpkin_util::resource_location::ResourceLocation;
use pumpkin_util::text::{TextComponent, color::NamedColor};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_util::{
    Difficulty,
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
};
use pumpkin_util::{
    math::{position::chunk_section_from_pos, vector2::Vector2},
    random::{RandomImpl, get_seed, legacy_rand::LegacyRand, xoroshiro128::Xoroshiro},
};
use pumpkin_world::world::{GetBlockError, WorldPortalExt};
use pumpkin_world::{
    CURRENT_BEDROCK_MC_VERSION, biome,
    chunk::{io::Dirtiable, palette::bedrock_water_state},
};
use pumpkin_world::{
    chunk::ChunkData,
    chunk_system::{ChunkLoading, ChunkPos},
    world::BlockAccessor,
};
use pumpkin_world::{
    level::{ChunkSaveHook, Level, SyncChunk},
    tick::{TickPriority, order},
};
pub use pumpkin_world::{world::BlockFlags, world_info::LevelData};
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{RngExt, rng};
use scoreboard::Scoreboard;
use time::LevelTime;

pub mod block_placer;
pub mod border;
pub mod bossbar;
pub use bossbar::custom_bossbar;
pub mod end;
pub use end::{dragon_fight, end_podium};
pub mod environment;
mod players;
pub(crate) use players::player_touch::pickup_area;
pub mod scoreboard;

pub use environment::{EnvironmentAttributes, brightness, sleep_status, time, weather};
pub use pumpkin_data::environment_attribute::{Activity, MoonPhase};

use crate::plugin::api::events::player::player_teleport::TeleportCause;
use crate::plugin::api::events::{Cancellable, Payload};
use crate::world::natural_spawner::{SpawnState, spawn_for_chunk};
use crate::world::players::player_touch::{pickup_body, touch_entities};
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::effect::StatusEffect;
use pumpkin_world::chunk::ChunkHeightmapType::{self, MotionBlocking, WorldSurface};
use uuid::Uuid;
use weather::Weather;

pub(crate) const MAX_LIGHT_LEVEL: u8 = 15;
pub(crate) const POI_TYPE_TEST_INSTANCE: &str = "minecraft:test_instance";
const LIGHTNING_ROD_SEARCH_RADIUS: i32 = 128;
/// How far a world event reaches, in blocks.
const WORLD_EVENT_RANGE: f64 = 64.0;
/// How far from a player a global world event is placed at most, in blocks.
const GLOBAL_EVENT_DISTANCE: f64 = 32.0;
/// How long the close of a world waits for the unloads of its chunks.
const CLOSE_LIMIT: Duration = Duration::from_secs(10);
pub const MOON_BRIGHTNESS_PER_PHASE: [f32; 8] = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];

const fn bedrock_dimension_id(dimension: &Dimension) -> i32 {
    match dimension.minecraft_name.as_bytes() {
        b"minecraft:the_nether" => 1,
        b"minecraft:the_end" => 2,
        _ => 0,
    }
}

fn bedrock_chest_block_actor(state_id: BlockStateId, position: BlockPos) -> Option<NbtCompound> {
    crate::block::entities::chest_like_block_entity::build_chest_actor(position, state_id, None)
}

fn tick_entity(entity: &Arc<dyn EntityBase>, server: &Arc<Server>, tick_events: TickEventHandlers) {
    let base = entity.get_entity();
    // `NeoForge` fires `EntityTickEvent.Pre` before `commonTick` (the age) in
    // `ServerLevel.tickNonPassenger`, but a rider runs `commonTick` and the motion
    // reset of vanilla `rideTick` before the event, so a cancel keeps them.
    let rider = base.has_vehicle();
    if rider {
        base.tick_count.fetch_add(1, Relaxed);
        base.velocity.store(Vector3::default());
    }
    if !crate::plugin::level_events::entity_tick_pre(server, entity, tick_events) {
        return;
    }
    if !rider {
        base.tick_count.fetch_add(1, Relaxed);
    }
    entity.tick(entity.as_ref(), server);
    crate::plugin::level_events::entity_tick_post(server, entity, tick_events);
}

fn tick_passengers(
    vehicle: &Arc<dyn EntityBase>,
    ticking: &FxHashSet<i32>,
    server: &Arc<Server>,
    tick_events: TickEventHandlers,
) {
    let base = vehicle.get_entity();
    let passengers = base
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for passenger in passengers {
        let rider = passenger.get_entity();
        if rider.is_removed()
            || rider
                .get_vehicle()
                .is_none_or(|current| current.get_entity().entity_id != base.entity_id)
        {
            continue;
        }
        if passenger.get_player().is_some() {
            // Players already ran their gameplay tick in the player phase.
            crate::entity::position_rider(vehicle.as_ref(), passenger.as_ref());
        } else {
            let active = ticking.contains(&rider.entity_id);
            if active {
                tick_entity(&passenger, server, tick_events);
                if rider.is_removed() {
                    continue;
                }
            }
            crate::entity::ride_tick(passenger.as_ref());
            if !active {
                // Keep positioning inactive riders without ticking their subtree.
                crate::entity::ride_tick_riders(passenger.as_ref());
                continue;
            }
        }
        tick_passengers(&passenger, ticking, server, tick_events);
    }
}

use ringmap::RingSet;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

impl PumpkinError for GetBlockError {
    fn is_kick(&self) -> bool {
        false
    }

    fn severity(&self) -> tracing::Level {
        tracing::Level::WARN
    }

    fn client_kick_reason(&self) -> Option<String> {
        None
    }
}

/// Represents a Minecraft world, containing entities, players, and the underlying level data.
///
/// Each dimension (Overworld, Nether, End) typically has its own `World`.
///
/// **Key Responsibilities:**
///
/// - Manages the `Level` instance for handling chunk-related operations.
/// - Stores and tracks active `Player` entities within the world.
/// - Provides a central hub for interacting with the world's entities and environment.
struct PendingPortalTeleport {
    entity_id: i32,
    cause: TeleportCause,
    transition: portal::PortalDestination,
}

/// Vanilla `LevelTicks.toRunThisTick` with its lazy `toRunThisTickSet`.
#[derive(Default)]
struct BlockTicksThisTick {
    ticks: Vec<OrderedTick<&'static Block>>,
    next: usize,
    /// Ticks not run yet, built on the first query.
    set: FxHashSet<(BlockPos, BlockId)>,
}

impl BlockTicksThisTick {
    const fn start(&mut self, ticks: &mut Vec<OrderedTick<&'static Block>>) {
        std::mem::swap(&mut self.ticks, ticks);
        self.next = 0;
    }

    fn next(&mut self) -> Option<(BlockPos, &'static Block)> {
        let tick = self.ticks.get(self.next)?;
        let entry = (tick.position, tick.value);
        self.next += 1;
        if !self.set.is_empty() {
            self.set.remove(&(entry.0, entry.1.id));
        }
        Some(entry)
    }

    fn finish(&mut self, ticks: &mut Vec<OrderedTick<&'static Block>>) {
        std::mem::swap(&mut self.ticks, ticks);
        self.next = 0;
        self.set.clear();
    }

    fn contains(&mut self, pos: BlockPos, block: BlockId) -> bool {
        if self.set.is_empty() && self.next < self.ticks.len() {
            let remaining = &self.ticks[self.next..];
            self.set
                .extend(remaining.iter().map(|tick| (tick.position, tick.value.id)));
        }
        self.set.contains(&(pos, block))
    }
}

/// An item left or reached a block entity after its data was read.
#[derive(Debug)]
pub struct ContentMoved;

/// New data in a block entity, from [`World::swap_block_entity_data`].
pub struct DataSwap {
    previous: Arc<dyn BlockEntity>,
    block_entity: Arc<dyn BlockEntity>,
    changed: bool,
}

impl ContentMoved {
    /// How often a change reads the data again.
    pub(crate) const MAX_TRIES: u32 = 100;
}

#[repr(C)]
pub struct World {
    /// Represents the World's Unique Identifier
    pub uuid: Uuid,
    /// The underlying level, responsible for chunk management and terrain generation.
    pub level: Arc<Level>,
    pub level_info: Arc<ArcSwap<LevelData>>,
    /// A map of active players within the world, keyed by their unique UUID.
    pub players: ArcSwap<Vec<Arc<Player>>>,
    /// Players watching the end credits after leaving this world through the End's exit
    /// portal. Like vanilla `removePlayerImmediately` they are out of the level (not
    /// ticked, tracked or counted here) but still online, so the server finds them.
    pub players_in_credits: ArcSwap<Vec<Arc<Player>>>,
    /// A map of active entities within the world, keyed by their unique UUID.
    /// This does not include players.
    pub entities: ArcSwap<Vec<Arc<dyn EntityBase>>>,
    pub(crate) entity_index: Arc<EntityIndex>,
    island_schedule: std::sync::Mutex<entity_islands::Schedule>,
    pub(crate) random: std::sync::Mutex<LegacyRand>,
    /// The server's scoreboard. Every world shares it, as vanilla's `ServerLevel.getScoreboard`
    /// returns the server's.
    pub scoreboard: Arc<std::sync::Mutex<Scoreboard>>,
    /// The world's worldborder, defining the playable area and controlling its expansion or contraction.
    pub worldborder: std::sync::Mutex<Worldborder>,
    /// The world's time, including counting ticks for weather, time cycles, and statistics.
    pub level_time: std::sync::Mutex<LevelTime>,
    /// The type of dimension the world is in.
    pub dimension: Dimension,
    pub sea_level: i32,
    pub min_y: i32,
    /// The world's weather, including rain and thunder levels.
    pub weather: std::sync::Mutex<Weather>,
    sleep_status: std::sync::Mutex<sleep_status::SleepStatus>,
    /// Block Behaviour
    pub block_registry: Arc<BlockRegistry>,
    pub server: Weak<Server>,
    /// Vanilla's `ObjectLinkedOpenHashSet<BlockEventData>`: FIFO, and an event equal to one
    /// still waiting is not queued twice.
    synced_block_event_queue: std::sync::Mutex<RingSet<BlockEvent, FxBuildHasher>>,
    handling_tick: std::sync::atomic::AtomicBool,
    /// Block ticks of the running tick, for `will_block_tick_this_tick`.
    block_ticks_this_tick: std::sync::Mutex<BlockTicksThisTick>,
    /// A map of unsent block changes, keyed by block position.
    unsent_block_changes: std::sync::Mutex<FxHashMap<BlockPos, BlockStateId>>,
    block_change_buffer: std::sync::Mutex<Vec<(BlockPos, BlockStateId)>>,
    /// Persisted vanilla POI storage for portals, test controllers, and other block POIs.
    pub portal_poi: std::sync::Mutex<portal::PortalPoiStorage>,
    pending_portal_teleports: crossbeam::queue::SegQueue<PendingPortalTeleport>,
    portal_tickets: std::sync::Mutex<FxHashMap<Vector2<i32>, i64>>,
    pending_mounts: crossbeam::queue::SegQueue<(i32, Uuid)>,
    poi_chunk_receiver: std::sync::Mutex<Receiver<(ChunkPos, Weak<ChunkData>)>>,
    /// Villager job sites and their current owners.
    pub wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner,
    pub patrol_spawner: patrol_spawner::PatrolSpawner,
    pub phantom_spawner: phantom_spawner::PhantomSpawner,
    pub cat_spawner: cat_spawner::CatSpawner,
    pub village_siege: village_siege::VillageSiege,
    /// Active raids in this world.
    pub raids: std::sync::Mutex<raid::Raids>,
    /// Serializes `World::tick`'s `std::mem::take` window against `capture_dimension_data`
    /// and `activate_entity_chunk` raider restoration.
    pub(crate) raids_tick_lock: std::sync::Mutex<()>,
    /// The snapshots of a world without a server, see [`Self::saves`].
    own_saves: Arc<snapshot::Saves>,
    /// The snapshots of this world whose write has not ended.
    unwritten_snapshots: std::sync::atomic::AtomicUsize,
    /// The chunks whose live entities wait for their save until the stored ones load.
    refused_entity_saves: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// End Dragon fight manager (only present in `THE_END` dimension).
    pub dragon_fight: Option<std::sync::Mutex<dragon_fight::DragonFight>>,
    pub spawn_state: ArcSwap<SpawnState>,
    natural_spawn_chunk_cache: std::sync::Mutex<NaturalSpawnChunkCache>,
    /// The full chunks that hold one watcher of their entity chunk.
    full_entity_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// The chunks whose entities an unload takes now, with the number of unloads. No
    /// activation makes them live meanwhile.
    unloading_entity_chunks: std::sync::Mutex<FxHashMap<Vector2<i32>, u32>>,
    /// Set when the world starts to close: it does not tick, and no entity chunk goes live after
    /// the final save.
    pub(crate) closing: std::sync::atomic::AtomicBool,
    /// Set while the last snapshot of this world runs and after it: no player comes in.
    door_closed: std::sync::atomic::AtomicBool,
    /// The same for the entities. An entity holds it while it comes in.
    entities_refused: RwLock<bool>,
    /// The players that come into this world and are not in its list yet.
    arriving: std::sync::atomic::AtomicUsize,
    /// Entity ticking chunks (vanilla level 31 or lower): entities, random ticks, precipitation
    /// and thunder run here.
    pub active_chunks: RwLock<Arc<FxHashSet<Vector2<i32>>>>,
    /// Block ticking chunks (vanilla level 32 or lower): block entities and scheduled block and
    /// fluid ticks run here. It holds every entity ticking chunk.
    pub block_ticking_chunks: RwLock<Arc<FxHashSet<Vector2<i32>>>>,
    /// Scheduled and random tick buffers, reused every tick.
    tick_data: std::sync::Mutex<pumpkin_world::level::TickData>,
    pub(crate) navigation_change_sequence: std::sync::atomic::AtomicU64,
    /// Entities spawned by ticking entities, with their sequential order.
    tick_spawns: std::sync::Mutex<Vec<(u64, i32)>>,
    active_chunk_tracker: std::sync::Mutex<ActiveChunkTracker>,
    pub forced_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// The chunks with a `NeoForge` ticket that forces natural spawning (`TicketStorage
    /// .shouldForceNaturalSpawning`): a spawn candidate chunk in it spawns with no player near.
    /// Nothing writes it until the ticket controllers of `NeoForge` land in M5; tests write it.
    pub forced_natural_spawning_chunks: std::sync::Mutex<FxHashSet<Vector2<i32>>>,
    /// The number of thunder rolls (vanilla `ServerLevel.tickThunder` in a thunderstorm), one
    /// per spawning chunk in entity ticking range and tick. A test reads it, because one roll in
    /// 100000 strikes.
    pub thunder_rolls: std::sync::atomic::AtomicU64,
    /// Serializes the writes of `chunk_tickets.dat`, which share one temporary file.
    /// `GameTest` force leases, separate from persistent `/forceload` chunks.
    pub(crate) game_test_forced_chunks: std::sync::Mutex<FxHashMap<Vector2<i32>, usize>>,
    /// Mode changes temporarily replace the block entity, so the edits run one at a time.
    pub(crate) command_block_edits: serial_edits::SerialEdits,
    /// Block entities indexed by chunk, so ticking only visits the currently
    /// active chunks instead of scanning every loaded block entity each tick.
    pub block_entities:
        DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
    /// Subset of `block_entities` where `BlockEntity::is_ticking()` is true.
    ticking_block_entities:
        DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
    /// Moving blocks, for their tick order and collisions.
    pub(crate) moving_blocks: redstone::moving_blocks::MovingBlocks,
    pending_block_entity_migrations: crossbeam::queue::SegQueue<Vector2<i32>>,
    /// The block ticking chunks whose post-processing marks have not run. They do not tick. A
    /// change of the ticking sets updates it under the tracker lock. Only the chunk map is locked
    /// under it.
    pending_post_processing:
        std::sync::Mutex<FxHashMap<Vector2<i32>, post_processing::PendingMarks>>,
    /// Inactive passengers whose vehicle was destroyed. The next save of their chunk makes them
    /// records of their own.
    unread_entities: std::sync::Mutex<Vec<(Vector2<i32>, NbtCompound)>>,
    /// Persistent custom data for the world (matching Bukkit's `PersistentDataHolder`)
    pub custom_data: std::sync::Mutex<NbtCompound>,
    custom_data_error: Option<(std::io::ErrorKind, String)>,
    /// One save at a time, so that older plugin data never replaces a newer file.
    /// The plugin data changed since its last write. Set and taken under the lock of the data.
    custom_data_changed: std::sync::atomic::AtomicBool,
    /// Persistent custom data for block entities at specific positions
    pub custom_block_entity_data: DashMap<BlockPos, NbtCompound, FxBuildHasher>,
    /// Block entities that left the world on the chunk scheduler thread.
    unloaded_block_entities: std::sync::Mutex<Vec<Arc<dyn BlockEntity>>>,
    /// The saved block entities that `get_block_entity` is loading, with the loading thread.
    promoting_block_entities: (
        std::sync::Mutex<FxHashMap<BlockPos, std::thread::ThreadId>>,
        std::sync::Condvar,
    ),
    pub(crate) encoded_chunk_cache: DashMap<Vector2<i32>, crate::net::chunk_sender::EncodedChunk>,
    /// Entity tracker responsible for tracking entity visibility and sending delta/status packets to watchers.
    pub entity_tracker: entity_tracker::EntityTracker,
    /// The `NeoForge` data attachments of the level and of its block entities.
    pub attachments: crate::plugin::attachments::WorldAttachments,
}

#[derive(Clone, Copy)]
pub(crate) enum BlockBreakingProgress {
    Start { stage: i32, speed: f32 },
    Update { stage: i32, speed: Option<f32> },
    Stop,
}

impl PartialEq for World {
    fn eq(&self, other: &Self) -> bool {
        self.uuid == other.uuid
    }
}

impl Eq for World {}

/// A block that one write took out of the world, with its block entity. The callbacks of the
/// change run in [`World::on_block_state_set`].
pub(crate) struct BlockChange {
    previous: BlockStateId,
    outgoing_entity: Option<Arc<dyn BlockEntity>>,
}

/// The state before a removal, the state after it and the block entity that left the world.
type RemovedBlock = (BlockStateId, BlockStateId, Option<Arc<dyn BlockEntity>>);

impl BlockChange {
    /// The block entity of the replaced block. Its loot reads this one: the world has none.
    pub(crate) const fn block_entity(&self) -> Option<&Arc<dyn BlockEntity>> {
        self.outgoing_entity.as_ref()
    }
}

pub(crate) enum BlockEntityLookup {
    Unloaded,
    Loaded(Option<Arc<dyn BlockEntity>>),
}

impl World {
    const TAB_LIST_ADD_FLAGS: u8 = PlayerInfoFlags::ADD_PLAYER.bits()
        | PlayerInfoFlags::UPDATE_LISTED.bits()
        | PlayerInfoFlags::UPDATE_GAME_MODE.bits()
        | PlayerInfoFlags::UPDATE_LATENCY.bits()
        | PlayerInfoFlags::UPDATE_DISPLAY_NAME.bits()
        | PlayerInfoFlags::UPDATE_LIST_PRIORITY.bits()
        | PlayerInfoFlags::UPDATE_HAT.bits();

    #[must_use]
    pub fn is_flat(&self) -> bool {
        // Vanilla ServerLevel.isFlat uses the Overworld generator for every dimension.
        let overworld_id = Dimension::OVERWORLD.minecraft_name;
        if let Some(server) = self.server.upgrade()
            && let Some(overworld) = server
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == overworld_id)
        {
            return matches!(
                overworld.level.world_gen().as_ref(),
                WorldGenerator::Flat(_)
            );
        }
        if self.dimension.minecraft_name == overworld_id {
            return matches!(self.level.world_gen().as_ref(), WorldGenerator::Flat(_));
        }
        self.level_info
            .load()
            .world_gen_settings
            .dimensions
            .get(overworld_id)
            .is_some_and(|dimension| dimension.generator.generator_type == "minecraft:flat")
    }

    pub async fn get_block_state_id_async(&self, position: &BlockPos) -> BlockStateId {
        if !self.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }

        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level
            .get_or_fetch_chunk(chunk_coordinate, |chunk| {
                chunk
                    .section
                    .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
                    .unwrap_or(Block::AIR.default_state.id)
            })
            .await
    }

    pub async fn get_block_state_async(&self, position: &BlockPos) -> &'static BlockState {
        let id = self.get_block_state_id_async(position).await;
        BlockState::from_id(id)
    }

    pub async fn get_heightmap_height_async(
        &self,
        height_map: ChunkHeightmapType,
        x: i32,
        z: i32,
    ) -> i32 {
        let chunk_pos = Vector2::new(x >> 4, z >> 4);
        self.level
            .get_or_fetch_chunk(chunk_pos, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(height_map, x, z, self.min_y)
            })
            .await
    }

    #[must_use]
    pub fn load(
        level: Arc<Level>,
        level_info: Arc<ArcSwap<LevelData>>,
        dimension: Dimension,
        block_registry: Arc<BlockRegistry>,
        server: Weak<Server>,
    ) -> Self {
        // TODO
        let generation_settings = NoiseSettings::from_dimension(&dimension);
        let level_time = LevelTime::for_dimension(&dimension, &level_info.load());

        // POI regions are loaded from disk when queried.
        let folder = &level.level_folder;
        let portal_poi = portal::PortalPoiStorage::new(folder.poi_folder.clone())
            .with_heights(dimension.min_y, dimension.height);
        let min_y = dimension.min_y;
        let poi_chunk_receiver = level.chunk_listener.add_global_chunk_listener();
        let (custom_data, custom_data_error) = custom_data::load(&level);

        let scoreboard = server.upgrade().map_or_else(Arc::default, |server| {
            let _ = level.rt_handle.set(server.runtime.clone());
            server.scoreboard.clone()
        });

        let dimension_folder = &folder.dim_folder;
        let dragon_fight = dragon_fight::DragonFight::for_dimension(&level, &dimension);
        let forced_chunks: FxHashSet<_> =
            read_forced_chunks(dimension_folder).into_iter().collect();
        let raids = raid::Raids::from_save_data(read_raids(dimension_folder));
        // `load_forced_chunks` adds the tickets at the vanilla forced level once the world is
        // shared.

        Self {
            uuid: Uuid::new_v4(),
            level,
            level_info,
            players: ArcSwap::new(Arc::new(Vec::new())),
            players_in_credits: ArcSwap::new(Arc::new(Vec::new())),
            entities: ArcSwap::new(Arc::new(Vec::new())),
            entity_index: Arc::default(),
            island_schedule: std::sync::Mutex::default(),
            random: std::sync::Mutex::new(LegacyRand::from_seed(get_seed())),
            scoreboard,
            worldborder: std::sync::Mutex::new(Worldborder::new(
                0.0,
                0.0,
                5.999_996_8E7,
                0,
                5,
                300,
            )),
            level_time: std::sync::Mutex::new(level_time),
            dimension,
            weather: std::sync::Mutex::new(Weather::new()),
            sleep_status: std::sync::Mutex::new(sleep_status::SleepStatus::default()),
            block_registry,
            sea_level: generation_settings.sea_level,
            min_y,
            synced_block_event_queue: std::sync::Mutex::new(RingSet::default()),
            handling_tick: std::sync::atomic::AtomicBool::new(false),
            block_ticks_this_tick: std::sync::Mutex::default(),
            unsent_block_changes: std::sync::Mutex::new(FxHashMap::default()),
            block_change_buffer: std::sync::Mutex::new(Vec::new()),
            portal_poi: std::sync::Mutex::new(portal_poi),
            pending_portal_teleports: crossbeam::queue::SegQueue::new(),
            portal_tickets: std::sync::Mutex::default(),
            pending_mounts: crossbeam::queue::SegQueue::new(),
            poi_chunk_receiver: std::sync::Mutex::new(poi_chunk_receiver),
            wandering_trader_spawner: wandering_trader_spawner::WanderingTraderSpawner::default(),
            patrol_spawner: patrol_spawner::PatrolSpawner::default(),
            phantom_spawner: phantom_spawner::PhantomSpawner::default(),
            cat_spawner: cat_spawner::CatSpawner::default(),
            village_siege: village_siege::VillageSiege::default(),
            raids: std::sync::Mutex::new(raids),
            raids_tick_lock: std::sync::Mutex::new(()),
            own_saves: Arc::default(),
            unwritten_snapshots: std::sync::atomic::AtomicUsize::new(0),
            refused_entity_saves: std::sync::Mutex::default(),
            dragon_fight,
            spawn_state: ArcSwap::new(Arc::new(SpawnState::empty())),
            natural_spawn_chunk_cache: std::sync::Mutex::new(NaturalSpawnChunkCache::default()),
            full_entity_chunks: std::sync::Mutex::new(FxHashSet::default()),
            unloading_entity_chunks: std::sync::Mutex::new(FxHashMap::default()),
            closing: std::sync::atomic::AtomicBool::new(false),
            door_closed: std::sync::atomic::AtomicBool::new(false),
            entities_refused: RwLock::new(false),
            arriving: std::sync::atomic::AtomicUsize::new(0),
            active_chunks: RwLock::new(Arc::default()),
            block_ticking_chunks: RwLock::new(Arc::default()),
            tick_data: std::sync::Mutex::default(),
            navigation_change_sequence: std::sync::atomic::AtomicU64::new(0),
            tick_spawns: std::sync::Mutex::new(Vec::new()),
            active_chunk_tracker: std::sync::Mutex::new(ActiveChunkTracker::default()),
            forced_chunks: std::sync::Mutex::new(forced_chunks),
            forced_natural_spawning_chunks: std::sync::Mutex::new(FxHashSet::default()),
            thunder_rolls: std::sync::atomic::AtomicU64::new(0),
            game_test_forced_chunks: std::sync::Mutex::new(FxHashMap::default()),
            server,
            command_block_edits: serial_edits::SerialEdits::default(),
            block_entities: DashMap::default(),
            ticking_block_entities: DashMap::default(),
            moving_blocks: redstone::moving_blocks::MovingBlocks::default(),
            pending_block_entity_migrations: crossbeam::queue::SegQueue::new(),
            pending_post_processing: std::sync::Mutex::default(),
            unread_entities: std::sync::Mutex::default(),
            custom_data: std::sync::Mutex::new(custom_data),
            custom_data_error,
            custom_data_changed: std::sync::atomic::AtomicBool::new(false),
            custom_block_entity_data: DashMap::default(),
            unloaded_block_entities: std::sync::Mutex::default(),
            promoting_block_entities: Default::default(),
            encoded_chunk_cache: DashMap::new(),
            entity_tracker: entity_tracker::EntityTracker::new(),
            attachments: crate::plugin::attachments::WorldAttachments::default(),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "active chunk tracking combines players and force tickets"
    )]
    pub fn update_active_chunks(self: &Arc<Self>) {
        let sim_dist = self.server.upgrade().map_or(16, |s| {
            s.advanced_config.networking.java.simulation_distance.get()
        }) as i32;
        let players = self.players.load();
        let mut forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        self.collect_portal_chunks(&mut forced_chunks);
        forced_chunks.extend(
            self.game_test_forced_chunks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .copied(),
        );
        if let Some(fight) = &self.dragon_fight {
            let fight = fight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if fight.has_players() {
                forced_chunks.extend(fight.arena_chunks());
            }
        }
        // Lock order: the `pass` of the saves, then their `world_change`, then the data of an
        // entity chunk, then `raids_tick_lock`, then `raids`, then
        // `full_entity_chunks`, then `chunk_loading`, then the tracker, then the ticking sets.
        // The data lock also comes before `unloading_entity_chunks` and before `unread_entities`,
        // which comes before the inactive passengers of an entity and before the entries of
        // `file_rides`. `full_entity_chunks` stays
        // held until the full chunk watchers are updated, so concurrent updates apply their
        // snapshots in order. No site takes `full_entity_chunks` under `chunk_loading` or under
        // a player's `held_chunk_ticket`, and none takes the data of an entity chunk under
        // `full_entity_chunks`.
        // No event fires under `pass`, `world_change`, the data of an entity chunk,
        // `raids_tick_lock`, `raids` or `dragon_fight`: a handler can save, and the save takes them.
        let mut full_chunks = self
            .full_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let level_changes = loading.take_level_changes();
        let loading_level = |pos: Vector2<i32>| {
            loading
                .pos_level
                .get(&pos)
                .copied()
                .unwrap_or(ChunkLoading::MAX_LEVEL)
        };
        let mut tracker = self
            .active_chunk_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut active_chunks = self
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut block_ticking_chunks = self
            .block_ticking_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut newly_block_ticking = Vec::new();
        let mut migrations = Vec::new();
        let mut loaded_for_poi = FxHashSet::default();
        let mut current_players = FxHashSet::default();

        let spectators_generate_chunks =
            self.level_info.load().game_rules.spectators_generate_chunks;

        for player in players.iter() {
            if player.is_spectator() && !spectators_generate_chunks {
                continue;
            }
            let id = player.gameprofile.id;
            current_players.insert(id);
            let area = ActivePlayerArea {
                center: player.get_entity().chunk_pos.load(),
                simulation_distance: sim_dist,
            };
            // `make_mut` copies a set that a running tick still holds, so call it only on a change.
            if tracker.players.get(&id) != Some(&area) {
                tracker.update_player(
                    id,
                    area,
                    &mut TickingSets {
                        entity: Arc::make_mut(&mut active_chunks),
                        block: Arc::make_mut(&mut block_ticking_chunks),
                        newly_block_ticking: &mut newly_block_ticking,
                        loading_level: &loading_level,
                    },
                );
            }
        }
        let removed_players: Vec<_> = tracker
            .players
            .keys()
            .filter(|id| !current_players.contains(id))
            .copied()
            .collect();
        for id in removed_players {
            tracker.remove_player(
                id,
                &mut TickingSets {
                    entity: Arc::make_mut(&mut active_chunks),
                    block: Arc::make_mut(&mut block_ticking_chunks),
                    newly_block_ticking: &mut newly_block_ticking,
                    loading_level: &loading_level,
                },
            );
        }
        if !tracker.forced_chunks_equal(&forced_chunks) {
            tracker.sync_forced_chunks(
                &forced_chunks,
                &mut TickingSets {
                    entity: Arc::make_mut(&mut active_chunks),
                    block: Arc::make_mut(&mut block_ticking_chunks),
                    newly_block_ticking: &mut newly_block_ticking,
                    loading_level: &loading_level,
                },
            );
        }
        let ticking_changes: Vec<_> = level_changes
            .iter()
            .copied()
            .filter(|&(_, old, new)| ActiveChunkTracker::crosses_ticking_level(old, new))
            .collect();
        if !ticking_changes.is_empty() {
            tracker.update_levels(
                &ticking_changes,
                &mut TickingSets {
                    entity: Arc::make_mut(&mut active_chunks),
                    block: Arc::make_mut(&mut block_ticking_chunks),
                    newly_block_ticking: &mut newly_block_ticking,
                    loading_level: &loading_level,
                },
            );
        }

        for pos in newly_block_ticking {
            loaded_for_poi.insert(pos);
            if block_ticking_chunks.contains(&pos)
                && self.level.is_chunk_loaded(&pos)
                && tracker.loaded_block_ticking_chunks.insert(pos)
            {
                migrations.push(pos);
            }
        }
        let collect_changes = crate::plugin::level_events::listens_to_chunk_changes(self);
        let mut changes = Vec::new();
        let mut full_changed = FxHashSet::default();
        let mut loaded = FxHashSet::default();
        // A block ticking position can unload and reload between drains. Deduplicate only
        // within this pass so the replacement chunk gets its own migration.
        let mut migrated: FxHashSet<_> = migrations.iter().copied().collect();
        for change in self.level.loaded_chunk_changes() {
            match &change {
                pumpkin_world::level::LoadedChunkChange::Loaded(pos, _) => {
                    let pos = *pos;
                    full_changed.insert(pos);
                    loaded.insert(pos);
                    loaded_for_poi.insert(pos);
                    if block_ticking_chunks.contains(&pos) && self.level.is_chunk_loaded(&pos) {
                        tracker.loaded_block_ticking_chunks.insert(pos);
                        if migrated.insert(pos) {
                            migrations.push(pos);
                        }
                    }
                }
                pumpkin_world::level::LoadedChunkChange::Unloaded(pos) => {
                    let pos = *pos;
                    full_changed.insert(pos);
                    if !self.level.is_chunk_loaded(&pos) {
                        tracker.loaded_block_ticking_chunks.remove(&pos);
                    }
                }
            }
            if collect_changes {
                changes.push(change);
            }
        }
        let retried = self.update_pending_post_processing(
            &tracker.loaded_block_ticking_chunks,
            &migrations,
            &loaded,
        );
        let mut stored_block_entities = FxHashSet::default();
        let pending_marks = self.lock_pending_post_processing();
        while let Some(pos) = self.pending_block_entity_migrations.pop() {
            // The migration of a chunk with waiting marks takes these block entities too.
            if block_ticking_chunks.contains(&pos)
                && self.level.is_chunk_loaded(&pos)
                && !pending_marks.contains_key(&pos)
            {
                stored_block_entities.insert(pos);
            }
        }
        drop(pending_marks);
        drop(block_ticking_chunks);
        drop(active_chunks);
        drop(tracker);
        for &(pos, old, new) in &level_changes {
            if (old <= ChunkLoading::FULL_CHUNK_LEVEL) != (new <= ChunkLoading::FULL_CHUNK_LEVEL) {
                full_changed.insert(pos);
            }
        }
        let full_changes: Vec<_> = full_changed
            .into_iter()
            .map(|pos| {
                let full = loading_level(pos) <= ChunkLoading::FULL_CHUNK_LEVEL
                    && self.level.is_chunk_loaded(&pos);
                (pos, full)
            })
            .collect();
        // Plugin events fire below: a listener may change a ticket.
        drop(loading);
        #[cfg(test)]
        tests::active_chunks_window(self);
        let (unloaded_entities, loaded_entities) =
            self.update_full_chunk_watchers(&mut full_chunks, full_changes);
        drop(full_chunks);
        let spawnable_chunks = self.count_natural_spawn_chunks(
            players
                .iter()
                .filter(|player| spectators_generate_chunks || !player.is_spectator())
                .map(|player| (player.get_entity().chunk_pos.load(), player.is_spectator())),
        );
        for &pos in &loaded_for_poi {
            self.index_test_instance_pois(pos);
            self.restore_moving_blocks(pos);
        }
        for pos in &migrations {
            let Some((scheduled, unchecked)) = self.level.read_chunk_sync(pos, |chunk| {
                crate::block::entities::creaking_heart::recover_generated_hearts(chunk)
            }) else {
                continue;
            };
            if scheduled {
                self.level.track_scheduled_chunk(*pos);
            }
            // A chunk can unload after the scheduler drained its check but before dispatch.
            for heart in unchecked {
                crate::block::blocks::creaking_heart::CreakingHeartBlock::restore_support_check(
                    self, heart,
                );
            }
        }
        for pos in migrations.into_iter().chain(retried) {
            // Vanilla `LevelChunk.postProcessGeneration` runs the marks, then creates the
            // pending block entities.
            if self.post_process_generation(pos) {
                self.migrate_pending_block_entities(pos);
            }
        }
        for pos in stored_block_entities {
            self.migrate_pending_block_entities(pos);
        }
        if !changes.is_empty() {
            crate::plugin::level_events::chunk_changes(self, &changes);
        }
        self.update_full_chunk_entities(unloaded_entities, loaded_entities);

        let full_entity_chunks = self
            .full_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let spawn_state = SpawnState::new(spawnable_chunks, &self.entities, self, |pos| {
            full_entity_chunks.contains(&pos)
        });
        drop(full_entity_chunks);
        self.spawn_state.store(Arc::new(spawn_state));
    }

    fn process_poi_chunks(&self) {
        let mut chunks = Vec::new();
        if let Ok(receiver) = self.poi_chunk_receiver.try_lock() {
            for _ in 0..poi_scan::MAX_CHUNKS_PER_TICK {
                let Ok((_, chunk)) = receiver.try_recv() else {
                    break;
                };
                if let Some(chunk) = chunk.upgrade() {
                    chunks.push(chunk);
                }
            }
        }
        if chunks.is_empty() {
            return;
        }
        let mut storage = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for chunk in chunks {
            poi_scan::scan_chunk(&mut storage, &chunk);
        }
    }

    /// Vanilla `ChunkMap.collectSpawningChunks`: the spawn candidate chunks that are loaded at the
    /// block ticking level and have a non-spectator player within 128 blocks or a `NeoForge`
    /// ticket that forces natural spawning. Natural spawning, inhabited time and thunder run in
    /// these chunks. Each chunk comes with [`Self::can_position_tick`].
    pub fn collect_spawning_chunks(&self) -> Vec<(Vector2<i32>, Arc<ChunkData>, bool)> {
        let players: Vec<_> = self
            .players
            .load()
            .iter()
            .filter(|player| !player.is_spectator())
            .map(|player| {
                let entity = player.get_entity();
                (entity.chunk_pos.load(), entity.pos.load())
            })
            .collect();
        let player_positions: Vec<_> = players.iter().map(|&(_, pos)| pos).collect();
        let mut player_chunks: Vec<_> = players.iter().map(|&(chunk, _)| chunk).collect();
        player_chunks.sort_unstable_by_key(|pos| (pos.x, pos.y));
        player_chunks.dedup();
        let forced = self
            .forced_natural_spawning_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cache = self
            .natural_spawn_chunk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Vanilla `DistanceManager.hasPlayersNearby` gives the same answer as the scan of
        // `anyPlayerCloseEnoughForSpawningInternal` outside the ring from 6 to 8 chunks. The
        // distances come from the player chunks of the last `update_active_chunks`: after a move
        // since then, every candidate takes the scan.
        let cached_chunks: Vec<_> = cache
            .player_chunks
            .iter()
            .filter(|&&(_, is_spectator)| !is_spectator)
            .map(|&(pos, _)| pos)
            .collect();
        let distances_hold = cached_chunks == player_chunks;
        let mut candidates: Vec<_> = cache
            .chunks
            .iter()
            .filter(|&&(pos, distance)| {
                (distances_hold
                    && distance <= natural_spawner::INSCRIBED_SQUARE_SPAWN_DISTANCE_CHUNK)
                    || forced.contains(&pos)
                    || (distance <= natural_spawner::SPAWN_DISTANCE_CHUNK
                        && player_positions.iter().any(|player| {
                            natural_spawner::is_close_enough_for_spawning(pos, player)
                        }))
            })
            .map(|&(pos, _)| (pos, false))
            .collect();
        drop(cache);
        drop(forced);
        // Vanilla `ChunkHolder.getTickingChunk`: the loading level is block ticking, one below
        // FULL.
        let loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        candidates.retain_mut(|(pos, can_position_tick)| {
            let Some(&level) = loading.pos_level.get(pos) else {
                return false;
            };
            *can_position_tick = is_entity_ticking_level(level);
            level < ChunkLoading::FULL_CHUNK_LEVEL
        });
        drop(loading);
        // The ticking chunk of vanilla exists only after `postProcessGeneration`.
        let pending = self.lock_pending_post_processing();
        candidates.retain(|(pos, _)| !pending.contains_key(pos));
        drop(pending);
        candidates
            .into_iter()
            .filter_map(|(pos, can_position_tick)| {
                self.level
                    .read_chunk_sync(&pos, std::clone::Clone::clone)
                    .map(|chunk| (pos, chunk, can_position_tick))
            })
            .collect()
    }

    /// `player_chunks` gives the chunk of each player that loads chunks and whether it is a
    /// spectator.
    fn count_natural_spawn_chunks(
        &self,
        player_chunks: impl Iterator<Item = (Vector2<i32>, bool)>,
    ) -> i32 {
        self.natural_spawn_chunk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count(player_chunks.collect())
    }

    pub fn get_lighting_config(&self) -> LightingEngineConfig {
        self.server
            .upgrade()
            .map(|s| s.advanced_config.world.lighting)
            .unwrap_or_default()
    }

    /// Get the world folder name (e.g., `world`, `world_nether`, `world_the_end`).
    /// Falls back to "world" if the name cannot be determined.
    pub fn get_world_name(&self) -> &str {
        self.level
            .level_folder
            .root_folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("world")
    }

    /// Returns the configured shared world spawn block position and rotation.
    #[must_use]
    pub fn get_spawn_location(&self) -> (BlockPos, f32, f32) {
        let level_info = self.level_info.load();
        (
            BlockPos::new(level_info.spawn_x, level_info.spawn_y, level_info.spawn_z),
            level_info.spawn_yaw,
            level_info.spawn_pitch,
        )
    }

    #[must_use]
    pub fn is_in_spawn_protection(&self, player: &Player, position: &BlockPos) -> bool {
        let level_info = self.level_info.load();
        if level_info.spawn_dimension != self.dimension.minecraft_name {
            return false;
        }

        if player.permission_lvl.load() == pumpkin_util::permission::PermissionLvl::Four {
            return false;
        }

        let Some(server) = self.server.upgrade() else {
            return false;
        };

        let radius = server.basic_config.spawn_protection;
        if radius == 0 {
            return false;
        }

        let radius = i32::try_from(radius).unwrap_or(i32::MAX);
        let dx = (level_info.spawn_x - position.0.x).abs();
        let dz = (level_info.spawn_z - position.0.z).abs();

        dx <= radius && dz <= radius
    }

    /// Forces or unforces a chunk and holds or releases its chunk ticket. Returns whether the
    /// set changed. The caller runs `update_active_chunks` after a batch of changes.
    ///
    /// The set guard stays held while the ticket changes, so two changes of one chunk cannot
    /// leave a ticket that the set does not list.
    pub fn set_chunk_forced(&self, pos: Vector2<i32>, forced: bool) -> bool {
        let mut forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let changed = if forced {
            forced_chunks.insert(pos)
        } else {
            forced_chunks.remove(&pos)
        };
        if changed {
            let mut loading = self
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if forced {
                loading.add_forced_chunk_ticket(pos);
            } else {
                loading.remove_forced_chunk_ticket(pos);
            }
            loading.send_change();
        }
        changed
    }

    /// Holds a chunk ticket for each chunk that the save of the world lists as forced.
    pub fn load_forced_chunks(&self) {
        let forced: Vec<_> = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        if forced.is_empty() {
            return;
        }
        let mut loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in forced {
            loading.add_forced_chunk_ticket(pos);
        }
        loading.send_change();
    }

    /// Copies the changed chunks for their write, with the ones that unloaded since the last save.
    pub(crate) fn copy_terrain(&self, parallel: bool) -> pumpkin_world::level::QueuedTerrain {
        let loaded = self.level.loaded_chunks.iter();
        let chunks: Vec<_> = loaded.map(|chunk| chunk.value().clone()).collect();
        self.level.queue_terrain(&chunks, parallel)
    }

    /// The chunks whose entities leave the world now: a write into the chunk still waits.
    fn entity_chunks_in_unload(&self) -> Vec<Vector2<i32>> {
        self.unloading_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect()
    }

    /// Lets a player come into this world. The world stays in the server while the result lives:
    /// drop it when the player is in the list of players. `None` when the world leaves the server.
    pub(crate) fn admit(&self) -> Option<Arrival<'_>> {
        // The unload closes the door before it looks at the arrivals, so one of both sees the other.
        self.arriving.fetch_add(1, Ordering::SeqCst);
        let arrival = Arrival(self);
        (!self.door_closed.load(Ordering::SeqCst)).then_some(arrival)
    }

    /// The copies of the files of the world that hold no chunk and no entity, and that
    /// [`Self::capture_dimension_data`] does not take.
    pub(crate) fn copy_files(self: &Arc<Self>) -> Vec<snapshot::SaveJob> {
        use snapshot::copied;

        let mut jobs = vec![
            copied("the forced chunks", || self.copy_forced_chunks()),
            copied("the plugin data", || self.copy_custom_data()),
        ];
        // The code of a mod writes the values.
        jobs.push(copied("the level attachments", || {
            crate::plugin::attachments::save_level(self).unwrap_or_else(|| Box::new(|| Ok(())))
        }));
        jobs.push(copied("the points of interest", || {
            let world = self.clone();
            let write = portal::PortalPoiStorage::copy_changed(&self.portal_poi);
            Box::new(move || {
                write(&world.portal_poi).map_err(|err| format!("The points of interest: {err}"))
            })
        }));
        jobs
    }

    /// The forced chunks go to `chunk_tickets.dat`.
    fn copy_forced_chunks(&self) -> snapshot::SaveJob {
        let forced = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let folder = self.level.level_folder.dim_folder.clone();
        Box::new(move || {
            pumpkin_world::world_info::data_files::write_forced_chunks(&folder, forced)
                .map_err(|err| format!("The forced chunks: {err}"))
        })
    }

    pub async fn shutdown(self: &Arc<Self>) -> Result<(), String> {
        let result = self.save_for_shutdown().await;
        // The storage closes also after a failed save: no entity chunk goes live now.
        self.closing.store(true, Ordering::Release);
        self.close_storage().await;
        result
    }

    pub(crate) async fn save_for_shutdown(self: &Arc<Self>) -> Result<(), String> {
        self.prepare_to_close().await;
        // A disabled fight has no state to flush. Preserve its unreadable file on unload.
        let request = snapshot::Request::of_world(self);
        let saves = self.saves();
        let outcome = saves.save(request, snapshot::Wait::ForTick).await;
        let result = outcome.world(self);
        if result.is_err() {
            // A failed save stops a live unload, and the world stays usable.
            self.stay_open();
        }
        result
    }

    /// The last save of a world that the server unloads: nothing ticks the world after its
    /// snapshot. After an error the world ticks on.
    pub(crate) async fn save_and_leave(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<(), String> {
        // The unloads of the level wait for the tick, and the tick can wait for a handler that waits
        // for this close.
        let ready = tokio::time::timeout(CLOSE_LIMIT, self.prepare_to_close()).await;
        let result = match ready {
            Ok(()) => self.saves().close_world(server, self).await,
            Err(_) => Err(snapshot::IN_TICK.to_owned()),
        };
        if result.is_err() {
            self.stay_open();
        }
        result
    }

    fn stay_open(self: &Arc<Self>) {
        self.closing.store(false, Ordering::Release);
        self.level.stay_open();
        // No entity chunk went live since the start of the close.
        let live: FxHashSet<_> = self
            .level
            .live_entity_chunk_positions()
            .into_iter()
            .collect();
        let dormant = self
            .full_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|pos| !live.contains(pos))
            .copied()
            .collect();
        self.update_full_chunk_entities(Vec::new(), dormant);
    }

    /// Lets the entity loaders and the unloaders of the level finish. No later tick ticks the world,
    /// and no entity chunk goes live from now on: the next save, at the end of a tick, is the last
    /// one.
    pub(crate) async fn prepare_to_close(&self) {
        self.closing.store(true, Ordering::Release);
        self.level.wait_for_tasks().await;
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    /// Ends the chunk system, which writes what changed after the last snapshot, and the chunks that
    /// are not full.
    pub(crate) async fn close_storage(&self) {
        self.level.shutdown().await;
    }

    // Java's radius 3 portal ticket keeps the central 3x3 entity-ticking for 300 ticks.
    const PORTAL_TICKET_TIMEOUT: i64 = 300;
    const PORTAL_TICKET_LEVEL: i8 =
        pumpkin_world::chunk_system::ChunkLoading::get_level_from_simulation_distance(1);

    pub(crate) fn place_portal_ticket(&self, pos: BlockPos) {
        let center = pos.chunk_position();
        let expires = self
            .get_world_age()
            .saturating_add(Self::PORTAL_TICKET_TIMEOUT);
        let mut tickets = self
            .portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if tickets.insert(center, expires).is_none() {
            let mut loading = self
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            loading.add_ticket(center, Self::PORTAL_TICKET_LEVEL);
            loading.send_change();
        }
    }

    fn portal_chunks(center: Vector2<i32>) -> impl Iterator<Item = Vector2<i32>> {
        pumpkin_data::chunk_view_lut::get_chebyshev_square(1)
            .iter()
            .map(move |&(x, z)| center.add_raw(i32::from(x), i32::from(z)))
    }

    fn collect_portal_chunks(&self, active: &mut FxHashSet<Vector2<i32>>) {
        let now = self.get_world_age();
        self.portal_tickets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|center, expires| {
                if now >= *expires {
                    let mut loading = self
                        .level
                        .chunk_loading
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    loading.remove_ticket(*center, Self::PORTAL_TICKET_LEVEL);
                    loading.send_change();
                    return false;
                }
                active.extend(Self::portal_chunks(*center));
                true
            });
    }

    pub(crate) fn queue_portal_teleport(
        &self,
        entity_id: i32,
        cause: TeleportCause,
        transition: portal::PortalDestination,
    ) {
        self.pending_portal_teleports.push(PendingPortalTeleport {
            entity_id,
            cause,
            transition,
        });
    }

    pub(crate) fn queue_pending_mount(&self, vehicle_id: i32, player_uuid: Uuid) {
        self.pending_mounts.push((vehicle_id, player_uuid));
    }

    fn drain_pending_portal_teleports(self: &Arc<Self>) {
        while let Some(pending) = self.pending_portal_teleports.pop() {
            let Some(entity_arc) = self.get_entity_by_id(pending.entity_id) else {
                continue;
            };
            let transition = match pending.transition {
                portal::PortalDestination::Ready(transition) => transition,
                portal::PortalDestination::Gateway(request, exit) => {
                    let entity = entity_arc.get_entity();
                    let accepted = entity
                        .portal_manager
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take_if(|portal| {
                            portal
                                .gateway_request
                                .as_ref()
                                .is_some_and(|active| Arc::ptr_eq(active, &request))
                        });
                    if accepted.is_none() {
                        continue;
                    }
                    if !entity_arc.can_use_portal() {
                        continue;
                    }
                    let Some(position) = exit.and_then(|prepared| prepared.resolve(self)) else {
                        continue;
                    };
                    let angle = (entity.entity_type == &EntityType::ENDER_PEARL).then_some(0.0);
                    portal::TeleportTransition::absolute(self.clone(), position, angle, angle)
                }
            };
            Entity::complete_portal_teleport(self, &entity_arc, pending.cause, transition);
        }
        while let Some((vehicle_id, player_uuid)) = self.pending_mounts.pop() {
            let Some(vehicle) = self.get_entity_by_id(vehicle_id) else {
                continue;
            };
            let Some(player) = self.get_player_by_uuid(player_uuid) else {
                continue;
            };
            if vehicle.get_entity().is_removed()
                || player.get_entity().is_removed()
                || player.get_entity().has_vehicle()
                || !Arc::ptr_eq(&vehicle.get_entity().world.load(), self)
                || !Arc::ptr_eq(&player.get_entity().world.load(), self)
            {
                continue;
            }
            let player_entity: Arc<dyn EntityBase> = player;
            // `Entity.teleport` remounts with `startRiding(vehicle, true, false)`.
            vehicle.get_entity().add_passenger_with_force(
                vehicle.clone(),
                player_entity,
                true,
                false,
            );
        }
    }

    /// Writes the records of a snapshot into the saved data of their chunks. A chunk that was live
    /// at the snapshot is rebuilt from scratch, also when no record is left. A chunk that never
    /// went live keeps its saved records, and only the records of the last save are rebuilt.
    /// Returns the chunks whose stored entities do not load: nothing is written there, so the
    /// caller keeps their entities.
    async fn save_entities_by_chunk(
        self: &Arc<Self>,
        chunks: EntityChunkRecords,
        unread: &mut ironpumpkin::UnreadEntities,
        unloading: bool,
    ) -> Vec<Vector2<i32>> {
        let mut refused = Vec::new();
        for (pos, (was_live, records)) in chunks {
            let has_unread = unread.is_in(pos);
            loop {
                let chunk = if records.is_empty() && !has_unread {
                    let Some(chunk) = self.level.get_entity_chunk_sync(&pos) else {
                        break;
                    };
                    chunk
                } else if let Some(chunk) = self.level.load_entity_chunk(pos).await {
                    self.refused_entity_saves().remove(&pos);
                    chunk
                } else {
                    if self.refused_entity_saves().insert(pos) {
                        error!(
                            "The stored entities of chunk ({}, {}) in {} do not load. The {} live entities there stay in the world, and are saved once they do",
                            pos.x,
                            pos.y,
                            self.get_world_name(),
                            records.len()
                        );
                    }
                    refused.push(pos);
                    break;
                };
                #[cfg(test)]
                tests::save_window(&chunk).await;
                let mut data = chunk
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                // The cleanup evicts a chunk under this lock and nothing writes it after: get
                // the chunk again, from the cache or from the disk it was written to.
                if chunk.evicted.load(Relaxed) {
                    continue;
                }
                if unloading {
                    // An activation that fires its events now must not make the entities live.
                    chunk.activation.store(0, Ordering::Release);
                }
                let live = chunk.live.load(Relaxed);
                // Activation during the snapshot can publish entities absent from this list.
                let rebuild = live && was_live;
                if !rebuild && records.is_empty() && !has_unread && !chunk.has_snapshot() {
                    break;
                }
                chunk.take_snapshot(&mut data);
                if !live && !unloading {
                    chunk.mark_snapshot(records.iter().filter_map(|nbt| nbt.get_uuid("UUID")));
                }
                merge_entity_records(&mut data, rebuild, records);
                // After the snapshot marks: no live entity stands for these records.
                self.add_unread_records(pos, unread.take(pos), live && !unloading, &mut data);
                // Vanilla `EntityStorage.storeEntities` writes an empty chunk only once.
                if !data.is_empty() || !chunk.stored.is_empty() {
                    chunk.mark_dirty(true);
                }
                if unloading {
                    // The records are now authoritative, even while the chunk stays cached for
                    // I/O.
                    chunk.live.store(false, Ordering::Release);
                    self.level.queue_entity_tick_update(pos);
                }
                break;
            }
        }
        refused
    }

    fn refused_entity_saves(&self) -> std::sync::MutexGuard<'_, FxHashSet<Vector2<i32>>> {
        self.refused_entity_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn attach_level_hooks(self: &Arc<Self>) {
        let hook = Arc::downgrade(self) as Weak<dyn ChunkSaveHook>;
        self.level.chunk_save_hook.store(Arc::new(Some(hook)));
    }

    /// The saved form of `block_entity`, as the chunk writer stores it: vanilla
    /// `saveWithFullMetadata`, with the mod attachments.
    fn serialize_block_entity_nbt(&self, block_entity: &Arc<dyn BlockEntity>) -> NbtCompound {
        // Clear dirty before reading live state so a concurrent mutation isn't lost.
        block_entity.clear_dirty();
        let mut nbt = NbtCompound::new();
        block_entity.write_internal(&mut nbt);
        if let Some(custom_data) = self
            .custom_block_entity_data
            .get(&block_entity.get_position())
            && !custom_data.is_empty()
        {
            nbt.put_compound("PumpkinCustomData", custom_data.clone());
        }
        crate::plugin::attachments::write_block_entity(self, block_entity, &mut nbt);
        nbt
    }

    /// Returns whether the chunk has new data. The caller marks the chunk then, or saves it.
    fn write_block_entities_to_chunk(
        &self,
        chunk: &ChunkData,
        block_entities: &[impl std::borrow::Borrow<Arc<dyn BlockEntity>>],
    ) -> bool {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        loop {
            let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
            let mut serialized: Vec<_> = block_entities
                .iter()
                .map(|entity| {
                    let entity = entity.borrow();
                    (
                        entity.get_position(),
                        entity.as_ref(),
                        self.serialize_block_entity_nbt(entity),
                    )
                })
                .collect();
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // NBT takes live entity locks. Retry outside the pending map lock if another
            // writer published a snapshot while we were reading the live state.
            if chunk.block_entity_snapshot_revision.load(Ordering::Relaxed) != revision {
                continue;
            }
            let Some(live) = self.block_entities.get(&chunk_pos) else {
                return false;
            };
            serialized.retain(|(pos, entity, _)| {
                live.get(pos)
                    .is_some_and(|current| std::ptr::addr_eq(current.as_ref(), *entity))
            });
            if serialized.is_empty() {
                return false;
            }
            pending.extend(serialized.into_iter().map(|(pos, _, nbt)| (pos, nbt)));
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            return true;
        }
    }

    /// Writes the live block entities of `chunk` into it. With `remove_from_world` it also takes
    /// them out of the world and returns them: the caller owes each one its `set_removed`.
    #[must_use]
    fn sync_block_entities_to_chunk(
        &self,
        chunk: &ChunkData,
        remove_from_world: bool,
    ) -> Vec<Arc<dyn BlockEntity>> {
        let (removed, written) =
            self.collect_block_entities(chunk, remove_from_world, chunk.is_dirty());
        if written {
            chunk.mark_dirty(true);
        }
        removed
    }

    /// [`Self::sync_block_entities_to_chunk`] without the dirty mark: the second result is whether
    /// it wrote one. `changed` is whether the chunk had the mark, which is all that a changed
    /// attachment leaves.
    fn collect_block_entities(
        &self,
        chunk: &ChunkData,
        remove_from_world: bool,
        changed: bool,
    ) -> (Vec<Arc<dyn BlockEntity>>, bool) {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let mut block_entities: Vec<Arc<dyn BlockEntity>> = {
            let Some(chunk_block_entities) = self.block_entities.get(&chunk_pos) else {
                return (Vec::new(), false);
            };
            chunk_block_entities.values().cloned().collect()
        };
        if block_entities.is_empty() {
            return (Vec::new(), false);
        }

        let needs_sync = changed || {
            let pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            block_entities.iter().any(|be| {
                let pos = be.get_position();
                pending.get(&pos).is_none_or(|saved| {
                    be.has_unsaved_changes(saved) || {
                        let saved_custom_data = saved
                            .get_compound("PumpkinCustomData")
                            .or_else(|| saved.get_compound("BukkitValues"))
                            .filter(|data| !data.is_empty());
                        let custom_data = self.custom_block_entity_data.get(&pos);
                        custom_data.as_deref().filter(|data| !data.is_empty()) != saved_custom_data
                    }
                })
            })
        };
        let written = needs_sync && self.write_block_entities_to_chunk(chunk, &block_entities);
        if remove_from_world {
            if let Some(mut live) = self.block_entities.get_mut(&chunk_pos) {
                // A clean unload also makes saved listeners eligible for promotion again.
                chunk
                    .block_entity_snapshot_revision
                    .fetch_add(1, Ordering::Release);
                block_entities.retain(|entity| {
                    let pos = entity.get_position();
                    if !live
                        .get(&pos)
                        .is_some_and(|current| Arc::ptr_eq(current, entity))
                    {
                        return false;
                    }
                    live.remove(&pos);
                    if entity.is_ticking() {
                        self.untrack_ticking_block_entity(chunk_pos, &pos);
                    }
                    true
                });
            } else {
                block_entities.clear();
            }
            self.block_entities
                .remove_if(&chunk_pos, |_, entities| entities.is_empty());
            return (block_entities, written);
        }
        (Vec::new(), written)
    }

    /// Calls `set_removed` of the block entities that the chunk scheduler unloaded.
    fn finish_unloaded_block_entities(&self) {
        let removed = std::mem::take(
            &mut *self
                .unloaded_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for entity in removed {
            entity.set_removed(self);
        }
    }

    /// Broadcasts an entity status update / event to all players tracking the specified entity,
    /// and to the entity itself if it is a player.
    /// Matching Vanilla's `ServerLevel.broadcastEntityEvent(entity, event)`.
    pub fn broadcast_entity_event(
        &self,
        entity: &Entity,
        java_status: EntityStatus,
        bedrock_status: ActorEventID,
    ) {
        let je_packet = CEntityStatus::new(entity.entity_id, java_status as i8);
        if bedrock_status == ActorEventID::None {
            self.send_to_tracking_players_and_self(entity, &je_packet);
        } else {
            let be_packet = SActorEvent {
                target_runtime_id: VarULong(entity.entity_id as u64),
                event_id: bedrock_status,
                data: VarInt(0),
                fire_at_position: None,
            };
            self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
        }
    }

    /// Broadcasts a damage event to all players tracking the specified entity,
    /// and to the entity itself if it is a player.
    /// Matching Vanilla's `ServerLevel.broadcastDamageEvent(entity, source)`.
    pub fn broadcast_damage_event(
        &self,
        entity: &Entity,
        damage_type_id: i32,
        source_entity_id: Option<i32>,
        cause_entity_id: Option<i32>,
        position: Option<Vector3<f64>>,
    ) {
        let je_packet = CDamageEvent::new(
            entity.entity_id.into(),
            damage_type_id.into(),
            cause_entity_id.map(Into::into),
            source_entity_id.map(Into::into),
            position,
        );
        self.send_to_tracking_players_and_self(entity, &je_packet);
    }

    /// Sends an entity status update to all players tracking the specified entity.
    pub fn send_entity_status(
        &self,
        entity: &Entity,
        java_status: EntityStatus,
        bedrock_status: ActorEventID,
    ) {
        self.broadcast_entity_event(entity, java_status, bedrock_status);
    }

    pub fn send_remove_mob_effect(&self, entity: &Entity, effect_type: &'static StatusEffect) {
        let je_packet =
            CRemoveMobEffect::new(entity.entity_id.into(), VarInt(i32::from(effect_type.id)));

        if dynamic_registries::is_custom_mob_effect(effect_type) {
            // Bedrock has no mod effects.
            self.send_to_tracking_players_and_self(entity, &je_packet);
            return;
        }
        let be_packet = pumpkin_protocol::bedrock::client::CMobEffect {
            target_runtime_id: VarULong(entity.entity_id as u64),
            event_id: pumpkin_protocol::bedrock::client::CMobEffect::EVENT_REMOVE,
            effect_id: VarInt(effect_type.to_bedrock_id()),
            effect_amplifier: VarInt(0),
            show_particles: false,
            effect_duration_ticks: VarInt(0),
            tick: VarULong(0),
            ambient: false,
        };
        self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
    }

    // TODO: unused; use `effect::effect_update_packets` or remove it.
    pub fn send_add_mob_effect(&self, entity: &Entity, effect: &pumpkin_data::potion::Effect) {
        let mut flags: i8 = 0;
        if effect.ambient {
            flags |= 0x01;
        }
        if effect.show_particles {
            flags |= 0x02;
        }
        if effect.show_icon {
            flags |= 0x04;
        }

        let je_packet = CUpdateMobEffect::new(
            VarInt(entity.entity_id),
            VarInt(i32::from(effect.effect_type.id)),
            VarInt(i32::from(effect.amplifier)),
            VarInt(effect.duration),
            flags,
        );

        if dynamic_registries::is_custom_mob_effect(effect.effect_type) {
            // Bedrock has no mod effects.
            self.send_to_tracking_players_and_self(entity, &je_packet);
            return;
        }
        let be_packet = pumpkin_protocol::bedrock::client::CMobEffect {
            target_runtime_id: VarULong(entity.entity_id as u64),
            event_id: pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD,
            effect_id: VarInt(effect.effect_type.to_bedrock_id()),
            effect_amplifier: VarInt(i32::from(effect.amplifier)),
            show_particles: effect.show_particles,
            effect_duration_ticks: VarInt(effect.duration),
            tick: VarULong(0),
            ambient: effect.ambient,
        };

        self.send_to_tracking_players_and_self_editioned(entity, &je_packet, &be_packet);
    }

    pub fn send_to_tracking_players<P: ClientPacket + Sync>(&self, entity: &Entity, packet: &P) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players(packet, self);
        }
    }

    pub fn send_to_tracking_players_bedrock<P: BClientPacket + Sync>(
        &self,
        entity: &Entity,
        packet: &P,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_bedrock(packet, self);
        }
    }

    pub fn send_to_tracking_players_editioned<J: ClientPacket + Sync, B: BClientPacket + Sync>(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_editioned(je_packet, be_packet, self);
        }
    }

    pub fn send_to_tracking_players_and_self<P: ClientPacket + Sync>(
        &self,
        entity: &Entity,
        packet: &P,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_and_self(packet, self);
        }
    }

    pub fn send_to_tracking_players_and_self_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
    >(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_and_self_editioned(je_packet, be_packet, self);
        } else if let Some(player) = self.get_player_by_id(entity.entity_id) {
            player.try_enqueue_packet_editioned(je_packet, be_packet);
        }
    }

    pub fn send_to_tracking_players_filtered<P: ClientPacket + Sync, F: Fn(&Player) -> bool>(
        &self,
        entity: &Entity,
        packet: &P,
        filter: F,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_filtered(packet, self, filter);
        }
    }

    pub fn send_to_tracking_players_filtered_editioned<
        J: ClientPacket + Sync,
        B: BClientPacket + Sync,
        F: Fn(&Player) -> bool,
    >(
        &self,
        entity: &Entity,
        je_packet: &J,
        be_packet: &B,
        filter: F,
    ) {
        if let Some(tracked) = self.entity_tracker.get_tracked_entity(entity.entity_id) {
            tracked.send_to_tracking_players_filtered_editioned(je_packet, be_packet, self, filter);
        }
    }

    #[must_use]
    pub fn is_tracked_by_any_player(&self, entity: &Entity) -> bool {
        self.entity_tracker
            .is_tracked_by_any_player(entity.entity_id)
    }

    pub fn set_difficulty(&self, difficulty: Difficulty) {
        self.level_info.rcu(|current_info| {
            let mut new_info = (**current_info).clone();
            new_info.difficulty = difficulty;
            new_info
        });
    }

    pub fn get_game_rule(&self, rule: &GameRule) -> GameRuleValue<i64, bool> {
        let level_info = self.level_info.load();
        match level_info.game_rules.get(rule) {
            GameRuleValue::Int(v) => GameRuleValue::Int(*v),
            GameRuleValue::Bool(v) => GameRuleValue::Bool(*v),
        }
    }

    /// Vanilla `GameRules.set`. Returns whether `value` was applied.
    pub fn set_game_rule(&self, rule: &GameRule, value: GameRuleValue<i64, bool>) -> bool {
        let current_info = self.level_info.load();
        if !current_info.is_game_rule_enabled(rule) {
            warn!("Tried to set invalid game rule '{rule}' to value '{value}'");
            return false;
        }
        let mut new_info = (**current_info).clone();
        match (new_info.game_rules.get_mut(rule), value) {
            (GameRuleValue::Int(target), GameRuleValue::Int(val)) => {
                if rule
                    .int_bounds()
                    .is_some_and(|(min, max)| !(i64::from(min)..=i64::from(max)).contains(&val))
                {
                    warn!("Game rule {rule} value {val} is out of range");
                    return false;
                }
                *target = val;
            }
            (GameRuleValue::Bool(target), GameRuleValue::Bool(val)) => {
                *target = val;
            }
            _ => return false,
        }
        self.level_info.store(Arc::new(new_info));
        if let Some(server) = self.server.upgrade() {
            crate::plugin::level_events::game_rule_changed(&server, rule, Some(self), || {
                self.get_game_rule(rule)
            });
            if *rule == GameRule::SpectatorsGenerateChunks {
                chunker::update_spectator_tickets(&server);
            }
        }
        if *rule == GameRule::AdvanceTime {
            let level_time = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            level_time.send_time(self);
        }
        true
    }

    /// Returns true from the end of packet handling through block events,
    /// matching vanilla `ServerLevel.isHandlingTick`.
    #[must_use]
    pub fn is_handling_tick(&self) -> bool {
        self.handling_tick.load(Ordering::Relaxed)
    }

    pub fn add_synced_block_event(&self, pos: BlockPos, block: &Block, r#type: u8, data: u8) {
        self.synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(BlockEvent {
                pos,
                block: block.id,
                r#type,
                data,
            });
    }

    /// Vanilla `ServerLevel.runBlockEvents`.
    pub fn flush_synced_block_events(self: &Arc<Self>) {
        let block_ticking_chunks = self
            .block_ticking_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut to_reschedule = Vec::new();
        // Events queued by an event run in this same pass. The lock is only held to pop, so
        // handlers can queue new events.
        loop {
            let Some(event) = self
                .synced_block_event_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .pop_front()
            else {
                break;
            };
            let chunk_pos = event.pos.chunk_position();
            // Vanilla `shouldTickBlocksAt`: the same range as scheduled ticks.
            if !block_ticking_chunks.contains(&chunk_pos) || !self.level.is_chunk_loaded(&chunk_pos)
            {
                to_reschedule.push(event);
                continue;
            }
            let block = self.get_block(&event.pos);
            if block.id != event.block
                || !self.block_registry.on_synced_block_event(
                    block,
                    self,
                    &event.pos,
                    event.r#type,
                    event.data,
                )
            {
                continue;
            }
            self.broadcast_to_chunk_editioned(
                chunk_pos,
                &CBlockEvent::new(
                    event.pos,
                    event.r#type,
                    event.data,
                    VarInt(event.block.as_u16() as i32),
                ),
                &CBedrockBlockEvent {
                    block_position: event.pos,
                    event_type: event.r#type.into(),
                    event_value: event.data.into(),
                },
            );
        }
        self.synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(to_reschedule);
    }

    /// Keyed by encoding key: the version is always `CURRENT_MC_VERSION`, older clients are
    /// converted per connection on enqueue by the multiversion plugin. The content id mode splits
    /// the recipients in at most two groups.
    pub(crate) fn collect_java_recipients_by_version<'a>(
        players: impl Iterator<Item = &'a Arc<Player>>,
    ) -> BTreeMap<EncodingKey, Vec<&'a JavaClient>> {
        let mut recipients_by_version: BTreeMap<EncodingKey, Vec<&'a JavaClient>> = BTreeMap::new();
        for player in players {
            if let ClientPlatform::Java(java_client) = player.client.as_ref() {
                recipients_by_version
                    .entry(java_client.encoding_key())
                    .or_default()
                    .push(java_client);
            }
        }
        recipients_by_version
    }

    pub fn broadcast_java_clients<'a, P: ClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a JavaClient>,
    ) {
        let mut recipients_by_version: BTreeMap<EncodingKey, Vec<&JavaClient>> = BTreeMap::new();
        for client in recipients {
            recipients_by_version
                .entry(client.encoding_key())
                .or_default()
                .push(client);
        }
        Self::broadcast_java_grouped(packet, recipients_by_version);
    }

    /// Serializes the packet once per encoding key and sends each group its bytes.
    fn broadcast_java_grouped<P: ClientPacket>(
        packet: &P,
        recipients_by_version: BTreeMap<EncodingKey, Vec<&JavaClient>>,
    ) {
        for (version, recipients) in recipients_by_version {
            let packet_data = match JavaClient::serialize_packet_for_version(packet, version) {
                Ok(packet_data) => packet_data,
                Err(
                    pumpkin_protocol::ser::WritingError::UnsupportedVersion(_)
                    | pumpkin_protocol::ser::WritingError::UnknownToClient(_),
                ) => {
                    continue;
                }
                Err(err) => {
                    error!(
                        "Failed to serialize packet {} for version {:?}: {}",
                        std::any::type_name::<P>(),
                        version,
                        err
                    );
                    continue;
                }
            };

            for recipient in recipients {
                recipient.try_enqueue_packet(packet_data.clone());
            }
        }
    }

    pub(crate) fn broadcast_java_players<'a, P: ClientPacket>(
        packet: &P,
        players: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        Self::broadcast_java_clients(
            packet,
            players.filter_map(|player| match player.client.as_ref() {
                ClientPlatform::Java(java_client) => Some(java_client),
                ClientPlatform::Bedrock(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    fn broadcast_bedrock_grouped<'a, P: BClientPacket>(
        packet: &P,
        recipients: impl Iterator<Item = &'a Arc<BedrockClient>>,
    ) {
        for recipient in recipients {
            match recipient.serialize_packet(packet) {
                Ok(packet_data) => recipient.try_enqueue_packet(packet_data),
                Err(err) => {
                    error!(
                        "Failed to serialize bedrock packet {}: {}",
                        std::any::type_name::<P>(),
                        err
                    );
                }
            }
        }
    }

    /// Broadcasts a packet to all connected players within the world.
    /// Please avoid this as we want to replace it with `broadcast_editioned`
    ///
    /// Sends the specified packet to every player currently logged in to the world.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_all<P: ClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(packet, players.iter());
    }

    pub fn broadcast_bedrock_all<P: BClientPacket>(&self, packet: &P) {
        let players = self.players.load();
        Self::broadcast_bedrock_grouped(
            packet,
            players.iter().filter_map(|p| match p.client.as_ref() {
                ClientPlatform::Bedrock(be) => Some(be),
                ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
            }),
        );
    }

    pub fn broadcast_system_message(&self, message: &TextComponent, overlay: bool) {
        let je_packet = CSystemChatMessage::new(message, overlay);
        let be_packet =
            Self::component_to_bedrock_text(message, pumpkin_util::translation::Locale::EnUs);
        self.broadcast_editioned(&je_packet, &be_packet);
    }

    pub(crate) fn component_to_bedrock_text(
        message: &TextComponent,
        locale: pumpkin_util::translation::Locale,
    ) -> SText<'static> {
        match &*message.0.content {
            pumpkin_util::text::TextContent::Translate {
                translate,
                bedrock_translate,
                with,
                ..
            } => {
                let key = bedrock_translate.as_deref().unwrap_or(translate.as_ref());
                if pumpkin_util::translation::has_bedrock_translation(key) {
                    let parameters = with
                        .iter()
                        .map(pumpkin_util::text::TextComponentBase::to_bedrock_string)
                        .collect();
                    SText::translation(message.0.to_bedrock_translation_message(key), parameters)
                } else {
                    SText::system_message(message.0.to_bedrock_legacy(locale))
                }
            }
            _ => SText::system_message(message.0.to_bedrock_legacy(locale)),
        }
    }

    pub fn broadcast_message(
        &self,
        message: &TextComponent,
        sender_name: &TextComponent,
        chat_type: u8,
        target_name: Option<&TextComponent>,
    ) {
        let be_packet = SText::new(message.clone().get_text(), sender_name.clone().get_text());
        let je_packet =
            CDisguisedChatMessage::new(message, (chat_type + 1).into(), sender_name, target_name);

        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::broadcast_editioned_to(&je_packet, &be_packet, players.iter().chain(credits.iter()));
    }

    // This should replace broadcast_packet_all at some point
    pub fn broadcast_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        je_packet: &J,
        be_packet: &B,
    ) {
        Self::broadcast_editioned_to(je_packet, be_packet, self.players.load().iter());
    }

    pub(crate) fn broadcast_editioned_to<'a, J: ClientPacket, B: BClientPacket>(
        je_packet: &J,
        be_packet: &B,
        players: impl Iterator<Item = &'a Arc<Player>> + Clone,
    ) {
        Self::broadcast_java_players(je_packet, players.clone());
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.filter_map(|player| player.client.bedrock()),
        );
    }

    pub fn broadcast_chat_message(
        &self,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let players = self.players.load();
        let credits = self.players_in_credits.load();
        Self::send_chat_message_to(
            players.iter().chain(credits.iter()),
            message,
            is_filtered,
            sender_player,
            chat_type,
            sender_name,
            target_name,
        );
    }

    pub(crate) fn send_chat_message_to<'a>(
        players: impl Iterator<Item = &'a Arc<Player>>,
        message: &crate::net::chat::PlayerChatMessage,
        is_filtered: impl Fn(&Player) -> bool,
        sender_player: Option<&Arc<Player>>,
        chat_type: VarInt,
        sender_name: &TextComponent,
        target_name: Option<&TextComponent>,
    ) {
        let tracked = crate::net::chat::OutgoingChatMessage::create(message.clone());
        let mut was_fully_filtered = false;

        for player in players {
            let filtered = is_filtered(player);
            tracked.send_to_player(player, filtered, chat_type, sender_name, target_name);
            was_fully_filtered |= filtered && message.is_fully_filtered();
        }

        if was_fully_filtered && let Some(sender) = sender_player {
            let filter_notice =
                TextComponent::translate(pumpkin_data::translation::java::CHAT_FILTERED_FULL, [])
                    .color_named(pumpkin_util::text::color::NamedColor::Red)
                    .italic();
            sender.send_system_message(&filter_notice);
        }
    }

    pub fn broadcast_secure_player_chat(
        &self,
        sender: &Arc<Player>,
        chat_message: &SChatMessage<'_>,
        decorated_message: &TextComponent,
    ) {
        let messages_sent: i32 = sender
            .chat_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messages_sent;
        let sender_last_seen = {
            let cache = sender
                .signature_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.last_seen.as_ref().to_vec()
        };

        let link = crate::net::chat::SignedMessageLink::new(
            messages_sent,
            sender.gameprofile.id,
            Uuid::nil(),
        );
        let signed_body = crate::net::chat::SignedMessageBody::new(
            chat_message.message.to_string(),
            chat_message.timestamp,
            chat_message.salt,
            sender_last_seen,
        );
        let player_chat_msg = crate::net::chat::PlayerChatMessage::new(
            link,
            chat_message.signature.map(std::convert::Into::into),
            signed_body,
            Some(decorated_message.clone()),
            crate::net::chat::FilterMask::PassThrough,
        );

        let sender_name = TextComponent::empty();
        if let Some(server) = self.server.upgrade() {
            server.broadcast_chat_message(
                &player_chat_msg,
                Player::is_text_filtering_enabled,
                Some(sender),
                (RAW + 1).into(),
                &sender_name,
                None,
            );
        } else {
            self.broadcast_chat_message(
                &player_chat_msg,
                Player::is_text_filtering_enabled,
                Some(sender),
                (RAW + 1).into(),
                &sender_name,
                None,
            );
        }

        sender
            .chat_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .messages_sent += 1;
    }

    pub fn broadcast_packet_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        Self::broadcast_java_players(
            je_packet,
            players
                .iter()
                .filter(|p| !except.contains(&p.gameprofile.id)),
        );
        Self::broadcast_bedrock_grouped(
            be_packet,
            players.iter().filter_map(|p| {
                if except.contains(&p.gameprofile.id) {
                    return None;
                }
                match p.client.as_ref() {
                    ClientPlatform::Bedrock(be_client) => Some(be_client),
                    ClientPlatform::Java(_) | ClientPlatform::SimulatedPlayer(_) => None,
                }
            }),
        );
    }

    /// Broadcasts the skin layers of a player, encoding the metadata for each Java client's own
    /// protocol version since the tracked data index differs between versions.
    fn broadcast_skin_parts<B: BClientPacket>(
        &self,
        except: &[uuid::Uuid],
        entity_id: i32,
        skin_parts: u8,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in players.iter() {
            if except.contains(&p.gameprofile.id) {
                continue;
            }
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        if !java_recipients.is_empty() {
            // Skin parts hold no content ids, so one encoding serves every key.
            let version = EncodingKey::from(CURRENT_MC_VERSION);
            let mut buf = Vec::new();
            for meta in [
                Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
                    skin_parts,
                ),
                Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
                    skin_parts,
                ),
            ] {
                let _ = meta.write(&mut buf, &version);
            }
            buf.put_u8(255);
            let packet = CSetEntityMetadata::new(entity_id.into(), buf.into());
            Self::broadcast_java_clients(&packet, java_recipients.into_iter());
        }

        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Broadcasts a packet to all connected players within the world, excluding the specified players.
    ///
    /// Sends the specified packet to every player currently logged in to the world, excluding the players listed in the `except` parameter.
    ///
    /// **Note:** This function acquires a lock on the `current_players` map, ensuring thread safety.
    pub fn broadcast_packet_except<P: ClientPacket>(&self, except: &[uuid::Uuid], packet: &P) {
        let players = self.players.load();
        Self::broadcast_java_players(
            packet,
            players
                .iter()
                .filter(|candidate| !except.contains(&candidate.gameprofile.id)),
        );
    }

    pub fn spawn_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        particle: Particle,
    ) {
        for player in self.players.load().iter() {
            player.spawn_particle(position, offset, max_speed, particle_count, particle);
        }
    }

    /// Spawns `minecraft:block` particles textured like the given block state.
    pub fn spawn_block_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        state_id: u16,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state_id)).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Block.to_id() as i32).into(),
            &data,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn spawn_block_crumble(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        particle_count: i32,
        state: BlockStateId,
    ) {
        let mut data = Vec::new();
        if VarInt(i32::from(state.as_u16())).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            0.0,
            particle_count,
            VarInt(Particle::BlockCrumble.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    pub fn spawn_trail_particle(
        &self,
        position: Vector3<f64>,
        target: Vector3<f64>,
        color: i32,
        duration: i32,
        force: bool,
    ) {
        let mut data = Vec::with_capacity(33);
        data.extend_from_slice(&target.x.to_be_bytes());
        data.extend_from_slice(&target.y.to_be_bytes());
        data.extend_from_slice(&target.z.to_be_bytes());
        data.extend_from_slice(&color.to_be_bytes());
        if VarInt(duration).encode(&mut data).is_err() {
            return;
        }
        let packet = CParticle::new(
            force,
            force,
            position,
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            1,
            VarInt(Particle::Trail.to_id() as i32),
            &data,
        );
        self.broadcast_particle_in_range(&packet);
    }

    fn broadcast_particle_in_range(&self, packet: &CParticle<'_>) {
        let radius: f64 = if packet.force_spawn { 512.0 } else { 32.0 };
        let players = self.players.load();
        Self::broadcast_java_players(
            packet,
            players.iter().filter(|player| {
                player
                    .get_entity()
                    .block_pos
                    .load()
                    .to_centered_f64()
                    .squared_distance_to_vec(&packet.position)
                    < radius.powi(2)
            }),
        );
    }

    /// Spawns `minecraft:item` particles textured like `stack`.
    pub fn spawn_item_particle(
        &self,
        position: Vector3<f64>,
        offset: Vector3<f32>,
        max_speed: f32,
        particle_count: i32,
        stack: &ItemStack,
    ) {
        let mut data = Vec::new();
        if ItemStackSerializer::from(stack.clone())
            .write_template_with_version(&mut data, &CURRENT_MC_VERSION.into())
            .is_err()
        {
            return;
        }
        let packet = CParticle::new(
            false,
            false,
            position,
            offset,
            max_speed,
            particle_count,
            (pumpkin_data::particle::Particle::Item.to_id() as i32).into(),
            &data,
        );
        self.broadcast_packet_all(&packet);
    }

    pub fn play_sound(&self, sound: Sound, category: SoundCategory, position: &Vector3<f64>) {
        self.play_sound_raw(sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_event_fine(sound, category, position, 1.0, 1.0);
    }

    pub fn play_sound_event_fine(
        &self,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_seeded_sound(
            None,
            position,
            data_to_proto_sound(sound),
            category,
            volume,
            pitch,
            rng().random::<i64>(),
        );
    }

    pub fn play_sound_event_expect(
        &self,
        player: &Player,
        sound: &pumpkin_data::data_component_impl::IdOr<
            pumpkin_data::data_component_impl::SoundEvent,
        >,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_seeded_sound(
            Some(player),
            position,
            data_to_proto_sound(sound),
            category,
            1.0,
            1.0,
            rng().random::<i64>(),
        );
    }

    pub fn play_sound_fine(
        &self,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_sound_raw(sound as u16, category, position, volume, pitch);
    }

    /// Plays a sound event by identifier for the players in its range: the registry id of a
    /// vanilla sound, or the fixed range of a registered mod sound, else 16 blocks times a volume
    /// above 1.
    pub fn play_custom_sound(
        &self,
        sound_name: &str,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_seeded_sound(
            None,
            position,
            sound::sound_holder_from_name(sound_name),
            category,
            volume,
            pitch,
            rand::random::<i64>(),
        );
    }

    /// Spawns a cluster of particles in the world for all players in range.
    pub fn spawn_particles(
        &self,
        particle: pumpkin_data::particle::Particle,
        pos: Vector3<f64>,
        count: u32,
        offset: Vector3<f32>,
        max_speed: f32,
    ) {
        let packet = CParticle::new(
            false,
            false,
            pos,
            offset,
            max_speed,
            count as i32,
            (particle.to_id() as i32).into(),
            &[],
        );
        self.broadcast_packet_all(&packet);
    }

    /// Plays a Bedrock level sound for players close enough to hear it.
    pub fn play_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, extra_data, "");
    }

    /// Plays a Bedrock level sound that the client resolves from the actor's sound definitions.
    pub fn play_bedrock_actor_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        actor_identifier: &str,
    ) {
        self.broadcast_bedrock_level_sound(sound_id, position, -1, actor_identifier);
    }

    fn broadcast_bedrock_level_sound(
        &self,
        sound_id: &str,
        position: &Vector3<f64>,
        extra_data: i32,
        actor_identifier: &str,
    ) {
        let packet = CLevelSoundEvent {
            sound_event: sound_id.to_string(),
            position: Vector3::new(position.x as f32, position.y as f32, position.z as f32),
            data: VarInt(extra_data),
            actor_identifier: actor_identifier.to_string(),
            is_baby: false,
            is_global: false,
            actor_unique_id: 0,
            fire_at_position: None,
        };
        let chunk_pos = BlockPos::floored_v(*position).chunk_position();

        for player in self.players.load().iter() {
            if is_within_chebyshev_distance(chunk_pos, player.get_entity().chunk_pos.load(), 1)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(data) = client.serialize_packet(&packet)
            {
                client.try_enqueue_packet(data);
            }
        }
    }

    pub fn play_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: &Vector3<f64>,
    ) {
        self.play_sound_raw_expect(player, sound as u16, category, position, 1.0, 1.0);
    }

    pub fn play_sound_raw(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        let seed = rand::rng().random::<i64>();
        self.play_sound_raw_with_seed(sound_id, category, position, volume, pitch, seed);
    }

    /// The sound with a fixed seed. It goes through `play_seeded_sound`, which fires
    /// `PlayLevelSoundEvent` and uses the vanilla audible range.
    pub fn play_sound_raw_with_seed(
        &self,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
        seed: i64,
    ) {
        self.play_seeded_sound(
            None,
            position,
            IdOr::Id(sound_id),
            category,
            volume,
            pitch,
            seed,
        );
    }

    pub fn play_sound_raw_expect(
        &self,
        player: &Player,
        sound_id: u16,
        category: SoundCategory,
        position: &Vector3<f64>,
        volume: f32,
        pitch: f32,
    ) {
        self.play_seeded_sound(
            Some(player),
            position,
            IdOr::Id(sound_id),
            category,
            volume,
            pitch,
            rand::rng().random::<i64>(),
        );
    }

    pub(crate) fn play_block_toggle_sound(&self, sound: Sound, position: BlockPos) {
        let sample = self
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32();
        self.play_sound_fine(
            sound,
            SoundCategory::Blocks,
            &position.to_centered_f64(),
            1.0,
            sample * 0.1 + 0.9,
        );
    }

    pub fn play_block_sound(&self, sound: Sound, category: SoundCategory, position: BlockPos) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound(sound, category, &new_vec);
    }

    pub fn play_block_sound_expect(
        &self,
        player: &Player,
        sound: Sound,
        category: SoundCategory,
        position: BlockPos,
    ) {
        let new_vec = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y) + 0.5,
            f64::from(position.0.z) + 0.5,
        );
        self.play_sound_expect(player, sound, category, &new_vec);
    }

    fn tickable_entities<'a>(
        &self,
        entities: &'a [Arc<dyn EntityBase>],
        active_chunks: &FxHashSet<Vector2<i32>>,
    ) -> Vec<&'a Arc<dyn EntityBase>> {
        entities
            .par_iter()
            .filter(|entity| {
                let base = entity.get_entity();
                let chunk = base.chunk_pos.load();
                if active_chunks.contains(&chunk) && self.level.is_chunk_loaded(&chunk) {
                    return true;
                }

                if let Some(mob) = entity.get_mob()
                    && Arc::ptr_eq(&base.world.load().level, &self.level)
                {
                    mob.release_chunk_tickets();
                }
                false
            })
            .collect()
    }

    /// The ticking block entities in `block_ticking_chunks`.
    fn block_entities_to_tick(
        &self,
        block_ticking_chunks: &FxHashSet<Vector2<i32>>,
    ) -> Vec<Arc<dyn BlockEntity>> {
        let mut block_entities =
            Self::active_block_entities(&self.ticking_block_entities, block_ticking_chunks);
        // Moving pistons must see saved entities before their first collision pass.
        // TODO: vanilla `LevelChunk.isTicking` waits for them with every block entity.
        if !self.moving_blocks.is_empty() {
            block_entities.retain(|entity| {
                !MovingBlocks::is_moving_block(entity.as_ref())
                    || self
                        .level
                        .are_entities_loaded(entity.get_position().chunk_position())
            });
        }
        block_entities
    }

    /// Handles the queued packets of the players of this world, one player after another as
    /// vanilla does: two players who use one block or one entity in the same tick must not both
    /// see it untouched.
    pub(crate) fn process_player_packets(&self) {
        for player in self.players.load().iter() {
            player.process_inbound_packets(self);
        }
        for player in self.players_in_credits.load().iter() {
            player.process_inbound_packets(self);
        }
    }

    #[expect(clippy::too_many_lines)]
    pub fn tick(self: &Arc<Self>, server: &Arc<Server>) {
        let start = std::time::Instant::now();

        self.flush_block_updates();
        crate::plugin::attachments::flush_block_entities(self);
        self.finish_unloaded_block_entities();
        // Scan newly loaded chunks for POIs before the packets, so `/locate poi` finds them.
        self.process_poi_chunks();
        // Vanilla `processPacketsAndTick` handles every player's queued packets before the level
        // tick advances time and runs scheduled ticks, and so before any player ticks.
        let t_packets = std::time::Instant::now();
        self.process_player_packets();
        let packet_elapsed = t_packets.elapsed();
        // Vanilla `ServerLevel.tick` is handling the tick from its start through `runBlockEvents`.
        self.handling_tick.store(true, Ordering::Relaxed);
        self.update_active_chunks();
        self.tick_environment();
        self.tick_raids();

        // Vanilla `ThreadedLevelLightEngine` drains on the light thread between ticks, so
        // random ticks and precipitation read light from the last tick's changes. One
        // tick-thread slice here; leftover lighting can lag a few ticks behind the blocks.
        self.level.light_engine.drain_queued(&self.level);
        let t_chunks = std::time::Instant::now();
        self.tick_chunks();
        let chunk_elapsed = t_chunks.elapsed();
        // After player packets and scheduled ticks, before entities, like vanilla: a block
        // placed by a packet is already there when an event queued last tick runs.
        self.flush_block_updates();
        self.flush_synced_block_events();
        self.handling_tick.store(false, Ordering::Relaxed);

        let players = self.players.load();
        let player_count = players.len();

        let tick_events = TickEventHandlers::read(server);
        let t_players = std::time::Instant::now();
        for player in players.iter() {
            player.tick_game_mode();
        }
        players.par_iter().for_each(|player| {
            player.tick_with_events(server, tick_events);
        });
        self.encoded_chunk_cache.clear();
        // Vanilla `ServerPlayer.pushEntities`: one player after another, not while frozen
        if server.tick_rate_manager.runs_normally() {
            for player in players.iter() {
                player.push_entities();
            }
        }
        // One player after another, before entities move, like vanilla `doTick` after the
        // level tick
        for player in players.iter() {
            touch_entities(self, player);
        }
        let player_elapsed = t_players.elapsed();

        self.drain_pending_portal_teleports();

        let entities_to_tick = self.entities.load();
        let entity_count = entities_to_tick.len();
        let active_chunks = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let t_entities = std::time::Instant::now();
        let tickable = self.tickable_entities(&entities_to_tick, &active_chunks);

        let despawns_in_peaceful = |entity: &dyn EntityBase| {
            !entity.get_entity().entity_type.allowed_in_peaceful && entity.get_mob().is_some()
        };
        let needs_ordered_entity_ticks = {
            let info = self.level_info.load();
            tickable.iter().any(|entity| {
                let base = entity.get_entity();
                // Rideable minecarts can board entities. Command block minecarts can
                // mount them or change difficulty during their turn.
                base.entity_type == &EntityType::MINECART
                    || (info.game_rules.command_blocks_work
                        && base.entity_type == &EntityType::COMMAND_BLOCK_MINECART)
                    || (info.difficulty == Difficulty::Peaceful
                        && despawns_in_peaceful(entity.as_ref()))
                    || base.has_vehicle()
            })
        };
        // Discarding a mob can dismount riders and release a leash at a saved position.
        // Entities that can affect each other tick in list order; separate islands run in
        // parallel.
        let islands = if needs_ordered_entity_ticks {
            None
        } else {
            self.plan_entity_islands(
                &server.plugin_manager,
                &server.advanced_config.world.entity_islands,
                &entities_to_tick,
                &tickable,
                &players,
            )
        };
        let first_order = self.level.reserve_entity_tick_orders(tickable.len());
        let set_turn_order = |index: usize| {
            order::set_entity_order(Some(first_order + index as u64 * order::ORDERS_PER_ENTITY));
        };

        let discard_peaceful_mob = |index: usize| {
            // Use the mob's original turn order for spawns and scheduled block or fluid ticks.
            let entity = tickable[index];
            set_turn_order(index);
            if self.discard_entity(entity.as_ref()) {
                let base = entity.get_entity();
                // Java advances the tick count and handles the leash after discarding the mob.
                base.tick_count.fetch_add(1, Relaxed);
                base.tick_leash(entity.as_ref());
                // Release the holder even when a plugin vetoes the lead drop.
                base.remove_leash();
            }
        };
        let should_discard = |index: usize| {
            despawns_in_peaceful(tickable[index].as_ref())
                && self.level_info.load().difficulty == Difficulty::Peaceful
        };
        if let Some(islands) = islands {
            // A late switch to Peaceful can require removals with unbounded effects.
            // Skip the mob's turn. Other entities can still find, damage, or kill it
            // before the serial discard runs.
            let mut deferred: Vec<_> = islands
                .islands
                .par_iter()
                .with_max_len(1)
                .flat_map_iter(|island| {
                    let mut deferred = Vec::new();
                    for &index in island {
                        if tickable[index].get_entity().is_removed() {
                            continue;
                        }
                        if should_discard(index) {
                            deferred.push(index);
                        } else {
                            #[cfg(debug_assertions)]
                            entity_islands::enter(&islands, tickable[index].get_entity().entity_id);
                            set_turn_order(index);
                            tickable[index].check_despawn();
                            if !tickable[index].get_entity().is_removed() {
                                tick_entity(tickable[index], server, tick_events);
                            }
                        }
                    }
                    order::set_entity_order(None);
                    #[cfg(debug_assertions)]
                    entity_islands::leave();
                    deferred
                })
                .collect();
            deferred.sort_unstable();
            for index in deferred {
                discard_peaceful_mob(index);
            }
            order::set_entity_order(None);
            // Position riders outside the parallel workers, including links established
            // externally after the tick was planned.
            tickable.par_iter().for_each(|entity| {
                if !entity.is_passenger() && entity.get_entity().has_passengers() {
                    crate::entity::ride_tick_riders(entity.as_ref());
                }
            });
        } else {
            let ticking = std::cell::OnceCell::new();
            for (index, entity) in tickable.iter().enumerate() {
                let base = entity.get_entity();
                if base.is_removed() {
                    continue;
                }
                if should_discard(index) {
                    discard_peaceful_mob(index);
                    continue;
                }
                // Vanilla checks despawn at the entity's own slot, before the rider skip
                // and before `EntityTickEvent.Pre`, so a cancelled tick still despawns.
                set_turn_order(index);
                entity.check_despawn();
                if base.is_removed() {
                    continue;
                }
                // A rider's gameplay tick happens when its vehicle reaches the passenger
                // tree.
                if base.get_vehicle().is_some_and(|vehicle| {
                    // A plugin can mount an entity on a player. A root player runs in
                    // the player phase, so its passenger still needs a list turn.
                    let vehicle_can_tick_passengers =
                        vehicle.get_player().is_none() || vehicle.is_passenger();
                    let vehicle = vehicle.get_entity();
                    vehicle_can_tick_passengers
                        && !vehicle.is_removed()
                        && vehicle.has_passenger(base.entity_id)
                }) {
                    continue;
                }
                set_turn_order(index);
                tick_entity(entity, server, tick_events);
                if !base.is_removed() && base.has_passengers() {
                    let ticking = ticking.get_or_init(|| {
                        tickable
                            .iter()
                            .map(|entity| entity.get_entity().entity_id)
                            .collect()
                    });
                    tick_passengers(entity, ticking, server, tick_events);
                }
            }
            order::set_entity_order(None);
        }
        self.order_tick_spawns();
        let entity_elapsed = t_entities.elapsed();

        // Like vanilla `sendChanges`: before the next tick's packets
        for player in players.iter() {
            player.send_velocity_changes();
        }
        self.entity_tracker.update_all(self);

        // Vanilla `Level.tickBlockEntities` ticks where `shouldTickBlocksAt`: block ticking chunks.
        let block_ticking_chunks = self
            .block_ticking_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let ticking_block_entities = self.block_entities_to_tick(&block_ticking_chunks);
        let block_entity_count = ticking_block_entities.len();

        let t_be = std::time::Instant::now();
        if self.moving_blocks.is_empty() {
            ticking_block_entities.par_chunks(16).for_each(|batch| {
                for be in batch {
                    if be.game_event_listener().is_none() {
                        be.tick(self);
                    }
                }
            });
        } else {
            let (moving_blocks, other_block_entities): (Vec<_>, Vec<_>) = ticking_block_entities
                .iter()
                .partition(|be| MovingBlocks::is_moving_block(be.as_ref()));
            other_block_entities.par_chunks(16).for_each(|batch| {
                for be in batch {
                    if be.game_event_listener().is_none() {
                        be.tick(self);
                    }
                }
            });
            // Moving blocks push entities, so they tick one at a time like vanilla.
            self.moving_blocks.tick(self, moving_blocks);
        }
        for be in &ticking_block_entities {
            if be.game_event_listener().is_some() {
                be.tick(self);
            }
        }
        // Drained after all ticks, so changes (hopper -> chest) land in the same tick.
        self.flush_block_entities(Self::active_block_entities(
            &self.block_entities,
            &block_ticking_chunks,
        ));
        if self.level.chunk_save_hook.load().is_none() {
            self.attach_level_hooks();
        }
        let block_entity_elapsed = t_be.elapsed();

        self.level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send_change();

        if let Some(ref fight_mutex) = self.dragon_fight {
            dragon_fight::DragonFight::tick(fight_mutex, self);
        }

        let total_elapsed = start.elapsed();
        if total_elapsed.as_millis() > 50 {
            debug!(
                "Slow Tick [{}ms]: Packets: {:?} | Chunks: {:?} | Players({}): {:?} | Entities({}): {:?} | Block Entities({}): {:?}",
                total_elapsed.as_millis(),
                packet_elapsed,
                chunk_elapsed,
                player_count,
                player_elapsed,
                entity_count,
                entity_elapsed,
                block_entity_count,
                block_entity_elapsed,
            );
        }
    }

    fn plan_entity_islands(
        &self,
        plugins: &crate::plugin::PluginManager,
        islands_config: &pumpkin_config::world::EntityIslandsConfig,
        entities_to_tick: &[Arc<dyn EntityBase>],
        tickable: &[&Arc<dyn EntityBase>],
        players: &[Arc<Player>],
    ) -> Option<entity_islands::Islands> {
        let plan_islands = !entity_islands::plugins_observe_entity_ticks(plugins)
            && !tickable.iter().any(|entity| {
                entity
                    .get_mob()
                    .is_some_and(|mob| mob.requires_serial_tick(plugins))
            })
            && self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_plan(tickable.len());
        if plan_islands {
            let islands = (|| {
                let mut passive_writes = Vec::new();
                let observes_block_writes =
                    entity_islands::plugins_observe_passive_block_writes(plugins);
                for entity in entities_to_tick {
                    if let Some(mob) = entity.get_mob()
                        && let Some(reach) = mob.passive_block_writes()
                    {
                        if observes_block_writes || mob.requires_serial_tick(plugins) {
                            return None;
                        }
                        passive_writes.push((entity.get_entity().entity_id, reach));
                    }
                }
                let reports: Vec<_> = tickable
                    .par_iter()
                    .map(|entity| entity_islands::EntityReach::of(entity.as_ref(), islands_config))
                    .collect();
                let block_write_checks: Vec<_> = reports
                    .iter()
                    .zip(tickable)
                    .map(|(report, entity)| report.block_write_check(entity.as_ref()))
                    .collect();
                let mut reaches = entity_islands::resolve(reports, islands_config)?;
                entity_islands::prune_block_writes(
                    self,
                    &mut reaches,
                    &block_write_checks,
                    &passive_writes,
                )?;
                let nodes: Vec<_> = tickable
                    .iter()
                    .map(|entity| entity.get_entity().entity_id)
                    .zip(reaches)
                    .collect();
                let ticking: FxHashSet<i32> = nodes.iter().map(|(id, _)| *id).collect();
                let idle_entities: Vec<_> = entities_to_tick
                    .iter()
                    .map(|entity| entity.get_entity())
                    .filter(|entity| !ticking.contains(&entity.entity_id))
                    .map(|entity| (entity.entity_id, entity.bounding_box.load()))
                    .collect();
                // Includes the vehicle, like the pickup area.
                let player_bodies: Vec<_> = players
                    .iter()
                    .map(|player| (player.get_entity().entity_id, pickup_body(player).0))
                    .collect();
                let mut islands = entity_islands::partition_with_passive_writes(
                    &nodes,
                    &idle_entities,
                    &player_bodies,
                    &passive_writes,
                )?;
                // Start the largest islands first.
                islands
                    .islands
                    .sort_by_key(|island| std::cmp::Reverse(island.len()));
                Some(islands)
            })();
            let parallel = self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_plan(islands.as_ref().map_or(tickable.len(), |islands| {
                    islands.islands.first().map_or(0, Vec::len)
                }));
            islands.filter(|_| parallel)
        } else {
            None
        }
    }

    fn send_block_updated(
        &self,
        position: &BlockPos,
        old_state: BlockStateId,
        new_state: BlockStateId,
    ) {
        self.register_block_change(*position, new_state);
        // Extracted collision lists are canonical VoxelShape.toAabbs() geometry.
        if old_state.to_state().collision_shapes == new_state.to_state().collision_shapes {
            return;
        }
        let ticking = {
            let active = self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.contains(&position.chunk_position())
        };
        if !ticking {
            return;
        }
        let sequence = self
            .navigation_change_sequence
            .fetch_add(1, Ordering::AcqRel)
            + 1;
        let entities = self.entities.load_full();
        for entity in entities.iter() {
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity()
                    .on_navigation_block_changed(*position, self.uuid, sequence);
            }
        }
    }

    pub fn register_block_change(&self, position: BlockPos, block_state_id: BlockStateId) {
        self.unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(position, block_state_id);
    }

    /// Queues block state changes for broadcast to nearby players.
    ///
    /// Call [`flush_block_updates`](Self::flush_block_updates) afterward to send the packets.
    pub fn queue_block_updates(&self, changes: &[(BlockPos, BlockStateId)]) {
        let mut guard = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pos, state_id) in changes {
            guard.insert(*pos, *state_id);
        }
    }

    /// Sends the queued block changes, one packet per chunk section.
    pub fn flush_block_updates(&self) {
        let mut changes = std::mem::take(
            &mut *self
                .block_change_buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        changes.extend(
            self.unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(),
        );
        let players = self.players.load();
        if !changes.is_empty() && !players.is_empty() {
            self.send_block_changes(&players, &mut changes);
        }
        changes.clear();
        *self
            .block_change_buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = changes;
    }

    fn send_block_changes(
        &self,
        players: &[Arc<Player>],
        changes: &mut [(BlockPos, BlockStateId)],
    ) {
        let section_key = |(pos, _): &(BlockPos, BlockStateId)| {
            let section = chunk_section_from_pos(pos);
            (section.x, section.z, section.y)
        };
        changes.sort_unstable_by_key(section_key);
        let has_bedrock = players
            .iter()
            .any(|player| matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)));

        // TODO: only send packet to players who have the chunks loaded
        // TODO: Send light updates to update the wire directly next to a broken block
        for updates in changes.chunk_by(|a, b| section_key(a) == section_key(b)) {
            let section = chunk_section_from_pos(&updates[0].0);
            let chunk_pos = Vector2::new(section.x, section.z);
            let in_range = |player: &&Arc<Player>| {
                player
                    .watched_section
                    .load()
                    .is_within_distance(chunk_pos.x, chunk_pos.y)
            };

            if let [(block_pos, block_state_id)] = updates {
                self.broadcast_to_chunk_editioned(
                    chunk_pos,
                    &CBlockUpdate::new(*block_pos, i32::from(block_state_id.as_u16()).into()),
                    &CUpdateBlock::new(*block_pos, BlockState::to_be_network_id(*block_state_id)),
                );
            } else {
                Self::broadcast_java_players(
                    &CMultiBlockUpdate::new(updates),
                    players.iter().filter(in_range),
                );
                if has_bedrock {
                    for player in players.iter().filter(in_range) {
                        if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                            for (block_pos, block_state_id) in updates {
                                let packet = CUpdateBlock::new(
                                    *block_pos,
                                    BlockState::to_be_network_id(*block_state_id),
                                );
                                if let Ok(data) = client.serialize_packet(&packet) {
                                    client.try_enqueue_packet(data);
                                }
                            }
                        }
                    }
                }
            }

            // Vanilla `broadcastBlockEntityIfNeeded`: only states with a block entity.
            for (block_pos, block_state_id) in updates {
                if !block_state_id.to_block().has_block_entity() {
                    continue;
                }
                let Some(block_entity) = self.get_block_entity(block_pos) else {
                    continue;
                };
                if let Some(packet) = self.block_entity_data_packet(&block_entity, *block_state_id)
                {
                    self.broadcast_to_chunk(chunk_pos, &packet);
                }
                if has_bedrock
                    && let Some(data) = block_entity.bedrock_block_actor_data(*block_state_id)
                {
                    self.broadcast_to_chunk_bedrock(
                        chunk_pos,
                        &CBlockActorData::new(*block_pos, data),
                    );
                }
            }

            if has_bedrock {
                for player in players.iter().filter(in_range) {
                    if let ClientPlatform::Bedrock(client) = player.client.as_ref() {
                        for (block_pos, block_state_id) in updates {
                            let packet = CUpdateBlock::with_layer(
                                *block_pos,
                                BlockState::to_be_network_id(bedrock_water_state(*block_state_id)),
                                1,
                            );
                            if let Ok(data) = client.serialize_packet(&packet) {
                                client.try_enqueue_packet(data);
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn tick_environment(self: &Arc<Self>) {
        let time_of_day = {
            let mut level_time = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let advance_time = self.level_info.load().game_rules.advance_time;
            // Vanilla `ServerLevel.tickTime`. Periodic `CUpdateTime` is
            // `forceGameTimeSynchronization` in `Server::tick_worlds`, *before*
            // this increment.
            level_time.tick(advance_time);

            if level_time.world_age % 100 == 0 {
                self.level.should_unload.store(true, Relaxed);
                let cleaned_chunks = self.entity_chunks_to_clean();
                self.queue_unload(cleaned_chunks);
                self.level.level_channel.notify();
            }
            level_time.time_of_day
        };

        let should_reset_weather = {
            let mut weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            weather.tick_weather(self);
            self.can_have_weather()
                && weather.should_advance_cycle(self)
                && (weather.raining || weather.thundering)
        };

        if self.should_skip_night() {
            let level_time = {
                let mut guard = self
                    .level_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let time = time_of_day + 24000;
                guard.set_time(time - time % 24000);
                guard.clone()
            };
            level_time.send_time(self);

            self.wake_up_all_players();

            if should_reset_weather {
                let mut weather = self
                    .weather
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                weather.reset_weather_cycle(self);
            }
        }
    }

    /// The ticking chunks that [`Self::update_active_chunks`] activated. Vanilla starts to tick a
    /// chunk after `LevelChunk.postProcessGeneration`, so a chunk that loads after the last
    /// activation waits for the next one, and a chunk with waiting marks waits for their run. The
    /// entity ticking chunks are block ticking too.
    fn activated_ticking_chunks(&self) -> (ChunkSet, ChunkSet) {
        // The ticking sets change only under this lock, so the three sets are of one moment.
        let tracker = self
            .active_chunk_tracker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active_chunks = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let block_ticking_chunks = self
            .block_ticking_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        #[cfg(test)]
        tests::ticking_sets_window();
        let activated = &tracker.loaded_block_ticking_chunks;
        // The activated chunks are a subset of the block ticking chunks.
        let pending = self.lock_pending_post_processing();
        if pending.is_empty() && activated.len() == block_ticking_chunks.len() {
            return (active_chunks, block_ticking_chunks);
        }
        let keep = |chunks: &FxHashSet<Vector2<i32>>| {
            Arc::new(
                chunks
                    .iter()
                    .filter(|pos| activated.contains(pos) && !pending.contains_key(pos))
                    .copied()
                    .collect::<FxHashSet<_>>(),
            )
        };
        (keep(&active_chunks), keep(&block_ticking_chunks))
    }

    #[expect(clippy::too_many_lines)]
    pub fn tick_chunks(self: &Arc<Self>) {
        const BATCH_SIZE: usize = 32;
        let random_tick_speed = self.level_info.load().game_rules.random_tick_speed;

        let (active_chunks, block_ticking_chunks) = self.activated_ticking_chunks();
        let mut tick_data = std::mem::take(
            &mut *self
                .tick_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        // Collected ticks leave their chunk, so it must stay loaded until they ran.
        let unloads = self.level.hold_unloads();
        // Vanilla runs random ticks in entity ticking chunks (`forEachBlockTickingChunk` walks
        // `forEachEntityTickingChunk`) and scheduled ticks in block ticking chunks.
        self.level.get_tick_data(
            &mut tick_data,
            &active_chunks,
            &block_ticking_chunks,
            random_tick_speed,
        );

        // 1. Block ticks, then fluid ticks, one at a time in collected order (vanilla
        // `ServerLevel.tick`). Redstone depends on this order.
        // TODO: run independent redstone islands in parallel.
        self.lock_block_ticks_this_tick()
            .start(&mut tick_data.block_ticks);
        loop {
            // The lock must be released before the tick runs.
            let next = self.lock_block_ticks_this_tick().next();
            let Some((pos, scheduled_block)) = next else {
                break;
            };
            let (block, state_id) = self.get_block_and_state_id(&pos);
            if block.id != scheduled_block.id {
                continue;
            }
            if let Some(pumpkin_block) = self.block_registry.get_pumpkin_block(block.id) {
                pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                    world: self,
                    block,
                    state_id,
                    position: &pos,
                });
            }
        }
        self.lock_block_ticks_this_tick()
            .finish(&mut tick_data.block_ticks);

        // 2. Fluid ticks, collected only now (vanilla `ServerLevel.tick`)
        self.level
            .collect_fluid_ticks(&mut tick_data, &block_ticking_chunks);
        for scheduled_tick in &tick_data.fluid_ticks {
            let pos = scheduled_tick.position;
            let fluid = self.get_fluid(&pos);
            // Vanilla `ServerLevel.tickFluid` compares the exact fluid. Pumpkin schedules
            // the source or the flowing fluid at either kind, so this compares the kind.
            if !fluid.matches_type(scheduled_tick.value) {
                continue;
            }
            if let Some(pumpkin_fluid) = self.block_registry.get_pumpkin_fluid(fluid.id) {
                pumpkin_fluid.on_scheduled_tick(self, fluid, &pos);
            }
        }
        drop(unloads);

        // 3. Parallel Random Ticks via Rayon
        // TODO: vanilla runs these in order too; observers on crops get their tick order from it.
        let world = self.clone();
        tick_data
            .random_ticks
            .par_chunks(BATCH_SIZE)
            .for_each(|batch| {
                let world = world.clone();
                for scheduled_tick in batch {
                    let pos = scheduled_tick.position;
                    let (block_and_state, fluid) =
                        match (scheduled_tick.tick_block, scheduled_tick.tick_fluid) {
                            (true, true) => {
                                let state_id = world.get_block_state_id(&pos);
                                (
                                    Some((state_id.to_block(), state_id)),
                                    Some(Fluid::of_block_state(state_id)),
                                )
                            }
                            (true, false) => (Some(world.get_block_and_state_id(&pos)), None),
                            (false, true) => (None, Some(world.get_fluid(&pos))),
                            (false, false) => (None, None),
                        };

                    if let Some((block, state_id)) = block_and_state
                        && let Some(pumpkin_block) =
                            world.block_registry.get_pumpkin_block(block.id)
                    {
                        pumpkin_block.random_tick(RandomTickArgs {
                            world: &world,
                            block,
                            state_id,
                            position: &pos,
                        });
                    }

                    if let Some(fluid) = fluid
                        && let Some(pumpkin_fluid) =
                            world.block_registry.get_pumpkin_fluid(fluid.id)
                    {
                        pumpkin_fluid.random_tick(fluid, &world, &pos);
                    }
                }
            });
        *self
            .tick_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tick_data;

        // 4. Calculate Spawn List (Sequential setup)
        let spawn_state = self.spawn_state.load();
        let (spawn_mobs, spawn_monsters, peaceful) = {
            let lock = self.level_info.load();
            (
                lock.game_rules.spawn_mobs,
                lock.game_rules.spawn_monsters,
                lock.difficulty == Difficulty::Peaceful,
            )
        };
        let spawn_enemies = !peaceful && spawn_monsters && spawn_mobs;
        let spawn_list = spawn_list_for_tick(self, &spawn_state, spawn_mobs, spawn_enemies);

        // 5. Sequential Chunk Spawners (vanilla `tickSpawningChunks`): inhabited time, thunder
        // and natural spawning
        let mut spawning_chunks = self.collect_spawning_chunks();
        spawning_chunks.shuffle(&mut rng());
        for (pos, chunk, can_position_tick) in spawning_chunks {
            self.tick_spawning_chunk(
                pos,
                &chunk,
                &spawn_list,
                &spawn_state,
                active_chunks.contains(&pos),
                can_position_tick,
            );
        }

        // 6. Chunk Weather (ice, snow, cauldron precipitation)
        for &chunk_pos in active_chunks.iter() {
            self.tick_chunk_weather(chunk_pos, random_tick_speed);
        }

        if spawn_mobs && self.dimension == Dimension::OVERWORLD {
            self.phantom_spawner.tick(self, spawn_enemies);
            self.patrol_spawner.tick(self, spawn_enemies);
            self.cat_spawner.tick(self);
            self.village_siege.tick(self, spawn_enemies);
            self.wandering_trader_spawner.tick(self);
        }
    }

    pub fn contains_any_liquid(&self, bounding_box: BoundingBox) -> bool {
        let min_x = bounding_box.min.x.floor() as i32;
        let max_x = bounding_box.max.x.ceil() as i32;
        let min_y = bounding_box.min.y.floor() as i32;
        let max_y = bounding_box.max.y.ceil() as i32;
        let min_z = bounding_box.min.z.floor() as i32;
        let max_z = bounding_box.max.z.ceil() as i32;

        for x in min_x..max_x {
            for y in min_y..max_y {
                for z in min_z..max_z {
                    let pos = BlockPos::new(x, y, z);
                    if self.get_fluid_and_fluid_state(&pos).0.id != Fluid::EMPTY.id {
                        return true;
                    }
                }
            }
        }

        false
    }

    // FlowingFluid.getFlow()
    pub fn get_fluid_velocity(
        &self,
        pos0: BlockPos,
        fluid0: &Fluid,
        state0: &FluidState,
    ) -> Vector3<f64> {
        let mut velo = Vector3::default();

        for dir in BlockDirection::horizontal() {
            let offset = dir.to_offset();
            let pos = pos0.offset(offset);

            let (neighbor_fluid, neighbor_state) = self.get_fluid_and_fluid_state(&pos);

            if neighbor_fluid.matches_type(fluid0) {
                let mut neighbor_height = neighbor_state.height;
                let mut amplitude = 0.0;

                if neighbor_height == 0.0 {
                    let state_id = self.get_block_state_id(&pos);
                    let block_id = state_id.to_block_id();
                    let block_state = state_id.to_state();

                    let blocks_movement = blocks_movement(block_state, block_id);

                    if !blocks_movement {
                        let down_pos = pos.down();
                        let (down_fluid, down_state) = self.get_fluid_and_fluid_state(&down_pos);

                        if down_fluid.matches_type(fluid0) {
                            neighbor_height = down_state.height;
                            if neighbor_height > 0.0 {
                                amplitude = f64::from(state0.height)
                                    - (f64::from(neighbor_height) - 0.888_888_9);
                            }
                        }
                    }
                } else if neighbor_height > 0.0 {
                    amplitude = f64::from(state0.height) - f64::from(neighbor_height);
                }

                if amplitude != 0.0 {
                    velo.x += f64::from(offset.x) * amplitude;
                    velo.z += f64::from(offset.z) * amplitude;
                }
            }
        }

        if state0.falling {
            for dir in BlockDirection::horizontal() {
                let pos = pos0.offset(dir.to_offset());

                if self.is_solid_face(fluid0.id, pos, dir.to_block_direction())
                    || self.is_solid_face(fluid0.id, pos.up(), dir.to_block_direction())
                {
                    if velo.length_squared() != 0.0 {
                        velo = velo.normalize();
                    }

                    velo.y -= 6.0;
                    break;
                }
            }
        }

        if velo.length_squared() == 0.0 {
            velo
        } else {
            velo.normalize()
        }
    }

    // FlowingFluid.isSolidFace()
    fn is_solid_face(&self, fluid0_id: u16, pos: BlockPos, direction: BlockDirection) -> bool {
        let id = self.get_block_state_id(&pos);

        let fluid = Fluid::from_state_id(id).unwrap_or(&Fluid::EMPTY);

        if Fluid::same_fluid_type(fluid.id, fluid0_id) {
            return false;
        }

        if direction == BlockDirection::Up {
            return true;
        }

        let block = Block::from_state_id(id);
        let state = BlockState::from_id(id);

        // Doesn't count blue ice or packed ice

        if block == &Block::ICE || block == &Block::FROSTED_ICE {
            return false;
        }

        state.is_side_solid(direction)
    }

    pub fn check_outline<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        use_outline_shape: bool,
        mut using_outline_shape: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        if state.outline_shapes.is_empty() {
            // Apparently we need this for air and moving pistons

            return true;
        }

        let mut inside = false;
        'shapes: for shape in state.get_block_outline_shapes_at(&pos) {
            let outline_shape = shape.at_pos(pos);

            if outline_shape.intersects(bounding_box) {
                inside = true;

                if !use_outline_shape {
                    break 'shapes;
                }

                using_outline_shape(&outline_shape);
            }
        }

        inside
    }

    /// Whether the collision shape of `state` at `pos`, for the collision context of `entity`
    /// (`None`: the empty context), intersects `bounding_box`.
    pub fn check_collision<F>(
        bounding_box: &BoundingBox,
        pos: BlockPos,
        state: &BlockState,
        entity: Option<&dyn EntityBase>,
        use_collision_shape: bool,
        mut on_collision: F,
    ) -> bool
    where
        F: FnMut(&BoundingBox),
    {
        // Vanilla `BlockCollisions` reads the collision shape of every state, not only the
        // legacy solid ones: a carpet or a repeater blocks a box too.
        if state.is_air() {
            return false;
        }
        match collision_context::context_collision_shape(state, &pos, entity) {
            Some(collision_context::ContextShape::Empty) => return false,
            Some(collision_context::ContextShape::Box(shape)) => {
                let shape = shape.at_pos(pos);
                let collided = shape.intersects(bounding_box);
                if collided && use_collision_shape {
                    on_collision(&shape);
                }
                return collided;
            }
            None => {}
        }
        // Short grass and flowers have no collision box: skip the position offset hash.
        if state.collision_shapes.is_empty() {
            return false;
        }

        let mut shapes = state
            .get_block_collision_shapes_at(&pos)
            .map(|shape| shape.at_pos(pos));

        if use_collision_shape {
            let mut collided = false;
            for collision_shape in shapes {
                if collision_shape.intersects(bounding_box) {
                    collided = true;
                    // Convert to BB and trigger the callback
                    on_collision(&collision_shape);
                }
            }
            collided
        } else {
            shapes.any(|s| s.intersects(bounding_box))
        }
    }

    // For adjusting movement
    pub fn get_block_collisions(
        &self,
        bounding_box: BoundingBox,
        entity: &dyn EntityBase,
    ) -> (Vec<BoundingBox>, Vec<(usize, BlockPos)>) {
        let mut collisions = Vec::new();

        let mut positions = Vec::new();

        let min = BlockPos::floored_v(bounding_box.min.add_raw(0.0, -0.50001, 0.0));
        let max = bounding_box.max_block_pos();
        let pos_iter = BlockPos::iterate(min, max);
        let ignored = entity.ignored_block_collisions();

        for pos in pos_iter {
            if ignored.is_some_and(|(below, slope)| pos == below || slope == Some(pos)) {
                continue;
            }
            let state = self.get_block_state(&pos);

            if state.is_air() {
                continue;
            }

            let block = Block::from_state_id(state.id);
            let mut collided = false;

            if block == &Block::MOVING_PISTON {
                // Added from the moving block below, its shape can leave the cell.
                continue;
            }
            if block == &Block::POWDER_SNOW {
                if let Some(shape) =
                    crate::block::blocks::powder_snow::collision_shape_for_entity(entity, &pos)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else if block == &Block::LAVA || block == &Block::WATER {
                if let Some(shape) =
                    Self::liquid_collision_shape_for_entity(entity, self, &pos, state.id)
                {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            } else {
                for shape in state.get_block_collision_shapes_at(&pos) {
                    let shape = shape.at_pos(pos);
                    if shape.intersects(&bounding_box) {
                        collided = true;
                        collisions.push(shape);
                    }
                }
            }

            if collided {
                positions.push((collisions.len(), pos));
            }
        }

        // TODO: a saved moving block is indexed only once its chunk turns active and restores
        // it, so a loaded but inactive chunk gives no moving block collisions until then.
        for pos in self.moving_blocks.near(&bounding_box) {
            let mut collided = false;
            for shape in self.moving_piston_collision_shapes(&pos) {
                let shape = shape.at_pos(pos);
                if shape.intersects(&bounding_box) {
                    collided = true;
                    collisions.push(shape);
                }
            }
            if collided {
                positions.push((collisions.len(), pos));
            }
        }

        (collisions, positions)
    }

    fn liquid_collision_shape_for_entity(
        entity: &dyn EntityBase,
        world: &Self,
        position: &BlockPos,
        state_id: BlockStateId,
    ) -> Option<BoundingBox> {
        if pumpkin_data::block_properties::WaterLikeProperties::from_state_id(state_id).level != 0 {
            return None;
        }
        let mob = entity.get_mob()?;
        let shape = mob.liquid_collision_shape()?;
        let fluid = pumpkin_data::fluid::Fluid::from_state_id(state_id)?;
        (entity.get_entity().is_above_shape(&shape, position)
            && mob.can_stand_on_fluid(fluid)
            && !world.get_fluid(&position.up()).matches_type(fluid))
        .then_some(shape)
    }

    /// Vanilla `findFreePosition`: the point in `allowed_centers` closest to `preferred_center`
    /// where a box of `size` touches no block inside the world border.
    pub fn find_free_position(
        &self,
        source: &dyn EntityBase,
        allowed_centers: &BoundingBox,
        preferred_center: Vector3<f64>,
        size: Vector3<f64>,
    ) -> Option<Vector3<f64>> {
        let (collisions, _) =
            self.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), source);
        let mut free_spots = vec![*allowed_centers];
        {
            let border = self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for shape in collisions {
                if !border.contains(shape.min.x, shape.min.z)
                    || !border.contains(shape.max.x - 1.0E-5, shape.max.z - 1.0E-5)
                {
                    continue;
                }
                let blocked = shape.expand(size.x / 2.0, size.y / 2.0, size.z / 2.0);
                free_spots = free_spots
                    .iter()
                    .flat_map(|spot| spot.subtract(&blocked))
                    .collect();
            }
        }
        free_spots
            .iter()
            .map(|spot| spot.closest_point_to(preferred_center))
            .min_by(|a, b| {
                (*a - preferred_center)
                    .length_squared()
                    .total_cmp(&(*b - preferred_center).length_squared())
            })
    }

    /// `CollisionGetter#noBlockCollision(null, box)`: the empty collision context.
    pub fn is_space_empty(&self, bounding_box: BoundingBox) -> bool {
        self.no_block_collision(None, bounding_box)
    }

    /// No other entity that blocks building overlaps `entity`, ignoring its own vehicle group.
    pub fn is_unobstructed(&self, entity: &Entity) -> bool {
        let bounds = entity.bounding_box.load();
        let root_vehicle = entity.root_vehicle_id();
        let unobstructed = |other: &dyn EntityBase| {
            let other = other.get_entity();
            other.is_removed() || !other.blocks_building || other.root_vehicle_id() == root_vehicle
        };
        self.get_entities_at_box(&bounds)
            .iter()
            .all(|other| unobstructed(other.as_ref()))
            && self
                .get_players_at_box(&bounds)
                .iter()
                .all(|player| player.is_spectator() || unobstructed(player.as_ref()))
    }

    /// A living, non-spectator player is within `range` of `pos`; a negative range matches any.
    pub fn has_nearby_alive_player(&self, pos: Vector3<f64>, range: f64) -> bool {
        self.players.load().iter().any(|player| {
            !player.is_spectator()
                && player.living_entity.is_alive()
                && (range < 0.0
                    || player.get_entity().pos.load().squared_distance_to_vec(&pos) < range * range)
        })
    }

    pub(crate) fn loaded_and_entity_can_stand_on_face(
        &self,
        pos: &BlockPos,
        entity: &dyn EntityBase,
        face: BlockDirection,
    ) -> bool {
        let Some(state) = self.get_block_state_if_loaded(pos) else {
            return false;
        };
        if state.id.to_block() == &Block::POWDER_SNOW {
            crate::block::blocks::powder_snow::collision_shape_for_entity(entity, pos).is_some_and(
                |shape| BlockState::collision_shape_is_face_full(std::iter::once(shape), face),
            )
        } else {
            state.is_collision_face_full(face)
        }
    }

    pub fn no_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        self.no_block_collision(Some(source), bounding_box)
            && self.no_entity_collision(Some(source), bounding_box)
            && self.no_border_collision(source, bounding_box)
    }

    pub fn no_entity_collision(
        &self,
        source: Option<&dyn EntityBase>,
        bounding_box: BoundingBox,
    ) -> bool {
        let average_size = ((bounding_box.max.x - bounding_box.min.x)
            + (bounding_box.max.y - bounding_box.min.y)
            + (bounding_box.max.z - bounding_box.min.z))
            / 3.0;
        if average_size < 1.0E-7 {
            return true;
        }

        let area = bounding_box.expand_all(1.0E-7);
        !self.get_all_at_box(&area).iter().any(|entity| {
            let other = entity.get_entity();
            !entity.is_spectator()
                && source.is_none_or(|source| other.entity_id != source.get_entity().entity_id)
                && entity.is_collidable(source)
                && source
                    .is_none_or(|source| !source.get_entity().is_passenger_of_same_vehicle(other))
        })
    }

    pub fn no_border_collision(&self, source: &dyn EntityBase, bounding_box: BoundingBox) -> bool {
        let border = self
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        !border.is_inside_close_to_border(source.get_entity(), &bounding_box)
            || border.collision_shape_contains(&bounding_box)
    }

    /// Vanilla's `BlockView.getDismountHeight()`.
    /// Returns the Y surface height for dismounting at the given block position,
    /// or `f64::NEG_INFINITY` if no valid surface exists.
    pub fn get_dismount_height(&self, pos: &BlockPos) -> f64 {
        let state = self.get_block_state(pos);
        let max_y = state
            .get_block_collision_shapes_at(pos)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if max_y != f64::NEG_INFINITY {
            return max_y;
        }
        // No collision at pos — check block below
        let below = BlockPos(Vector3::new(pos.0.x, pos.0.y - 1, pos.0.z));
        let below_state = self.get_block_state(&below);
        let below_max_y = below_state
            .get_block_collision_shapes_at(&below)
            .map(|s| s.max.y)
            .fold(f64::NEG_INFINITY, f64::max);
        if below_max_y >= 1.0 {
            below_max_y - 1.0
        } else {
            f64::NEG_INFINITY
        }
    }

    /// Vanilla `ServerChunkCache.tickSpawningChunk`. `in_entity_ticking_range` is vanilla
    /// `DistanceManager.inEntityTickingRange`, the simulation distance: thunder runs only there.
    /// Natural spawning checks the loading level instead: `can_position_tick` is
    /// [`Self::can_position_tick`] of the chunk.
    pub fn tick_spawning_chunk(
        self: &Arc<Self>,
        chunk_pos: Vector2<i32>,
        chunk: &Arc<ChunkData>,
        spawn_list: &Vec<&'static MobCategory>,
        spawn_state: &Arc<SpawnState>,
        in_entity_ticking_range: bool,
        can_position_tick: bool,
    ) {
        chunk.inhabited_time.fetch_add(1, Relaxed);
        if in_entity_ticking_range {
            self.tick_thunder(chunk_pos);
        }
        if spawn_list.is_empty() {
            return;
        }
        // Vanilla `ServerLevel.canSpawnEntitiesInChunk`.
        if !can_position_tick
            || !self
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_chunk(chunk_pos.x, chunk_pos.y)
        {
            return;
        }
        spawn_for_chunk(
            self,
            chunk_pos,
            chunk,
            spawn_state,
            spawn_list,
            self.is_thundering(),
        );
    }

    /// Vanilla `PersistentEntitySectionManager.canPositionTick(ChunkPos)`: the entity section
    /// visibility of the chunk is ticking, that is its loading level is entity ticking, two
    /// below FULL. The simulation distance plays no part.
    pub fn can_position_tick(&self, chunk_pos: Vector2<i32>) -> bool {
        self.level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pos_level
            .get(&chunk_pos)
            .is_some_and(|&level| is_entity_ticking_level(level))
    }

    fn tick_chunk_weather(self: &Arc<Self>, chunk_pos: Vector2<i32>, random_tick_speed: i64) {
        if !self.level.is_chunk_loaded(&chunk_pos) {
            return;
        }
        let mut rand_gen = rng();
        let samples = random_tick_speed.max(0);
        let min_x = chunk_pos.x << 4;
        let min_z = chunk_pos.y << 4;
        for _ in 0..samples {
            if rand_gen.random_range(0..48) == 0 {
                let rand_val = rand_gen.random::<i32>() >> 2;
                let random_pos =
                    BlockPos::new(min_x + (rand_val & 15), 0, min_z + ((rand_val >> 8) & 15));
                self.tick_precipitation(random_pos);
            }
        }
    }

    pub fn tick_precipitation(self: &Arc<Self>, pos: BlockPos) {
        let top_pos = BlockPos::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        );
        let below_pos = top_pos.down();
        let biome = self.get_biome(&top_pos);

        if self.should_freeze_at(biome, &below_pos) {
            crate::block::fluid::form_from_fluid(self, &below_pos, &Block::WATER, &Block::ICE);
        }

        if !self.is_raining() {
            return;
        }

        let max_snow_height = self
            .level_info
            .load()
            .game_rules
            .max_snow_accumulation_height;
        if max_snow_height > 0 && self.should_snow_at(biome, &top_pos) {
            let (top_block, top_state_id) = self.get_block_and_state_id(&top_pos);
            let next_snow_state = if top_block == &Block::SNOW {
                let mut props =
                    pumpkin_data::block_properties::SnowLikeProperties::from_state_id(top_state_id);
                let cap = max_snow_height.min(8) as u8;
                (props.layers < cap).then(|| {
                    props.layers += 1;
                    props.to_state_id(&Block::SNOW)
                })
            } else {
                Some(Block::SNOW.default_state.id)
            };
            if let Some(new_state_id) = next_snow_state {
                let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
                    self.clone(),
                    top_pos,
                    &Block::SNOW,
                );
                if self.fire_block_event(&top_pos, top_block, event).is_some() {
                    self.set_block_state_if(&top_pos, new_state_id, BlockFlags::NOTIFY_ALL, |id| {
                        id == top_state_id
                    });
                }
            }
        }

        let below_biome = self.get_biome(&below_pos);
        if below_biome.weather.has_precipitation() {
            let is_rain = below_biome.weather.warm_enough_to_rain(
                below_pos.0.x,
                below_pos.0.y,
                below_pos.0.z,
                self.sea_level,
            );
            let (below_block, below_state_id) = self.get_block_and_state_id(&below_pos);
            if matches!(
                below_block.id,
                pumpkin_data::BlockId::CAULDRON
                    | pumpkin_data::BlockId::WATER_CAULDRON
                    | pumpkin_data::BlockId::POWDER_SNOW_CAULDRON
            ) {
                crate::block::blocks::cauldron::CauldronBlock::handle_precipitation(
                    self,
                    &below_pos,
                    below_block.id,
                    below_state_id,
                    is_rain,
                );
            }
        }
    }

    fn should_freeze_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if biome
            .weather
            .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        if self.get_block_state_id(pos) != Block::WATER.default_state.id {
            return false;
        }
        let is_water = |neighbor: BlockPos| {
            !self.level.is_chunk_loaded(&neighbor.chunk_position())
                || pumpkin_data::tag::Taggable::has_tag(
                    self.get_fluid(&neighbor),
                    &pumpkin_data::tag::Fluid::MINECRAFT_WATER,
                )
        };
        !(is_water(pos.west())
            && is_water(pos.east())
            && is_water(pos.north())
            && is_water(pos.south()))
    }

    fn should_snow_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if !biome.weather.has_precipitation()
            || biome
                .weather
                .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        let (block, state) = self.get_block_and_state(pos);
        (state.is_air() || block == &Block::SNOW)
            && crate::block::blocks::snow::can_place_at(self, pos)
    }

    fn tick_thunder(self: &Arc<Self>, chunk_pos: Vector2<i32>) {
        if !(self.is_raining() && self.is_thundering()) {
            return;
        }
        self.thunder_rolls.fetch_add(1, Relaxed);
        if rng().random_range(0..100_000) != 0 {
            return;
        }
        let rand_value = rng().random::<i32>() >> 2;
        let random_pos = BlockPos(Vector3::new(
            (chunk_pos.x << 4) + (rand_value & 15),
            (rand_value >> 16) & 15,
            (chunk_pos.y << 4) + ((rand_value >> 8) & 15),
        ));
        let pos = self.find_lightning_target_around(random_pos);
        if !self.is_raining_at(&pos) {
            return;
        }
        let difficulty = crate::entity::mob::equipment::RegionalDifficulty::at(self, pos.to_f64());
        let is_trap = self.level_info.load().game_rules.spawn_mobs
            && rng().random::<f64>() < f64::from(difficulty.effective_difficulty) * 0.01
            && !pumpkin_data::tag::Taggable::has_tag(
                self.get_block(&pos.down()),
                &pumpkin_data::tag::Block::MINECRAFT_LIGHTNING_RODS,
            );
        if is_trap {
            let horse = crate::entity::r#type::from_type(
                &EntityType::SKELETON_HORSE,
                Vector3::new(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z)),
                self,
                uuid::Uuid::new_v4(),
            );
            if let Some(skeleton_horse) =
                horse
                    .cast_any()
                    .downcast_ref::<crate::entity::passive::skeleton_horse::SkeletonHorseEntity>()
            {
                skeleton_horse.set_trap(true);
                crate::entity::ageable::AgeableMob::set_age(skeleton_horse, 0);
            }
            self.spawn_entity(horse);
        }
        let bolt = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos.to_f64().add_raw(0.5, 0.0, 0.5),
            self,
            uuid::Uuid::new_v4(),
        );
        if let Some(lightning) = bolt
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            lightning.set_visual_only(is_trap);
        }
        self.spawn_entity(bolt);
    }

    fn find_lightning_target_around(&self, pos: BlockPos) -> BlockPos {
        let mut center = BlockPos(Vector3::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        ));
        if let Some(rod) = self.find_lightning_rod(center) {
            return rod;
        }
        let max_y = self.dimension.min_y + self.dimension.height - 1;
        let search = BoundingBox::new(
            Vector3::new(
                f64::from(center.0.x),
                f64::from(center.0.y),
                f64::from(center.0.z),
            ),
            Vector3::new(
                f64::from(center.0.x + 1),
                f64::from(max_y + 2),
                f64::from(center.0.z + 1),
            ),
        )
        .expand(3.0, 3.0, 3.0);
        let mut targets: Vec<BlockPos> = self
            .get_entities_at_box(&search)
            .iter()
            .filter_map(|entity| entity.get_living_entity())
            .chain(
                self.get_players_at_box(&search)
                    .iter()
                    .map(|player| &player.living_entity),
            )
            .filter(|living| living.is_alive())
            .map(|living| living.entity.block_pos.load())
            .filter(|pos| self.can_see_sky(pos))
            .collect();
        if !targets.is_empty() {
            return targets.swap_remove(rng().random_range(0..targets.len()));
        }
        if center.0.y == self.dimension.min_y - 1 {
            center = center.up_height(2);
        }
        center
    }

    pub fn sections_to_village(&self, section: SectionPos) -> i32 {
        self.portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sections_to_village(section)
    }

    pub fn is_close_to_village(&self, pos: &BlockPos, section_distance: i32) -> bool {
        section_distance <= PoiStorage::MAX_VILLAGE_DISTANCE
            && self.sections_to_village(SectionPos::of(pos)) <= section_distance
    }

    pub fn is_village(&self, pos: &BlockPos) -> bool {
        self.is_close_to_village(pos, 1)
    }

    fn find_lightning_rod(&self, center: BlockPos) -> Option<BlockPos> {
        let (rod, _) = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .find_closest_where(center, LIGHTNING_ROD_SEARCH_RADIUS, |poi_type, rod_pos| {
                PoiType::from_name(poi_type) == Some(PoiType::LightningRod)
                    && rod_pos.squared_distance(&center)
                        <= LIGHTNING_ROD_SEARCH_RADIUS * LIGHTNING_ROD_SEARCH_RADIUS
                    && rod_pos.0.y
                        == self.get_heightmap_height(WorldSurface, rod_pos.0.x, rod_pos.0.z)
            })?;
        Some(rod.up())
    }

    pub fn get_world_age(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age
    }

    /// Vanilla `MinecraftServer.forceGameTimeSynchronization`.
    ///
    /// Broadcasts current overworld `getGameTime()` with an empty clock map.
    /// Must run before [`crate::world::time::LevelTime::tick`]: the client
    /// already advanced to this number in `ClientLevel.tickTime()`. Sending the
    /// post-increment value, or a clock snapshot, makes `getGameTime()` hold
    /// for two client ticks, so `Entity.limitPistonMovement` does not reset
    /// `pistonDeltas` and clips the second honey/piston step at ±0.51.
    pub fn force_game_time_synchronization(&self, server: &Server) {
        let level_time = self
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        level_time.send_game_time_sync(server);
    }

    pub fn get_time_of_day(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .time_of_day
    }

    pub fn set_time_of_day(&self, time: i64) {
        let level_time = {
            let mut guard = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.set_time(time);
            guard.clone()
        };
        level_time.send_time(self);
    }

    pub fn is_raining(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raining
    }

    pub fn is_raining_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos)
            && self
                .get_biome(pos)
                .weather
                .is_rain_at(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
    }

    pub fn has_precipitation_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos) && self.get_biome(pos).weather.has_precipitation()
    }

    /// Block check matches vanilla `ServerGamePacketListenerImpl.noBlocksAround` (inflated by
    /// `0.0625`, expanded `0.55` downward). The entity scan below the subject's feet stands in
    /// for vanilla's server-side `verticalCollisionBelow` on collidable entities (boats, shulkers,
    /// happy ghasts).
    #[must_use]
    pub fn no_blocks_around(&self, subject: &dyn EntityBase, bb: BoundingBox) -> bool {
        let inflated = bb.expand_all(0.0625);
        let check_box = BoundingBox::new(
            Vector3::new(inflated.min.x, inflated.min.y - 0.55, inflated.min.z),
            inflated.max,
        );
        let min = BlockPos::floored_v(check_box.min);
        let max = BlockPos::floored_v(check_box.max);
        if !self.has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z) {
            return false;
        }
        for pos in BlockPos::iterate(min, max) {
            if !self.get_block_state(&pos).is_air() {
                return false;
            }
        }
        let support_top = bb.min.y + 0.0625;
        let support_box = BoundingBox::new(
            Vector3::new(bb.min.x, check_box.min.y, bb.min.z),
            Vector3::new(bb.max.x, support_top, bb.max.z),
        );
        let subject_id = subject.get_entity().entity_id;
        for other in self
            .entity_index
            .query(self.entities.load_full(), support_box)
        {
            if other.get_entity().entity_id != subject_id && other.is_collidable(Some(subject)) {
                let other_bb = other.get_entity().bounding_box.load();
                if other_bb.max.y <= support_top && other_bb.intersects(&support_box) {
                    return false;
                }
            }
        }
        true
    }

    pub fn set_raining(&self, raining: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::WeatherChangeEvent::new(
                    world_arc, raining,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let mut weather = self
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if weather.raining != raining {
            let thunder = weather.thundering;
            weather.set_weather_parameters(self, 0, 0, raining, thunder);
        }
    }

    pub fn is_thundering(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thundering
    }

    fn can_have_weather(&self) -> bool {
        self.dimension.has_skylight
            && !self.dimension.has_ceiling
            && self.dimension != Dimension::THE_END
    }

    /// Thunder only counts while it rains, in a dimension that has weather.
    pub fn is_thunderstorm(&self) -> bool {
        self.can_have_weather() && self.is_raining() && self.is_thundering()
    }

    pub fn set_thundering(&self, thundering: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::ThunderChangeEvent::new(
                    world_arc, thundering,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let mut weather = self
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if weather.thundering != thundering {
            let raining = weather.raining;
            weather.set_weather_parameters(self, 0, 0, raining, thundering);
        }
    }

    /// Returns the y to spawn at for the given column, keeping `spawn_y` in dimensions with a
    /// ceiling where the top block is the ceiling.
    fn spawn_y_at(&self, position: Vector2<i32>, spawn_y: i32) -> i32 {
        if self.dimension.has_ceiling {
            return spawn_y;
        }
        let top = self.get_top_block(position);
        if top > self.dimension.min_y {
            top + 1
        } else {
            spawn_y
        }
    }

    /// Gets the y position of the first non air block from the top down
    pub fn get_top_block(&self, position: Vector2<i32>) -> i32 {
        let chunk_pos = Vector2::new(position.x >> 4, position.y >> 4);
        let relative_x = (position.x & 15) as usize;
        let relative_z = (position.y & 15) as usize;

        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let height = chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(
                        ChunkHeightmapType::WorldSurface,
                        position.x,
                        position.y,
                        self.dimension.min_y,
                    );

                if height >= self.dimension.min_y {
                    return height;
                }

                for y in (self.dimension.min_y..self.dimension.min_y + self.dimension.height).rev()
                {
                    if let Some(block_id) = chunk
                        .section
                        .get_block_absolute_y(relative_x, y, relative_z)
                        && !is_air(block_id)
                    {
                        return y;
                    }
                }
                self.dimension.min_y
            })
            .unwrap_or(self.dimension.min_y)
    }

    pub fn get_heightmap_height(&self, height_map: ChunkHeightmapType, x: i32, z: i32) -> i32 {
        let chunk_pos = Vector2::new(x >> 4, z >> 4);
        self.level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(height_map, x, z, self.min_y)
            })
            .unwrap_or(self.min_y)
    }

    #[allow(clippy::too_many_lines)]
    pub async fn spawn_bedrock_player(
        &self,
        base_config: &BasicConfiguration,
        player: Arc<Player>,
        server: &Arc<Server>,
    ) {
        static CREATIVE_CONTENT: std::sync::OnceLock<(
            Vec<CreativeGroupInfoPayload>,
            Vec<CreativeItemEntryPayload>,
        )> = std::sync::OnceLock::new();
        static DATA_DRIVEN_BLOCKS: std::sync::OnceLock<Vec<BlockProperty>> =
            std::sync::OnceLock::new();

        let level_info = server.level_info.load();
        let (rain_level, lightning_level) = {
            let weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (weather.rain_level, weather.thunder_level)
        };
        let runtime_id = player.entity_id() as u64;
        let joins_at_saved_position =
            player.joins_at_saved_position() && !self.leaves_place_below(&player).await;
        let (position, yaw, pitch) = if joins_at_saved_position {
            let position = player.position();
            let yaw = player.get_entity().yaw.load(); //info.spawn_angle;
            let pitch = player.get_entity().pitch.load();

            (position, yaw, pitch)
        } else {
            let spawn_position = Vector2::new(level_info.spawn_x, level_info.spawn_z);
            let chunk_pos = Vector2::new(level_info.spawn_x >> 4, level_info.spawn_z >> 4);
            self.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
            let pos_y = self.spawn_y_at(spawn_position, level_info.spawn_y);

            let position = Vector3::new(
                f64::from(level_info.spawn_x) + 0.5,
                f64::from(pos_y),
                f64::from(level_info.spawn_z) + 0.5,
            );
            (position, level_info.spawn_yaw, level_info.spawn_pitch)
        };

        // Keep the server-side transform aligned with the StartGame position. In
        // particular, this ensures an early disconnect persists the real spawn.
        player.living_entity.entity.set_pos(position);
        player.living_entity.entity.set_rotation(yaw, pitch);
        player.living_entity.entity.last_pos.store(position);

        // Todo make the data less spread
        let level_settings = LevelSettings {
            seed: self.level.seed.0,
            spawn_biome_type: 0,
            custom_biome_name: String::new(),
            dimension: VarInt(bedrock_dimension_id(&self.dimension)),
            generator_type: VarInt(1),
            world_gamemode: server
                .defaultgamemode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .gamemode
                .into(),
            hardcore: base_config.hardcore,
            difficulty: VarInt(level_info.difficulty as i32),
            spawn_position: BlockPos::new(
                level_info.spawn_x,
                level_info.spawn_y,
                level_info.spawn_z,
            ),
            has_achievements_disabled: false,
            editor_world_type: VarInt(0),
            is_created_in_editor: false,
            is_exported_from_editor: false,
            editor_level_migration_version: 0,
            day_cycle_stop_time: VarInt(-1),
            education_edition_offer: VarUInt(0),
            has_education_features_enabled: false,
            education_product_id: String::new(),
            rain_level,
            lightning_level,
            has_confirmed_platform_locked_content: false,
            was_multiplayer_intended: true,
            was_lan_broadcasting_intended: true,
            xbox_live_broadcast_setting: GamePublishSetting::Public,
            platform_broadcast_setting: GamePublishSetting::Public,
            commands_enabled: level_info.allow_commands,
            is_texture_packs_required: false,
            rule_data: Vec::new(),
            experiments: Experiments {
                toggles: Vec::new(),
                experiments_ever_toggled: false,
            },
            bonus_chest: false,
            has_start_with_map_enabled: false,
            // TODO Bedrock permission level are different
            permission_level: 2,
            server_simulation_distance: server
                .advanced_config
                .networking
                .bedrock
                .simulation_distance
                .get()
                .into(),
            has_locked_behavior_pack: false,
            has_locked_resource_pack: false,
            is_from_locked_world_template: false,
            is_using_msa_gamertags_only: false,
            is_from_world_template: false,
            is_world_template_option_locked: false,
            is_only_spawning_v1_villagers: false,
            is_disabling_personas: false,
            is_disabling_custom_skins: false,
            emote_chat_muted: false,
            game_version: CURRENT_BEDROCK_MC_VERSION.into(),
            limited_world_width: 0,
            limited_world_height: 0,
            new_nether: true,
            edu_shared_uri_button_name: String::new(),
            edu_shared_uri_link_uri: String::new(),
            override_force_experimental_gameplay_has_value: false,
            chat_restriction_level: 0,
            disable_player_interactions: false,
            server_editor_connection_policy: VarInt(0),
            allow_anonymous_block_drops_in_editor_worlds: false,
        };
        drop(level_info);

        let Some(client) = player.client.bedrock() else {
            return;
        };

        let start_game = CStartGame {
            entity_id: VarLong(runtime_id as _),
            runtime_entity_id: VarULong(runtime_id),
            player_gamemode: player.gamemode.load().into(),
            // Bedrock represents the local player at eye height; Pumpkin stores feet position.
            position: Vector3::new(
                position.x as f32,
                position.y as f32 + player.get_entity().entity_type.eye_height,
                position.z as f32,
            ),
            pitch,
            yaw,
            level_settings,
            level_id: String::new(),
            level_name: "IronPumpkin world".to_string(),
            premium_world_template_id: String::new(),
            is_trial: false,
            // Vanilla rewind window so a tick-tagged `SetActorMotion` can replay a jump
            rewind_history_size: VarInt(40),
            server_authoritative_block_breaking: true,
            current_level_time: self.get_world_age() as _,
            enchantment_seed: VarInt(0),
            block_properties: DATA_DRIVEN_BLOCKS
                .get_or_init(|| {
                    let data = include_bytes!("../../../../assets/bedrock/data_driven_blocks.nbt");
                    let mut blocks: Vec<_> = read_gzip_compound_tag(std::io::Cursor::new(data))
                        .into_iter()
                        .flatten()
                        .filter_map(|(name, tag)| match tag {
                            NbtTag::Compound(properties) => {
                                Some(BlockProperty::new(name, properties))
                            }
                            _ => None,
                        })
                        .collect();
                    blocks.sort_unstable_by(|a, b| a.name.cmp(&b.name));
                    blocks
                })
                .clone(),
            // TODO Make this unique
            multiplayer_correlation_id: Uuid::default().to_string(),
            enable_itemstack_net_manager: true,
            server_version: "IronPumpkin Rust Server".to_string(),
            compound_id: 10,
            compound_len: VarUInt(0),
            compound_end: 0,
            block_registry_checksum: 0,
            world_template_id: Uuid::nil(),
            enable_clientside_generation: false,
            blocknetwork_ids_are_hashed: true,
            server_auth_sounds: true,
            server_join_information: None,
            telemetry: ServerTelemetryData {
                server_id: String::new(),
                scenario_id: String::new(),
                world_id: String::new(),
                owner_id: String::new(),
            },
        };
        client.send_packet(&CJigsawStructureData).await;
        client.send_packet(&CVoxelShapes).await;
        if let Ok(data) = client.serialize_packet(&start_game) {
            client.send_game_packet(data).await;
        }

        if let Ok(data) = client.serialize_packet(&CCreakingPropertySchema) {
            client.send_game_packet(data).await;
        }

        if let Ok(data) = client.serialize_packet(&CBiomeDefinitionList) {
            client.send_game_packet(data).await;
        }

        let item_registry = CItemRegistry {
            items: BedrockItem::ALL_BEDROCK_ITEMS
                .iter()
                .map(|b| ItemData {
                    item_name: b.registry_key.into(),
                    item_id: b.id,
                    is_component_based: b.component_based,
                    item_version: VarInt::from(match b.version {
                        BedrockItemVersion::Legacy => 0,
                        BedrockItemVersion::DataDriven => 1,
                        BedrockItemVersion::None => 2,
                    }),
                    component_data: b.definition_components.into(),
                })
                .collect::<Vec<_>>(),
        };
        if let Ok(data) = client.serialize_packet(&item_registry) {
            client.send_game_packet(data).await;
        }

        let (groups, entries) = CREATIVE_CONTENT.get_or_init(|| {
            let groups = pumpkin_data::bedrock_creative::CREATIVE_GROUPS
                .iter()
                .map(|g| {
                    let creative_category = match g.category {
                        1 => CreativeCategory::Construction,
                        2 => CreativeCategory::Nature,
                        3 => CreativeCategory::Equipment,
                        4 => CreativeCategory::Items,
                        5 => CreativeCategory::ItemCommandOnly,
                        _ => CreativeCategory::Undefined,
                    };
                    let icon_item = if g.icon_item_id != 0 {
                        NetworkItemDescriptor {
                            id: VarInt::from(g.icon_item_id),
                            stack_size: 1,
                            aux_value: VarUInt(g.icon_item_aux_value),
                            block_runtime_id: VarInt(0),
                            nbt_data: pumpkin_nbt::Nbt::default(),
                            place_on_blocks: Vec::new(),
                            destroy_blocks: Vec::new(),
                            shield_blocking_tick: 0,
                        }
                    } else {
                        NetworkItemDescriptor::default()
                    };

                    CreativeGroupInfoPayload {
                        creative_category,
                        name: g.name.to_string(),
                        group_icon_item: icon_item,
                    }
                })
                .collect::<Vec<_>>();

            let entries = pumpkin_data::bedrock_creative::CREATIVE_ENTRIES
                .iter()
                .enumerate()
                .map(|(i, e)| CreativeItemEntryPayload {
                    id: VarUInt((i + 1) as u32),
                    item: NetworkItemDescriptor {
                        id: VarInt::from(e.item_id),
                        stack_size: 1,
                        aux_value: VarUInt(e.item_aux_value),
                        block_runtime_id: VarInt(0),
                        nbt_data: pumpkin_nbt::Nbt::default(),
                        place_on_blocks: Vec::new(),
                        destroy_blocks: Vec::new(),
                        shield_blocking_tick: 0,
                    },
                    group_index: VarUInt(e.group_index),
                })
                .collect::<Vec<_>>();

            (groups, entries)
        });
        let creative_content = CCreativeContent { groups, entries };
        if let Ok(data) = client.serialize_packet(&creative_content) {
            client.send_game_packet(data).await;
        }

        let crafting_data = pumpkin_protocol::bedrock::client::CCraftingData {
            recipes: crate::net::bedrock::recipe::crafting_data(&server.recipe_manager),
            clean_recipes: true,
        };
        if let Ok(data) = client.serialize_packet(&crafting_data) {
            client.send_game_packet(data).await;
        }

        player.on_screen_handler_opened(&player.player_screen_handler);

        {
            let mut abilities = player
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            abilities.set_for_gamemode(player.gamemode.load());
        };

        let entity = &player.get_entity();
        let metadata = entity.bedrock_metadata();

        let actor_data = CSetActorData {
            target_runtime_id: VarULong(runtime_id),
            actor_data: metadata,
            synced_properties: PropertySyncData {
                int_entries_list: HashMap::new(),
                float_entries_list: HashMap::new(),
            },
            tick: VarULong(0),
        };
        if let Ok(data) = client.serialize_packet(&actor_data) {
            client.send_game_packet(data).await;
        }
        player.send_abilities_update();

        {
            let command_dispatcher = server.command_dispatcher.load();
            client_suggestions::send_bedrock_commands_packet(&player, server, &command_dispatcher);
        };

        client
            .enqueue_client_packet(&CUpdateAttributes {
                target_runtime_id: VarULong(runtime_id),
                attribute_list: vec![
                    AttributeData {
                        min_value: 0.0,
                        max_value: 3.402_823_5E38,
                        current_value: 0.1,
                        default_min_value: 0.0,
                        default_max_value: 3.402_823_5E38,
                        default_value: 0.1,
                        name: "minecraft:movement".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 3.402_823_5E38,
                        current_value: 0.02,
                        default_min_value: 0.0,
                        default_max_value: 3.402_823_5E38,
                        default_value: 0.02,
                        name: "minecraft:underwater_movement".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 1.0,
                        current_value: 0.08,
                        default_min_value: 0.0,
                        default_max_value: 1.0,
                        default_value: 0.08,
                        name: "minecraft:gravity".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 400.0,
                        current_value: 400.0,
                        default_min_value: 0.0,
                        default_max_value: 400.0,
                        default_value: 400.0,
                        name: "minecraft:air".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 20.0,
                        current_value: player.living_entity.health.load(),
                        default_min_value: 0.0,
                        default_max_value: 20.0,
                        default_value: 20.0,
                        name: "minecraft:health".to_string(),
                        modifiers: Vec::new(),
                    },
                    AttributeData {
                        min_value: 0.0,
                        max_value: 20.0,
                        current_value: player.hunger_manager.level.load().into(),
                        default_min_value: 0.0,
                        default_max_value: 20.0,
                        default_value: 20.0,
                        name: "minecraft:player.hunger".to_string(),
                        modifiers: Vec::new(),
                    },
                ],
                tick: VarULong(0),
            })
            .await;

        let gameprofile = &player.gameprofile;
        self.broadcast_new_player(&player, Some(gameprofile.id));

        // Vanilla `level.addNewPlayer`: in-range viewers get the spawn from the tracker.
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);

        self.send_player_equipment(&player);
        player
            .living_entity
            .send_current_equipment_attribute_modifiers();

        // Broadcast metadata to Java players so they can correctly interact with the new player
        let skin_parts = player.config.load().skin_parts;

        self.broadcast_skin_parts(
            &[gameprofile.id],
            runtime_id as i32,
            skin_parts,
            &actor_data,
        );

        let players = server.player_list();
        for existing in players.iter().filter(|p| {
            p.gameprofile.id != gameprofile.id && p.tab_list_listed.load(Ordering::Relaxed)
        }) {
            Self::enqueue_bedrock_player_list_entry(
                server,
                client,
                existing,
                &existing.bedrock_player_list(),
            );
        }
        // Actors come from the tracker, in range only.
        self.pair_new_player_with_tracked_entities(&player);
        player.has_played_before.store(true, Ordering::Relaxed);

        self.announce_player_join(&player, server).await;
    }

    /// Fires the join event after a player has entered this world.
    pub async fn announce_player_join(&self, player: &Arc<Player>, server: &Arc<Server>) {
        let msg_comp = TextComponent::translate_cross(
            translation::java::MULTIPLAYER_PLAYER_JOINED,
            translation::bedrock::MULTIPLAYER_PLAYER_JOINED,
            [TextComponent::text(player.gameprofile.name.clone())],
        )
        .color_named(NamedColor::Yellow);

        crate::plugin::attachments::sync_player(player);
        let mut event = PlayerJoinEvent::new(player.clone(), msg_comp);
        event = server.plugin_manager.fire(server, event).await;

        if !event.cancelled {
            server.broadcast_editioned(
                &CSystemChatMessage::new(&event.join_message, false),
                &Self::component_to_bedrock_text(
                    &event.join_message,
                    pumpkin_util::translation::Locale::EnUs,
                ),
            );
            info!("{}", event.join_message.to_pretty_console());
        }
        server.notify_update_if_op(player);
        // Vanilla `PrepareSpawnTask.spawn` loads the ride after `PlayerList.placeNewPlayer`.
        player.load_and_spawn_parent_vehicle();
    }

    /// `false` when the connection closed while the spawn waited for chunks: like vanilla
    /// `PrepareSpawnTask.close`, the player never joined.
    #[expect(clippy::too_many_lines)]
    pub async fn spawn_java_player(
        &self,
        base_config: &BasicConfiguration,
        player: &Arc<Player>,
        server: &Arc<Server>,
    ) -> bool {
        let dimensions: Vec<ResourceLocation> = server
            .dimensions
            .iter()
            .map(|d| ResourceLocation::from(d.minecraft_name))
            .collect();

        // This code follows the vanilla packet order
        let entity_id = player.entity_id();
        let gamemode = player.gamemode.load();
        debug!(
            "spawning player {}, entity id {}",
            player.gameprofile.name, entity_id
        );

        let Some(client) = player.client.java() else {
            return true;
        };
        let last_death_location = player
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // Send the login packet for our new player
        client
            .send_packet(&CLogin::new(
                entity_id,
                base_config.hardcore,
                &dimensions,
                server
                    .advanced_config
                    .networking
                    .java
                    .max_players
                    .try_into()
                    .unwrap_or(u16::MAX.into()),
                server
                    .advanced_config
                    .networking
                    .java
                    .view_distance
                    .get()
                    .into(), //  TODO: view distance
                server
                    .advanced_config
                    .networking
                    .java
                    .simulation_distance
                    .get()
                    .into(), // TODO: sim view dinstance
                false,
                true,
                false,
                PlayerSpawnData::new(
                    self.dimension.clone(),
                    biome::hash_seed(self.level.seed.0), // seed
                    gamemode as u8,
                    player
                        .previous_gamemode
                        .load()
                        .map_or(-1, |gamemode| gamemode as i8),
                    false,
                    self.is_flat(),
                    last_death_location,
                    VarInt(player.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                    self.sea_level.into(),
                ),
                server.advanced_config.networking.java.online_mode,
                // This should stay true even when reports are disabled.
                // It prevents the annoying popup when joining the server.
                true,
            ))
            .await;

        // tab list before `level.addNewPlayer`.
        // Java drops a player spawn whose info entry is missing and never retries,
        // so this must precede entity tracking and the first chunks.
        self.broadcast_new_player(player, None);

        let mut players = server.player_list();
        players.retain(|p| p.gameprofile.id != player.gameprofile.id);
        Self::enqueue_java_player_list_snapshot(
            server,
            client,
            &players,
            base_config.allow_chat_reports,
        );

        // Send the current ticking state to the new player so they are in sync.
        server.tick_rate_manager.update_joining_player(player).await;

        // Permissions
        player.send_permission_lvl_update();

        // Difficulty of the world
        player.send_difficulty_update();
        {
            let command_dispatcher = server.command_dispatcher.load();

            client_suggestions::send_c_commands_packet(player, server, &command_dispatcher);
        };
        if client.version.load() < JavaMinecraftVersion::V_1_20_2
            && client.version.load() >= JavaMinecraftVersion::V_1_13
        {
            let version = client.version.load();
            let mut tags = Vec::new();
            for &key in pumpkin_data::tag::RegistryKey::NETWORK_KEYS {
                if pumpkin_data::tag::get_registry_key_tags(version, key)
                    .is_some_and(|map| !map.is_empty())
                {
                    tags.push(key);
                }
            }
            let packet = pumpkin_protocol::java::client::play::CUpdateTagsPlay::new(&tags);
            client.send_packet(&packet).await;
        }

        let joins_at_saved_position = player.joins_at_saved_position()
            && !tokio::select! {
                biased;
                () = client.await_close_interrupt() => return false,
                leaves = self.leaves_place_below(player) => leaves,
            };
        let (position, yaw, pitch) = if joins_at_saved_position {
            let position = player.position();
            let yaw = player.get_entity().yaw.load(); //info.spawn_angle;
            let pitch = player.get_entity().pitch.load();

            (position, yaw, pitch)
        } else {
            let info = &self.level_info.load();
            let spawn_position = Vector2::new(info.spawn_x, info.spawn_z);
            let chunk_pos = Vector2::new(info.spawn_x >> 4, info.spawn_z >> 4);
            if self.fetch_spawn_chunk(client, chunk_pos).await.is_none() {
                return false;
            }
            let pos_y = self.spawn_y_at(spawn_position, info.spawn_y);

            let position = Vector3::new(
                f64::from(info.spawn_x) + 0.5,
                f64::from(pos_y),
                f64::from(info.spawn_z) + 0.5,
            );
            (position, info.spawn_yaw, info.spawn_pitch)
        };

        // Load chunks around the real spawn position before teleporting the client there.
        player.living_entity.entity.set_pos(position);
        player.living_entity.entity.set_rotation(yaw, pitch);
        player.living_entity.entity.last_pos.store(position);
        chunker::update_position(player);
        let center_chunk = player.living_entity.entity.chunk_pos.load();
        if self.fetch_spawn_chunk(client, center_chunk).await.is_none() {
            return false;
        }
        if !self.send_center_chunk(player).await {
            return false;
        }

        debug!("Sending player teleport to {}", player.gameprofile.name);
        player.request_teleport(position, yaw, pitch);

        // Vanilla pairs after the teleport; range, watched section and chunk readiness need the spawn position.
        self.pair_new_player_with_tracked_entities(player);

        // Vanilla `level.addNewPlayer`: in-range viewers get the spawn from the tracker.
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);

        // Broadcast metadata to Java players so they can correctly interact with the new player
        let skin_parts = player.config.load().skin_parts;

        self.broadcast_skin_parts(
            &[player.gameprofile.id],
            entity_id,
            skin_parts,
            &CSetActorData {
                target_runtime_id: VarULong(entity_id as u64),
                actor_data: player.get_entity().bedrock_metadata(),
                synced_properties: PropertySyncData {
                    int_entries_list: HashMap::new(),
                    float_entries_list: HashMap::new(),
                },
                tick: VarULong(0),
            },
        );

        // Sync existing players' world-local entity data.
        let id = player.gameprofile.id;
        for existing_player in self
            .players
            .load()
            .iter()
            .filter(|c| c.gameprofile.id != id)
        {
            let config = existing_player.config.load();
            let mut buf = Vec::new();
            {
                let meta = Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION,
                    config.skin_parts,
                );
                let _ = meta.write(&mut buf, &client.encoding_key());
            };
            {
                let meta = Metadata::new(
                    pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMIZATION_ID,
                    config.skin_parts,
                );
                let _ = meta.write(&mut buf, &client.encoding_key());
            };
            drop(config);
            // END
            buf.put_u8(255);
            client
                .enqueue_client_packet(&CSetEntityMetadata::new(
                    existing_player.get_entity().entity_id.into(),
                    buf.into(),
                ))
                .await;

            {
                let held_item = existing_player.inventory.held_item();
                let equipment_list = {
                    let mut equipment_list =
                        vec![(EquipmentSlot::MAIN_HAND.discriminant(), held_item.clone())];

                    let equipment_guard = existing_player
                        .inventory
                        .entity_equipment
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (slot, item_stack) in &equipment_guard.equipment {
                        equipment_list.push((slot.discriminant(), item_stack.clone()));
                    }
                    equipment_list
                };

                let equipment: Vec<(i8, ItemStackSerializer)> = equipment_list
                    .iter()
                    .map(|(slot, stack)| (*slot, ItemStackSerializer::from(stack.clone())))
                    .collect();

                let je_packet = CSetEquipment::new(existing_player.entity_id().into(), equipment);

                let be_mob_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
                    target_runtime_id: (existing_player.entity_id() as u64).into(),
                    item: (&held_item).into(),
                    slot: 0,
                    selected_slot: 0,
                    container_id: 0,
                };

                player
                    .client
                    .enqueue_packet_editioned(&je_packet, &be_mob_equipment)
                    .await;
            }
        }
        player.send_client_information();

        player.send_abilities_update();

        // Sync selected slot
        player.enqueue_set_held_item_packet(&CSetSelectedSlot::new(
            player.get_inventory().get_selected_slot() as i8,
        ));
        crate::plugin::server_events::datapack_sync(server, Some(player));
        if let crate::net::ClientPlatform::Java(java_client) = player.client.as_ref() {
            crate::server::recipe::send_update_recipes(java_client);
        }
        crate::plugin::data_maps::sync_player(player);

        if client.version.load() >= JavaMinecraftVersion::V_1_20_2 {
            // Start waiting for level chunks. Sets the "Loading Terrain" screen (Added in 1.20.2)
            debug!("Sending waiting chunks to {}", player.gameprofile.name);
            client
                .send_packet(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0))
                .await;
        }
        crate::plugin::attachments::sync_level(self, player);

        self.worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .init_client(client);

        // Sends initial time
        player.send_time(self);

        // Sends initial scoreboard state
        server.initialize_scoreboard(player);

        let (spawn_block_pos, yaw, pitch, spawn_dimension) = {
            let level_info_lock = self.level_info.load();
            (
                BlockPos::new(
                    level_info_lock.spawn_x,
                    level_info_lock.spawn_y,
                    level_info_lock.spawn_z,
                ),
                level_info_lock.spawn_yaw,
                level_info_lock.spawn_pitch,
                level_info_lock.spawn_dimension.clone(),
            )
        };

        client
            .send_packet(&CPlayerSpawnPosition::new(
                spawn_block_pos,
                yaw,
                pitch,
                spawn_dimension,
            ))
            .await;

        // Send initial weather state
        let (is_raining, rain_level, thunder_level) = {
            let weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                weather.raining,
                weather.rain_level.clamp(0.0, 1.0),
                weather.thunder_level.clamp(0.0, 1.0),
            )
        };
        if is_raining {
            client
                .enqueue_client_packet(&CGameEvent::new(GameEvent::BeginRaining, 0.0))
                .await;

            client
                .enqueue_client_packet(&CGameEvent::new(GameEvent::RainLevelChange, rain_level))
                .await;
            client
                .enqueue_client_packet(&CGameEvent::new(
                    GameEvent::ThunderLevelChange,
                    thunder_level,
                ))
                .await;
        }

        server.send_custom_bossbars(player);

        player.has_played_before.store(true, Ordering::Relaxed);
        player.on_screen_handler_opened(&player.player_screen_handler);

        player.send_active_effects();
        player.breath_manager.send_air_supply(player);
        self.send_player_equipment(player);
        player
            .living_entity
            .send_current_equipment_attribute_modifiers();

        if let crate::net::ClientPlatform::Java(java_client) = player.client.as_ref()
            && server.advanced_config.recipe.send_recipes
            && java_client.version.load() >= JavaMinecraftVersion::V_1_21_2
        {
            let settings_packet = CRecipeBookSettings::default_closed();
            if let Ok(data) = java_client.serialize_packet(&settings_packet) {
                java_client.send_packet_now(data).await;
            }
            let index = pumpkin_inventory::recipe_index::current();
            let add_packet = pumpkin_protocol::codec::recipe_book::CRecipeBookEntries::all(
                true,
                index.book(),
                index.dynamic_recipes(),
            );
            if let Ok(data) = java_client.serialize_packet(&add_packet) {
                java_client.send_packet_now(data).await;
            }
        }
        self.announce_player_join(player, server).await;
        true
    }

    /// `Level::get_or_fetch_chunk` that gives up when `client` closes first.
    async fn fetch_spawn_chunk(&self, client: &JavaClient, pos: Vector2<i32>) -> Option<SyncChunk> {
        tokio::select! {
            biased;
            () = client.await_close_interrupt() => None,
            chunk = self.level.get_or_fetch_chunk(pos, Clone::clone) => Some(chunk),
        }
    }

    fn send_player_equipment(&self, from: &Player) {
        let held_item = from.inventory.held_item();
        let mut equipment_list = vec![(EquipmentSlot::MAIN_HAND.discriminant(), held_item.clone())];

        let equipment_guard = from
            .inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (slot, item_stack) in &equipment_guard.equipment {
            equipment_list.push((slot.discriminant(), item_stack.clone()));
        }
        drop(equipment_guard);

        let equipment: Vec<(i8, ItemStackSerializer)> = equipment_list
            .iter()
            .map(|(slot, stack)| (*slot, ItemStackSerializer::from(stack.clone())))
            .collect();
        let je_packet = CSetEquipment::new(from.entity_id().into(), equipment);

        let be_mob_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
            target_runtime_id: (from.entity_id() as u64).into(),
            item: (&held_item).into(),
            slot: 0,
            selected_slot: 0,
            container_id: 0,
        };
        let be_offhand_equipment = pumpkin_protocol::bedrock::client::CMobEquipment {
            target_runtime_id: (from.entity_id() as u64).into(),
            item: (&from.inventory.get_slot(
                pumpkin_inventory::player::player_inventory::PlayerInventory::OFF_HAND_SLOT,
            ))
                .into(),
            slot: 0,
            selected_slot: 0,
            container_id: 119,
        };
        let be_armor_equipment = from.living_entity.bedrock_armor_packet(&[]);

        self.send_to_tracking_players_editioned(from.get_entity(), &je_packet, &be_mob_equipment);
        self.send_to_tracking_players_bedrock(from.get_entity(), &be_offhand_equipment);
        self.send_to_tracking_players_bedrock(from.get_entity(), &be_armor_equipment);
    }

    pub fn send_world_info(&self, player: &Arc<Player>) {
        if let ClientPlatform::Java(client) = player.client.as_ref() {
            self.worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .init_client(client);
        }

        // TODO: World spawn (compass stuff)

        if let ClientPlatform::Java(client) = player.client.as_ref()
            && client.version.load() >= JavaMinecraftVersion::V_1_20_2
        {
            player.try_send_client_packet(&CGameEvent::new(GameEvent::StartWaitingChunks, 0.0));
        }
        crate::plugin::attachments::sync_level(self, player);

        player.send_client_information();
        // The client just re-created the player entity (respawn or dimension change), so
        // it dropped its entity data; push it again or things like the second skin layer
        // stay hidden until the next change.
        player.get_entity().refresh_synced_data();

        chunker::update_position(player);
        // Update commands

        // Vanilla `PlayerList.sendAllPlayerInfo`: the health stays, the next tick resends it.
        player.reset_sent_info();
    }

    pub fn explode(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction));
        self.run_explosion(&explosion);
    }

    /// Explodes at `position` with `source` as the entity that exploded.
    pub fn explode_from(
        self: &Arc<Self>,
        source: &dyn EntityBase,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
    ) {
        let explosion = Explosion::new(power, position, self.get_block_interaction(interaction))
            .with_source(source);
        self.run_explosion(&explosion);
    }

    pub fn explode_with_calculator(
        self: &Arc<Self>,
        position: Vector3<f64>,
        power: f32,
        interaction: ExplosionInteraction,
        damage_calculator: Option<Arc<dyn ExplosionDamageCalculator>>,
    ) {
        let mut explosion =
            Explosion::new(power, position, self.get_block_interaction(interaction));
        if let Some(calc) = damage_calculator {
            explosion = explosion.with_damage_calculator(calc);
        }
        self.run_explosion(&explosion);
    }

    #[must_use]
    pub fn get_block_interaction(&self, interaction: ExplosionInteraction) -> BlockInteraction {
        let game_rules = &self.level_info.load().game_rules;
        match interaction {
            ExplosionInteraction::None => BlockInteraction::Keep,
            ExplosionInteraction::Block => {
                Self::get_destroy_type(game_rules.block_explosion_drop_decay)
            }
            ExplosionInteraction::Mob => {
                if game_rules.mob_griefing {
                    Self::get_destroy_type(game_rules.mob_explosion_drop_decay)
                } else {
                    BlockInteraction::Keep
                }
            }
            ExplosionInteraction::Tnt => {
                Self::get_destroy_type(game_rules.tnt_explosion_drop_decay)
            }
            ExplosionInteraction::Trigger => BlockInteraction::TriggerBlock,
        }
    }

    #[must_use]
    pub const fn get_destroy_type(drop_decay: bool) -> BlockInteraction {
        if drop_decay {
            BlockInteraction::DestroyWithDecay
        } else {
            BlockInteraction::Destroy
        }
    }

    pub fn run_explosion(self: &Arc<Self>, explosion: &Explosion<'_>) {
        let position = explosion.center();
        let power = explosion.power();
        if crate::plugin::level_events::explosion_start(
            self,
            position,
            power,
            explosion
                .source()
                .map_or(0, |source| source.get_entity().entity_id),
        ) {
            return;
        }
        let Some(block_count) = explosion.explode_inner(self) else {
            return;
        };
        let particle = explosion.particle();
        let sound = IdOr::<SoundEvent>::Id(explosion.sound() as u16);
        for player in self.players.load().iter() {
            if player.position().squared_distance_to_vec(&position) > 4096.0 {
                continue;
            }
            player.try_send_client_packet(&CExplosion::new(
                position,
                power,
                block_count as i32,
                None,
                VarInt(particle as i32),
                sound.clone(),
            ));
        }
    }

    pub(crate) fn despawn_dead_java_player_for_bedrock(&self, subject: &Entity) {
        let Some(player) = self.get_player_by_id(subject.entity_id) else {
            return;
        };
        if matches!(player.client.as_ref(), ClientPlatform::Java(_)) {
            self.broadcast_to_chunk_bedrock(
                subject.chunk_pos.load(),
                &CRemoveActor::new(VarLong(subject.entity_id.into())),
            );
        }
    }

    async fn refresh_java_player_for_bedrock(&self, subject: &Player) {
        if !matches!(subject.client.as_ref(), ClientPlatform::Java(_)) {
            return;
        }

        let (player_list, add_player) = subject.bedrock_spawn_packets();
        let remove = CRemoveActor::new(VarLong(subject.entity_id().into()));

        let Some(tracked) = self.entity_tracker.get_tracked_entity(subject.entity_id()) else {
            return;
        };
        for recipient in self.players.load().iter() {
            if tracked.is_seen_by(&recipient.gameprofile.id)
                && let ClientPlatform::Bedrock(client) = recipient.client.as_ref()
            {
                client.send_packet(&remove).await;
                client.send_packet(&player_list).await;
                client.send_packet(&add_player).await;
                if !subject.tab_list_listed.load(Ordering::Relaxed)
                    && let Ok(data) =
                        client.serialize_packet(&subject.bedrock_player_list_removal())
                {
                    let id = subject.gameprofile.id;
                    client.try_enqueue_packet_data_filtering(
                        data,
                        |_| {
                            let visibility = subject
                                .tab_list_visibility
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            (!subject.tab_list_listed.load(Ordering::Relaxed)).then_some(visibility)
                        },
                        |extra| {
                            entity_tracker::TrackedEntity::without_list_entry(
                                extra,
                                id,
                                CPlayerList::ACTION_REMOVE,
                            )
                        },
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn respawn_player(self: &Arc<Self>, player: &Arc<Player>, alive: bool) {
        let last_death_location = player
            .last_death_location
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let data_kept = u8::from(alive);

        let server = self.server.upgrade();
        let default_world = server
            .as_ref()
            .map_or_else(|| self.clone(), |s| s.find_respawn_dimension());

        // Copy spawn info from default world level_info to avoid holding lock across await
        let (spawn_x, spawn_y, spawn_z, spawn_yaw, spawn_pitch, keep_inventory) = {
            let info = default_world.level_info.load();
            (
                info.spawn_x,
                info.spawn_y,
                info.spawn_z,
                info.spawn_yaw,
                info.spawn_pitch,
                info.game_rules.keep_inventory,
            )
        };

        // Get respawn position and dimension
        let personal_spawn = player.resolve_respawn_point(true).await;
        let spawn_block_is_gone = personal_spawn.is_ok();
        let (position, yaw, pitch, respawn_dimension) = if let Ok(Some(respawn)) = personal_spawn {
            (
                respawn.position,
                respawn.yaw,
                respawn.pitch,
                respawn.dimension,
            )
        } else {
            // No valid respawn point - send notification if player had one set
            if player
                .respawn_point
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            {
                player
                    .send_client_packet(&CGameEvent::new(GameEvent::NoRespawnBlockAvailable, 0.0))
                    .await;
                let mut guard = player
                    .respawn_point
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(point) = guard.as_ref()
                    && !point.force
                    && spawn_block_is_gone
                {
                    *guard = None;
                }
            }

            // FIXME: This spawn position calculation is incorrect. Should use vanilla's
            // proper spawn position calculation (see #1381). The y-level calculation
            // needs to account for spawn radius and find a safe spawn position.
            let chunk_pos = Vector2::new(spawn_x >> 4, spawn_z >> 4);
            default_world
                .level
                .get_or_fetch_chunk(chunk_pos, |_| ())
                .await;
            let pos_y = default_world.spawn_y_at(Vector2::new(spawn_x, spawn_z), spawn_y);

            (
                Vector3::new(
                    f64::from(spawn_x) + 0.5,
                    f64::from(pos_y),
                    f64::from(spawn_z) + 0.5,
                ),
                spawn_yaw,
                spawn_pitch,
                default_world.dimension.clone(),
            )
        };

        let crate::plugin::player_events::RespawnPosition {
            position,
            yaw,
            pitch,
            dimension: respawn_dimension,
        } = crate::plugin::player_events::respawn_position(
            server.as_ref(),
            player,
            crate::plugin::player_events::RespawnPosition {
                position,
                yaw,
                pitch,
                dimension: respawn_dimension,
            },
            alive,
        )
        .await;

        // Candidate destination world for a cross-dimension respawn.
        let candidate_world = if respawn_dimension == self.dimension {
            None
        } else {
            server.as_ref().map_or_else(
                || {
                    warn!("Could not get server for cross-dimension respawn");
                    None
                },
                |s| {
                    let worlds = s.worlds.load();
                    worlds
                        .iter()
                        .find(|w| w.dimension == respawn_dimension)
                        .cloned()
                },
            )
        };

        // Fire PlayerChangeWorldEvent (cancellable) before the transfer; it runs before
        // the non-cancellable PlayerRespawnEvent, which observes the resolved world.
        let (resolved_world, position, yaw, pitch) = if let Some(new_world) = candidate_world {
            if let Some(ref s) = server {
                let mut event = PlayerChangeWorldEvent {
                    player: player.clone(),
                    previous_world: self.clone(),
                    new_world: new_world.clone(),
                    position,
                    yaw,
                    pitch,
                    cancelled: false,
                };
                event = s.plugin_manager.fire(s, event).await;

                let destination = event.new_world;
                // The world stays in the server until the player is in its list.
                let arrival = destination.admit();
                let is_refused = arrival.is_none() && destination.uuid != self.uuid;
                if event.cancelled || is_refused {
                    (None, position, yaw, pitch)
                } else {
                    let position = event.position;
                    let yaw = event.yaw;
                    let pitch = event.pitch;

                    // Skip the transfer if redirected back to the current world.
                    if destination.uuid != self.uuid {
                        if !destination.can_enter_chunk(player, position).await {
                            return;
                        }
                        debug!(
                            "Cross-dimension respawn: {} -> {}",
                            self.dimension.minecraft_name, destination.dimension.minecraft_name
                        );

                        // Detach from the old world before publishing into the new one, so no
                        // observer sees the player in a world whose chunk manager doesn't match.
                        if self.remove_player(player, false).await.is_none() {
                            return;
                        }
                        let watched = player.watched_section.load();
                        player.unload_watched_chunks(self);
                        crate::plugin::level_events::chunk_unwatch(
                            player,
                            self,
                            watched.all_chunks_within(),
                        );
                        player.change_world_chunks(&destination);
                        player.living_entity.entity.set_world(destination.clone());
                        destination.players.rcu(|current_list| {
                            let mut new_list = (**current_list).clone();
                            new_list.push(player.clone());
                            new_list
                        });
                        destination.update_sleeping_player_list();
                    }
                    drop(arrival);

                    (Some(destination), position, yaw, pitch)
                }
            } else {
                warn!("Server dropped during cross-dimension respawn");
                (None, position, yaw, pitch)
            }
        } else {
            if respawn_dimension != self.dimension {
                warn!(
                    "Target world {:?} not found, using world spawn in {:?}",
                    respawn_dimension, self.dimension
                );
            }
            (None, position, yaw, pitch)
        };

        // Cancelled or unresolved cross-dimension respawns fall back to the current
        // world's spawn below; otherwise the resolved values from the event apply.
        let (target_world, position, yaw, pitch) = resolved_world.as_ref().map_or_else(
            || (self.clone(), position, yaw, pitch),
            |new_world| (new_world.clone(), position, yaw, pitch),
        );

        if target_world.uuid == self.uuid && !target_world.can_enter_chunk(player, position).await {
            return;
        }
        player.forget_unread_position();
        // Send respawn packet with target dimension (using send_packet_now to ensure proper order)
        player
            .send_client_packet(&CRespawn::new(
                PlayerSpawnData::new(
                    target_world.dimension.clone(),
                    biome::hash_seed(target_world.level.seed.0),
                    player.gamemode.load() as u8,
                    player.gamemode.load() as i8,
                    false,
                    target_world.is_flat(),
                    last_death_location,
                    VarInt(player.get_entity().portal_cooldown.load(Ordering::Relaxed) as i32),
                    target_world.sea_level.into(),
                ),
                data_kept,
            ))
            .await;

        // Inform the client of the default spawn position so the client doesn't
        // fall back to (0, 2, 0) while the world reloads (fixes rubberbanding).
        // This must be sent after the CRespawn packet for proper client positioning.
        let spawn_block_pos = BlockPos(Vector3::new(
            position.x.round() as i32,
            position.y.round() as i32,
            position.z.round() as i32,
        ));
        let bedrock_dimension = bedrock_dimension_id(&target_world.dimension);
        player
            .send_packet_now_editioned(
                &CPlayerSpawnPosition::new(
                    spawn_block_pos,
                    yaw,
                    pitch,
                    target_world.dimension.minecraft_name.to_string(),
                ),
                &pumpkin_protocol::bedrock::client::CSetSpawnPosition {
                    spawn_position_type:
                        pumpkin_protocol::bedrock::client::SpawnPositionType::WorldRespawn,
                    block_position: spawn_block_pos,
                    dimension_type: bedrock_dimension.into(),
                    spawn_block_pos,
                },
            )
            .await;

        // Vanilla `restartClientLoadTimerAfterRespawn`: invulnerable and still until loaded
        player.set_client_loaded(false);
        // The reset takes the experience: a handler of `PlayerEvent.Clone` reads it from the
        // snapshot.
        let clone_snapshot = crate::plugin::player_events::clone_snapshot(player);
        if !keep_inventory {
            player.set_experience(0, 0.0, 0);
            player.inventory.clear();
        }
        player.inventory.end_death();

        player.get_entity().set_pos(position);
        player.get_entity().set_rotation(yaw, pitch);
        player.get_entity().last_pos.store(position);
        // Restore health last so pickups only resume at the respawn position.
        // A player that comes back from the End did not die, so it keeps its inactive data.
        let unread = alive.then(|| player.living_entity.take_unread());
        player.living_entity.reset_state();
        if let Some(unread) = unread {
            player.living_entity.restore_unread(unread);
        }

        player.send_permission_lvl_update();

        player.hunger_manager.restart();

        // `PlayerEvent.Clone` fires at the end of `restoreFrom`, on the new player: the respawn
        // reset above is done, so a handler sees the reset player and what it writes stays.
        // Pumpkin keeps the player, so the copy runs on it.
        crate::plugin::player_events::cloned(player, !alive, clone_snapshot);

        // TODO: difficulty, exp bar, status effect

        // Registered after positioning; a same-dimension respawn keeps its client entities.
        if target_world.uuid == self.uuid {
            // Clients never remove a dead entity themselves, so viewers would keep the corpse.
            target_world
                .entity_tracker
                .respawn_entity(&(player.clone() as Arc<dyn EntityBase>), &target_world);
        } else {
            target_world.add_arriving_player(player);
            target_world
                .entity_tracker
                .repair_respawned_player(player, &target_world);
        }

        player
            .living_entity
            .send_current_equipment_attribute_modifiers();
        player
            .living_entity
            .apply_and_send_equipment_attribute_modifiers(&[(
                pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND,
                player.inventory.held_item(),
            )]);

        // Load chunks and send world info FIRST (before teleport packet)
        target_world.send_world_info(player);
        crate::plugin::attachments::sync_player(player);
        if !target_world.send_center_chunk(player).await {
            return;
        }

        // Send teleport packet after at least the center chunk was delivered
        player.request_teleport(position, yaw, pitch);

        target_world.refresh_java_player_for_bedrock(player).await;

        // Notify plugins that the player has respawned (non-cancellable). `NeoForge` fires it as
        // the last step of `PlayerList.respawn`, after the teleport and the world info, so what a
        // handler writes to the player stays.
        if let Some(server) = self.server.upgrade() {
            server
                .plugin_manager
                .fire(
                    &server,
                    PlayerRespawnEvent::new(
                        player.clone(),
                        self.clone(),
                        target_world.clone(),
                        position,
                        yaw,
                        pitch,
                        alive,
                    ),
                )
                .await;
        }
    }

    /// Returns true if enough players are sleeping and we should skip the night.
    pub fn should_skip_night(&self) -> bool {
        let percentage = self.players_sleeping_percentage();
        let status = self
            .sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status.are_enough_sleeping(percentage)
            && status.are_enough_deep_sleeping(percentage, &self.players.load())
    }

    fn players_sleeping_percentage(&self) -> i64 {
        self.level_info
            .load()
            .game_rules
            .players_sleeping_percentage
    }

    /// Vanilla `ServerLevel.wakeUpAllPlayers`.
    fn wake_up_all_players(&self) {
        self.sleep_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove_all_sleepers();
        for player in self.players.load().iter() {
            if player.is_sleeping() {
                player.stop_sleep_in_bed(false, false);
            }
        }
    }

    #[must_use]
    pub fn can_sleep_through_nights(&self) -> bool {
        self.players_sleeping_percentage() <= 100
    }

    /// Recounts sleeping players and announces the change, as vanilla
    /// `ServerLevel.updateSleepingPlayerList` does.
    pub fn update_sleeping_player_list(&self) {
        let players = self.players.load();
        if players.is_empty() {
            return;
        }
        let percentage = self.players_sleeping_percentage();
        let message = {
            let mut status = self
                .sleep_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !status.update(&players) || !self.can_sleep_through_nights() {
                return;
            }
            if status.are_enough_sleeping(percentage) {
                TextComponent::translate(translation::java::SLEEP_SKIPPING_NIGHT, [])
            } else {
                TextComponent::translate(
                    translation::java::SLEEP_PLAYERS_SLEEPING,
                    [
                        TextComponent::text(status.amount_sleeping().to_string()),
                        TextComponent::text(status.sleepers_needed(percentage).to_string()),
                    ],
                )
            }
        };
        for player in players.iter() {
            player.send_system_message_raw(&message, true);
        }
    }

    /// Vanilla loads the entities of every full chunk (`ChunkMap.onFullChunkStatusChange`
    /// -> `PersistentEntitySectionManager.updateChunkStatus`), also where no player watches.
    /// A full chunk counts as one watcher of its entity chunk, so the entities stay until the
    /// chunk drops below full. A chunk is full when it is loaded and its loading level is FULL or
    /// lower (`Visibility.fromFullChunkStatus`): the scheduler also publishes a chunk read from
    /// disk at a border level. `changes` gives each chunk whose state may have changed in a batch
    /// with its state after the batch: a chunk can load and unload in one batch, so the watcher
    /// follows the state, not the events.
    ///
    /// Runs under the lock of `full_entity_chunks`, so the batches apply in order. Returns the
    /// chunks whose entities unload and the chunks whose entities load. Every chunk that leaves
    /// full unloads its entities, also while a player watches it, as vanilla
    /// `PersistentEntitySectionManager.updateChunkStatus` unloads a hidden chunk.
    fn update_full_chunk_watchers(
        &self,
        watched: &mut FxHashSet<Vector2<i32>>,
        changes: Vec<(Vector2<i32>, bool)>,
    ) -> (Vec<Vector2<i32>>, Vec<Vector2<i32>>) {
        let mut loaded = Vec::new();
        let mut unloaded = Vec::new();
        for (pos, full) in changes {
            if full {
                if watched.insert(pos) {
                    loaded.push(pos);
                }
            } else if watched.remove(&pos) {
                unloaded.push(pos);
            }
        }
        self.level.mark_chunks_as_not_watched(&unloaded);
        self.level.mark_chunks_as_newly_watched(&loaded);
        (unloaded, loaded)
    }

    /// Unloads and loads the entities of the chunks that [`Self::update_full_chunk_watchers`]
    /// returned.
    fn update_full_chunk_entities(
        self: &Arc<Self>,
        chunks_to_clean: Vec<Vector2<i32>>,
        loaded: Vec<Vector2<i32>>,
    ) {
        // The tasks run on the level: a world without a server (unit tests) loads entities too.
        self.queue_unload(chunks_to_clean);
        if loaded.is_empty() || self.closing.load(Ordering::Acquire) {
            return;
        }
        let mut entity_receiver = self.level.receive_entity_chunks(loaded);
        let world = self.clone();
        self.level.spawn_task(async move {
            while let Some(chunk_weak) = entity_receiver.recv().await {
                if let Some(chunk) = chunk_weak.upgrade() {
                    world.activate_full_entity_chunk(&chunk);
                }
            }
        });
    }

    /// Whether the chunk is full: loaded at FULL or lower, so its entities are live.
    pub(crate) fn is_entity_chunk_full(&self, pos: Vector2<i32>) -> bool {
        self.full_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&pos)
    }

    /// The full chunks in the square of `radius` chunks around `center`, under one lock.
    pub(crate) fn full_entity_chunks_around(
        &self,
        center: Vector2<i32>,
        radius: i32,
    ) -> Vec<Vector2<i32>> {
        let full_chunks = self
            .full_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut chunks = Vec::new();
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let pos = Vector2::new(center.x + dx, center.y + dz);
                if full_chunks.contains(&pos) {
                    chunks.push(pos);
                }
            }
        }
        chunks
    }

    /// Makes the entities of the chunk live if the chunk is full.
    fn activate_full_entity_chunk(self: &Arc<Self>, chunk: &pumpkin_world::level::SyncEntityChunk) {
        let Some(entities) = self.activate_saved_entities(chunk, true) else {
            return;
        };
        let players = self.players.load();
        for entity in &entities {
            for player in players.iter() {
                player.try_restore_vehicle(entity);
            }
        }
    }

    // NOTE: This function doesn't actually await on anything, it just spawns two tokio tasks
    /// IMPORTANT: Chunks have to be non-empty
    fn spawn_world_entity_chunks(self: &Arc<Self>, player: Arc<Player>, chunks: Vec<Vector2<i32>>) {
        #[cfg(debug_assertions)]
        let inst = std::time::Instant::now();

        // Note: `chunks` originates from `Cylindrical::changed_chunks`, which is
        // already ordered from closest to farthest from center by the precompiled
        // cylindrical chunk view LUT. No re-sorting needed.

        let mut entity_receiver = self.level.receive_entity_chunks(chunks);
        let level = self.level.clone();
        let world = self.clone();

        player.clone().spawn_task(async move {
            'main: loop {
                let recv_result = tokio::select! {
                    () = player.client.await_close_interrupt() => {
                        debug!("Canceling player packet processing");
                        None
                    },
                    recv_result = entity_receiver.recv() => {
                        recv_result
                    }
                };

                let Some(chunk_weak) = recv_result else {
                    break;
                };

                let Some(chunk) = chunk_weak.upgrade() else {
                    continue;
                };

                let position = Vector2::new(chunk.x, chunk.z);

                if !level.is_chunk_watched(&position) {
                    // No longer watched: don't make its entities live. Leave the
                    // serialized data untouched so the normal unload path persists
                    // it as-is (nothing went live, so there is nothing to save).
                    trace!(
                        "Received entity chunk {:?}, but it is no longer watched; leaving it for the unload path",
                        &position
                    );
                    continue 'main;
                }

                // Vanilla loads entities only when a chunk becomes full: this loader makes a full
                // chunk live sooner than the full-chunk watcher, and only pairs the others.
                if let Some(entities) = world.activate_saved_entities(&chunk, true) {
                    for entity in entities {
                        player.try_restore_vehicle(&entity);
                    }
                } else {
                    // Already live, or not full: pair this player now so spawn
                    // packets and vehicle restore do not wait on a tracker tick.
                    world
                        .entity_tracker
                        .update_player_chunks(&player, &world, &[position]);
                }
            }

            #[cfg(debug_assertions)]
            debug!("Chunks queued after {}ms", inst.elapsed().as_millis());
        });
    }

    fn tick_raids(self: &Arc<Self>) {
        // The waves spawn after the locks: a handler of their events can save.
        let _deferral = crate::plugin::player_events::Deferral::start();
        let _raids_tick = self
            .raids_tick_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut raids = std::mem::take(&mut *self.lock_raids());
        raids.tick(self);
        let mut guard = self.lock_raids();
        for (id, raid) in guard.raid_map.drain() {
            raids.raid_map.insert(id, raid);
        }
        raids.next_id = raids.next_id.max(guard.next_id);
        *guard = raids;
    }

    pub(crate) fn lock_raids(&self) -> std::sync::MutexGuard<'_, raid::Raids> {
        self.raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes saved entities in a loaded chunk live once. The records of placeholder types stay
    /// saved.
    ///
    /// `NeoForge` fires `EntityJoinLevelEvent` for each loaded entity, passengers too, and a
    /// cancel keeps it out of the world, so its chunk no longer saves it. The event fires outside
    /// the chunk data lock: under the lock the activation claims the chunk, so a second
    /// activation and the unload see it as live; the events fire once for each record; then the
    /// lock is retaken, and the records whose events fired go live. A record added during the
    /// fire gets its own events, and an unload during the fire revokes the claim and keeps the
    /// records saved. While an unload of the chunk runs, the activation leaves the records.
    #[doc(hidden)]
    pub fn activate_entity_chunk(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        self.activate_saved_entities(chunk, false)
    }

    /// [`Self::activate_entity_chunk`]. With `only_full`, the activation leaves the records of
    /// a chunk that is not full: the check runs under the data lock, so an unload of a FULL exit
    /// that starts after it waits for the activation and saves its entities.
    fn activate_saved_entities(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
        only_full: bool,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        static NEXT_CLAIM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

        // The construction of an entity fires events too, not only its spawn.
        let listens = self
            .server
            .upgrade()
            .is_some_and(|server| server.plugin_manager.has_any_handler());
        let claim = ActivationClaim {
            chunk,
            id: NEXT_CLAIM.fetch_add(1, Ordering::Relaxed),
        };
        let mut claimed = false;
        // Each record whose events fired, with the entities that the handlers let in.
        let mut fired: Vec<(NbtCompound, BuiltRecord)> = Vec::new();
        loop {
            #[cfg(test)]
            tests::activation_lock_window(chunk);
            // The tracking events fire after the data lock: a handler can save.
            let deferral = crate::plugin::player_events::Deferral::start();
            let mut data = chunk
                .data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // An evicted chunk keeps its records: they match the disk, and the next load reads
            // them.
            let pos = Vector2::new(chunk.x, chunk.z);
            if self.closing.load(Ordering::Acquire)
                || chunk.evicted.load(Ordering::Relaxed)
                || self.is_entity_chunk_unloading(pos)
                || (only_full && !self.is_entity_chunk_full(pos))
            {
                return None;
            }
            let activation = chunk.activation.load(Ordering::Acquire);
            if claimed {
                if activation != claim.id {
                    return None;
                }
            } else if chunk.live.load(Ordering::Acquire) || activation != 0 {
                return None;
            }
            // These entities are in the world, or they left it since the save that added them.
            let snapshot = chunk.take_snapshot(&mut data);
            let mut entity_nbts = crate::content::take_spawnable_records(&mut data);
            let below = self.take_records_below(&mut entity_nbts);
            if listens {
                let mut matched = vec![false; fired.len()];
                let unfired: Vec<NbtCompound> = entity_nbts
                    .iter()
                    .filter(|nbt| !take_match(&fired, &mut matched, nbt))
                    .cloned()
                    .collect();
                if !unfired.is_empty() {
                    data.extend(entity_nbts);
                    data.extend(below);
                    chunk.mark_snapshot(snapshot.iter().filter_map(|nbt| nbt.get_uuid("UUID")));
                    data.extend(snapshot);
                    chunk.activation.store(claim.id, Ordering::Release);
                    claimed = true;
                    drop(data);
                    drop(deferral);
                    for nbt in unfired {
                        let entities = self.build_chunk_record(&nbt, true);
                        fired.push((nbt, entities));
                    }
                    continue;
                }
            }

            let mut loaded: Vec<Arc<dyn EntityBase>> = Vec::new();
            let mut unread = Vec::new();
            for nbt in &entity_nbts {
                let built = if listens {
                    let index = fired.iter().position(|(record, _)| record == nbt);
                    index.map(|index| fired.swap_remove(index).1)
                } else {
                    Some(self.build_chunk_record(nbt, false))
                };
                if let Some(built) = built {
                    loaded.extend(built.entities);
                    unread.extend(built.unread);
                }
            }
            ironpumpkin::replace_records(&mut entity_nbts, &unread);
            data.extend(unread);
            self.add_unread_records(pos, below, true, &mut data);

            let entities: Vec<_> = loaded
                .into_iter()
                .filter(|entity| self.add_restored_entity(entity))
                .collect();
            #[cfg(test)]
            tests::activation_window(chunk);
            chunk.live.store(true, Ordering::Release);
            self.level
                .queue_entity_tick_update(Vector2::new(chunk.x, chunk.z));
            // A snapshot whose write has not ended can lack these entities. A write of a dirty
            // chunk that comes before the next snapshot must not lose them.
            if self.has_unwritten_snapshot() || chunk.is_dirty() || chunk.stored.is_writing() {
                data.extend(entity_nbts);
                data.extend(snapshot);
            }
            drop(data);
            return Some(entities);
        }
    }

    /// Adds an entity that was read from saved data and returns whether it joined.
    fn add_restored_entity(&self, entity: &Arc<dyn EntityBase>) -> bool {
        let raider = entity
            .get_mob()
            .and_then(|mob| mob.as_raider())
            .filter(|raider| raider.get_raider_data().raid_id.load().is_some());
        let Some(raider) = raider else {
            return self.add_entity_silent(entity.clone());
        };
        let _deferral = crate::plugin::player_events::Deferral::start();
        let _raids_tick = self
            .raids_tick_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let added = self.add_entity_silent(entity.clone());
        if added {
            raider.register_restored_raid_membership();
        }
        added
    }

    /// The entities of a saved chunk record, the root with its passengers, ready to add. With
    /// `fire`, an entity whose `EntitySpawnEvent` a handler cancelled stays out, and its inactive
    /// passengers become records of their own.
    fn build_chunk_record(self: &Arc<Self>, entity_nbt: &NbtCompound, fire: bool) -> BuiltRecord {
        let mut built = BuiltRecord::default();
        let Some(root) = load_entity_from_nbt(entity_nbt, Vector3::default(), self) else {
            return built;
        };
        for entity in self_and_passengers(&root) {
            match entity.get_mob() {
                Some(mob) => mob.mob_init_data_tracker(),
                None => entity.init_data_tracker(),
            }

            entity.clear_motion_on_chunk_load();
            if fire && self.spawn_cancelled(entity.as_ref(), true) {
                built
                    .unread
                    .extend(entity.get_entity().drop_unread_passengers());
                continue;
            }
            built.entities.push(entity);
        }
        built
    }

    /// Gets a `Player` by an entity id
    pub fn get_player_by_id(&self, id: i32) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_id(&self.players.load_full(), id)
            .inspect(|_| entity_islands::check_reached(id))
    }

    /// Fires the event built by `event`, or returns `None` without building it when no plugin listens.
    pub fn plugin_event<E: Payload + 'static>(&self, event: impl FnOnce() -> E) -> Option<E> {
        let server = self.server.upgrade()?;
        if !server.plugin_manager.has_handlers::<E>() {
            return None;
        }
        Some(server.plugin_manager.fire_blocking(&server, event()))
    }

    /// Whether a plugin cancelled the event, see [`Self::plugin_event`].
    pub fn cancelled_by_plugin<E: Payload + Cancellable + 'static>(
        &self,
        event: impl FnOnce() -> E,
    ) -> bool {
        self.plugin_event(event)
            .is_some_and(|event| event.cancelled())
    }

    pub(crate) fn get_entity_or_part(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        self.get_entity_by_id(id)
            .or_else(|| self.entity_index.part_by_id(&self.entities.load_full(), id))
    }

    /// Gets an entity by an entity id
    pub fn get_entity_by_id(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        if let Some(entity) = self.entity_index.by_id(&self.entities.load_full(), id) {
            entity_islands::check_reached(id);
            return Some(entity);
        }
        if let Some(player) = self
            .entity_index
            .player_by_id(&self.players.load_full(), id)
        {
            entity_islands::check_reached(id);
            return Some(player as Arc<dyn EntityBase>);
        }
        None
    }

    /// Gets a `Player` by a username
    pub fn get_player_by_name(&self, name: &str) -> Option<Arc<Player>> {
        for player in self.players.load().iter() {
            if player.gameprofile.name.eq_ignore_ascii_case(name) {
                return Some(player.clone());
            }
        }
        None
    }

    // Gets all entities at a Box
    pub fn get_all_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(self.entities.load_full(), *aabb)
            .chain(
                self.entity_index
                    .query_players(self.players.load_full(), *aabb)
                    .map(|p| p as Arc<dyn EntityBase>),
            )
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    // Gets all non Player entities at a Box
    pub fn get_entities_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(self.entities.load_full(), *aabb)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    /// Non-player entities at a box whose type passes `matches`, in list order.
    pub fn get_entities_of_type_at_box(
        &self,
        aabb: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query_types(self.entities.load_full(), *aabb, matches)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    // Gets all Player entities at a Box
    pub fn get_players_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<Player>> {
        self.entity_index
            .query_players(self.players.load_full(), *aabb)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
            .collect()
    }

    /// Retrieves a player by their unique UUID.
    ///
    /// This function searches the world's active player list for a player with the specified UUID.
    /// If found, it returns an `Arc<Player>` reference to the player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the player to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not.
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_uuid(&self.players.load_full(), id)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
    }

    /// Retrieves an entity by their unique UUID.
    ///
    /// This function searches the world's entities for one with the specified UUID.
    /// If found, it returns an `Arc<dyn EntityBase>` reference to that entity. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the entity to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<dyn EntityBase>>` containing the player if found, or `None` if not.
    pub fn get_entity_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<dyn EntityBase>> {
        self.entity_index
            .by_uuid(&self.entities.load_full(), id)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .or_else(|| {
                self.get_player_by_uuid(id)
                    .map(|player| player as Arc<dyn EntityBase>)
            })
    }

    /// Gets a list of players whose location equals the given position in the world.
    ///
    /// It iterates through the players in the world and checks their location. If the player's location matches the
    /// given position, it will add this to a `Vec` which it later returns. If no
    /// player was found in that position, it will just return an empty `Vec`.
    ///
    /// # Arguments
    ///
    /// * `position`: The position the function will check.
    pub fn get_players_by_pos(&self, position: BlockPos) -> Vec<Arc<Player>> {
        self.players
            .load()
            .iter()
            .filter_map(|player| {
                let player_block_pos = player.get_entity().block_pos.load().0;
                (position.0.x == player_block_pos.x
                    && position.0.y == player_block_pos.y
                    && position.0.z == player_block_pos.z)
                    .then(|| Arc::clone(player))
            })
            .collect::<_>()
    }

    /// Gets the nearby players around a given world position.
    /// It "creates" a sphere and checks if whether players are inside
    /// and returns a `HashMap` where the UUID is the key and the `Player`
    /// object is the value.
    ///
    /// # Arguments
    /// * `pos`: The center of the sphere.
    /// * `radius`: The radius of the sphere. The higher the radius, the more area will be checked (in every direction).
    pub fn get_nearby_players(&self, pos: Vector3<f64>, radius: f64) -> Vec<Arc<Player>> {
        let radius_squared = radius.powi(2);

        self.players
            .load()
            .iter()
            .filter_map(|player| {
                let player_pos = player.get_entity().pos.load();
                (player_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                    entity_islands::check_reached(player.entity_id());
                    player.clone()
                })
            })
            .collect()
    }

    pub fn get_nearby_entities(
        &self,
        pos: Vector3<f64>,
        radius: f64,
    ) -> HashMap<uuid::Uuid, Arc<dyn EntityBase>> {
        let radius_squared = radius.powi(2);

        self.entities
            .load()
            .iter()
            .filter_map(|entity| {
                let entity_pos = entity.get_entity().pos.load();
                (entity_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                    entity_islands::check_reached(entity.get_entity().entity_id);
                    (entity.get_entity().entity_uuid, entity.clone())
                })
            })
            .collect()
    }

    /// Closest player that satisfies `predicate`. Unlike [`Self::get_closest_player`], a nearer
    /// player failing the predicate does not hide a farther one that passes it.
    pub fn get_nearest_player(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        predicate: impl Fn(&Arc<Player>) -> bool,
    ) -> Option<Arc<Player>> {
        self.get_nearby_players(pos, radius)
            .into_iter()
            .filter(|player| predicate(player))
            .min_by(|a, b| {
                a.get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&pos)
                    .total_cmp(&b.get_entity().pos.load().squared_distance_to_vec(&pos))
            })
    }

    /// Closest entity that satisfies `predicate`. See [`Self::get_nearest_player`] for why this is
    /// not [`Self::get_closest_entity`] followed by a check.
    pub fn get_nearest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
        predicate: impl Fn(&Arc<dyn EntityBase>) -> bool,
    ) -> Option<Arc<dyn EntityBase>> {
        self.get_nearby_entities(pos, radius)
            .into_values()
            .filter(|entity| {
                entity_types.is_none_or(|types| types.contains(&entity.get_entity().entity_type))
                    && predicate(entity)
            })
            .min_by(|a, b| {
                a.get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&pos)
                    .total_cmp(&b.get_entity().pos.load().squared_distance_to_vec(&pos))
            })
    }

    pub fn get_closest_player(&self, pos: Vector3<f64>, radius: f64) -> Option<Arc<Player>> {
        self.get_nearest_player(pos, radius, |_| true)
    }

    /// Gets the closest entity to a position, with optional filtering by entity type.
    ///
    /// # Arguments
    ///
    /// * `pos` - The position to search around.
    /// * `radius` - The radius to search within.
    /// * `entity_types` - Optional array of entity types to filter by. If None, all entity types are included.
    ///
    /// # Returns
    ///
    /// The closest entity that matches the filter criteria, or None if no entities are found.
    pub fn get_closest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
    ) -> Option<Arc<dyn EntityBase>> {
        self.get_nearest_entity(pos, radius, entity_types, |_| true)
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition and are
    /// present in the provided [`BoundingBox`].
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `bounding_box`: The bounding box to filter any added entities.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_in_box_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        bounding_box: BoundingBox,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        for player in self
            .entity_index
            .query_players(self.players.load_full(), bounding_box)
        {
            if predicate(player.as_ref()) {
                entity_islands::check_reached(player.entity_id());
                list.push(player);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
        for entity in self
            .entity_index
            .query(self.entities.load_full(), bounding_box)
        {
            if predicate(entity.as_ref()) {
                entity_islands::check_reached(entity.get_entity().entity_id);
                list.push(entity);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition.
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        // Loop the players.
        for player in self.players.load().iter() {
            if !predicate(player.as_ref()) {
                continue;
            }
            entity_islands::check_reached(player.entity_id());
            // We add the player to the list.
            list.push(player.clone());
            // Check if the list is too big.
            if list.len() > max_list_capacity {
                return;
            }
        }
        // Same with entities.
        for entity in self.entities.load().iter() {
            if !predicate(entity.as_ref()) {
                continue;
            }
            entity_islands::check_reached(entity.get_entity().entity_id);
            list.push(entity.clone());
            if list.len() > max_list_capacity {
                return;
            }
            // TODO: Implement ender dragon handling
        }
    }

    /// Adds a player to the world and broadcasts a join message if enabled.
    ///
    /// This function takes a player's UUID and an `Arc<Player>` reference.
    /// It inserts the player into the world's `current_players` map using the UUID as the key.
    /// Additionally, it broadcasts a join message to all connected players in the world.
    ///
    /// # Arguments
    ///
    /// * `player`: An `Arc<Player>` reference to the player object.
    pub fn add_player(&self, player: &Arc<Player>) -> Result<(), String> {
        self.players.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        if let Some(server) = self.server.upgrade() {
            server.player_data_storage.enter(player);
        }
        self.update_sleeping_player_list();
        // Entity tracking starts in the spawn path, after the tab list reached viewers.
        if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
            self.broadcast_new_player(player, Some(player.gameprofile.id));
            self.entity_tracker
                .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);
        }
        Ok(())
    }

    fn broadcast_new_player(&self, player: &Player, except: Option<Uuid>) {
        let profile = &player.gameprofile;
        let properties = profile.properties.load();
        let tab_list_name = player.get_tab_list_name();
        let actions = [
            PlayerAction::AddPlayer {
                name: &profile.name,
                properties: &properties,
            },
            PlayerAction::UpdateGameMode(VarInt(player.gamemode.load() as i32)),
            PlayerAction::UpdateListed(player.tab_list_listed.load(Ordering::Relaxed)),
            PlayerAction::UpdateLatency(VarInt(player.tab_list_latency.load(Ordering::Relaxed))),
            PlayerAction::UpdateDisplayName(tab_list_name.as_ref()),
            PlayerAction::UpdateListOrder(VarInt(player.tab_list_order.load(Ordering::Relaxed))),
            PlayerAction::UpdateHat(true),
        ];
        let entry = [pumpkin_protocol::java::client::play::Player {
            uuid: profile.id,
            actions: &actions,
        }];
        let java = CPlayerInfoUpdate::new(Self::TAB_LIST_ADD_FLAGS, &entry);
        if let Some(server) = self.server.upgrade() {
            let players = server.player_list();
            let recipients = players.iter().filter(|p| Some(p.gameprofile.id) != except);
            Self::broadcast_java_players(&java, recipients.clone());
            Self::send_bedrock_tab_list_visibility(&server, player, recipients);
        } else {
            Self::broadcast_editioned_to(
                &java,
                &player.bedrock_tab_list_update(),
                self.players
                    .load()
                    .iter()
                    .filter(|p| Some(p.gameprofile.id) != except),
            );
        }
    }

    /// Starts tracking a player whose tab entry remains present during a dimension change.
    pub fn add_arriving_player(&self, player: &Arc<Player>) {
        self.entity_tracker
            .add_entity(&(player.clone() as Arc<dyn EntityBase>), self);
    }

    pub(crate) fn broadcast_bedrock_tab_list_visibility(&self, player: &Player) {
        if let Some(server) = self.server.upgrade() {
            Self::send_bedrock_tab_list_visibility(&server, player, server.player_list().iter());
        } else {
            self.broadcast_bedrock_all(&player.bedrock_tab_list_update());
        }
    }

    fn send_bedrock_tab_list_visibility<'a>(
        server: &Server,
        player: &Player,
        recipients: impl Iterator<Item = &'a Arc<Player>>,
    ) {
        let packet = player.bedrock_tab_list_update();
        for client in recipients.filter_map(|recipient| recipient.client.bedrock()) {
            Self::enqueue_bedrock_player_list_entry(server, client, player, &packet);
        }
    }

    // A kick can be cancelled, so check the destination before detaching from the old world.
    pub(crate) async fn can_enter_chunk(&self, player: &Player, position: Vector3<f64>) -> bool {
        !matches!(player.client.as_ref(), ClientPlatform::Java(_))
            || self
                .level
                .try_get_or_fetch_chunk(BlockPos::floored_v(position).chunk_position(), |_| ())
                .await
                .is_some()
    }

    /// Sends the centre chunk ahead of the teleport and records it as held.
    pub async fn send_center_chunk(&self, player: &Player) -> bool {
        let ClientPlatform::Java(java_client) = player.client.as_ref() else {
            return true;
        };
        let center_chunk = player.get_entity().chunk_pos.load();
        let epoch = player.chunk_send_epoch.load(Ordering::Relaxed);
        let Some(chunk) = self
            .level
            .try_get_or_fetch_chunk(center_chunk, Arc::clone)
            .await
        else {
            player.kick(
                crate::net::DisconnectReason::Kicked,
                &TextComponent::text("Could not load the destination chunk."),
            );
            return false;
        };
        // A cancelled or deferred center send keeps the chunk pending. The batch path
        // fires `ChunkSend` again and parks the chunk for a later retry if cancelled there.
        if java_client
            .send_chunks(&[chunk])
            .await
            .sent
            .contains(&center_chunk)
        {
            let mut sender = player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A world change resets the sender under this lock, after bumping the epoch,
            // so the chunk of the old world is not recorded in the new world's sender
            if player.chunk_send_epoch.load(Ordering::Relaxed) == epoch {
                sender.mark_sent_out_of_band(center_chunk);
            }
        }
        true
    }

    /// Must only be called after the player's own `CLogin` packet has been sent.
    pub fn pair_new_player_with_tracked_entities(&self, player: &Arc<Player>) {
        self.entity_tracker
            .pair_new_player_with_tracked_entities(player, self);
    }

    /// Detaches the player from this world. On disconnect, also removes their server-wide
    /// tab entry and fires the leave event. Transfers keep the entry.
    pub async fn remove_player(
        &self,
        player: &Arc<Player>,
        fire_event: bool,
    ) -> Option<Arc<Player>> {
        let mut removed_player = Self::take_from_list(&self.players, player);
        // Out of the level already, so only the tab list entry goes.
        let left_credits = removed_player.is_none() && self.leave_credits(player);
        if left_credits {
            removed_player = Some(player.clone());
        } else if let Some(ref player) = removed_player {
            crate::plugin::entity_events::entities_left(
                self,
                &[player.clone() as Arc<dyn EntityBase>],
            )
            .await;
            crate::plugin::player_events::untrack_leaving_player(self, player);
            self.broadcast_editioned(
                &CRemoveEntities::new(&[player.entity_id().into()]),
                &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
            );
        }
        if let Some(ref player) = removed_player {
            if fire_event {
                self.broadcast_player_list_removal(player);
                let uuid = player.gameprofile.id;
                let msg_comp = TextComponent::translate_cross(
                    translation::java::MULTIPLAYER_PLAYER_LEFT,
                    translation::bedrock::MULTIPLAYER_PLAYER_LEFT,
                    [TextComponent::text(player.gameprofile.name.clone())],
                )
                .color_named(NamedColor::Yellow);
                let mut event = PlayerLeaveEvent::new(player.clone(), msg_comp);

                if let Some(server) = self.server.upgrade() {
                    event = server.plugin_manager.fire(&server, event).await;

                    if !event.cancelled {
                        for recipient in server
                            .player_list()
                            .iter()
                            .filter(|p| p.gameprofile.id != uuid)
                        {
                            recipient.send_system_message(&event.leave_message);
                        }
                        info!("{}", event.leave_message.to_pretty_console());
                    }
                }
            }
            self.update_sleeping_player_list();
        }
        removed_player
    }

    fn enqueue_java_player_list_snapshot(
        server: &Server,
        client: &JavaClient,
        players: &[Arc<Player>],
        allow_chat_reports: bool,
    ) {
        let mut data = Vec::with_capacity(players.len());
        for player in players {
            let properties = player.gameprofile.properties.load();
            let display_name = player.get_tab_list_name();
            let chat = allow_chat_reports.then(|| {
                let session = player
                    .chat_session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (session.session_id != Uuid::nil()
                    && !session.public_key.is_empty()
                    && !session.signature.is_empty())
                .then(|| InitChat {
                    session_id: session.session_id,
                    expires_at: session.expires_at,
                    public_key: session.public_key.clone(),
                    signature: session.signature.clone(),
                })
            });
            data.push((player, properties, display_name, chat));
        }
        // Login snapshots take these locks in UUID order and release them after enqueue.
        let mut subjects: Vec<_> = players.iter().collect();
        subjects.sort_unstable_by_key(|player| player.gameprofile.id);
        let _visibility: Vec<_> = subjects
            .iter()
            .map(|player| {
                player
                    .tab_list_visibility
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        let actions: Vec<_> = data
            .iter_mut()
            .map(|(player, properties, display_name, chat)| {
                let mut actions = vec![PlayerAction::AddPlayer {
                    name: &player.gameprofile.name,
                    properties,
                }];
                if let Some(chat) = chat.take() {
                    actions.push(PlayerAction::InitializeChat(chat));
                }
                actions.extend([
                    PlayerAction::UpdateGameMode(VarInt(player.gamemode.load() as i32)),
                    PlayerAction::UpdateListed(player.tab_list_listed.load(Ordering::Relaxed)),
                    PlayerAction::UpdateLatency(VarInt(
                        player.tab_list_latency.load(Ordering::Relaxed),
                    )),
                    PlayerAction::UpdateDisplayName(display_name.as_ref()),
                    PlayerAction::UpdateListOrder(VarInt(
                        player.tab_list_order.load(Ordering::Relaxed),
                    )),
                    PlayerAction::UpdateHat(true),
                ]);
                actions
            })
            .collect();

        let flags = if allow_chat_reports {
            Self::TAB_LIST_ADD_FLAGS | PlayerInfoFlags::INITIALIZE_CHAT.bits()
        } else {
            Self::TAB_LIST_ADD_FLAGS
        };

        let entries: Vec<_> = players
            .iter()
            .zip(&actions)
            .filter(|(player, _)| server.is_player_list_entry_current(player))
            .map(|(player, actions)| java::client::play::Player {
                uuid: player.gameprofile.id,
                actions,
            })
            .collect();
        if !entries.is_empty() {
            client.try_send_packet(&CPlayerInfoUpdate::new(flags, &entries));
        }
    }

    fn enqueue_bedrock_player_list_entry(
        server: &Server,
        client: &BedrockClient,
        player: &Player,
        packet: &CPlayerList,
    ) {
        let data = match client.serialize_packet(packet) {
            Ok(data) => data,
            Err(err) => {
                error!("Failed to serialize Bedrock player list entry: {err}");
                return;
            }
        };
        let id = player.gameprofile.id;
        client.try_enqueue_packet_data_filtering(
            data,
            |_| {
                let visibility = player
                    .tab_list_visibility
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let listed = player.tab_list_listed.load(Ordering::Relaxed);
                (listed == (packet.action == CPlayerList::ACTION_ADD)
                    && server.is_player_list_entry_current(player))
                .then_some(visibility)
            },
            |extra| entity_tracker::TrackedEntity::without_list_entry(extra, id, packet.action),
        );
    }

    pub(crate) fn broadcast_player_list_removal(&self, player: &Player) {
        let server = self.server.upgrade();
        {
            // Order removal against a login snapshot that is about to enqueue this entry.
            let _visibility = player
                .tab_list_visibility
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(server) = &server {
                server.forget_player(player);
            }
        }
        let ids = [player.gameprofile.id];
        let java = CRemovePlayerInfo::new(&ids);
        let bedrock = player.bedrock_player_list_removal();
        if let Some(server) = server {
            let recipients = server.player_list();
            if recipients
                .iter()
                .any(|recipient| recipient.gameprofile.id == ids[0])
            {
                return;
            }
            Self::broadcast_editioned_to(
                &java,
                &bedrock,
                recipients.iter().filter(|p| p.gameprofile.id != ids[0]),
            );
        } else {
            self.broadcast_packet_except_editioned(&ids, &java, &bedrock);
        }
    }

    fn take_from_list(list: &ArcSwap<Vec<Arc<Player>>>, player: &Player) -> Option<Arc<Player>> {
        let mut removed = None;
        list.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            removed = new_list
                .iter()
                .position(|p| p.gameprofile.id == player.gameprofile.id)
                .map(|pos| new_list.remove(pos));
            new_list
        });
        removed
    }

    /// Vanilla `ServerPlayer.showEndCredits` -> `removePlayerImmediately`: the player
    /// leaves the level for the credits, but keeps its tab list entry. Returns false if
    /// it was not in this world.
    pub fn take_player_out_for_credits(&self, player: &Arc<Player>) -> bool {
        let Some(player) = Self::take_from_list(&self.players, player) else {
            return false;
        };
        let leaving = crate::plugin::entity_events::leaving(self, player.get_entity());
        crate::plugin::player_events::untrack_leaving_player(self, &player);
        crate::plugin::entity_events::entity_left(leaving);
        self.broadcast_editioned(
            &CRemoveEntities::new(&[player.entity_id().into()]),
            &CRemoveActor::new(VarLong(i64::from(player.entity_id()))),
        );
        self.players_in_credits.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        true
    }

    /// Puts a player watching the credits back into this world where it stands, when
    /// the credits did not take it elsewhere. Returns false if it was not watching them.
    pub fn bring_back_from_credits(&self, player: &Arc<Player>) -> bool {
        if !self.leave_credits(player) {
            return false;
        }
        self.players.rcu(|current_list| {
            let mut new_list = (**current_list).clone();
            new_list.push(player.clone());
            new_list
        });
        self.add_arriving_player(player);
        // Leaving the level dropped every entity from its client.
        self.pair_new_player_with_tracked_entities(player);
        true
    }

    /// Takes `player` off the credits list; it no longer watches them.
    fn leave_credits(&self, player: &Player) -> bool {
        let left = Self::take_from_list(&self.players_in_credits, player).is_some();
        if left {
            player.won_game.store(false, Ordering::Relaxed);
        }
        left
    }

    /// The player with this UUID, in the level or watching the credits.
    pub fn get_online_player_by_uuid(&self, id: Uuid) -> Option<Arc<Player>> {
        self.get_player_by_uuid(id).or_else(|| {
            self.players_in_credits
                .load()
                .iter()
                .find(|player| player.gameprofile.id == id)
                .cloned()
        })
    }

    /// Spawns `entity` without `EntityBase::init_data_tracker`. Fires [`EntitySpawnEvent`] as
    /// [`World::spawn_entity`] does, and spawns nothing when a plugin cancels it.
    ///
    /// [`EntitySpawnEvent`]: crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent
    #[expect(clippy::needless_pass_by_value)]
    pub fn spawn_entity_non_save(self: &Arc<Self>, entity: Arc<dyn EntityBase>) {
        if entity.get_entity().entity_type.is_placeholder()
            || self.spawn_cancelled(entity.as_ref(), false)
        {
            return;
        }
        self.entity_tracker.add_entity(&entity, self);
        self.spawn_state.load().add_entity(self, entity.as_ref());

        if !self.insert_entity(&entity) {
            return;
        }
        self.record_tick_spawn(entity.get_entity().entity_id);
        self.add_pending_riders(&entity);
    }

    /// Puts a tracked entity into the list of the world. After the last snapshot of a world that
    /// closes, no save would have it, so it stays out.
    fn insert_entity(&self, entity: &Arc<dyn EntityBase>) -> bool {
        let refused = self
            .entities_refused
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *refused {
            drop(refused);
            self.spawn_state.load().remove_entity(self, entity.as_ref());
            self.entity_tracker.remove_entity(entity.as_ref(), self);
            return false;
        }
        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.push(entity.clone());
            new_entities
        });
        true
    }

    /// Opens or closes the world for players and entities, see [`Self::insert_entity`].
    pub(crate) fn set_door_closed(&self, closed: bool) {
        self.door_closed.store(closed, Ordering::SeqCst);
        *self
            .entities_refused
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = closed;
    }

    /// Records the sequential order of an entity spawned while an entity ticks.
    fn record_tick_spawn(&self, entity_id: i32) {
        if let Some(order) = order::next_entity_order() {
            self.tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((order, entity_id));
        }
    }

    /// Moves entities spawned by islands into sequential order, which is their next tick order.
    fn order_tick_spawns(&self) {
        let mut spawns = std::mem::take(
            &mut *self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if spawns.len() < 2 {
            return;
        }
        spawns.sort_unstable();
        let rank: FxHashMap<i32, usize> = spawns
            .iter()
            .enumerate()
            .map(|(rank, (_, entity_id))| (*entity_id, rank))
            .collect();
        self.entities.rcu(|current_entities| {
            let (mut spawned, mut kept): (Vec<_>, Vec<_>) = current_entities
                .iter()
                .cloned()
                .partition(|entity| rank.contains_key(&entity.get_entity().entity_id));
            spawned.sort_by_key(|entity| rank[&entity.get_entity().entity_id]);
            kept.append(&mut spawned);
            kept
        });
    }

    /// Adds the riders a mob queued while being finalized (vanilla `addFreshEntityWithPassengers`).
    fn add_pending_riders(&self, vehicle: &Arc<dyn EntityBase>) {
        let Some(mob) = vehicle.get_mob() else {
            return;
        };
        let world = vehicle.get_entity().world.load_full();
        if let Some(pending_vehicle) = mob.get_mob_entity().take_pending_vehicle() {
            let own_vehicle = pending_vehicle.entity;
            // Taken first so this mob mounts before the vehicle's other riders.
            let riders = own_vehicle
                .get_mob()
                .map(|vehicle| vehicle.get_mob_entity().take_pending_riders())
                .unwrap_or_default();
            // A jockey can mount a mob that is already in the world.
            let in_world = self
                .get_entity_by_id(own_vehicle.get_entity().entity_id)
                .is_some();
            // Vanilla adds a new mount with `addFreshEntity`, which fires `EntityJoinLevelEvent`.
            if in_world || !world.spawn_cancelled(own_vehicle.as_ref(), false) {
                if !in_world {
                    own_vehicle.init_data_tracker();
                    self.add_entity_silent(own_vehicle.clone());
                }
                own_vehicle.get_entity().add_passenger_with_force(
                    own_vehicle.clone(),
                    vehicle.clone(),
                    false,
                    pending_vehicle.send_event,
                );
                for rider in riders {
                    if world.spawn_cancelled(rider.entity.as_ref(), false) {
                        continue;
                    }
                    rider.entity.init_data_tracker();
                    self.add_entity_silent(rider.entity.clone());
                    own_vehicle.get_entity().add_passenger_with_force(
                        own_vehicle.clone(),
                        rider.entity,
                        false,
                        rider.send_event,
                    );
                }
            }
        }
        for rider in mob.get_mob_entity().take_pending_riders() {
            // Vanilla `addFreshEntityWithPassengers` adds each rider with `addFreshEntity`.
            if world.spawn_cancelled(rider.entity.as_ref(), false) {
                continue;
            }
            rider.entity.init_data_tracker();
            self.add_entity_silent(rider.entity.clone());
            vehicle.get_entity().add_passenger_with_force(
                vehicle.clone(),
                rider.entity,
                false,
                rider.send_event,
            );
        }
    }

    /// Returns `false` when a plugin cancels the [`EntitySpawnEvent`].
    ///
    /// [`EntitySpawnEvent`]: crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent
    pub fn spawn_entity(self: &Arc<Self>, entity: Arc<dyn EntityBase>) -> bool {
        self.spawn_entity_with(entity, || true)
    }

    /// Runs the final placement check after plugin approval and before tracking the entity.
    pub(crate) fn spawn_entity_with(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
    ) -> bool {
        // A placeholder type stands in for a missing mod's type and never spawns.
        if entity.get_entity().entity_type.is_placeholder() {
            return false;
        }
        if self.spawn_cancelled(entity.as_ref(), false) {
            return false;
        }

        entity.init_data_tracker();
        self.add_entity_with(entity, before_spawn)
    }

    /// Fires [`CreatureSpawnEvent`], then spawns the entity; `false` if either event is cancelled.
    ///
    /// [`CreatureSpawnEvent`]: crate::plugin::api::events::entity::creature_spawn::CreatureSpawnEvent
    pub fn spawn_creature(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        reason: crate::plugin::api::events::entity::creature_spawn::CreatureSpawnReason,
        player: Option<Arc<Player>>,
    ) -> bool {
        let base = entity.get_entity();
        if base.entity_type.is_placeholder() {
            return false;
        }
        if let Some(server) = self.server.upgrade()
            && let Some(event) = server.plugin_manager.fire_blocking_with(&server, || {
                crate::plugin::api::events::entity::creature_spawn::CreatureSpawnEvent::new(
                    base.entity_id,
                    base.entity_type.resource_name.to_string(),
                    base.pos.load(),
                    self.clone(),
                    reason,
                    player,
                )
            })
            && event.cancelled
        {
            return false;
        }
        self.spawn_entity(entity)
    }

    /// Adds `entity` to the world and returns whether it did: an entity with the UUID of a live
    /// one stays out.
    pub fn add_entity_silent(&self, entity: Arc<dyn EntityBase>) -> bool {
        self.add_entity_with(entity, || true)
    }

    #[expect(clippy::needless_pass_by_value)]
    fn add_entity_with(
        &self,
        entity: Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
    ) -> bool {
        let base_entity = entity.get_entity();
        if base_entity.entity_type.is_placeholder() {
            return false;
        }
        if base_entity.removed.load(Ordering::Acquire) {
            return false;
        }

        // Atomically reserve the UUID against concurrent spawns, existing entities, and online
        // players before touching `spawn_state` or `entity_tracker`. Keeping insertion into
        // `self.entities` last guarantees `remove_entity` cannot outrun tracker registration.
        let Some(pending_guard) =
            self.entity_index
                .try_claim_entity_uuid(base_entity.entity_uuid, || {
                    self.entities
                        .load()
                        .iter()
                        .any(|e| e.get_entity().entity_uuid == base_entity.entity_uuid)
                        || self
                            .players
                            .load()
                            .iter()
                            .any(|p| p.get_entity().entity_uuid == base_entity.entity_uuid)
                })
        else {
            return false;
        };

        if !before_spawn() {
            return false;
        }

        // The entity stays live-only: it is written to its chunk's saved data on
        // unload (see `save_entities_by_chunk`), never at spawn, so it can't be both live and
        // serialized at once (which would double it on the next reload).
        self.spawn_state.load().add_entity(self, entity.as_ref());
        self.entity_tracker.add_entity(&entity, self);
        if !self.insert_entity(&entity) {
            return false;
        }
        drop(pending_guard);
        self.record_tick_spawn(base_entity.entity_id);
        self.add_pending_riders(&entity);
        true
    }

    pub fn remove_entity(&self, entity: &dyn EntityBase) {
        self.discard_entity(entity);
    }

    /// Returns whether this call claimed the entity's removal.
    pub(crate) fn discard_entity(&self, entity: &dyn EntityBase) -> bool {
        self.remove_entity_with_reason(entity, RemovalReason::Discarded)
    }

    pub(crate) fn remove_entity_with_reason(
        &self,
        entity: &dyn EntityBase,
        reason: RemovalReason,
    ) -> bool {
        // Entity::remove passes its base projection; retain the registered living owner.
        let registered = self.get_entity_by_id(entity.get_entity().entity_id);
        let entity = registered.as_deref().unwrap_or(entity);
        let base_entity = entity.get_entity();
        if base_entity
            .removal_reason
            .compare_exchange(None, Some(reason))
            .is_err()
        {
            return false;
        }
        self.finish_entity_removal(entity, reason);
        true
    }

    /// The part of [`Self::remove_entity`] that fires no event: from now on nothing takes an item of
    /// `entity`, and no save has it. Returns whether this call claimed the removal. Call
    /// [`Self::finish_discard`] then, on a thread that can wait for event handlers.
    pub fn claim_discard(&self, entity: &dyn EntityBase) -> bool {
        let entity = entity.get_entity();
        let is_claimed = entity
            .removal_reason
            .compare_exchange(None, Some(RemovalReason::Discarded))
            .is_ok();
        if is_claimed {
            entity.removed.store(true, Ordering::Release);
        }
        is_claimed
    }

    pub fn finish_discard(&self, entity: &dyn EntityBase) {
        let registered = self.get_entity_by_id(entity.get_entity().entity_id);
        self.finish_entity_removal(
            registered.as_deref().unwrap_or(entity),
            RemovalReason::Discarded,
        );
    }

    /// Takes an entity whose `removal_reason` the caller claimed out of the world.
    fn finish_entity_removal(&self, entity: &dyn EntityBase, reason: RemovalReason) {
        let base_entity = entity.get_entity();
        entity.on_remove(reason);
        base_entity.removed.store(true, Ordering::Release);
        let leaving = crate::plugin::entity_events::leaving(self, base_entity);

        if let Some(vehicle) = base_entity.get_vehicle() {
            vehicle
                .get_entity()
                .remove_passenger_on_disconnect(base_entity.entity_id);
        }
        let passengers = base_entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            base_entity.remove_passenger(passenger.get_entity().entity_id);
        }
        if reason.should_destroy() {
            self.keep_unread_passengers(base_entity);
        }

        self.spawn_state.load().remove_entity(self, entity);
        self.entity_tracker.remove_entity(entity, self);
        self.entities.rcu(|current_entities| {
            let mut new_entities = (**current_entities).clone();
            new_entities.retain(|e| e.get_entity().entity_id != base_entity.entity_id);
            new_entities
        });
        crate::plugin::entity_events::entity_left(leaving);
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().finish_removal(mob);
        }
    }

    /// The chunks whose entities the memory cleanup unloads: the entity chunks that the level
    /// cleaned, and the chunks of live entities that never loaded an entity chunk.
    pub(crate) fn entity_chunks_to_clean(&self) -> Vec<Vector2<i32>> {
        let mut chunks = self.level.clean_memory();
        // Worldgen can spawn mobs before their entity chunk has ever been loaded.
        let mut missing = FxHashSet::default();
        for entity in self.entities.load().iter() {
            let pos = saved_chunk_pos(entity.as_ref());
            if !self.level.is_chunk_loaded(&pos) && self.level.get_entity_chunk_sync(&pos).is_none()
            {
                missing.insert(pos);
            }
        }
        chunks.extend(missing);
        chunks
    }

    /// Saves the entities of the chunks and takes them out of the world. A full chunk keeps its
    /// entities. A player that watches a chunk does not keep them. A chunk that is full again at the
    /// end gets its entities back, as vanilla `PersistentEntitySectionManager.updateChunkStatus`
    /// loads a chunk that is visible again.
    /// A ride with a player stays live and out of the records, as
    /// `PersistentEntitySectionManager.storeChunkSections` saves only what `shouldBeSaved` takes.
    pub async fn remove_entities_in_chunks(
        self: &Arc<Self>,
        chunks: impl IntoIterator<Item = impl std::borrow::Borrow<Vector2<i32>>>,
    ) {
        let chunks_set: FxHashSet<_> = chunks
            .into_iter()
            .map(|c| *c.borrow())
            .filter(|pos| !self.is_entity_chunk_full(*pos))
            .collect();
        if chunks_set.is_empty() {
            return;
        }
        // An activation that holds the chunk lock now finishes before the snapshot, so its
        // entities are in it. A later one finds the chunk unloading and leaves the records.
        self.mark_entity_chunks_unloading(&chunks_set, true);
        // A panic in the save must not leave the marks: no later activation would pass them.
        let unloading = UnloadingMark {
            world: self,
            chunks: &chunks_set,
        };
        for pos in &chunks_set {
            if let Some(chunk) = self.level.get_entity_chunk_sync(pos) {
                drop(
                    chunk
                        .data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                );
            }
        }
        let entities_to_remove = self.saves().unload(self, chunks_set.clone()).await;
        drop(unloading);

        for entity in &entities_to_remove {
            self.entity_tracker.remove_entity(entity.as_ref(), self);
            self.spawn_state.load().remove_entity(self, entity.as_ref());
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().finish_removal(mob);
            }
        }
        crate::plugin::entity_events::entities_left(self, &entities_to_remove).await;

        // A hopper, a screen or a command that uses a block entity ends before it is saved.
        let unload_block_entities = || {
            // The entities took a while: a player can be back.
            for chunk_pos in chunks_set
                .iter()
                .filter(|pos| !self.is_entity_chunk_full(**pos))
            {
                // `set_removed` runs mod handlers: not under the shard guard of `loaded_chunks`.
                if let Some(chunk) = self.level.read_chunk_sync(chunk_pos, Arc::clone) {
                    for entity in self.sync_block_entities_to_chunk(&chunk, true) {
                        entity.set_removed(self);
                    }
                }
                self.attachments.unload_chunk(chunk_pos);
            }
        };
        match self.server.upgrade() {
            Some(server) => server.run_alone(unload_block_entities).await,
            None => unload_block_entities(),
        }
        // The loader of a chunk that became full again found it unloading and left it.
        for pos in &chunks_set {
            if let Some(chunk) = self.level.get_entity_chunk_sync(pos) {
                self.activate_full_entity_chunk(&chunk);
            }
        }
    }

    fn mark_entity_chunks_unloading(&self, chunks: &FxHashSet<Vector2<i32>>, unloading: bool) {
        let mut marks = self
            .unloading_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &pos in chunks {
            if unloading {
                *marks.entry(pos).or_default() += 1;
            } else if let Some(count) = marks.get_mut(&pos) {
                *count -= 1;
                if *count == 0 {
                    marks.remove(&pos);
                }
            }
        }
    }

    /// [`Self::remove_entities_in_chunks`] in a task of the level. An unload waits for the end of a
    /// tick, so a teleport, a respawn or a leave, which can run inside one, must not wait for it.
    /// Each unload keeps the chunks that a player watches again when it starts. A world that
    /// closes waits for these tasks.
    pub(crate) fn queue_unload(self: &Arc<Self>, chunks: Vec<Vector2<i32>>) {
        if chunks.is_empty() {
            return;
        }
        let world = self.clone();
        self.level.spawn_task(async move {
            world.remove_entities_in_chunks(&chunks).await;
            world.level.clean_entity_chunks(&chunks);
        });
    }

    /// Forces a chunk with its ticket, or frees it. The ticket gives the loading level that
    /// ticking needs. It is not sent to the scheduler, so no generation replaces a test chunk.
    #[cfg(test)]
    pub(crate) fn set_chunk_forced_for_test(&self, pos: Vector2<i32>, forced: bool) {
        let mut forced_chunks = self
            .forced_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut chunk_loading = self
            .level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if forced {
            forced_chunks.insert(pos);
            chunk_loading.add_forced_chunk_ticket(pos);
        } else {
            forced_chunks.remove(&pos);
            chunk_loading.remove_forced_chunk_ticket(pos);
        }
    }

    fn is_entity_chunk_unloading(&self, pos: Vector2<i32>) -> bool {
        self.unloading_entity_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&pos)
    }

    pub(crate) fn set_block_breaking(
        &self,
        from: &Entity,
        location: BlockPos,
        progress: BlockBreakingProgress,
    ) {
        let chunk_pos = location.chunk_position(); // pumpkin's BlockPos already has this method
        let (stage, bedrock_event) = match progress {
            BlockBreakingProgress::Start { stage, speed } => (
                stage,
                Some((
                    LevelEvent::BlockStartBreak,
                    bedrock_block_breaking_rate(speed),
                )),
            ),
            BlockBreakingProgress::Update { stage, speed } => (
                stage,
                speed.map(|speed| {
                    (
                        LevelEvent::BlockUpdateBreak,
                        bedrock_block_breaking_rate(speed),
                    )
                }),
            ),
            BlockBreakingProgress::Stop => (-1, Some((LevelEvent::BlockStopBreak, 0))),
        };
        let je_packet = CSetBlockDestroyStage::new(from.entity_id.into(), location, stage as i8);

        if let Some((event_id, data)) = bedrock_event {
            let be_packet = CLevelEvent {
                event_id: VarInt(event_id as i32),
                position: Vector3::new(
                    location.0.x as f32,
                    location.0.y as f32,
                    location.0.z as f32,
                ),
                data: VarInt(data),
            };

            if let Some(player) = self.get_player_by_uuid(from.entity_uuid)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(packet_data) = client.serialize_packet(&be_packet)
            {
                client.try_enqueue_packet(packet_data);
            }

            self.broadcast_to_chunk_except_editioned(
                chunk_pos,
                &[from.entity_uuid],
                &je_packet,
                &be_packet,
            );
        } else {
            self.broadcast_to_chunk_except(chunk_pos, &[from.entity_uuid], &je_packet);
        }
    }

    pub fn set_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        if !self.is_in_build_limit(*position) {
            return Block::AIR.default_state.id;
        }
        let replaced_block_state_id = self
            .write_block_state_if(position, block_state_id, |_| true)
            .unwrap_or(BlockChange {
                previous: Block::AIR.default_state.id,
                outgoing_entity: None,
            });
        self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags)
    }

    /// Defers block entity removal and shape updates until every summon cell is cleared.
    pub(crate) fn clear_summon_blocks(
        self: &Arc<Self>,
        cells: &[(BlockPos, BlockStateId)],
    ) -> bool {
        // Competing summons must claim the same solid cell first, regardless of orientation.
        let mut ordered = cells.to_vec();
        ordered.sort_unstable_by_key(|(pos, _)| (pos.0.x, pos.0.y, pos.0.z));
        let air = BlockStateId::AIR;
        let mut changes: Vec<(BlockPos, BlockChange)> = Vec::with_capacity(ordered.len());
        for (pos, expected) in ordered {
            let Some(change) = self.write_block_state_if(&pos, air, |state| state == expected)
            else {
                // No callbacks have run. Leave any intervening placement alone.
                for (pos, change) in changes {
                    if self
                        .write_block_state_if(&pos, change.previous, |state| state == air)
                        .is_some()
                        && let Some(entity) = change.outgoing_entity
                    {
                        self.add_block_entity(entity);
                    }
                }
                return false;
            };
            changes.push((pos, change));
        }
        // A shape update can run plugins that place a new block entity in a cleared cell.
        let flags = BlockFlags::NOTIFY_LISTENERS;
        for (pos, change) in changes {
            self.on_block_state_set(&pos, change, air, flags | BlockFlags::UPDATE_KNOWN_SHAPE);
        }
        for &(pos, previous) in cells {
            if previous != air && self.get_block_state_id_if_loaded(&pos) == Some(air) {
                self.update_block_neighbors(&pos, previous, air, flags);
            }
        }
        true
    }

    /// `set_block_state`, but only when `condition` accepts the current state. The check and
    /// the write are atomic, so a block another task placed in between is never overwritten.
    /// Returns the replaced state, or `None` when nothing was written.
    pub fn set_block_state_if(
        self: &Arc<Self>,
        position: &BlockPos,
        block_state_id: BlockStateId,
        flags: BlockFlags,
        condition: impl Fn(BlockStateId) -> bool,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        let replaced_block_state_id =
            self.write_block_state_if(position, block_state_id, condition)?;
        Some(self.on_block_state_set(position, replaced_block_state_id, block_state_id, flags))
    }

    /// The change of a block by a use of it, by hand, by a mob or by a dispenser. Only one of two
    /// uses at the same time gets the change, so a use gives and takes its items after it. When
    /// `position` no longer has the state `expected` of `block`, nothing changes and the client
    /// of `user` gets the block and the hands as they are.
    pub fn change_used_block(
        self: &Arc<Self>,
        user: Option<&Player>,
        block: &Block,
        position: &BlockPos,
        expected: BlockStateId,
        new_state: BlockStateId,
        flags: BlockFlags,
    ) -> bool {
        if expected.to_block() == block
            && self
                .set_block_state_if(position, new_state, flags, |id| id == expected)
                .is_some()
        {
            return true;
        }
        if let Some(player) = user {
            player.sync_refused_use(self, *position);
        }
        false
    }

    /// Puts a claimed block back with its block entity, for a change that a plugin refused. A
    /// block that came to its place since stays.
    pub fn restore_block(
        self: &Arc<Self>,
        position: &BlockPos,
        state: BlockStateId,
        entity: Option<Arc<dyn BlockEntity>>,
    ) -> bool {
        let is_free = |id: BlockStateId| {
            let current = id.to_state();
            current.is_air() || current.is_liquid()
        };
        let restored = self
            .set_block_state_if(position, state, BlockFlags::NOTIFY_ALL, is_free)
            .is_some();
        if restored && let Some(entity) = entity {
            self.add_block_entity(entity);
        }
        restored
    }

    /// Replaces the moving block at `position` with the state from `final_state` and removes its
    /// block entity in the same chunk access. If the chunk unloads first, both stay saved and
    /// the move finishes after the reload. Returns whether the block was replaced.
    pub(crate) fn finish_moving_block(
        self: &Arc<Self>,
        position: &BlockPos,
        flags: BlockFlags,
        final_state: impl FnOnce() -> BlockStateId,
    ) -> bool {
        let is_moving = |id: BlockStateId| id.to_block() == &Block::MOVING_PISTON;
        let Some(current) = self.get_block_state_id_if_loaded(position) else {
            return false;
        };
        let state = is_moving(current).then(final_state);
        // Only a broken save moves a moving block. Without a block change the write below
        // would keep its entity.
        if state.is_none_or(is_moving) {
            self.remove_block_entity(position);
        }
        let Some(state) = state else {
            return false;
        };
        self.set_block_state_if(position, state, flags, is_moving)
            .is_some()
    }

    /// Writes the state into the loaded chunk
    fn write_block_state_if(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl Fn(BlockStateId) -> bool,
    ) -> Option<BlockChange> {
        self.write_block_state_checked(position, block_state_id, condition, |_| true)
    }

    fn write_block_state_checked(
        &self,
        position: &BlockPos,
        block_state_id: BlockStateId,
        condition: impl Fn(BlockStateId) -> bool,
        matches_heart: impl Fn(Option<&Arc<dyn BlockEntity>>) -> bool,
    ) -> Option<BlockChange> {
        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level
            .read_chunk_sync(&chunk_coordinate, |chunk| {
                let mut outgoing_entity = None;
                let replaced_block_state_id = chunk.set_block_absolute_y_if(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                    block_state_id,
                    |old| {
                        if !condition(old) {
                            return false;
                        }
                        let old_block = old.to_block();
                        let new_block = block_state_id.to_block();
                        // Vanilla `LevelChunk.setBlockState` removes the block entity with the
                        // state. In two steps a hopper, a screen or a second break still uses it.
                        // The saved block entity of a missing block has no other owner.
                        if old_block != new_block
                            && (old_block.has_block_entity() || old_block.is_placeholder())
                            && !self
                                .block_registry
                                .get_pumpkin_block(new_block.id)
                                .is_some_and(|block| {
                                    block.should_changed_state_keep_block_entity(old_block)
                                })
                        {
                            let mut pending = chunk
                                .pending_block_entities
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let mut live = self.block_entities.get_mut(&chunk_coordinate);
                            if !matches_heart(
                                live.as_ref().and_then(|entities| entities.get(position)),
                            ) {
                                return false;
                            }
                            let saved = pending.remove(position);
                            let removed =
                                live.as_mut().and_then(|entities| entities.remove(position));
                            if let Some(ref entity) = removed
                                && entity.is_ticking()
                            {
                                self.untrack_ticking_block_entity(chunk_coordinate, position);
                            }
                            drop(live);
                            if removed.is_some() {
                                self.block_entities
                                    .remove_if(&chunk_coordinate, |_, entities| {
                                        entities.is_empty()
                                    });
                            }
                            outgoing_entity = removed.or_else(|| {
                                let saved = saved.as_ref().filter(|_| !old_block.is_placeholder());
                                let entity = saved.and_then(block_entity_from_nbt)?;
                                if let Some(world) = self.weak_self() {
                                    entity.set_world(world);
                                }
                                Some(entity)
                            });
                            // Before the loot: a hopper that still holds it keeps its item.
                            if let Some(entity) = &outgoing_entity {
                                entity.clone().close();
                            }
                            self.custom_block_entity_data.remove(position);
                        }
                        true
                    },
                )?;
                // Mark chunk dirty if it isn't already
                if replaced_block_state_id != block_state_id && !chunk.is_dirty() {
                    chunk.mark_dirty(true);
                }
                Some(BlockChange {
                    previous: replaced_block_state_id,
                    outgoing_entity,
                })
            })
            .flatten()
    }

    /// Everything `set_block_state` does after the chunk write: callbacks, neighbour updates,
    /// client sync, POI and lighting.
    fn update_poi(
        &self,
        position: &BlockPos,
        old_state_id: BlockStateId,
        new_state_id: BlockStateId,
    ) {
        let old = crate::content::poi::poi_type_for_state(old_state_id);
        let new = crate::content::poi::poi_type_for_state(new_state_id);
        if old == new {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if old.is_some() {
            poi.remove(position);
        }
        if let Some(poi_type) = new {
            poi.add_poi(*position, poi_type);
        }
    }

    pub(crate) fn on_block_state_set(
        self: &Arc<Self>,
        position: &BlockPos,
        change: BlockChange,
        mut block_state_id: BlockStateId,
        flags: BlockFlags,
    ) -> BlockStateId {
        let replaced_block_state_id = change.previous;
        if change
            .outgoing_entity
            .as_deref()
            .is_some_and(MovingBlocks::is_moving_block)
        {
            self.moving_blocks.untrack(position);
        }
        if !flags.contains(BlockFlags::FORCE_STATE) && replaced_block_state_id == block_state_id {
            return block_state_id;
        }
        // `Level.setBlock` of `NeoForge` while `captureBlockSnapshots` is set: the chunk write
        // and the removal side effects of the old block run, `onPlace` and `markAndNotifyBlock`
        // wait for the end of the capture (`CommonHooks.onPlaceItemIntoWorld`).
        let captured = BlockSnapshot::capture(position, replaced_block_state_id, flags);

        let old_block = Block::from_state_id(replaced_block_state_id);
        let new_block = Block::from_state_id(block_state_id);
        let is_new_block = old_block != new_block;
        let block_moved = flags.contains(BlockFlags::MOVED);

        if let Some(entity) = change.outgoing_entity {
            if !flags.contains(BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK) {
                entity.pre_remove_side_effects(self, replaced_block_state_id);
                // `AbstractFurnaceBlockEntity.preRemoveSideEffects`
                if let Some(container) = entity.clone().to_experience_container() {
                    let experience = container.extract_experience();
                    if let Ok(experience) = u32::try_from(experience)
                        && experience > 0
                    {
                        let center = position.to_centered_f64();
                        ExperienceOrbEntity::spawn(self, center, experience);
                    }
                }
                entity.clone().on_block_replaced(self, position);
            }
            entity.set_removed(self);
            // A nested placement keeps the data of its own block entity.
            if self.get_live_block_entity(position).is_none() {
                self.attachments.remove_block_entity(position);
                crate::plugin::capabilities::invalidate_block(self, position);
            }
            let Some(current) = self.get_block_state_id_if_loaded(position) else {
                return replaced_block_state_id;
            };
            if current.to_block() != new_block
                || (new_block.has_block_entity() && self.get_block_entity(position).is_some())
            {
                // The nested write only saw the intermediate state, not the departing block entity.
                if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                    self.send_block_updated(position, replaced_block_state_id, current);
                }
                self.update_block_neighbors(position, replaced_block_state_id, current, flags);
                self.update_block_lighting(position, replaced_block_state_id, current);
                if flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved {
                    self.update_neighbour_for_output_signal(position, old_block);
                }
                return replaced_block_state_id;
            }
            // A same-block update skips placement, so finish it with the latest state.
            block_state_id = current;
        }
        if is_new_block && (flags.contains(BlockFlags::NOTIFY_NEIGHBORS) || block_moved) {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                position,
                replaced_block_state_id,
                block_moved,
                flags,
            );
        }

        if !flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK) && is_new_block {
            if captured {
                // The block entity is part of the chunk write: `placed` waits for the end of the
                // capture.
                self.block_registry
                    .create_missing_block_entity(self, position);
            } else {
                self.on_block_placed(
                    position,
                    new_block,
                    block_state_id,
                    replaced_block_state_id,
                    block_moved,
                );
            }
        } else if flags.contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK)
            && is_new_block
            && new_block.has_block_entity()
            && self.get_block_entity(position).is_none()
            && let Some(entity) =
                crate::block::entities::create_block_entity_for_state(block_state_id, *position)
        {
            self.add_block_entity(entity);
        }

        if !captured {
            self.notify_block_state_set(position, replaced_block_state_id, block_state_id, flags);
        }

        self.update_block_lighting(position, replaced_block_state_id, block_state_id);
        replaced_block_state_id
    }

    /// The part of `Level.setBlock` that follows the chunk write, `Level.markAndNotifyBlock` of
    /// `NeoForge`: the client sync, the neighbour updates and the POI update. `block_state_id` is
    /// the state of `position` now.
    pub(crate) fn notify_block_state_set(
        self: &Arc<Self>,
        position: &BlockPos,
        replaced_block_state_id: BlockStateId,
        block_state_id: BlockStateId,
        flags: BlockFlags,
    ) {
        if self.get_block_state_id(position) == block_state_id {
            if flags.contains(BlockFlags::NOTIFY_LISTENERS) {
                self.send_block_updated(position, replaced_block_state_id, block_state_id);
            }

            self.update_block_neighbors(position, replaced_block_state_id, block_state_id, flags);
            self.update_poi(position, replaced_block_state_id, block_state_id);
        }
    }

    fn update_block_lighting(
        &self,
        position: &BlockPos,
        previous: BlockStateId,
        current: BlockStateId,
    ) {
        // Redstone re-routing, fences connecting, leaves updating their distance: most
        // block changes leave every light property alone and never reach the engine.
        let old_state = previous.to_state();
        let new_state = current.to_state();
        if pumpkin_world::lighting::LightEngine::has_different_light_properties(
            old_state, new_state,
        ) {
            self.level.light_engine.update_lighting_at(*position);
        }
    }

    /// Runs the placed callbacks for a block and its fluid, like vanilla `BlockState.onPlace`.
    pub(crate) fn on_block_placed(
        self: &Arc<Self>,
        position: &BlockPos,
        new_block: &Block,
        block_state_id: BlockStateId,
        replaced_block_state_id: BlockStateId,
        moved: bool,
    ) {
        self.block_registry.on_placed(
            self,
            new_block,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
        let new_fluid = self.get_fluid(position);
        self.block_registry.on_placed_fluid(
            self,
            new_fluid,
            block_state_id,
            position,
            replaced_block_state_id,
            moved,
        );
    }

    pub fn break_block(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
    ) -> Option<BlockStateId> {
        self.break_block_inner(position, cause, flags, None, None, None)
    }

    /// Direct player mining, excluding secondary breaks such as the other half of a door.
    pub(crate) fn mine_block(
        self: &Arc<Self>,
        position: &BlockPos,
        player: &Arc<Player>,
        flags: BlockFlags,
        tool: &ItemStack,
    ) -> Option<BlockStateId> {
        self.break_block_inner(
            position,
            Some(player),
            flags,
            None,
            Some(player.as_ref()),
            Some(tool),
        )
    }

    /// Breaks a block on behalf of a non-player only if it still matches the
    /// expected state after the break event. Loot requires a successful write.
    pub(crate) fn break_block_if_state(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        breaker: Option<&dyn EntityBase>,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        self.break_block_inner(position, None, flags, Some(expected), breaker, None)
    }

    fn reject_protected_break(&self, cause: Option<&Arc<Player>>, position: &BlockPos) -> bool {
        if let Some(player) = cause
            && self.is_in_spawn_protection(player, position)
        {
            player.send_system_message(&TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            return true;
        }

        false
    }

    fn player_will_destroy(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        broken_block_state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        mining: bool,
    ) -> Option<&'static BlockState> {
        let broken_block_state =
            crate::block::blocks::decorated_pot::DecoratedPotBlock::player_will_destroy(
                self,
                position,
                broken_block,
                broken_block_state,
                cause,
            );

        // Block.playerWillDestroy runs after the break veto and before removal.
        if let Some(player) = cause.filter(|_| mining) {
            self.emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::BlockDestroy.name(),
                position.to_centered_f64(),
                &game_event::GameEventContext::new(Some(player.as_ref()), Some(broken_block_state)),
            );
            if self.get_block_state_id(position) != broken_block_state.id
                || !player.can_act_in(self)
            {
                return None;
            }
        }
        Some(broken_block_state)
    }

    #[expect(clippy::too_many_lines)]
    fn break_block_inner(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
        expected: Option<BlockStateId>,
        breaker: Option<&dyn EntityBase>,
        mining_tool: Option<&ItemStack>,
    ) -> Option<BlockStateId> {
        if self.reject_protected_break(cause, position) {
            return None;
        }

        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() || expected.is_some_and(|id| id != broken_block_state.id) {
            return None;
        }

        let mut flags = flags;
        let heart = if broken_block == &Block::CREAKING_HEART {
            match self.get_block_entity_if_chunk_loaded(position) {
                BlockEntityLookup::Loaded(heart) => heart,
                BlockEntityLookup::Unloaded => return None,
            }
        } else {
            None
        };
        let state_id = broken_block_state.id;
        let event_experience = self.fire_block_break_event(
            position,
            broken_block,
            broken_block_state,
            cause,
            &mut flags,
        )?;
        // Vanilla `CreakingHeartBlock.playerWillDestroy` pops its own experience, outside the
        // experience of `BreakEvent`.
        let experience = cause
            .filter(|_| broken_block == &Block::CREAKING_HEART)
            .map_or(0, |player| {
                crate::block::blocks::creaking_heart::CreakingHeartBlock::break_experience(
                    self, state_id, player,
                )
            });
        let state = self.player_will_destroy(
            position,
            broken_block,
            broken_block_state,
            cause,
            mining_tool.is_some(),
        )?;
        let infested = broken_block.id.host_by_infested().is_some();
        let tool = mining_tool
            .cloned()
            .or_else(|| cause.map(|player| player.inventory().held_item()));
        let drops = !flags.contains(BlockFlags::SKIP_DROPS);
        let release = infested && drops && !cause.is_some_and(|player| player.is_creative());
        let mut params = self.break_loot_params(position, state, tool.clone(), breaker, cause);
        let player = cause.filter(|player| !player.is_creative());
        let evacuating_player = player.filter(|_| {
            tool.as_ref()
                .is_some_and(|tool| BeehiveBlock::releases_bees_when_mined(broken_block, tool))
        });
        let source = breaker.filter(|_| drops);
        if !BeehiveBlock::evacuate_for_drop(self, position, state_id, source, evacuating_player) {
            return None;
        }
        // Level.destroyBlock rolls against the live block. Player mining rolls after removal.
        let mining = mining_tool.is_some();
        let rolled = (!mining && drops)
            .then(|| crate::block::roll_loot(self, broken_block, position, &params));
        // The block leaves the world before its loot appears, so a second break of it finds
        // nothing and a drop listener cannot refill a hive or replace the air.
        let mut block_entity = None;
        let removed = if broken_block == &Block::CREAKING_HEART {
            Some(self.remove_creaking_heart(position, state_id, flags, heart.as_ref(), |entity| {
                if let Some(player) = cause {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::player_will_destroy(
                        self, position, entity, player, experience,
                    );
                }
            })?)
        } else if mining || infested || evacuating_player.is_some() {
            // `ServerPlayerGameMode.destroyBlock` removes the block before `playerDestroy`.
            let (previous, replacement, entity) =
                self.remove_block_before_loot(position, state.id, flags)?;
            block_entity = entity;
            Some((previous, replacement))
        } else {
            None
        };
        // `Level.destroyBlock` drops the loot before the callbacks of the removal.
        let claimed = if removed.is_none() {
            let (change, replacement) = self.claim_block(position, state.id)?;
            block_entity.clone_from(&change.outgoing_entity);
            Some((change, replacement))
        } else {
            None
        };
        params.block_entity = block_entity.as_deref();

        let creative_beehive_drop = if drops && cause.is_some_and(|player| player.is_creative()) {
            BeehiveBlock::creative_drop_stack(self, block_entity.as_deref(), broken_block, state.id)
        } else {
            None
        };
        if drops && creative_beehive_drop.is_none() {
            self.drop_break_loot(position, broken_block, &params, rolled, event_experience);
        }

        let (broken_state_id, new_state_id) = match (removed, claimed) {
            (Some(removed), _) => removed,
            (None, Some((change, replacement))) => (
                self.on_block_state_set(position, change, replacement, flags),
                replacement,
            ),
            (None, None) => return None,
        };
        if let Some(stack) = creative_beehive_drop {
            self.drop_creative_hive(position, stack);
        }
        if release {
            let spawn_tool = tool.as_ref().unwrap_or(ItemStack::EMPTY);
            InfestedBlock::spawn_after_break(self, position, spawn_tool);
        }
        if let Some(player) = player
            && let Some(entity) = &block_entity
            && let Some(tool) = tool
        {
            entity.on_player_destroyed(self, broken_state_id, player, &tool);
        }
        self.notify_block_broken(position, broken_state_id, new_state_id, cause);
        Some(broken_state_id)
    }

    fn drop_creative_hive(self: &Arc<Self>, position: &BlockPos, stack: ItemStack) {
        // The stack already owns the outgoing hive's components.
        for item in crate::block::fire_block_drop_event(self, position, vec![stack]) {
            self.spawn_item_at(position.to_f64(), item);
        }
    }

    fn break_loot_params<'a>(
        &'a self,
        position: &BlockPos,
        broken_block_state: &'static BlockState,
        tool: Option<ItemStack>,
        breaker: Option<&'a dyn EntityBase>,
        cause: Option<&'a Arc<Player>>,
    ) -> loot::LootContextParameters<'a> {
        loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(if breaker.is_some() {
                position.to_centered_f64()
            } else {
                position.to_f64()
            }),
            // `Block.getDrops` passes the breaker: the player that breaks the block, or the entity.
            this_entity: breaker.or(cause.map(|player| player.as_ref() as &dyn EntityBase)),
            ..Default::default()
        }
    }

    /// Drops the loot of a block that already left the world. `experience` is the experience of
    /// `BreakEvent`, which drops in place of the block's own.
    fn drop_break_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        params: &loot::LootContextParameters,
        rolled: Option<Vec<ItemStack>>,
        experience: Option<u32>,
    ) {
        let items =
            rolled.unwrap_or_else(|| crate::block::roll_loot(self, broken_block, position, params));
        crate::block::drop_rolled_loot(
            self,
            broken_block,
            position,
            experience.is_none(),
            params,
            items,
        );
        if let Some(experience) = experience {
            crate::block::drop_experience(self, position, experience);
        }
    }

    pub(crate) fn remove_creaking_heart(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        heart: Option<&Arc<dyn BlockEntity>>,
        on_removed: impl FnOnce(&dyn BlockEntity),
    ) -> Option<(BlockStateId, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let change = self.write_block_state_checked(
            position,
            replacement,
            |id| id == expected,
            |live| match (heart, live) {
                (Some(expected), Some(current)) => Arc::ptr_eq(expected, current),
                (None, None) => true,
                _ => false,
            },
        )?;
        // A death or drop listener can place a new heart, even with the same state.
        if let Some(entity) = change.outgoing_entity.as_deref() {
            on_removed(entity);
        }
        Some((
            self.on_block_state_set(position, change, replacement, flags),
            replacement,
        ))
    }

    /// Takes the block at `position` out of the world when it is still `expected`, and leaves its
    /// fluid (`Level.destroyBlock`). Of two breaks at the same time one gets the block and gives
    /// its loot. The caller gives the change to [`Self::on_block_state_set`].
    pub(crate) fn claim_block(
        &self,
        position: &BlockPos,
        expected: BlockStateId,
    ) -> Option<(BlockChange, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let change = self.claim_block_for(position, expected, replacement)?;
        Some((change, replacement))
    }

    /// [`Self::claim_block`] with the state that replaces the block.
    pub(crate) fn claim_block_for(
        &self,
        position: &BlockPos,
        expected: BlockStateId,
        replacement: BlockStateId,
    ) -> Option<BlockChange> {
        self.write_block_state_if(position, replacement, |id| id == expected)
    }

    /// [`Self::claim_block`] with its callbacks. Returns the state before, the state after and
    /// the block entity.
    fn remove_block_before_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
    ) -> Option<RemovedBlock> {
        let (change, replacement) = self.claim_block(position, expected)?;
        let entity = change.outgoing_entity.clone();
        let previous = self.on_block_state_set(position, change, replacement, flags);
        Some((previous, replacement, entity))
    }

    /// Fires `BlockBreakEvent` (`NeoForge` `BlockEvent.BreakEvent`). `None` when a handler
    /// cancelled the break or changed the block, else the experience that a handler set, `None`
    /// for the vanilla amount.
    #[expect(clippy::option_option)]
    fn fire_block_break_event(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        broken_block_state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        flags: &mut BlockFlags,
    ) -> Option<Option<u32>> {
        if flags.contains(BlockFlags::SKIP_DROPS)
            && cause.is_some_and(|p| p.gamemode.load() == pumpkin_util::GameMode::Creative)
            && (self
                .get_block_entity(position)
                .is_some_and(|entity| entity.drops_for_creative_player())
                || BeehiveBlock::creative_drop_stack(
                    self,
                    self.get_block_entity(position).as_deref(),
                    broken_block,
                    broken_block_state.id,
                )
                .is_some())
        {
            flags.remove(BlockFlags::SKIP_DROPS);
        }

        let (drop, exp) = crate::plugin::level_events::block_break(
            self,
            cause,
            broken_block,
            broken_block_state,
            position,
            !flags.contains(BlockFlags::SKIP_DROPS),
        )?;
        // handlers may also replace the block or move the player
        if self.get_block_state_id(position) != broken_block_state.id
            || cause.is_some_and(|player| !player.can_act_in(self))
        {
            return None;
        }
        flags.set(BlockFlags::SKIP_DROPS, !drop);
        Some(exp)
    }

    fn destroy_particles_event(block: &Block) -> WorldEvent {
        if block == &Block::STRAW_BED {
            WorldEvent::ParticlesDestroyBlock
        } else {
            WorldEvent::ParticlesAndSoundDestroyBlock
        }
    }

    fn notify_block_broken(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_state_id: BlockStateId,
        new_state_id: BlockStateId,
        cause: Option<&Arc<Player>>,
    ) {
        let broken_block = Block::from_state_id(broken_state_id);
        if !broken_block.is_air() && broken_state_id != new_state_id {
            let event = if cause.is_some() {
                WorldEvent::ParticlesAndSoundDestroyBlock
            } else {
                Self::destroy_particles_event(broken_block)
            };
            // Java predicts its own break effect; Bedrock needs the server event.
            self.sync_world_event_from(
                cause.map(AsRef::as_ref),
                event,
                *position,
                broken_state_id.as_u16().into(),
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_bedrock(position.chunk_position(), &be_packet);
        }
        if broken_state_id != new_state_id {
            crate::entity::mob::piglin_ai::PiglinAi::on_guarded_block_broken(
                self,
                broken_block,
                cause,
            );
        }
    }

    #[must_use]
    pub fn get_block_drops(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        entity: Option<&dyn EntityBase>,
    ) -> Vec<ItemStack> {
        let (block, state) = self.get_block_and_state(position);
        if state.is_air() {
            return Vec::new();
        }
        if state.tool_required()
            && !tool
                .as_ref()
                .is_some_and(|stack| stack.is_correct_for_drops(block))
        {
            return Vec::new();
        }
        let params = crate::world::loot::LootContextParameters {
            tool: Some(tool.unwrap_or_else(|| ItemStack::EMPTY.clone())),
            block_state: Some(state),
            this_entity: entity,
            ..Default::default()
        };
        crate::block::block_drops(self, block, position, &params)
    }

    pub fn break_block_naturally(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        trigger_effect: bool,
        mut flags: BlockFlags,
    ) -> bool {
        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() {
            return false;
        }

        let infested = broken_block.id.host_by_infested().is_some();
        let can_harvest = !broken_block_state.tool_required()
            || tool
                .as_ref()
                .is_none_or(|stack| stack.is_correct_for_drops(broken_block));
        let claims_drops = !flags.contains(BlockFlags::SKIP_DROPS) && can_harvest;
        // Copied first: the loot context below takes `tool`.
        let spawn_tool = (infested && claims_drops)
            .then(|| tool.clone().unwrap_or_else(|| ItemStack::EMPTY.clone()));

        let mut params = loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(position.to_f64()),
            ..Default::default()
        };
        let items =
            claims_drops.then(|| crate::block::roll_loot(self, broken_block, position, &params));
        // The other half of a door drops the item.
        flags.set(BlockFlags::SKIP_DROPS, !claims_drops);
        let Some((change, new_state_id)) = self.claim_block(position, broken_block_state.id) else {
            return false;
        };
        let block_entity = change.outgoing_entity.clone();
        params.block_entity = block_entity.as_deref();
        let drop_items = || {
            if let Some(items) = items {
                crate::block::drop_rolled_loot(self, broken_block, position, true, &params, items);
            }
        };
        let finish = || self.on_block_state_set(position, change, new_state_id, flags);
        // The callbacks of an infested block run before its loot.
        let broken_state_id = if infested {
            let broken = finish();
            drop_items();
            broken
        } else {
            drop_items();
            finish()
        };
        if let Some(spawn_tool) = spawn_tool {
            InfestedBlock::spawn_after_break(self, position, &spawn_tool);
        }
        let broken_block = Block::from_state_id(broken_state_id);
        if trigger_effect && !broken_block.is_air() && broken_state_id != new_state_id {
            let je_packet = CWorldEvent::new(
                Self::destroy_particles_event(broken_block) as i32,
                *position,
                broken_state_id.as_u16().into(),
                false,
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_editioned(position.chunk_position(), &je_packet, &be_packet);
        }

        broken_state_id != new_state_id || !broken_block.is_air()
    }

    #[must_use]
    pub const fn environment_attributes(&self) -> EnvironmentAttributes<'_> {
        EnvironmentAttributes::new(self)
    }

    #[must_use]
    pub fn get_sky_darken(&self) -> i32 {
        let sky_light_level = self.environment_attributes().get_dimension_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplaySkyLightLevel,
        );
        (15.0 - sky_light_level).clamp(0.0, 15.0) as i32
    }

    #[must_use]
    pub fn is_bright_outside(&self) -> bool {
        !self.dimension.has_fixed_time && self.get_sky_darken() < 4
    }

    #[must_use]
    pub fn is_dark_outside(&self) -> bool {
        !self.dimension.has_fixed_time && !self.is_bright_outside()
    }

    /// Checks if daylight burns undead monsters (`EnvironmentAttributes.MONSTERS_BURN`).
    #[must_use]
    pub fn monsters_burn(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayMonstersBurn,
            pos,
        )
    }

    /// Checks if water evaporates here (`EnvironmentAttributes.WATER_EVAPORATES`).
    #[must_use]
    pub fn water_evaporates(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayWaterEvaporates,
            pos,
        )
    }

    /// Checks if bees should stay inside beehives/nests (`EnvironmentAttributes.BEES_STAY_IN_HIVE`).
    #[must_use]
    pub fn bees_stay_in_hive(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayBeesStayInHive,
            pos,
        )
    }

    /// Checks if a creaking heart is active (`EnvironmentAttributes.CREAKING_ACTIVE`).
    #[must_use]
    pub fn creaking_active(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayCreakingActive,
            pos,
        )
    }

    /// Checks if an eyeblossom flower should be open (`EnvironmentAttributes.EYEBLOSSOM_OPEN`).
    #[must_use]
    pub fn eyeblossom_open(&self, pos: &BlockPos) -> Option<bool> {
        self.environment_attributes().get_value_tri_state(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayEyeblossomOpen,
            pos,
        )
    }

    #[must_use]
    pub fn get_effective_sky_brightness(&self, pos: &BlockPos) -> i32 {
        self.effective_sky_brightness_from(self.get_sky_light_level(pos))
    }

    fn effective_sky_brightness_from(&self, sky_light: u8) -> i32 {
        i32::from(sky_light) - self.get_sky_darken()
    }

    #[must_use]
    pub fn get_sun_angle(&self, pos: &BlockPos) -> f32 {
        let sun_angle_deg = self.environment_attributes().get_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::VisualSunAngle,
            pos,
        );
        sun_angle_deg * (std::f32::consts::PI / 180.0)
    }

    #[must_use]
    pub fn get_moon_phase(&self) -> MoonPhase {
        self.environment_attributes()
            .get_dimension_value_moon_phase()
    }

    #[must_use]
    pub fn get_moon_brightness(&self, pos: &BlockPos) -> f32 {
        let moon_phase = self.environment_attributes().get_value_moon_phase(pos);
        MOON_BRIGHTNESS_PER_PHASE[usize::from(moon_phase.index())]
    }

    #[must_use]
    pub fn can_pillager_patrol_spawn(&self, pos: &BlockPos) -> bool {
        self.environment_attributes().get_value_bool(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplayCanPillagerPatrolSpawn,
            pos,
        )
    }

    #[must_use]
    pub fn surface_slime_spawn_chance(&self, pos: &BlockPos) -> f32 {
        self.environment_attributes().get_value_f32(
            pumpkin_data::environment_attribute::EnvironmentAttribute::GameplaySurfaceSlimeSpawnChance,
            pos,
        )
    }

    #[must_use]
    pub fn villager_activity(&self, pos: &BlockPos, baby: bool) -> Activity {
        self.environment_attributes().get_value_activity(baby, pos)
    }

    pub fn get_raw_brightness(&self, pos: &BlockPos, sky_darken: u8) -> u8 {
        let sky_light = self.get_sky_light_level(pos).saturating_sub(sky_darken);
        let block_light = self.get_block_light_level(pos).unwrap_or(0);
        sky_light.max(block_light)
    }

    pub fn get_max_local_raw_brightness(&self, pos: &BlockPos) -> u8 {
        self.get_raw_brightness(pos, self.get_sky_darken() as u8)
    }

    /// local brightness through the dimension curve.
    #[must_use]
    pub fn get_light_level_dependent_magic_value(&self, pos: &BlockPos) -> f32 {
        self.light_level_dependent_magic_value_with_sky(pos, self.get_sky_light_level(pos))
    }

    #[must_use]
    pub fn get_pathfinding_cost_from_light_levels(&self, pos: &BlockPos) -> f32 {
        self.get_light_level_dependent_magic_value(pos) - 0.5
    }

    /// [`Self::get_light_level_dependent_magic_value`] for a sky light the caller already read.
    #[must_use]
    pub fn light_level_dependent_magic_value_with_sky(&self, pos: &BlockPos, sky_light: u8) -> f32 {
        let sky_light = sky_light.saturating_sub(self.get_sky_darken() as u8);
        let block_light = self.get_block_light_level(pos).unwrap_or(0);
        brightness::light_level_curve(sky_light.max(block_light), self.dimension.ambient_light)
    }

    pub fn get_block_light_level(&self, position: &BlockPos) -> Option<u8> {
        self.level
            .light_engine
            .get_block_light_level(&self.level, position)
    }

    pub fn get_sky_light_level(&self, position: &BlockPos) -> u8 {
        self.level
            .light_engine
            .get_sky_light_level(&self.level, position)
    }

    #[must_use]
    pub fn can_see_sky(&self, position: &BlockPos) -> bool {
        self.is_within_build_height(position)
            && self.get_sky_light_level(position) >= MAX_LIGHT_LEVEL
    }

    /// [`Self::can_see_sky`] for a sky light the caller already read.
    #[must_use]
    pub const fn can_see_sky_with_light(&self, position: &BlockPos, sky_light: u8) -> bool {
        self.is_within_build_height(position) && sky_light >= MAX_LIGHT_LEVEL
    }

    const fn is_within_build_height(&self, position: &BlockPos) -> bool {
        position.0.y >= self.dimension.min_y
            && position.0.y < self.dimension.min_y + self.dimension.height
    }

    pub fn set_block_light_level(&self, position: &BlockPos, light_level: u8) {
        let _ = self
            .level
            .light_engine
            .set_block_light_level(&self.level, position, light_level);
    }

    pub fn set_sky_light_level(&self, position: &BlockPos, light_level: u8) {
        let _ = self
            .level
            .light_engine
            .set_sky_light_level(&self.level, position, light_level);
    }

    pub fn get_biome(&self, position: &BlockPos) -> &'static Biome {
        self.level.try_get_biome(position).unwrap_or(&Biome::PLAINS)
    }

    pub fn schedule_block_tick(
        &self,
        block: &Block,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.level
            .schedule_block_tick(block, block_pos, delay, priority);
    }

    pub fn schedule_fluid_tick(
        &self,
        fluid: &'static Fluid,
        block_pos: BlockPos,
        delay: u8,
        priority: TickPriority,
    ) {
        self.level
            .schedule_fluid_tick(fluid, block_pos, delay, priority);
    }

    pub fn is_block_tick_scheduled(&self, block_pos: &BlockPos, block: &Block) -> bool {
        self.level.is_block_tick_scheduled(block_pos, block)
    }

    /// Returns whether `(block_pos, block)` is queued to run later in the current tick
    /// (vanilla `LevelTicks.willTickThisTick`).
    pub fn will_block_tick_this_tick(&self, block_pos: &BlockPos, block: &Block) -> bool {
        self.lock_block_ticks_this_tick()
            .contains(*block_pos, block.id)
    }

    fn lock_block_ticks_this_tick(&self) -> std::sync::MutexGuard<'_, BlockTicksThisTick> {
        self.block_ticks_this_tick
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_fluid_tick_scheduled(&self, block_pos: &BlockPos, fluid: &Fluid) -> bool {
        self.level.is_fluid_tick_scheduled(block_pos, fluid)
    }

    /// Close container screens for all players who have a container open at the given block position.
    pub fn close_container_screens_at(&self, position: &BlockPos) {
        let players = self.players.load();
        for player in players.iter() {
            if player.open_container_pos.load() == Some(*position) {
                player.close_handled_screen();
            }
        }
    }

    pub(crate) fn fire_item_spawn_event(&self, entity: &Entity, stack: &ItemStack) -> bool {
        !self.item_spawn_cancelled(entity, stack)
    }

    pub fn drop_stack(self: &Arc<Self>, pos: &BlockPos, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }

        let half_height = f64::from(EntityType::ITEM.dimension[1]) / 2.0;
        // TODO: vanilla `popResource` rolls from `level.random`; not seed-reproducible.
        let spawn_pos = {
            let mut r = rand::rng();
            Vector3::new(
                f64::from(pos.0.x) + 0.5 + r.random_range(-0.25..0.25),
                f64::from(pos.0.y) + 0.5 + r.random_range(-0.25..0.25) - half_height,
                f64::from(pos.0.z) + 0.5 + r.random_range(-0.25..0.25),
            )
        };
        self.spawn_item_at(spawn_pos, stack);
    }

    /// Spawns `stack` as an item entity at exactly `spawn_pos`, unless a plugin cancels it.
    pub fn spawn_item_at(self: &Arc<Self>, spawn_pos: Vector3<f64>, stack: ItemStack) {
        if stack.is_empty() {
            return;
        }
        let Some(stack) = ironpumpkin::hold_back_item_drop(spawn_pos, stack, false) else {
            return;
        };
        let entity = Entity::new(self.clone(), spawn_pos, &EntityType::ITEM);
        if !self.fire_item_spawn_event(&entity, &stack) {
            return;
        }

        let item_entity = Arc::new(ItemEntity::new(entity, stack));
        self.spawn_entity(item_entity);
    }

    pub fn drop_stack_from_face(
        self: &Arc<Self>,
        pos: &BlockPos,
        face: BlockDirection,
        stack: ItemStack,
    ) {
        if stack.is_empty() {
            return;
        }

        let offset = face.to_offset();
        let step_x = offset.x;
        let step_y = offset.y;
        let step_z = offset.z;

        let half_width = f64::from(EntityType::ITEM.dimension[0]) / 2.0;
        let half_height = f64::from(EntityType::ITEM.dimension[1]) / 2.0;

        let (spawn_pos, velocity) = {
            let mut r = rand::rng();
            let x = f64::from(pos.0.x)
                + 0.5
                + if step_x == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_x) * (0.5 + half_width)
                };
            let y = f64::from(pos.0.y)
                + 0.5
                + if step_y == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_y) * (0.5 + half_height)
                }
                - half_height;
            let z = f64::from(pos.0.z)
                + 0.5
                + if step_z == 0 {
                    r.random_range(-0.25..0.25)
                } else {
                    f64::from(step_z) * (0.5 + half_width)
                };

            let delta_x = if step_x == 0 {
                r.random_range(-0.1..0.1)
            } else {
                f64::from(step_x) * 0.1
            };
            let delta_y = if step_y == 0 {
                r.random_range(0.0..0.1)
            } else {
                f64::from(step_y) * 0.1 + 0.1
            };
            let delta_z = if step_z == 0 {
                r.random_range(-0.1..0.1)
            } else {
                f64::from(step_z) * 0.1
            };

            (
                Vector3::new(x, y, z),
                Vector3::new(delta_x, delta_y, delta_z),
            )
        };

        let entity = Entity::new(self.clone(), spawn_pos, &EntityType::ITEM);
        if !self.fire_item_spawn_event(&entity, &stack) {
            return;
        }

        let item_entity = Arc::new(ItemEntity::new_with_velocity(entity, stack, velocity, 10));
        self.spawn_entity(item_entity);
    }

    pub fn strike_lightning(self: &Arc<Self>, pos: Vector3<f64>, effect_only: bool) {
        use pumpkin_data::entity::EntityType;
        use uuid::Uuid;
        if let Some(server) = self.server.upgrade()
            && let Some(event) = server.plugin_manager.fire_blocking_with(&server, || {
                crate::plugin::api::events::world::lightning_strike::LightningStrikeEvent::new(
                    pos,
                    effect_only,
                )
            })
            && event.cancelled
        {
            return;
        }

        let lightning = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos,
            self,
            Uuid::new_v4(),
        );

        if let Some(bolt) = lightning
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            bolt.set_visual_only(effect_only);
        }

        self.spawn_entity(lightning);
    }

    /* ItemScatterer.java */
    pub fn scatter_inventory(
        self: &Arc<Self>,
        position: &BlockPos,
        inventory: &Arc<dyn Inventory>,
    ) {
        for i in 0..inventory.size() {
            self.scatter_stack(
                f64::from(position.0.x),
                f64::from(position.0.y),
                f64::from(position.0.z),
                inventory.remove_stack(i),
            );
        }
    }
    pub fn scatter_stack(self: &Arc<Self>, x: f64, y: f64, z: f64, mut stack: ItemStack) {
        const TRIANGULAR_DEVIATION: f64 = 0.114_850_001_711_398_36;

        const XZ_MODE: f64 = 0.0;
        const Y_MODE: f64 = 0.2;

        let width = f64::from(EntityType::ITEM.dimension[0]);
        let half_width = width / 2.0;
        let spawn_area = 1.0 - width;

        let mut rng = Xoroshiro::from_seed(get_seed());

        // TODO: Use world random here: world.random.nextDouble()
        let x = rng.next_f64().mul_add(spawn_area, x.floor()) + half_width;
        let y = rng.next_f64().mul_add(spawn_area, y.floor());
        let z = rng.next_f64().mul_add(spawn_area, z.floor()) + half_width;

        while !stack.is_empty() {
            let item = stack.split((rng.next_bounded_i32(21) + 10) as u8);
            let velocity = Vector3::new(
                rng.next_triangular(XZ_MODE, TRIANGULAR_DEVIATION),
                rng.next_triangular(Y_MODE, TRIANGULAR_DEVIATION),
                rng.next_triangular(XZ_MODE, TRIANGULAR_DEVIATION),
            );

            let entity = Entity::new(self.clone(), Vector3::new(x, y, z), &EntityType::ITEM);
            let entity = Arc::new(ItemEntity::new_with_velocity(entity, item, velocity, 10));
            self.spawn_entity(entity);
        }
    }
    /* End ItemScatterer.java */

    pub fn sync_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        self.sync_world_event_from(None, world_event, position, data);
    }

    /// Like [`Self::sync_world_event`], but skips `source`, whose client already played it.
    pub fn sync_world_event_from(
        &self,
        source: Option<&Player>,
        world_event: WorldEvent,
        position: BlockPos,
        data: i32,
    ) {
        let packet = CWorldEvent::new(world_event as i32, position, data, false);
        let origin = position.0.to_f64();
        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            source.is_none_or(|source| source.entity_id() != p.entity_id())
                && p.get_entity().pos.load().squared_distance_to_vec(&origin)
                    < WORLD_EVENT_RANGE * WORLD_EVENT_RANGE
        });
        Self::broadcast_java_players(&packet, recipients);
    }

    /// Sends a world event every player hears when `global_sound_events` is on, and a
    /// normal world event otherwise.
    pub fn sync_global_world_event(&self, world_event: WorldEvent, position: BlockPos, data: i32) {
        if !self.level_info.load().game_rules.global_sound_events {
            self.sync_world_event(world_event, position, data);
            return;
        }
        let Some(server) = self.server.upgrade() else {
            return;
        };
        let center = position.to_centered_f64();
        for player in server.get_all_players() {
            let player_pos = player.get_entity().pos.load();
            // Far players get it 32 blocks away in its direction, other dimensions on themselves.
            let sound_pos = if !std::ptr::eq(player.world().as_ref(), self) {
                player_pos
            } else if player_pos.squared_distance_to_vec(&center) < GLOBAL_EVENT_DISTANCE.powi(2) {
                center
            } else {
                player_pos + (center - player_pos).normalize() * GLOBAL_EVENT_DISTANCE
            };
            let packet = CWorldEvent::new(
                world_event as i32,
                BlockPos::floored_v(sound_pos),
                data,
                true,
            );
            Self::broadcast_java_players(&packet, std::iter::once(&player));
        }
    }

    pub fn set_block_destroy_stage(&self, entity_id: i32, location: BlockPos, stage: i8) {
        let chunk_pos = location.chunk_position();
        let packet = CSetBlockDestroyStage::new(entity_id.into(), location, stage);
        self.broadcast_to_chunk(chunk_pos, &packet);
    }
    #[must_use]
    pub fn is_valid(dest: BlockPos) -> bool {
        Self::is_valid_horizontally(dest) && Self::is_valid_vertically(dest.0.y)
    }
    #[must_use]
    pub fn is_valid_horizontally(dest: BlockPos) -> bool {
        // Note: 30_000_000 is not valid, but -30_000_000 is.
        (-30_000_000..30_000_000).contains(&dest.0.x)
            && (-30_000_000..30_000_000).contains(&dest.0.z)
    }
    #[must_use]
    pub fn is_valid_vertically(y: i32) -> bool {
        // Note: 20_000_000 is not valid, but -20_000_000 is.
        (-20_000_000..20_000_000).contains(&y)
    }
    #[must_use]
    pub fn is_in_build_limit(&self, dest: BlockPos) -> bool {
        self.is_in_height_limit(dest.0.y) && Self::is_valid_horizontally(dest)
    }
    #[must_use]
    pub fn is_in_height_limit(&self, y: i32) -> bool {
        (self.get_bottom_y()..=self.get_top_y()).contains(&y)
    }
    pub const fn get_bottom_y(&self) -> i32 {
        self.dimension.min_y
    }
    pub const fn get_top_y(&self) -> i32 {
        self.dimension.min_y + self.dimension.height - 1
    }
    /// Gets a `Block` from the block registry. Returns `Block::AIR` if the block was not found.
    pub fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_state_id_if_loaded(position)
            .map_or(&Block::AIR, Block::from_state_id)
    }

    #[must_use]
    pub fn get_block_state_id_if_loaded(&self, position: &BlockPos) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }

        let (chunk_coordinate, relative) = position.chunk_and_chunk_relative_position();
        self.level.read_chunk_sync(&chunk_coordinate, |chunk| {
            chunk
                .section
                .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
        })?
    }

    #[must_use]
    pub fn get_block_state_if_loaded(&self, position: &BlockPos) -> Option<&'static BlockState> {
        self.get_block_state_id_if_loaded(position)
            .map(BlockState::from_id)
    }

    #[must_use]
    pub fn is_loaded(&self, position: &BlockPos) -> bool {
        self.get_block_state_id_if_loaded(position).is_some()
    }

    /// Whether every chunk touching the block rectangle is loaded.
    #[must_use]
    pub fn has_chunks_at(&self, x0: i32, z0: i32, x1: i32, z1: i32) -> bool {
        (x0 >> 4..=x1 >> 4).all(|chunk_x| {
            (z0 >> 4..=z1 >> 4)
                .all(|chunk_z| self.level.is_chunk_loaded(&Vector2::new(chunk_x, chunk_z)))
        })
    }

    /// Whether `pos` lies in a piece of a generated structure from the `structures` tag.
    #[must_use]
    pub fn has_structure_piece_at(
        &self,
        pos: BlockPos,
        structures: &pumpkin_data::tag::Tag,
    ) -> bool {
        let wanted: Vec<_> = structures
            .0
            .iter()
            .filter_map(|name| pumpkin_data::structures::StructureKeys::from_name(name))
            .collect();
        self.level
            .world_gen
            .load()
            .has_structure_piece_at(pos, &wanted)
    }

    /// A random living player in this world.
    #[must_use]
    pub fn get_random_player(&self) -> Option<Arc<Player>> {
        let players: Vec<_> = self
            .players
            .load()
            .iter()
            .filter(|player| player.living_entity.is_alive())
            .cloned()
            .collect();
        players.choose(&mut rng()).cloned()
    }

    pub fn get_fluid(&self, position: &BlockPos) -> &'static pumpkin_data::fluid::Fluid {
        let id = self.get_block_state_id(position);
        Fluid::of_block_state(id)
    }

    pub fn get_block_and_fluid(
        &self,
        position: &BlockPos,
    ) -> (
        &'static pumpkin_data::Block,
        &'static pumpkin_data::fluid::Fluid,
    ) {
        let id = self.get_block_state_id(position);
        (id.to_block(), Fluid::of_block_state(id))
    }

    pub fn get_fluid_and_fluid_state(&self, position: &BlockPos) -> (&'static Fluid, FluidState) {
        Fluid::fluid_state_of(self.get_block_state_id(position))
    }

    /// Whether the fluid at `position` is in `tag`, with a source counting as the still fluid.
    pub fn fluid_state_has_tag(
        &self,
        position: &BlockPos,
        tag: &'static pumpkin_data::tag::Tag,
    ) -> bool {
        use pumpkin_data::tag::Taggable;
        let (fluid, state) = self.get_fluid_and_fluid_state(position);
        let fluid = if !state.is_source {
            fluid
        } else if fluid.matches_type(&Fluid::WATER) {
            &Fluid::WATER
        } else if fluid.matches_type(&Fluid::LAVA) {
            &Fluid::LAVA
        } else {
            fluid
        };
        fluid.has_tag(tag)
    }

    /// `FluidState#getHeight` includes the full block when the same fluid is above.
    /// Keep `state.height` as the own height used by flow-velocity calculations.
    pub fn get_fluid_height(&self, position: &BlockPos, fluid: &Fluid, state: &FluidState) -> f32 {
        if state.is_empty {
            0.0
        } else if fluid.matches_type(self.get_fluid(&position.up())) {
            1.0
        } else {
            state.height
        }
    }

    pub fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id)
    }

    /// Gets the `BlockState` from the block registry. Returns Air if the block state was not found.
    pub fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        let id = self.get_block_state_id(position);
        BlockState::from_id(id)
    }

    /// Gets the Block + Block state from the Block Registry, Returns Air if the Block state has not been found
    pub fn get_block_and_state(
        &self,
        position: &BlockPos,
    ) -> (&'static Block, &'static BlockState) {
        let id = self.get_block_state_id(position);
        BlockState::from_id_with_block(id)
    }

    /// Gets the Block + state id from the Block Registry, Returns Air if the Block state has not been found
    pub fn get_block_and_state_id(&self, position: &BlockPos) -> (&'static Block, BlockStateId) {
        let id = self.get_block_state_id(position);
        (Block::from_state_id(id), id)
    }

    /// Fires `event` and returns it, or `None` if it was cancelled, `block` is not at `position`,
    /// or a handler changed the state there.
    pub fn fire_block_event<E>(&self, position: &BlockPos, block: &Block, mut event: E) -> Option<E>
    where
        E: crate::plugin::api::events::Payload + crate::plugin::api::events::Cancellable + 'static,
    {
        // TODO: skip the state reads when no handler listens; this runs on every fluid spread.
        let state_id = self.get_block_state_id(position);
        if Block::from_state_id(state_id) != block {
            return None;
        }
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        (!event.cancelled() && self.get_block_state_id(position) == state_id).then_some(event)
    }

    fn active_block_entities(
        entities: &DashMap<Vector2<i32>, FxHashMap<BlockPos, Arc<dyn BlockEntity>>, FxBuildHasher>,
        active_chunks: &FxHashSet<Vector2<i32>>,
    ) -> Vec<Arc<dyn BlockEntity>> {
        let mut snapshot = Vec::new();
        if entities.len() < active_chunks.len() {
            for chunk in entities {
                if active_chunks.contains(chunk.key()) {
                    snapshot.extend(chunk.values().cloned());
                }
            }
        } else {
            for pos in active_chunks {
                if let Some(chunk) = entities.get(pos) {
                    snapshot.extend(chunk.values().cloned());
                }
            }
        }
        snapshot
    }

    /// Sends output-signal updates and persists dirty block entities changed this tick.
    fn flush_block_entities(self: &Arc<Self>, mut entities: Vec<Arc<dyn BlockEntity>>) {
        // A comparator callback can dirty another entity during this pass.
        for be in &entities {
            // Vanilla `BlockEntity.setChanged` -> `Level.updateNeighbourForOutputSignal`.
            if !be.is_comparator_dirty() {
                continue;
            }
            be.clear_comparator_dirty();
            let pos = be.get_position();
            // The chunk may have unloaded since the entity was collected.
            if let Some(state_id) = self.get_block_state_id_if_loaded(&pos) {
                self.update_neighbour_for_output_signal(&pos, state_id.to_block());
            }
        }
        entities.retain(|be| be.is_dirty());
        for group in entities
            .chunk_by(|a, b| a.get_position().chunk_position() == b.get_position().chunk_position())
        {
            let chunk_pos = group[0].get_position().chunk_position();
            self.level.read_chunk_sync(&chunk_pos, |chunk| {
                if self.write_block_entities_to_chunk(chunk, group) {
                    chunk.mark_dirty(true);
                }
            });
        }
    }

    /// Mirrors `ServerLevel.updateNeighboursOnBlockSet(pos, oldState)`.
    pub fn update_neighbours_on_block_set(
        self: &Arc<Self>,
        pos: &BlockPos,
        old_state_id: BlockStateId,
    ) {
        let current_state_id = self.get_block_state_id(pos);
        let current_block = Block::from_state_id(current_state_id);
        let old_block = Block::from_state_id(old_state_id);
        if old_block != current_block {
            self.block_registry.on_state_replaced(
                self,
                old_block,
                pos,
                old_state_id,
                false,
                BlockFlags::NOTIFY_NEIGHBORS,
            );
        }
        self.update_neighbors_at(pos, current_block, None);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(pos, current_block);
        }
    }

    /// Loads custom NBT into the block entity at `pos` while preserving its `id` and coordinates.
    /// Returns `None` if no block entity exists at `pos`, or `Some(changed)` indicating whether
    /// the serialized block-entity fields changed. `tag` replaces the content.
    pub fn load_block_entity_nbt(
        self: &Arc<Self>,
        pos: BlockPos,
        tag: &NbtCompound,
    ) -> Option<bool> {
        self.load_changed_block_entity_nbt(pos, tag, None)
            .unwrap_or_default()
    }

    /// [`Self::load_block_entity_nbt`] for a `tag` that was made from the data `read`. Another world
    /// ticks beside a command of an event handler, so a hopper can move an item after the read.
    /// Then this changes nothing and returns [`ContentMoved`]: read again.
    pub(crate) fn load_changed_block_entity_nbt(
        self: &Arc<Self>,
        pos: BlockPos,
        tag: &NbtCompound,
        read: Option<&NbtCompound>,
    ) -> Result<Option<bool>, ContentMoved> {
        let swap = self.swap_block_entity_data(pos, tag, read)?;
        Ok(swap.map(|swap| self.finish_data_swap(&swap)))
    }

    /// The part of [`Self::load_changed_block_entity_nbt`] that moves the content. Call
    /// [`Self::finish_data_swap`] with the result, on a thread that can wait for event handlers.
    pub fn swap_block_entity_data(
        self: &Arc<Self>,
        pos: BlockPos,
        tag: &NbtCompound,
        read: Option<&NbtCompound>,
    ) -> Result<Option<DataSwap>, ContentMoved> {
        let Some(existing) = self.get_block_entity(&pos) else {
            return Ok(None);
        };
        let attachments_of = |block_entity: &Arc<dyn BlockEntity>| {
            let mut nbt = NbtCompound::new();
            crate::plugin::attachments::write_block_entity(self, block_entity, &mut nbt);
            nbt
        };
        let mut before = NbtCompound::new();
        existing.write_nbt(&mut before);
        let attachments_before = attachments_of(&existing);

        let mut load_nbt = tag.clone();
        load_nbt.put_string("id", existing.resource_location().to_string());
        load_nbt.put_int("x", pos.0.x);
        load_nbt.put_int("y", pos.0.y);
        load_nbt.put_int("z", pos.0.z);
        // A beacon menu holds the live data delegate across /data edits.
        let reloaded = if let Some(beacon) = existing.as_any().downcast_ref::<BeaconBlockEntity>() {
            beacon.load_additional(&load_nbt);
            existing.clone()
        } else if let Some(command) = existing.as_any().downcast_ref::<CommandBlockEntity>() {
            // A running command can edit its own block and still has to report its result.
            let was_auto = command.auto.load(Ordering::Relaxed);
            command.load_additional(&load_nbt);
            crate::block::blocks::command::CommandBlock::schedule_auto_if_needed(
                self, command, &pos, was_auto,
            );
            existing.clone()
        } else if let Some(spawner) = existing.as_any().downcast_ref::<TrialSpawnerBlockEntity>() {
            // A handler can edit the spawner during its tick, which still has to count its mob.
            spawner.load_additional(&load_nbt, self);
            existing.clone()
        } else {
            let Some(reloaded) = block_entity_from_nbt(&load_nbt) else {
                return Ok(None);
            };
            // A hopper or a screen can still hold the old block entity, so it keeps no item.
            if let Some(read) = read {
                if let Some(now) = take_content(&existing, read) {
                    now.set_world(Arc::downgrade(self));
                    self.add_block_entity_from_nbt(now, read);
                    return Err(ContentMoved);
                }
            } else {
                take_data(&existing);
            }
            reloaded
        };

        let mut after = NbtCompound::new();
        reloaded.write_nbt(&mut after);

        reloaded.set_world(Arc::downgrade(self));
        self.add_block_entity_from_nbt(reloaded.clone(), &load_nbt);
        // Vanilla compares `saveWithoutMetadata`, which holds the attachments.
        let changed = before != after || attachments_before != attachments_of(&reloaded);
        Ok(Some(DataSwap {
            previous: existing,
            block_entity: reloaded,
            changed,
        }))
    }

    /// Tells the block, its neighbours and the clients about `swap`. Returns whether the
    /// serialized fields changed.
    pub fn finish_data_swap(self: &Arc<Self>, swap: &DataSwap) -> bool {
        let pos = swap.block_entity.get_position();
        swap.block_entity
            .on_nbt_loaded(self, Some(swap.previous.as_ref()));
        if swap.changed {
            swap.block_entity.set_changed(self);
        }
        let current_state_id = self.get_block_state_id(&pos);
        self.send_block_updated(&pos, current_state_id, current_state_id);
        if current_state_id.has_analog_output_signal() {
            self.update_neighbour_for_output_signal(&pos, Block::from_state_id(current_state_id));
        }
        swap.changed
    }

    /// Mirrors `BlockInput.place(level, pos, update)`.
    pub fn place_block_input(
        self: &Arc<Self>,
        pos: &BlockPos,
        input: &crate::command::argument_types::block::BlockInput,
        flags: BlockFlags,
    ) -> bool {
        let mut state_id = if flags.contains(BlockFlags::UPDATE_KNOWN_SHAPE) {
            input.state_id
        } else {
            let shaped = self.update_from_neighbor_shapes(input.state_id, pos);
            if pumpkin_data::block_properties::is_air(shaped) {
                input.state_id
            } else {
                shaped
            }
        };
        state_id = input.overwrite_defined_properties(state_id);

        let replaced_state_id = self.set_block_state(pos, state_id, flags);
        let nbt_affected = input
            .nbt
            .as_ref()
            .is_some_and(|tag| self.load_block_entity_nbt(*pos, tag) == Some(true));

        replaced_state_id != state_id || nbt_affected
    }

    pub fn is_spawning_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs && level_data.game_rules.spawn_monsters
    }

    /// Returns whether monsters can be spawned in the world
    pub fn should_spawn_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs
            && level_data.game_rules.spawn_monsters
            && level_data.difficulty != Difficulty::Peaceful
    }

    /// The saved NBT of the block entity at the position, if any.
    pub fn get_block_entity_nbt(&self, block_pos: &BlockPos) -> Option<NbtCompound> {
        self.get_block_entity(block_pos)
            .map(|be| block_entity_nbt(be.as_ref()))
    }

    /// Like [`Self::get_block_entity_nbt`], for a caller already inside `read_chunk_sync`
    /// of the chunk holding `block_pos`. Reading that chunk again could deadlock.
    pub fn get_block_entity_nbt_in_chunk(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
    ) -> Option<NbtCompound> {
        if let Some(entity) = self.get_live_block_entity(block_pos) {
            return Some(block_entity_nbt(entity.as_ref()));
        }
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(block_pos)
            .cloned()
    }

    /// This world as the server lists it.
    pub(crate) fn shared(&self) -> Option<Arc<Self>> {
        self.weak_self().and_then(|weak| weak.upgrade())
    }

    fn weak_self(&self) -> Option<Weak<Self>> {
        self.server.upgrade().and_then(|server| {
            server
                .worlds
                .load()
                .iter()
                .find(|world| world.uuid == self.uuid)
                .map(Arc::downgrade)
        })
    }

    pub(crate) fn save_heart_link(
        &self,
        heart: &crate::block::entities::creaking_heart::CreakingHeartBlockEntity,
    ) {
        let pos = heart.get_position();
        let chunk_pos = pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            loop {
                // Read the heart outside the pending lock, as in write_block_entities_to_chunk.
                let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
                let uuid = heart.creaking_uuid();
                let mut pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if chunk.block_entity_snapshot_revision.load(Ordering::Relaxed) != revision {
                    continue;
                }
                let Some(live) = self.block_entities.get(&chunk_pos) else {
                    return;
                };
                if !live
                    .get(&pos)
                    .is_some_and(|entity| std::ptr::addr_eq(entity.as_ref(), heart))
                {
                    return;
                }
                if let Some(tag) = pending.get_mut(&pos) {
                    tag.child_tags.remove("creaking_uuid");
                    if let Some(uuid) = uuid {
                        tag.put_uuid("creaking", uuid);
                    } else {
                        tag.child_tags.remove("creaking");
                    }
                    chunk
                        .block_entity_snapshot_revision
                        .fetch_add(1, Ordering::Release);
                    chunk.mark_dirty(true);
                }
                break;
            }
        });
    }

    pub(crate) fn get_block_entity_if_chunk_loaded(&self, pos: &BlockPos) -> BlockEntityLookup {
        use pumpkin_data::block_properties::CreakingHeartLikeProperties;

        if !self.is_in_build_limit(*pos) {
            // No chunk load can provide a block entity outside the world.
            return BlockEntityLookup::Loaded(None);
        }
        let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
        // The promotion runs mod attachment readers: not under the shard guard of
        // `loaded_chunks`.
        let Some(chunk) = self.level.read_chunk_sync(&chunk_pos, Arc::clone) else {
            return BlockEntityLookup::Unloaded;
        };
        let Some(state) = chunk.section.get_block_absolute_y(
            relative.x as usize,
            relative.y,
            relative.z as usize,
        ) else {
            return BlockEntityLookup::Loaded(None);
        };
        if !state.to_block().has_block_entity() {
            return BlockEntityLookup::Loaded(None);
        }
        BlockEntityLookup::Loaded(self.promote_block_entity(&chunk, pos).or_else(|| {
            // A legacy protector can load a generated heart before chunk activation.
            if state.to_block() != &Block::CREAKING_HEART
                || !CreakingHeartLikeProperties::from_state_id(state).natural
                || chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(pos)
            {
                return None;
            }
            crate::block::entities::creaking_heart::recover_generated_hearts(&chunk);
            self.promote_block_entity(&chunk, pos)
        }))
    }

    pub fn get_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        if let Some(entity) = self.get_live_block_entity(block_pos) {
            return Some(entity);
        }
        // The promotion runs mod attachment readers: not under the shard guard of
        // `loaded_chunks`.
        let chunk = self
            .level
            .read_chunk_sync(&block_pos.chunk_position(), Arc::clone)?;
        self.promote_block_entity(&chunk, block_pos)
    }

    /// Makes the saved block entity at `block_pos` live. One thread at a time promotes a
    /// position: the others wait for its claim and then find the live entity.
    fn promote_block_entity(
        &self,
        chunk: &ChunkData,
        block_pos: &BlockPos,
    ) -> Option<Arc<dyn BlockEntity>> {
        let chunk_pos = block_pos.chunk_position();
        let (claims, claim_released) = &self.promoting_block_entities;
        loop {
            // Lock order: pending, then the claims.
            let pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entity) = self
                .block_entities
                .get(&chunk_pos)
                .and_then(|m| m.get(block_pos).cloned())
            {
                return Some(entity);
            }
            let nbt = pending.get(block_pos)?.clone();
            let mut claimed = claims
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match claimed.get(block_pos) {
                // Vanilla `promotePendingBlockEntity` takes the tag first: a read from the
                // attachment readers of this load finds no block entity.
                Some(thread) if *thread == std::thread::current().id() => return None,
                Some(_) => {
                    drop(pending);
                    drop(
                        claim_released
                            .wait(claimed)
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                    continue;
                }
                None => {
                    claimed.insert(*block_pos, std::thread::current().id());
                }
            }
            drop(claimed);
            drop(pending);
            let _claim = PromotionClaim {
                world: self,
                pos: *block_pos,
            };

            if is_placeholder_at(chunk, block_pos) {
                return None;
            }
            let entity = block_entity_from_nbt(&nbt)?;
            if let Some(weak) = self.weak_self() {
                entity.set_world(weak);
            }
            // The mod attachments are read before the entity is visible and outside the chunk
            // locks: their readers are mod code.
            crate::plugin::attachments::read_block_entity(self, &entity, &nbt);

            let pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut live = self.block_entities.entry(chunk_pos).or_default();
            if let Some(winner) = live.get(block_pos) {
                return Some(winner.clone());
            }
            match pending.get(block_pos) {
                None => return None,
                // A save or a change replaced the saved entry during the load: load it again.
                Some(current) if *current != nbt => continue,
                Some(_) => {}
            }
            if let Some(custom_data) = nbt
                .get_compound("PumpkinCustomData")
                .or_else(|| nbt.get_compound("BukkitValues"))
            {
                self.custom_block_entity_data
                    .insert(*block_pos, custom_data.clone());
            }
            live.insert(*block_pos, entity.clone());
            self.track_ticking_block_entity(chunk_pos, *block_pos, &entity);
            // MovingBlocks::tick holds the order lock while it reads block_entities.
            drop(live);
            if MovingBlocks::is_moving_block(entity.as_ref()) {
                self.moving_blocks.track_restored(*block_pos);
            }
            return Some(entity);
        }
    }

    /// Vanilla `MovingPistonBlock.getCollisionShape`, block-local: the moved block at its
    /// current offset.
    #[must_use]
    pub fn moving_piston_collision_shapes(&self, pos: &BlockPos) -> Vec<BoundingBox> {
        self.get_block_entity(pos)
            .as_deref()
            .and_then(PistonBlockEntity::from_entity)
            .map(PistonBlockEntity::collision_shapes)
            .unwrap_or_default()
    }

    /// The block entity at `block_pos` if it is live, without restoring it from the chunk.
    #[must_use]
    pub fn get_live_block_entity(&self, block_pos: &BlockPos) -> Option<Arc<dyn BlockEntity>> {
        self.block_entities
            .get(&block_pos.chunk_position())
            .and_then(|entities| entities.get(block_pos).cloned())
    }

    /// Builds Bedrock block actor tags that are not represented by Java block states alone.
    pub fn bedrock_chunk_block_actors(&self, chunk: &ChunkData) -> Vec<NbtCompound> {
        let chunk_pos = Vector2::new(chunk.x, chunk.z);
        let live_entities: FxHashMap<_, _> = self
            .block_entities
            .get(&chunk_pos)
            .map(|entities| {
                entities
                    .iter()
                    .map(|(position, entity)| (*position, entity.clone()))
                    .collect()
            })
            .unwrap_or_default();
        // The block writer locks sections before pending NBT. Release the pending
        // lock before reading any state, including for live actors.
        let pending: Vec<_> = chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(position, _)| !live_entities.contains_key(position))
            .map(|(position, nbt)| (*position, nbt.clone()))
            .collect();

        live_entities
            .iter()
            .filter_map(|(position, entity)| {
                let relative = position.chunk_relative_position();
                chunk
                    .section
                    .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
                    .and_then(|state_id| {
                        bedrock_chest_block_actor(state_id, *position)
                            .or_else(|| entity.bedrock_block_actor_data(state_id))
                    })
            })
            .chain(pending.iter().filter_map(|(position, nbt)| {
                if is_placeholder_at(chunk, position) {
                    return None;
                }
                let relative = position.chunk_relative_position();
                let state_id = chunk.section.get_block_absolute_y(
                    relative.x as usize,
                    relative.y,
                    relative.z as usize,
                )?;
                bedrock_chest_block_actor(state_id, *position)
                    .or_else(|| block_entity_from_nbt(nbt)?.bedrock_block_actor_data(state_id))
            }))
            .collect()
    }

    fn track_ticking_block_entity(
        &self,
        chunk_pos: Vector2<i32>,
        block_pos: BlockPos,
        block_entity: &Arc<dyn BlockEntity>,
    ) {
        if block_entity.is_ticking() {
            self.ticking_block_entities
                .entry(chunk_pos)
                .or_default()
                .insert(block_pos, block_entity.clone());
        } else {
            self.untrack_ticking_block_entity(chunk_pos, &block_pos);
        }
    }

    fn untrack_ticking_block_entity(&self, chunk_pos: Vector2<i32>, block_pos: &BlockPos) {
        let removed = self
            .ticking_block_entities
            .get_mut(&chunk_pos)
            .is_some_and(|mut live| live.remove(block_pos).is_some());
        if removed {
            self.ticking_block_entities
                .remove_if(&chunk_pos, |_, entities| entities.is_empty());
        }
    }

    pub fn add_block_entity(&self, block_entity: Arc<dyn BlockEntity>) {
        self.add_block_entity_loaded(block_entity, None);
    }

    /// [`Self::add_block_entity`] for a block entity built from `nbt`, which also reads the mod
    /// attachments of `nbt`, as `BlockEntity#loadWithComponents` does. Every path that builds a
    /// block entity from saved data goes through here.
    pub fn add_block_entity_from_nbt(&self, block_entity: Arc<dyn BlockEntity>, nbt: &NbtCompound) {
        self.add_block_entity_loaded(block_entity, Some(nbt));
    }

    /// `NeoForge` loads data into the block entity that is there, where Pumpkin builds a new one.
    /// The new one takes over the attachments of the one of its type at its position, the kept
    /// entries included.
    fn take_over_attachments(&self, block_entity: &Arc<dyn BlockEntity>) {
        let pos = block_entity.get_position();
        if let Some(old) = self.get_live_block_entity(&pos) {
            if !Arc::ptr_eq(&old, block_entity)
                && old.resource_location() == block_entity.resource_location()
            {
                self.attachments.move_block_entity(&old, block_entity);
            }
            return;
        }
        // A sleeping block entity has them in its saved NBT.
        let saved = self
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&pos)
                    .filter(|saved| {
                        saved.get_string("id") == Some(block_entity.resource_location())
                    })
                    .cloned()
            })
            .flatten();
        if let Some(saved) = saved {
            crate::plugin::attachments::read_block_entity(self, block_entity, &saved);
        }
    }

    fn add_block_entity_loaded(
        &self,
        block_entity: Arc<dyn BlockEntity>,
        nbt: Option<&NbtCompound>,
    ) {
        if let Some(weak) = self.weak_self() {
            // Only live NBT applications resolve sign text. Pending chunk entities
            // load their text before receiving a level in vanilla.
            if let Some(sign) = crate::block::entities::sign::SignEntityRef::from_block_entity(
                block_entity.as_ref(),
            ) {
                sign.resolve_lines(&weak);
            }
            block_entity.set_world(weak);
        }
        let block_pos = block_entity.get_position();
        let chunk_pos = block_pos.chunk_position();
        // Before the update tag and the save. The attachment readers are mod code: no lock.
        self.take_over_attachments(&block_entity);
        if let Some(nbt) = nbt {
            crate::plugin::attachments::read_block_entity(self, &block_entity, nbt);
        }

        let state = self.get_block_state(&block_pos);
        if let Some(packet) = self.block_entity_data_packet(&block_entity, state.id) {
            self.broadcast_to_chunk(chunk_pos, &packet);
        }

        if let Some(data) = bedrock_chest_block_actor(state.id, block_pos)
            .or_else(|| block_entity.bedrock_block_actor_data(state.id))
        {
            self.broadcast_to_chunk_bedrock(chunk_pos, &CBlockActorData::new(block_pos, data));
        }

        let saved = self.serialize_block_entity_nbt(&block_entity);
        // Track after the insert: the moving block tick drops tracked positions it can't find.
        let moving = MovingBlocks::is_moving_block(block_entity.as_ref());
        let mut live = self.block_entities.entry(chunk_pos).or_default();
        self.track_ticking_block_entity(chunk_pos, block_pos, &block_entity);
        live.insert(block_pos, block_entity);
        drop(live);
        if moving {
            self.moving_blocks.track(block_pos);
        }
        self.add_block_entity_nbt(block_pos, &saved);

        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            chunk.mark_dirty(true);
        });
        crate::plugin::capabilities::invalidate_block(self, &block_pos);
    }

    /// The update tag of `block_entity` in the block state `state`. `NeoForge`
    /// `BlockEntity.saveAdditional` adds the attachments to the types whose update tag is the
    /// saved data.
    #[must_use]
    pub fn block_entity_update_tag(
        &self,
        block_entity: &Arc<dyn BlockEntity>,
        state: BlockStateId,
    ) -> Option<NbtCompound> {
        let mut tag = pumpkin_data::item_stack::for_client(|| block_entity.update_tag(state))?;
        pumpkin_data::data_component_impl::strip_for_client(&mut tag);
        if update_tag_source(block_entity.resource_location()) == UpdateTagSource::SavedData {
            crate::plugin::attachments::write_update_tag(self, block_entity, &mut tag);
        }
        Some(tag)
    }

    /// The block entity data packet of `block_entity` in the block state `state`: vanilla
    /// `getUpdatePacket`.
    #[must_use]
    pub fn block_entity_data_packet(
        &self,
        block_entity: &Arc<dyn BlockEntity>,
        state: BlockStateId,
    ) -> Option<CBlockEntityData> {
        if !block_entity.sends_update_packet() {
            return None;
        }
        let type_id = block_entity.get_id()?;
        let nbt = self.block_entity_update_tag(block_entity, state)?;
        let bytes = pumpkin_nbt::Nbt::from(nbt)
            .write_unnamed()
            .inspect_err(|error| error!("Failed to write a block entity update: {error}"))
            .ok()?;
        Some(CBlockEntityData::new(
            block_entity.get_position(),
            VarInt(i32::from(type_id)),
            bytes.as_ref().into(),
        ))
    }

    pub fn add_block_entity_nbt(&self, block_pos: BlockPos, nbt: &NbtCompound) {
        self.store_block_entity_nbt(block_pos, nbt, None);
    }

    fn store_block_entity_nbt(
        &self,
        block_pos: BlockPos,
        nbt: &NbtCompound,
        expected: Option<&Arc<dyn BlockEntity>>,
    ) {
        let chunk_pos = block_pos.chunk_position();
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            let mut pending = chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A listener or a concurrent removal can detach the entity during serialization.
            if let Some(expected) = expected
                && !self
                    .get_live_block_entity(&block_pos)
                    .is_some_and(|live| Arc::ptr_eq(&live, expected))
            {
                return;
            }
            pending.insert(block_pos, nbt.clone());
            chunk
                .block_entity_snapshot_revision
                .fetch_add(1, Ordering::Release);
            chunk.mark_dirty(true);
            self.pending_block_entity_migrations.push(chunk_pos);
        });
    }

    pub fn remove_block_entity(&self, block_pos: &BlockPos) {
        let chunk_pos = block_pos.chunk_position();
        let remove_live = || {
            let detached = self
                .block_entities
                .get_mut(&chunk_pos)
                .and_then(|mut live| {
                    let removed = live.remove(block_pos);
                    if removed.as_ref().is_some_and(|entity| entity.is_ticking()) {
                        self.untrack_ticking_block_entity(chunk_pos, block_pos);
                    }
                    removed
                });
            if detached.is_some() {
                self.block_entities
                    .remove_if(&chunk_pos, |_, entities| entities.is_empty());
            }
            detached
        };
        // The NBT copy also serves lazy loading; leaving it revives removed entities.
        let (detached, removed) = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let mut pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = remove_live();
                let removed_pending = pending.remove(block_pos).is_some();
                if removed.is_some() || removed_pending {
                    self.custom_block_entity_data.remove(block_pos);
                    chunk.mark_dirty(true);
                }
                let any = removed.is_some() || removed_pending;
                (removed, any)
            })
            .unwrap_or_else(|| {
                let removed = remove_live();
                let any = removed.is_some();
                if any {
                    self.custom_block_entity_data.remove(block_pos);
                }
                (removed, any)
            });
        // Mod listeners run outside the chunk locks.
        if removed {
            self.attachments.remove_block_entity(block_pos);
            crate::plugin::capabilities::invalidate_block(self, block_pos);
        }
        if let Some(entity) = detached {
            entity.clone().close();
            entity.set_removed(self);
        }
        self.moving_blocks.untrack(block_pos);
    }

    fn index_test_instance_pois(&self, chunk_pos: Vector2<i32>) {
        let positions = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter_map(|(pos, nbt)| {
                        (nbt.get_string("id")
                            == Some(
                                crate::block::entities::test_instance_block::TestInstanceBlockBlockEntity::ID,
                            ))
                        .then_some(*pos)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if positions.is_empty() {
            return;
        }
        let mut poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in positions {
            poi.add_poi(pos, PoiType::TestInstance);
        }
    }

    /// Makes the saved moving blocks of a loaded chunk live in any range, like vanilla
    /// `registerAllBlockEntitiesAfterLevelLoad`, so they also finish in the ring.
    fn restore_moving_blocks(&self, chunk_pos: Vector2<i32>) {
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .filter(|(_, nbt)| nbt.get_string("id") == Some(PistonBlockEntity::ID))
                    .map(|(pos, _)| *pos)
                    .collect()
            })
            .unwrap_or_default();
        for pos in positions {
            self.get_block_entity(&pos);
        }
    }

    fn migrate_pending_block_entities(&self, chunk_pos: Vector2<i32>) {
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .keys()
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        for pos in positions {
            let already_loaded = self
                .block_entities
                .get(&chunk_pos)
                .is_some_and(|m| m.contains_key(&pos));
            if !already_loaded && let Some(entity) = self.get_block_entity(&pos) {
                self.update_block_entity(&entity);
            }
        }
    }

    pub fn update_block_entity(&self, block_entity: &Arc<dyn BlockEntity>) {
        let block_pos = block_entity.get_position();
        let chunk_pos = block_pos.chunk_position();

        let state = self.get_block_state(&block_pos);
        if let Some(packet) = self.block_entity_data_packet(block_entity, state.id) {
            self.broadcast_to_chunk(chunk_pos, &packet);
        }
        // Mod attachment writers run in the write: not under the shard guard of `loaded_chunks`.
        if let Some(chunk) = self.level.read_chunk_sync(&chunk_pos, Arc::clone)
            && self.write_block_entities_to_chunk(&chunk, &[block_entity])
        {
            chunk.mark_dirty(true);
        }

        if let Some(data) = bedrock_chest_block_actor(state.id, block_pos)
            .or_else(|| block_entity.bedrock_block_actor_data(state.id))
        {
            self.broadcast_to_chunk_bedrock(chunk_pos, &CBlockActorData::new(block_pos, data));
        }
    }

    pub fn spawn_structure_entity(
        self: &Arc<Self>,
        nbt: &NbtCompound,
        biome: Option<&'static Biome>,
        finalize: bool,
    ) {
        let explicit_variant = nbt.get_string("variant").map(ToString::to_string);
        if let Some(entity) = load_static_entity_from_nbt(nbt, Vector3::default(), self) {
            if finalize && let Some(mob) = entity.get_mob() {
                let biome =
                    biome.unwrap_or_else(|| self.get_biome(&entity.get_entity().block_pos.load()));
                // Apply worldgen biome before `finalize_spawn` for one-shot biome mobs
                // (e.g. Villager) and after for mobs whose `finalize_spawn` reads `world.get_biome`
                // on an unloaded chunk.
                mob.finalize_spawn_in_biome(biome);
                mob.finalize_spawn(
                    self,
                    crate::entity::mob::spawn::EntitySpawnReason::Structure,
                    None,
                );
                mob.finalize_spawn_in_biome(biome);
                if let Some(variant) = explicit_variant.as_deref() {
                    mob.mob_set_variant_name(variant);
                }
            }
            self.spawn_entity(entity);
        }
    }

    #[must_use]
    pub fn intersects_aabb_with_hit(
        from: Vector3<f64>,
        to: Vector3<f64>,
        min: Vector3<f64>,
        max: Vector3<f64>,
    ) -> Option<(f64, BlockDirection, Vector3<f64>)> {
        let dir = to.sub(&from);
        let mut tmin: f64 = 0.0;
        let mut tmax: f64 = 1.0;

        let mut hit_axis = None;
        let mut hit_is_min = false;

        macro_rules! check_axis {
            ($axis:ident, $dir_axis:ident, $min_axis:ident, $max_axis:ident) => {{
                if dir.$dir_axis.abs() < 1e-8 {
                    if from.$dir_axis < min.$min_axis || from.$dir_axis > max.$max_axis {
                        return None;
                    }
                } else {
                    let inv_d = 1.0 / dir.$dir_axis;
                    let t_near = (min.$min_axis - from.$dir_axis) * inv_d;
                    let t_far = (max.$max_axis - from.$dir_axis) * inv_d;

                    let (t_entry, t_exit, is_min_face) = if inv_d >= 0.0 {
                        (t_near, t_far, true)
                    } else {
                        (t_far, t_near, false)
                    };

                    if t_entry > tmin {
                        tmin = t_entry;
                        hit_axis = Some(stringify!($axis));
                        hit_is_min = is_min_face;
                    }
                    tmax = tmax.min(t_exit);
                    if tmax < tmin {
                        return None;
                    }
                }
            }};
        }

        check_axis!(x, x, x, x);
        check_axis!(y, y, y, y);
        check_axis!(z, z, z, z);

        if tmax < 0.0 || tmin > 1.0 {
            return None;
        }

        let direction = match (hit_axis, hit_is_min) {
            (Some("x"), true) => BlockDirection::West,
            (Some("x"), false) => BlockDirection::East,
            (Some("y"), true) => BlockDirection::Down,
            (Some("y"), false) => BlockDirection::Up,
            (Some("z"), true) => BlockDirection::North,
            (Some("z"), false) => BlockDirection::South,
            _ => {
                if dir.y < 0.0 {
                    BlockDirection::Up
                } else if dir.y > 0.0 {
                    BlockDirection::Down
                } else {
                    BlockDirection::North
                }
            }
        };

        let t_hit = tmin.max(0.0);
        let hit_pos = from + dir * t_hit;
        Some((t_hit, direction, hit_pos))
    }

    /// Clips the segment against the outline shapes of `state`. A shapeless block,
    /// air above all, cannot be hit.
    fn clip_outline_shapes(
        state: &BlockState,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> Option<(BlockDirection, Vector3<f64>)> {
        let mut closest_hit: Option<(f64, BlockDirection, Vector3<f64>)> = None;

        for shape in state.get_block_outline_shapes_at(block_pos) {
            let world_min = shape.min.add(&block_pos.0.to_f64());
            let world_max = shape.max.add(&block_pos.0.to_f64());

            if let Some((t, dir, hit_pos)) =
                Self::intersects_aabb_with_hit(from, to, world_min, world_max)
                && closest_hit
                    .as_ref()
                    .is_none_or(|(closest_t, _, _)| t < *closest_t)
            {
                closest_hit = Some((t, dir, hit_pos));
            }
        }

        closest_hit.map(|(_, dir, hit_pos)| (dir, hit_pos))
    }

    pub fn ray_outline_check_detailed(
        &self,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> Option<(BlockDirection, Vector3<f64>)> {
        Self::clip_outline_shapes(self.get_block_state(block_pos), block_pos, from, to)
    }

    fn ray_outline_check(
        &self,
        block_pos: &BlockPos,
        from: Vector3<f64>,
        to: Vector3<f64>,
    ) -> (bool, Option<BlockDirection>) {
        if let Some((dir, _)) = self.ray_outline_check_detailed(block_pos, from, to) {
            (true, Some(dir))
        } else {
            let state = self.get_block_state(block_pos);
            if state.outline_shapes.is_empty() {
                (true, None)
            } else {
                (false, None)
            }
        }
    }

    /// Traces a ray through the world, testing blocks and fluids according to `context`.
    /// Vanilla: `BlockGetter.clip(ClipContext)`.
    pub fn clip(
        &self,
        context: &pumpkin_world::clip::ClipContext,
    ) -> pumpkin_world::clip::BlockHitResult {
        pumpkin_world::clip::clip(self, context)
    }

    /// Like [`Self::clip`], but a ray leaving the world border stops at it. The flag says whether
    /// the hit is the border rather than a block.
    pub fn clip_including_border(
        &self,
        context: &pumpkin_world::clip::ClipContext,
    ) -> (pumpkin_world::clip::BlockHitResult, bool) {
        let hit = self.clip(context);
        let Ok(border) = self.worldborder.lock() else {
            return (hit, false);
        };
        let from = context.from;
        if !border.is_within_bounds(from.x, from.z, 0.0)
            || border.is_within_bounds(hit.location.x, hit.location.z, 0.0)
        {
            return (hit, false);
        }
        let delta = hit.location - from;
        let location = border.clamp_to_bounds(hit.location);
        let border_hit = pumpkin_world::clip::BlockHitResult::hit(
            location,
            BlockDirection::get_nearest(delta.x, delta.y, delta.z),
            BlockPos::floored(location.x, location.y, location.z),
            false,
        );
        (border_hit, true)
    }

    pub fn ray_trace_block(
        &self,
        start_pos: Vector3<f64>,
        end_pos: Vector3<f64>,
        include_fluids: bool,
    ) -> Option<(BlockPos, BlockDirection, Vector3<f64>)> {
        let fluid = if include_fluids {
            pumpkin_world::clip::ClipFluid::Any
        } else {
            pumpkin_world::clip::ClipFluid::None
        };
        let hit = self.clip(&pumpkin_world::clip::ClipContext::new(
            start_pos,
            end_pos,
            pumpkin_world::clip::ClipBlock::Outline,
            fluid,
        ));
        if hit.is_miss {
            None
        } else {
            Some((hit.block_pos, hit.direction, hit.location))
        }
    }

    pub fn ray_trace_entities(
        &self,
        start: Vector3<f64>,
        end: Vector3<f64>,
    ) -> Vec<(Arc<dyn EntityBase>, Vector3<f64>, f64)> {
        if start == end {
            return Vec::new();
        }

        let min_x = start.x.min(end.x) - 1.0;
        let max_x = start.x.max(end.x) + 1.0;
        let min_y = start.y.min(end.y) - 1.0;
        let max_y = start.y.max(end.y) + 1.0;
        let min_z = start.z.min(end.z) - 1.0;
        let max_z = start.z.max(end.z) + 1.0;
        let ray_box = BoundingBox::new(
            Vector3::new(min_x, min_y, min_z),
            Vector3::new(max_x, max_y, max_z),
        );

        let mut hits = Vec::new();

        for entity in self.entity_index.query(self.entities.load_full(), ray_box) {
            let bb = entity.get_entity().bounding_box.load();
            if let Some((t, _, hit_pos)) =
                Self::intersects_aabb_with_hit(start, end, bb.min, bb.max)
            {
                let distance = (hit_pos - start).length();
                hits.push((entity, hit_pos, distance, t));
            }
        }

        for player in self
            .entity_index
            .query_players(self.players.load_full(), ray_box)
        {
            let bb = player.get_entity().bounding_box.load();
            if let Some((t, _, hit_pos)) =
                Self::intersects_aabb_with_hit(start, end, bb.min, bb.max)
            {
                let distance = (hit_pos - start).length();
                hits.push((player as Arc<dyn EntityBase>, hit_pos, distance, t));
            }
        }

        hits.sort_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal));
        hits.into_iter()
            .map(|(ent, hit_pos, dist, _)| (ent, hit_pos, dist))
            .collect()
    }

    /// Returns the closest entity the segment from `start` to `end` hits, or
    /// `None`. Convenience wrapper over [`Self::ray_trace_entities`].
    pub fn ray_trace_entity(
        &self,
        start: Vector3<f64>,
        end: Vector3<f64>,
    ) -> Option<(Arc<dyn EntityBase>, Vector3<f64>, f64)> {
        self.ray_trace_entities(start, end).into_iter().next()
    }

    /// Traces the block grid from `start_pos` to `end_pos` (vanilla
    /// `Block.clip` semantics) and returns the first block the ray actually
    /// passes through whose outline collides and whose `hit_check` returns
    /// true, together with the direction reported for that hit. The start
    /// block is tested like any other; since the ray begins inside it, the
    /// reported direction there is a fallback rather than a true entry face.
    /// Returns `None` when nothing is hit or the ray starts and ends in the
    /// same block.
    pub fn raycast(
        self: &Arc<Self>,
        start_pos: Vector3<f64>,
        end_pos: Vector3<f64>,
        hit_check: impl Fn(&BlockPos, &Arc<Self>) -> bool,
    ) -> Option<(BlockPos, BlockDirection)> {
        if start_pos == end_pos {
            return None;
        }

        let adjust = -1.0e-7f64;
        let to = end_pos.lerp(&start_pos, adjust);
        let from = start_pos.lerp(&end_pos, adjust);

        let mut block = BlockPos::floored(from.x, from.y, from.z);

        if hit_check(&block, self) {
            let (collision, direction) = self.ray_outline_check(&block, from, to);
            if let Some(dir) = direction
                && collision
            {
                return Some((block, dir));
            }
        }

        let difference = to.sub(&from);

        let step = difference.sign();

        let delta = Vector3::new(
            if step.x == 0 {
                f64::MAX
            } else {
                (f64::from(step.x)) / difference.x
            },
            if step.y == 0 {
                f64::MAX
            } else {
                (f64::from(step.y)) / difference.y
            },
            if step.z == 0 {
                f64::MAX
            } else {
                (f64::from(step.z)) / difference.z
            },
        );

        let mut next = Vector3::new(
            delta.x
                * (if step.x > 0 {
                    1.0 - (from.x - from.x.floor())
                } else {
                    from.x - from.x.floor()
                }),
            delta.y
                * (if step.y > 0 {
                    1.0 - (from.y - from.y.floor())
                } else {
                    from.y - from.y.floor()
                }),
            delta.z
                * (if step.z > 0 {
                    1.0 - (from.z - from.z.floor())
                } else {
                    from.z - from.z.floor()
                }),
        );

        while next.x <= 1.0 || next.y <= 1.0 || next.z <= 1.0 {
            let block_direction = match (next.x, next.y, next.z) {
                (x, y, z) if x < y && x < z => {
                    block.0.x += step.x;
                    next.x += delta.x;
                    if step.x > 0 {
                        BlockDirection::West
                    } else {
                        BlockDirection::East
                    }
                }
                (_, y, z) if y < z => {
                    block.0.y += step.y;
                    next.y += delta.y;
                    if step.y > 0 {
                        BlockDirection::Down
                    } else {
                        BlockDirection::Up
                    }
                }
                _ => {
                    block.0.z += step.z;
                    next.z += delta.z;
                    if step.z > 0 {
                        BlockDirection::North
                    } else {
                        BlockDirection::South
                    }
                }
            };

            if hit_check(&block, self) {
                let (collision, direction) = self.ray_outline_check(&block, from, to);
                if collision {
                    if let Some(dir) = direction {
                        return Some((block, dir));
                    }
                    return Some((block, block_direction));
                }
            }
        }

        None
    }

    /// Broadcasts a packet to all players who currently have the target chunk loaded.
    pub fn broadcast_to_chunk<P: ClientPacket>(&self, chunk_pos: Vector2<i32>, packet: &P) {
        let players = self.players.load();

        let recipients = players.iter().filter(|p| {
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        Self::broadcast_java_players(packet, recipients);
    }

    pub fn broadcast_to_chunk_bedrock<P: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        packet: &P,
    ) {
        let players = self.players.load();
        let recipients = players.iter().filter_map(|player| {
            if player
                .watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
            {
                return Some(client);
            }
            None
        });
        Self::broadcast_bedrock_grouped(packet, recipients);
    }

    pub fn broadcast_to_chunk_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        let recipients = players.iter().filter(|p| {
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        for p in recipients {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Broadcasts a packet to chunk watchers, excluding specific players.
    pub fn broadcast_to_chunk_except<P: ClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        packet: &P,
    ) {
        let players = self.players.load();

        let recipients = players.iter().filter(|p| {
            if except.contains(&p.get_entity().entity_uuid) {
                return false;
            }
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        Self::broadcast_java_players(packet, recipients);
    }

    pub fn broadcast_to_chunk_except_editioned<J: ClientPacket, B: BClientPacket>(
        &self,
        chunk_pos: Vector2<i32>,
        except: &[uuid::Uuid],
        je_packet: &J,
        be_packet: &B,
    ) {
        let players = self.players.load();
        let recipients = players.iter().filter(|p| {
            if except.contains(&p.get_entity().entity_uuid) {
                return false;
            }
            p.watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
        });

        let mut java_recipients = Vec::new();
        let mut bedrock_recipients = Vec::new();

        for p in recipients {
            match p.client.as_ref() {
                ClientPlatform::Java(java_client) => java_recipients.push(java_client),
                ClientPlatform::Bedrock(be_client) => bedrock_recipients.push(be_client),
                ClientPlatform::SimulatedPlayer(_) => {}
            }
        }

        Self::broadcast_java_clients(je_packet, java_recipients.into_iter());
        Self::broadcast_bedrock_grouped(be_packet, bedrock_recipients.into_iter());
    }

    /// Emits the game event `event_key` with no cause, as `Level.gameEvent(null, event, position)`.
    pub fn emit_game_event(&self, event_key: impl AsRef<str>, position: Vector3<f64>) {
        self.emit_game_event_with_context(event_key, position, &game_event::GameEventContext::NONE);
    }

    /// Emits the game event `event_key` with `entity` as its cause, as `Level.gameEvent(entity,
    /// event, position)`. The cause is the entity that the world lists under the id of `entity`.
    /// A caller that holds the entity and may emit after its removal uses
    /// [`game_event::GameEventContext::of_owner`] instead.
    pub fn emit_game_event_by<'e>(
        &self,
        event_key: impl AsRef<str>,
        position: Vector3<f64>,
        entity: impl Into<Option<&'e Entity>>,
    ) {
        let listed = entity
            .into()
            .and_then(|entity| self.get_entity_by_id(entity.entity_id));
        self.emit_game_event_with_context(
            event_key,
            position,
            &game_event::GameEventContext::of_entity(listed.as_deref()),
        );
    }

    /// The one emit path of the vanilla game events, `Level.gameEvent`: it fires
    /// [`GenericGameEvent`](crate::plugin::api::events::world::generic_game::GenericGameEvent),
    /// the `NeoForge` `VanillaGameEvent`, and then posts the event to the listeners of the world.
    /// A cancel posts nothing.
    ///
    /// The cause of the event is the owner of the context, else the entity that the world lists
    /// under the id of the source entity.
    pub fn emit_game_event_with_context(
        &self,
        event_key: impl AsRef<str>,
        position: Vector3<f64>,
        context: &game_event::GameEventContext<'_>,
    ) {
        let event_key = event_key.as_ref();
        if fire_deferral::is_active() {
            let world = self.arc_self();
            debug_assert!(
                world.is_some() || self.server.upgrade().is_none(),
                "a world of the server cannot queue a fire when the server does not list it"
            );
            if let Some(world) = world {
                let cause = context.owner().cloned().or_else(|| {
                    context
                        .source_entity
                        .and_then(|entity| self.get_entity_by_id(entity.get_entity().entity_id))
                });
                // The source entity is borrowed, so the queue keeps what the listeners read of it.
                let (key, state, facts) = (
                    event_key.to_owned(),
                    context.affected_state,
                    context.source_facts(),
                );
                if let Some(fire) = fire_deferral::defer(move || {
                    let context = cause.as_ref().map_or(
                        game_event::GameEventContext::NONE,
                        game_event::GameEventContext::of_owner,
                    );
                    world.emit_game_event_now(
                        &key,
                        position,
                        &context.with_state(state).with_facts(facts),
                    );
                }) {
                    fire();
                }
                return;
            }
        }
        self.emit_game_event_now(event_key, position, context);
    }

    fn emit_game_event_now(
        &self,
        event_key: &str,
        position: Vector3<f64>,
        context: &game_event::GameEventContext<'_>,
    ) {
        let kind = pumpkin_data::game_event::GameEvent::from_name(event_key);
        if self
            .plugin_event_in_world(|world| {
                crate::plugin::api::events::world::generic_game::GenericGameEvent::new(
                    world,
                    event_key.to_owned(),
                    position,
                    context.owner().cloned().or_else(|| {
                        context
                            .source_entity
                            .and_then(|entity| self.get_entity_by_id(entity.get_entity().entity_id))
                    }),
                )
                .with_affected_state(context.affected_state)
            })
            .is_some_and(|event| event.cancelled)
        {
            return;
        }
        if let Some(kind) = kind {
            self.post_game_event(kind, position, context);
        }
    }

    /// The snapshots of the server, or of this world alone without a server.
    pub(crate) fn saves(&self) -> Arc<snapshot::Saves> {
        self.server
            .upgrade()
            .map_or_else(|| self.own_saves.clone(), |server| server.saves.clone())
    }

    pub(crate) fn has_unwritten_snapshot(&self) -> bool {
        self.unwritten_snapshots.load(Ordering::SeqCst) != 0
    }

    /// The chunks whose live entities are their only current content. A chunk whose unload has
    /// not ended is none: its records are in a snapshot or in the chunk.
    fn live_entity_chunks(&self) -> FxHashSet<Vector2<i32>> {
        let mut live: FxHashSet<_> = self
            .level
            .live_entity_chunk_positions()
            .into_iter()
            .collect();
        for pos in self.entity_chunks_in_unload() {
            live.remove(&pos);
        }
        live
    }

    /// Reads the raids and the dragon fight.
    fn capture_dimension_data(&self) -> DimensionData {
        let raids = {
            let _raids_tick = self
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .to_save_data()
        };
        let dragon_fight = self.dragon_fight.as_ref().map(|fight| {
            let fight = fight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Never wait on a plugin that is itself calling save-all.
            if fight.arena_updates != 0 {
                return Err("Dragon arena update in progress".to_owned());
            }
            Ok(fight.save())
        });
        DimensionData {
            raids,
            dragon_fight,
        }
    }

    /// Writes the raids and the dragon fight. The caller wrote the terrain and the entities of the
    /// same snapshot.
    async fn write_dimension_data(&self, data: DimensionData) -> Result<(), String> {
        let folder = self.level.level_folder.dim_folder.clone();
        let write = move || {
            let raids = pumpkin_world::world_info::data_files::write_raids(&folder, &data.raids)
                .map_err(|err| format!("Failed to save raids: {err}"));
            if let Some(fight) = data.dragon_fight {
                pumpkin_world::world_info::data_files::write_saved_data(
                    &folder,
                    dragon_fight::SAVE_FILE,
                    fight?,
                )
                .map_err(|err| format!("Failed to save dragon fight: {err}"))?;
            }
            raids
        };
        tokio::task::spawn_blocking(write)
            .await
            .map_err(|err| format!("Dimension save task failed: {err}"))??;
        if let Some(fight) = &self.dragon_fight {
            let mut fight = fight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !fight.is_respawning() && fight.arena_updates == 0 {
                fight.respawn_crystals.clear();
            }
        }
        Ok(())
    }

    pub(crate) fn check_dragon_fight(&self) -> Result<(), String> {
        if self.dragon_fight.is_none()
            && self.dimension.minecraft_name == Dimension::THE_END.minecraft_name
        {
            return Err("Dragon fight disabled because its save could not be loaded".into());
        }
        Ok(())
    }

    /// Saves everything of the server, as `/save-all`: an entity or an item can come from another
    /// world. Returns the errors of this world. A handler inside a tick gets an error at once: the
    /// save runs at the end of the tick.
    pub async fn save(self: &Arc<Self>) -> Result<(), String> {
        let outcome = if let Some(server) = self.server.upgrade() {
            server.save_everything(snapshot::Wait::Short).await
        } else {
            let request = snapshot::Request::of_world(self);
            self.saves().save(request, snapshot::Wait::Short).await
        };
        outcome.world(self)?;
        self.check_dragon_fight()
    }

    pub fn set_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.custom_data_changed.store(true, Ordering::Release);

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<pumpkin_nbt::tag::NbtTag> {
        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        custom_data
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.custom_data_changed.store(true, Ordering::Release);

        let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
            custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data.child_tags.insert(
                namespace.into(),
                pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
            );
        }
    }

    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }

    pub fn set_block_entity_custom_data(
        &self,
        pos: &BlockPos,
        namespace: &str,
        key: &str,
        value: pumpkin_nbt::tag::NbtTag,
    ) {
        let mut entry = self.custom_block_entity_data.entry(*pos).or_default();
        let mut namespace_data = entry
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        entry.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_block_entity_custom_data(
        &self,
        pos: &BlockPos,
        namespace: &str,
        key: &str,
    ) -> Option<pumpkin_nbt::tag::NbtTag> {
        self.custom_block_entity_data
            .get(pos)?
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_block_entity_custom_data(&self, pos: &BlockPos, namespace: &str, key: &str) {
        if let Some(mut entry) = self.custom_block_entity_data.get_mut(pos) {
            let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
                entry.child_tags.remove(namespace)
            else {
                return;
            };

            namespace_data.child_tags.remove(key);
            if !namespace_data.is_empty() {
                entry.child_tags.insert(
                    namespace.into(),
                    pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
                );
            }
        }
    }

    pub fn has_block_entity_custom_data(&self, pos: &BlockPos, namespace: &str, key: &str) -> bool {
        self.get_block_entity_custom_data(pos, namespace, key)
            .is_some()
    }

    pub fn populate_chunk(&self, chunk_pos: Vector2<i32>) {
        let populate_event =
            crate::plugin::api::events::world::chunk_populate::ChunkPopulateEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, populate_event);
        }
    }

    pub fn unload_chunk(&self, chunk_pos: Vector2<i32>) {
        let unload_event =
            crate::plugin::api::events::world::chunk_unload::ChunkUnloadEvent::new(chunk_pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
    }

    pub fn load_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let load_event = crate::plugin::api::events::world::entities_load::EntitiesLoadEvent::new(
            chunk_pos,
            entity_count,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, load_event);
        }
    }

    pub fn unload_entities(&self, chunk_pos: Vector2<i32>, entity_count: usize) {
        let unload_event =
            crate::plugin::api::events::world::entities_unload::EntitiesUnloadEvent::new(
                chunk_pos,
                entity_count,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, unload_event);
        }
    }

    #[must_use]
    pub fn get_loot_table(&self, key: &str) -> Option<crate::world::loot::LootTableHandle> {
        self.server.upgrade().map_or_else(
            || crate::world::loot::get_loot_table(key),
            |server| server.datapack_manager.get_loot_table(key),
        )
    }

    pub fn generate_loot(&self, loot_table: String) {
        let loot_event =
            crate::plugin::api::events::world::loot_generate::LootGenerateEvent::new(loot_table);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, loot_event);
        }
    }

    pub fn skip_time(&self, skip_amount: i64) {
        let time_event =
            crate::plugin::api::events::world::time_skip::TimeSkipEvent::new(skip_amount);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, time_event);
        }
    }

    pub fn trigger_raid(&self, pos: BlockPos) {
        let raid_event = crate::plugin::api::events::raid::raid_trigger::RaidTriggerEvent::new(pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn spawn_raid_wave(&self, wave: u32, pos: BlockPos) {
        let wave_event =
            crate::plugin::api::events::raid::raid_spawn_wave::RaidSpawnWaveEvent::new(wave, pos);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, wave_event);
        }
    }

    pub fn finish_raid(&self, victory: bool) {
        let raid_event =
            crate::plugin::api::events::raid::raid_finish::RaidFinishEvent::new(victory);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn stop_raid(&self, reason: String) {
        let raid_event = crate::plugin::api::events::raid::raid_stop::RaidStopEvent::new(reason);
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, raid_event);
        }
    }

    pub fn async_structure_generate(
        &self,
        world_name: String,
        structure_name: String,
        pos: BlockPos,
    ) {
        let event = crate::plugin::api::events::world::async_structure_generate::AsyncStructureGenerateEvent::new(
            world_name,
            structure_name,
            pos,
        );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }

    pub fn async_structure_spawn(&self, world_name: String, structure_name: String, pos: BlockPos) {
        let event =
            crate::plugin::api::events::world::async_structure_spawn::AsyncStructureSpawnEvent::new(
                world_name,
                structure_name,
                pos,
            );
        if let Some(server) = self.server.upgrade() {
            server.plugin_manager.fire_blocking(&server, event);
        }
    }
}

impl BlockAccessor for World {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        self.get_block_state_id_if_loaded(position)
            .map_or(&Block::AIR, Block::from_state_id)
    }
    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        self.get_block_state_id_if_loaded(position)
            .map_or(Block::AIR.default_state, BlockState::from_id)
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        let id = self
            .get_block_state_id_if_loaded(position)
            .unwrap_or(Block::AIR.default_state.id);
        BlockState::from_id_with_block(id)
    }
}

fn bedrock_block_breaking_rate(speed: f32) -> i32 {
    (speed.clamp(0.0, 1.0) * f32::from(u16::MAX)) as i32
}

/// Vanilla `DistanceManager.getSpawnCandidateChunks`: the chunks within 8 of every player that
/// loads chunks, independent of simulation distance. Each chunk has its Chebyshev distance to
/// the nearest non-spectator player chunk (vanilla `naturalSpawnChunkCounter` level), or
/// `u8::MAX` when only spectators reach it.
fn spawn_candidate_chunks(
    player_chunks: impl Iterator<Item = (Vector2<i32>, bool)>,
) -> Vec<(Vector2<i32>, u8)> {
    let offsets =
        pumpkin_data::chunk_view_lut::get_chebyshev_square(natural_spawner::SPAWN_DISTANCE_CHUNK);
    let mut chunks: FxHashMap<Vector2<i32>, u8> = FxHashMap::default();
    for (center, is_spectator) in player_chunks {
        for &(dx, dz) in offsets {
            let distance = if is_spectator {
                u8::MAX
            } else {
                dx.unsigned_abs().max(dz.unsigned_abs())
            };
            chunks
                .entry(center.add_raw(i32::from(dx), i32::from(dz)))
                .and_modify(|level| *level = (*level).min(distance))
                .or_insert(distance);
        }
    }
    chunks.into_iter().collect()
}

/// The spawn candidate chunks, computed again only when a player changes chunk or gamemode.
#[derive(Default)]
struct NaturalSpawnChunkCache {
    player_chunks: Vec<(Vector2<i32>, bool)>,
    chunks: Vec<(Vector2<i32>, u8)>,
}

impl NaturalSpawnChunkCache {
    fn count(&mut self, mut player_chunks: Vec<(Vector2<i32>, bool)>) -> i32 {
        player_chunks.sort_unstable_by_key(|(pos, is_spectator)| (pos.x, pos.y, *is_spectator));
        player_chunks.dedup();
        if self.player_chunks != player_chunks {
            self.chunks = spawn_candidate_chunks(player_chunks.iter().copied());
            self.player_chunks = player_chunks;
        }
        self.chunks.len() as i32
    }
}

/// Vanilla `ServerChunkCache.tickChunks` gates persistent categories on game
/// time, so daylight changes do not shift the 400-tick schedule.
fn spawn_persistent(world: &World) -> bool {
    world.get_world_age() % 400 == 0
}

fn spawn_list_for_tick(
    world: &World,
    spawn_state: &SpawnState,
    spawn_mobs: bool,
    spawn_enemies: bool,
) -> Vec<&'static MobCategory> {
    let spawn_passives = spawn_persistent(world) && spawn_mobs;
    natural_spawner::get_filtered_spawning_categories(
        spawn_state,
        spawn_mobs,
        spawn_enemies,
        spawn_passives,
    )
}

type ChunkSet = Arc<FxHashSet<Vector2<i32>>>;

/// Whether `nbt` matches a record of `fired` that no earlier record matched, and marks it.
fn take_match<T>(fired: &[(NbtCompound, T)], matched: &mut [bool], nbt: &NbtCompound) -> bool {
    let found = fired
        .iter()
        .zip(matched.iter())
        .position(|((record, _), used)| !used && record == nbt);
    if let Some(index) = found {
        matched[index] = true;
    }
    found.is_some()
}

/// Whether a chunk at the loading level `level` is entity ticking, two below FULL.
const fn is_entity_ticking_level(level: i8) -> bool {
    level <= ChunkLoading::FULL_CHUNK_LEVEL - 2
}

/// Removes the unloading marks of an unload when it ends, also by a panic.
struct UnloadingMark<'a> {
    world: &'a World,
    chunks: &'a FxHashSet<Vector2<i32>>,
}

impl Drop for UnloadingMark<'_> {
    fn drop(&mut self) {
        self.world.mark_entity_chunks_unloading(self.chunks, false);
    }
}

/// The claim of `activate_entity_chunk` on an entity chunk. The drop releases it unless an
/// unload revoked it or another activation holds the chunk now.
struct ActivationClaim<'a> {
    chunk: &'a pumpkin_world::level::SyncEntityChunk,
    id: u64,
}

impl Drop for ActivationClaim<'_> {
    fn drop(&mut self) {
        let _ =
            self.chunk
                .activation
                .compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// The claim of `get_block_entity` on a saved block entity it loads. The drop releases it and
/// wakes the threads that wait for it.
struct PromotionClaim<'a> {
    world: &'a World,
    pos: BlockPos,
}

impl Drop for PromotionClaim<'_> {
    fn drop(&mut self) {
        let (claims, claim_released) = &self.world.promoting_block_entities;
        claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.pos);
        claim_released.notify_all();
    }
}

/// A player that comes into a world, see [`World::admit`].
pub(crate) struct Arrival<'a>(&'a World);

impl Drop for Arrival<'_> {
    fn drop(&mut self) {
        self.0.arriving.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ChunkSaveHook for World {
    fn before_chunk_save(&self, chunk: &ChunkData, unloading: bool) -> bool {
        // The code of a mod writes attachments, and a save that it waits for needs this chunk.
        let _inside = snapshot::InsideMark::set();
        let changed = chunk.take_dirty();
        // An unload runs on the chunk scheduler thread. A handler that waits for a chunk load there
        // blocks the thread that loads chunks, so `World::tick` calls `set_removed`.
        let (removed, written) = self.collect_block_entities(chunk, unloading, changed);
        if !removed.is_empty() {
            self.unloaded_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(removed);
        }
        changed || written
    }
}

pub struct WorldPortal(pub Arc<World>);

// Pure Beauty :cap:
impl WorldPortalExt for WorldPortal {
    fn can_place_at(
        &self,
        block: &pumpkin_data::Block,
        state: &BlockState,
        block_accessor: &dyn BlockAccessor,
        block_pos: &BlockPos,
    ) -> bool {
        self.0.block_registry.can_place_at(
            None,
            None,
            block_accessor,
            None,
            block,
            state,
            block_pos,
            None,
            None,
        )
    }

    fn mirror(&self, block: &Block, state_id: BlockStateId, mirror: Mirror) -> &'static BlockState {
        self.0.block_registry.mirror(block, state_id, mirror)
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        self.0.block_registry.rotate(block, state_id, rotation)
    }

    fn spawn_mobs_for_chunk_generation(
        &self,
        cache: &mut dyn GenerationCache,
        biome: &'static Biome,
        chunk_x: i32,
        chunk_z: i32,
    ) {
        natural_spawner::spawn_mobs_for_chunk_generation(&self.0, cache, biome, chunk_x, chunk_z);
    }

    fn spawn_structure_entities(&self, entities: Vec<(NbtCompound, &'static Biome, bool)>) {
        for (nbt, biome, finalize) in entities {
            if let Some(nbt) = self.0.keep_structure_entity_below(nbt) {
                self.0.spawn_structure_entity(&nbt, Some(biome), finalize);
            }
        }
    }
}

struct CubicCurve {
    a: f32,
    b: f32,
    c: f32,
}

impl CubicCurve {
    fn new(v1: f32, v2: f32) -> Self {
        Self {
            a: 3.0 * v1 - 3.0 * v2 + 1.0,
            b: -6.0 * v1 + 3.0 * v2,
            c: 3.0 * v1,
        }
    }

    fn sample(&self, t: f32) -> f32 {
        ((self.a * t + self.b) * t + self.c) * t
    }

    fn sample_gradient(&self, t: f32) -> f32 {
        (3.0 * self.a * t + 2.0 * self.b) * t + self.c
    }
}

/// Calculates the celestial (sun) angle fraction in `[0.0, 1.0]`.
/// Matches vanilla 26.2 `EnvironmentAttributes.SUN_ANGLE` easing with `symmetricCubicBezier(0.362, 0.241)`.
#[must_use]
pub fn calculate_celestial_angle(time_of_day: i64) -> f32 {
    let ticks = time_of_day.rem_euclid(24000);
    let alpha = if ticks < 6000 {
        (ticks + 18000) as f32 / 24000.0
    } else {
        (ticks - 6000) as f32 / 24000.0
    };

    let x_curve = CubicCurve::new(0.362, 0.638);
    let y_curve = CubicCurve::new(0.241, 0.759);

    let mut t = alpha;
    let mut solved = false;
    for _ in 0..4 {
        let error = x_curve.sample(t) - alpha;
        if error.abs() < 1e-5 {
            solved = true;
            break;
        }
        let gradient = x_curve.sample_gradient(t);
        if gradient < 1e-5 {
            break;
        }
        t -= (error / gradient).clamp(-0.25, 0.25);
    }

    if !solved {
        let mut t0 = 0.0f32;
        let mut t1 = 1.0f32;
        for _ in 0..64 {
            if t0 >= t1 {
                break;
            }
            let error = x_curve.sample(t) - alpha;
            if error.abs() < 1e-5 {
                break;
            }
            if error < 0.0 {
                t0 = t;
            } else {
                t1 = t;
            }
            t = f32::midpoint(t1, t0);
        }
    }

    y_curve.sample(t)
}

/// Vanilla `Entity.hasExactlyOnePlayerPassenger` for the root of a ride that is no player itself.
pub(crate) fn has_exactly_one_player_passenger(root: &Arc<dyn EntityBase>) -> bool {
    root.get_player().is_none()
        && self_and_passengers(root)
            .iter()
            .filter(|rider| rider.get_player().is_some())
            .count()
            == 1
}

/// The chunk that saves the entity: the one of its root vehicle.
fn saved_chunk_pos(entity: &dyn EntityBase) -> Vector2<i32> {
    entity
        .get_entity()
        .get_vehicle()
        .filter(|vehicle| vehicle.get_player().is_none() && !vehicle.get_entity().is_removed())
        .map_or_else(
            || entity.get_entity().chunk_pos.load(),
            |vehicle| saved_chunk_pos(vehicle.as_ref()),
        )
}

/// The records of a snapshot for each chunk, and whether the chunk was live.
type EntityChunkRecords = FxHashMap<Vector2<i32>, (bool, Vec<NbtCompound>)>;

/// The saved data of a dimension that is not in a chunk.
struct DimensionData {
    raids: pumpkin_world::world_info::data_files::RaidsData,
    dragon_fight: Option<Result<NbtCompound, String>>,
}

/// What a saved chunk record gives: see [`World::build_chunk_record`].
#[derive(Default)]
struct BuiltRecord {
    entities: Vec<Arc<dyn EntityBase>>,
    unread: Vec<NbtCompound>,
}

/// A live chunk's records were already spawned, so `fresh` replaces them. Otherwise the
/// records are the only copy of unspawned entities, so they stay and are only replaced by UUID.
fn merge_entity_records(data: &mut Vec<NbtCompound>, live: bool, fresh: Vec<NbtCompound>) {
    if live {
        crate::content::rebuild_live_records(data, fresh);
        return;
    }

    for record in fresh {
        if let Some(uuid) = record.get_uuid("UUID") {
            data.retain(|existing| existing.get_uuid("UUID") != Some(uuid));
        }
        data.push(record);
    }
}

/// The id of the entity that acts through `entity`: its owner, as the shooter of a projectile,
/// else `entity` itself. Pumpkin has no fake players, so a mutator resolves its cause with it.
fn cause_id(entity: &dyn EntityBase) -> i32 {
    entity
        .get_owner_entity()
        .map_or(entity.get_entity().entity_id, |owner| {
            owner.get_entity().entity_id
        })
}

fn block_entity_nbt(block_entity: &dyn BlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    block_entity.write_internal(&mut nbt);
    nbt
}

#[cfg(test)]
mod tests;
