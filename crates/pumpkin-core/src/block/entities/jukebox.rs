use std::any::Any;
<<<<<<< HEAD
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
=======
use std::sync::atomic::{AtomicBool, Ordering};
>>>>>>> upstream/master
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::Block;
use pumpkin_data::block_properties::{ChestLikeProperties, ChestType, JukeboxLikeProperties};
use pumpkin_data::data_component_impl::JukeboxPlayableImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::jukebox_song::JukeboxSong;
use pumpkin_data::particle::Particle;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::world::WorldEvent;
use pumpkin_inventory::window_property::PropertyDelegate;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

use crate::block::entities::BlockEntity;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::world::World;
use pumpkin_inventory::{Clearable, Inventory};

const RECORD_ITEM_NBT_KEY: &str = "RecordItem";
const TICKS_SINCE_SONG_STARTED_NBT_KEY: &str = "ticks_since_song_started";
const PLAYLIST_POSITION_NBT_KEY: &str = "playlist_position";
pub const DATA_PLAYLIST_POS: i32 = 0;
pub const NUM_DATA: i32 = 1;
pub const NO_PLAYLIST_POS: i32 = -1;
const PLAY_EVENT_INTERVAL_TICKS: u64 = 20;

#[derive(Clone, Copy, Default)]
struct SongPlayer {
    finishes_at: Option<u64>,
    ticks_since_song_started: u64,
}

const fn song_finishes_at(song: JukeboxSong) -> u64 {
    song.length_in_ticks() + 20
}

fn song_from_stack(stack: &ItemStack) -> Option<JukeboxSong> {
    let playable = stack.get_data_component::<JukeboxPlayableImpl>()?;
    let name = playable.song.rsplit(':').next()?;
    JukeboxSong::from_name(name)
}

fn is_music_disc(stack: &ItemStack) -> bool {
    stack.get_data_component::<JukeboxPlayableImpl>().is_some()
}

pub struct JukeboxBlockEntity {
    position: BlockPos,
    world: OnceLock<Weak<World>>,
    /// The record item stored in the jukebox (`RecordItem` in NBT)
<<<<<<< HEAD
    record_stack: Arc<Mutex<ItemStack>>,
    /// Serializes record snapshots and storage. A change pushes its effect under this lock.
    record_transition: Mutex<()>,
    /// The effects of the record changes, in storage order. One drainer applies them with no lock
    /// held, so a mod handler can touch the jukebox, and two threads cannot apply them out of
    /// order.
    effects: Mutex<VecDeque<RecordEffect>>,
    /// Whether a thread drains `effects`.
    draining: AtomicBool,
    /// Ticks since the current song started playing
    ticks_since_song_started: AtomicU64,
    /// Length of the current song in ticks (0 if not playing)
    song_length_ticks: AtomicU64,
=======
    item: Mutex<ItemStack>,
    song_player: Mutex<SongPlayer>,
    playlist_position: AtomicCell<Option<i32>>,
>>>>>>> upstream/master
    dirty: AtomicBool,
    comparator_dirty: AtomicBool,
}

<<<<<<< HEAD
const RECORD_ITEM_NBT_KEY: &str = "RecordItem";
const TICKS_SINCE_SONG_STARTED_NBT_KEY: &str = "ticks_since_song_started";

/// Emits a jukebox game event with the block state of the jukebox as its context, as vanilla
/// `Context.of(getBlockState())`.
fn emit_jukebox_event(
    world: &World,
    event: pumpkin_data::game_event::GameEvent,
    position: &pumpkin_util::math::position::BlockPos,
) {
    // A jukebox that the world replaced is no longer at the position: its state is the one of a
    // jukebox without a record, as the state that vanilla caches in the block entity.
    let state = world.get_block_state_id(position);
    let state = if pumpkin_data::Block::from_state_id(state) == &pumpkin_data::Block::JUKEBOX {
        state
    } else {
        pumpkin_data::block_properties::JukeboxLikeProperties { has_record: false }
            .to_state_id(&pumpkin_data::Block::JUKEBOX)
    };
    world.emit_game_event_with_context(
        event.name(),
        position.to_centered_f64(),
        &crate::world::game_event::GameEventContext::of_state(state),
    );
}

/// What a record change does once the record transition lock is released.
enum RecordEffect {
    /// Vanilla `itemChanged`: `has_record` and `block_change`, then the song of the record.
    Changed {
        has_record: bool,
        /// The id and the length in ticks of the song that starts.
        song: Option<(i32, u64)>,
    },
    /// The song stops.
    Stop,
}

=======
>>>>>>> upstream/master
impl BlockEntity for JukeboxBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let item = nbt
            .get_compound(RECORD_ITEM_NBT_KEY)
            .and_then(ItemStack::read_item_stack)
            .unwrap_or_else(|| ItemStack::EMPTY.clone());

        let song_player = if let Some(ticks) = nbt.get_long(TICKS_SINCE_SONG_STARTED_NBT_KEY)
            && let Some(song) = song_from_stack(&item)
            && (ticks as u64) < song_finishes_at(song)
        {
            SongPlayer {
                finishes_at: Some(song_finishes_at(song)),
                ticks_since_song_started: ticks as u64,
            }
        } else {
            SongPlayer::default()
        };

        Self {
            position,
            world: OnceLock::new(),
<<<<<<< HEAD
            record_stack: Arc::new(Mutex::new(record_stack)),
            record_transition: Mutex::new(()),
            effects: Mutex::new(VecDeque::new()),
            draining: AtomicBool::new(false),
            ticks_since_song_started: AtomicU64::new(ticks_since_song_started),
            song_length_ticks: AtomicU64::new(song_length_ticks),
=======
            item: Mutex::new(item),
            song_player: Mutex::new(song_player),
            playlist_position: AtomicCell::new(nbt.get_int(PLAYLIST_POSITION_NBT_KEY)),
>>>>>>> upstream/master
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(record_nbt) = self.get_the_item().to_nbt() {
            nbt.put(RECORD_ITEM_NBT_KEY, record_nbt);
        }

        if let Some(ticks) = self.playback_position() {
            nbt.put_long(TICKS_SINCE_SONG_STARTED_NBT_KEY, ticks);
        }

        if let Some(position) = self.playlist_position.load() {
            nbt.put_int(PLAYLIST_POSITION_NBT_KEY, position);
        }
    }

    fn tick(&self, world: &Arc<World>) {
        self.world.get_or_init(|| Arc::downgrade(world));
<<<<<<< HEAD
        let song_length = self.song_length_ticks.load(Ordering::Relaxed);
        if song_length > 0 {
            let ticks = self.ticks_since_song_started.load(Ordering::Relaxed);
            if ticks >= song_length {
                self.stop_playing();
            } else {
                if ticks.is_multiple_of(20) {
                    emit_jukebox_event(
                        world,
                        pumpkin_data::game_event::GameEvent::JukeboxPlay,
                        &self.position,
                    );
                    let random_color = rand::rng().random_range(0..4) as f32 / 24.0;
                    world.spawn_particle(
                        pumpkin_util::math::vector3::Vector3::new(
                            f64::from(self.position.0.x) + 0.5,
                            f64::from(self.position.0.y) + 1.2,
                            f64::from(self.position.0.z) + 0.5,
                        ),
                        pumpkin_util::math::vector3::Vector3::new(random_color, 0.0, 0.0),
                        1.0,
                        0,
                        pumpkin_data::particle::Particle::Note,
                    );
                }
                self.ticks_since_song_started
                    .fetch_add(1, Ordering::Relaxed);
=======
        let state = world.get_block_state_id(&self.position);
        if world.get_block(&self.position) != &Block::JUKEBOX {
            return;
        }
        let props = JukeboxLikeProperties::from_state_id(state);
        if props.has_record {
            if self.is_playing() {
                self.tick_song_player(world);
            } else if self.should_loop(world) {
                self.try_to_advance_playlist(world, true);
>>>>>>> upstream/master
            }
        } else if props.playlist_mode {
            self.try_to_advance_playlist(world, false);
        }
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

<<<<<<< HEAD
=======
    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        if let Ok(record) = self.item.try_lock()
            && let Some(record_nbt) = record.to_nbt()
        {
            nbt.put(RECORD_ITEM_NBT_KEY, NbtTag::Compound(record_nbt));
        }
        nbt.put_long(
            TICKS_SINCE_SONG_STARTED_NBT_KEY,
            self.song_player().ticks_since_song_started as i64,
        );
        Some(nbt)
    }

>>>>>>> upstream/master
    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let record = self.get_the_item();
        Some(build_jukebox_actor(
            self.position,
            Some(&record),
            self.song_player().ticks_since_song_started,
        ))
    }

    fn set_world(&self, world: Weak<World>) {
        let _ = self.world.set(world);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
    }

<<<<<<< HEAD
    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        self.world.get_or_init(|| Arc::downgrade(world));
        let record = self.clear_record();
        if !record.is_empty() {
            let spawn_pos = pumpkin_util::math::vector3::Vector3::new(
                f64::from(position.0.x) + 0.5 + rand::rng().random_range(-0.35..0.35),
                f64::from(position.0.y) + 1.01,
                f64::from(position.0.z) + 0.5 + rand::rng().random_range(-0.35..0.35),
            );
            let entity = crate::entity::Entity::new(
                world.clone(),
                spawn_pos,
                &pumpkin_data::entity::EntityType::ITEM,
            );
            let item_entity = Arc::new(crate::entity::item::ItemEntity::new(entity, record));
            world.spawn_entity(item_entity);
        }
        emit_jukebox_event(
            world,
            pumpkin_data::game_event::GameEvent::JukeboxStopPlay,
            position,
        );
        world.sync_world_event(
            pumpkin_data::world::WorldEvent::SoundStopJukeboxSong,
            *position,
            0,
=======
    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        self.pop_out_the_item(world);
        world.emit_game_event(
            GameEvent::JukeboxStopPlay.name(),
            self.position.to_centered_f64(),
>>>>>>> upstream/master
        );
        world.sync_world_event(WorldEvent::SoundStopJukeboxSong, self.position, 0);
    }
}

impl JukeboxBlockEntity {
    pub(crate) fn playback_position_changed(&self, saved: &NbtCompound) -> bool {
        self.playback_position() != saved.get_long(TICKS_SINCE_SONG_STARTED_NBT_KEY)
    }

    fn playback_position(&self) -> Option<i64> {
        let song_player = self.song_player();
        song_player
            .finishes_at
            .map(|_| song_player.ticks_since_song_started as i64)
    }

    pub const ID: &'static str = "minecraft:jukebox";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            world: OnceLock::new(),
<<<<<<< HEAD
            record_stack: Arc::new(Mutex::new(ItemStack::EMPTY.clone())),
            record_transition: Mutex::new(()),
            effects: Mutex::new(VecDeque::new()),
            draining: AtomicBool::new(false),
            ticks_since_song_started: AtomicU64::new(0),
            song_length_ticks: AtomicU64::new(0),
=======
            item: Mutex::new(ItemStack::EMPTY.clone()),
            song_player: Mutex::new(SongPlayer::default()),
            playlist_position: AtomicCell::new(None),
>>>>>>> upstream/master
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn new_in(world: &Arc<World>, position: BlockPos) -> Self {
        let jukebox = Self::new(position);
        jukebox.world.get_or_init(|| Arc::downgrade(world));
        jukebox
    }

    fn world(&self) -> Option<Arc<World>> {
        self.world.get().and_then(Weak::upgrade)
    }

    fn song_player(&self) -> SongPlayer {
        *self
            .song_player
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_song_player(&self, song_player: SongPlayer) {
        *self
            .song_player
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = song_player;
    }

    #[must_use]
    pub fn get_the_item(&self) -> ItemStack {
        self.item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.song_player().finishes_at.is_some()
    }

    #[must_use]
    pub fn get_comparator_output(&self) -> u8 {
        song_from_stack(&self.get_the_item()).map_or(0, |song| song.comparator_output())
    }

    pub fn set_the_item(&self, world: &Arc<World>, stack: ItemStack) {
        let song = song_from_stack(&stack);
        let item_was_inserted = !stack.is_empty();
        *self
            .item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
<<<<<<< HEAD
        self.mark_dirty();
    }

    /// Clear the stack and return what was there - used for dropping. As vanilla `setTheItem`
    /// with an empty stack: `has_record` and `block_change`, then the stop of the song.
    pub fn clear_record(&self) -> ItemStack {
        let transition = self.lock_record_transition();
        let taken = std::mem::replace(
            &mut *self
                .record_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            ItemStack::EMPTY.clone(),
        );
        self.push_effect(RecordEffect::Changed {
            has_record: false,
            song: None,
        });
        self.mark_dirty();
        drop(transition);
        self.drain_effects();
        taken
    }

    fn lock_record_transition(&self) -> std::sync::MutexGuard<'_, ()> {
        self.record_transition
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Start playing a song with the given length in ticks
    pub fn start_playing(&self, length_in_ticks: u64) {
        self.ticks_since_song_started.store(0, Ordering::Relaxed);
        self.song_length_ticks
            .store(length_in_ticks, Ordering::Relaxed);
        self.mark_dirty();
    }

    /// The song of `record`, as vanilla `JukeboxSong.fromStack`.
    fn song_of(record: &ItemStack) -> Option<JukeboxSong> {
        record
            .get_data_component::<JukeboxPlayableImpl>()
            .and_then(|playable| playable.song.rsplit(':').next())
            .and_then(JukeboxSong::from_name)
    }

    /// The effect of the record now in the slot, as vanilla `itemChanged`: a record with a song
    /// starts it, anything else stops the playing song.
    fn changed_effect(record: &ItemStack) -> RecordEffect {
        RecordEffect::Changed {
            has_record: !record.is_empty(),
            song: if record.is_empty() {
                None
            } else {
                Self::song_of(record).map(|song| {
                    (
                        song.get_id() as i32,
                        song.length_in_ticks() + Self::SONG_END_PADDING_TICKS,
                    )
                })
            },
        }
    }

    /// Queues `effect` after the effects of the earlier changes. The caller holds the record
    /// transition lock, so the queue order is the storage order.
    fn push_effect(&self, effect: RecordEffect) {
        self.effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(effect);
    }

    /// Applies the queued effects in order, with no lock held. When another thread drains, it
    /// applies the effects that this call queued, and a handler that changes the record while the
    /// drainer applies an effect only queues its own effect.
    fn drain_effects(&self) {
        loop {
            if self
                .draining
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                return;
            }
            loop {
                // The guard of the queue ends with this statement: a handler queues an effect
                // while the drainer applies one.
                let next = self
                    .effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .pop_front();
                let Some(effect) = next else { break };
                self.apply_effect(&effect);
            }
            self.draining.store(false, Ordering::Release);
            // An effect that was queued after the last pop needs a drainer.
            if self
                .effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
            {
                return;
            }
        }
    }

    /// Resets the song state and tells whether a song was playing.
    fn stop_song(&self) -> bool {
        self.ticks_since_song_started.store(0, Ordering::Relaxed);
        let playing = self.song_length_ticks.swap(0, Ordering::Relaxed) != 0;
        self.mark_dirty();
        playing
    }

    /// Runs an effect in the order of vanilla `itemChanged`: `has_record` and `block_change`
    /// first, then the start or the stop of the song. The block state change, the world events,
    /// the neighbor updates and the game events run mod handlers, so no lock is held.
    fn apply_effect(&self, effect: &RecordEffect) {
        let world = self.world.get().and_then(Weak::upgrade);
        let song = match effect {
            RecordEffect::Changed { has_record, song } => {
                if let Some(world) = &world {
                    let (block, _) = world.get_block_and_state(&self.position);
                    if block == &pumpkin_data::Block::JUKEBOX {
                        world.set_block_state(
                            &self.position,
                            pumpkin_data::block_properties::JukeboxLikeProperties {
                                has_record: *has_record,
                            }
                            .to_state_id(block),
                            pumpkin_world::world::BlockFlags::NOTIFY_LISTENERS,
                        );
                        emit_jukebox_event(
                            world,
                            pumpkin_data::game_event::GameEvent::BlockChange,
                            &self.position,
                        );
                    }
                }
                *song
            }
            RecordEffect::Stop => None,
        };
        if let Some((song_id, length_in_ticks)) = song {
            self.start_playing(length_in_ticks);
            if let Some(world) = &world {
                world.sync_world_event(
                    pumpkin_data::world::WorldEvent::SoundPlayJukeboxSong,
                    self.position,
                    song_id,
                );
                world.update_neighbors(&self.position, None);
            }
        } else if self.stop_song()
            && let Some(world) = &world
        {
            emit_jukebox_event(
                world,
                pumpkin_data::game_event::GameEvent::JukeboxStopPlay,
                &self.position,
=======
        self.notify_item_changed_in_jukebox(world, item_was_inserted);
        match song {
            Some(song) if item_was_inserted => self.play(world, song),
            _ => self.stop(world),
        }
    }

    fn remove_the_item(&self, world: &Arc<World>) -> ItemStack {
        let removed = self.get_the_item();
        self.set_the_item(world, ItemStack::EMPTY.clone());
        removed
    }

    fn notify_item_changed_in_jukebox(&self, world: &Arc<World>, was_inserted: bool) {
        let state = world.get_block_state_id(&self.position);
        if world.get_block(&self.position) != &Block::JUKEBOX {
            return;
        }
        let mut props = JukeboxLikeProperties::from_state_id(state);
        props.has_record = was_inserted;
        world.set_block_state(
            &self.position,
            props.to_state_id(&Block::JUKEBOX),
            BlockFlags::NOTIFY_LISTENERS,
        );
        if !was_inserted || !Self::is_in_playlist_mode(world, &self.position) {
            world.emit_game_event(
                GameEvent::BlockChange.name(),
                self.position.to_centered_f64(),
>>>>>>> upstream/master
            );
        }
    }

<<<<<<< HEAD
    /// Stop playing the current song
    pub fn stop_playing(&self) {
        let transition = self.lock_record_transition();
        self.push_effect(RecordEffect::Stop);
        drop(transition);
        self.drain_effects();
=======
    fn on_song_changed(&self, world: &Arc<World>) {
        if !self.is_playing() && self.should_loop(world) {
            self.try_to_advance_playlist(world, true);
        }
        world.update_neighbors_at(&self.position, &Block::JUKEBOX, None);
        self.mark_dirty();
>>>>>>> upstream/master
    }

    fn play(&self, world: &Arc<World>, song: JukeboxSong) {
        self.set_song_player(SongPlayer {
            finishes_at: Some(song_finishes_at(song)),
            ticks_since_song_started: 0,
        });
        world.sync_world_event(
            WorldEvent::SoundPlayJukeboxSong,
            self.position,
            song.get_id() as i32,
        );
        self.on_song_changed(world);
    }

    fn stop(&self, world: &Arc<World>) {
        if !self.is_playing() {
            return;
        }
        self.set_song_player(SongPlayer::default());
        world.emit_game_event(
            GameEvent::JukeboxStopPlay.name(),
            self.position.to_centered_f64(),
        );
        world.sync_world_event(WorldEvent::SoundStopJukeboxSong, self.position, 0);
        self.on_song_changed(world);
    }

    fn tick_song_player(&self, world: &Arc<World>) {
        let SongPlayer {
            finishes_at: Some(finishes_at),
            ticks_since_song_started,
        } = self.song_player()
        else {
            return;
        };
        if ticks_since_song_started >= finishes_at {
            self.stop(world);
            return;
        }
        if ticks_since_song_started.is_multiple_of(PLAY_EVENT_INTERVAL_TICKS) {
            world.emit_game_event(
                GameEvent::JukeboxPlay.name(),
                self.position.to_centered_f64(),
            );
            self.spawn_music_particles(world);
        }
        self.set_song_player(SongPlayer {
            finishes_at: Some(finishes_at),
            ticks_since_song_started: ticks_since_song_started + 1,
        });
    }

    fn spawn_music_particles(&self, world: &Arc<World>) {
        let y: f32 = 1.2 + if self.should_loop(world) { 1.0 } else { 0.0 };
        let pos = self.position.to_f64().add_raw(0.5, f64::from(y), 0.5);
        let random_color = rand::rng().random_range(0..4) as f32 / 24.0;
        world.spawn_particle(
            pos,
            Vector3::new(random_color, 0.0, 0.0),
            1.0,
            0,
            Particle::Note,
        );
    }

    pub fn start_playing(&self, length_in_ticks: u64) {
        self.set_song_player(SongPlayer {
            finishes_at: Some(length_in_ticks),
            ticks_since_song_started: 0,
        });
        self.mark_dirty();
    }

    pub fn stop_playing(&self) {
        match self.world() {
            Some(world) => self.stop(&world),
            None => self.set_song_player(SongPlayer::default()),
        }
    }

    pub fn pop_out_the_item(&self, world: &Arc<World>) {
        let item_before_popping_out = self.get_the_item();
        if item_before_popping_out.is_empty() {
            return;
        }
        self.remove_the_item(world);
        let pos = self.position;
        let item_pos = if Self::is_in_playlist_mode(world, &pos) {
            pos.to_f64().add_raw(0.5, f64::from(2.2f32), 0.5)
        } else {
            let mut rng = rand::rng();
            pos.to_f64().add_raw(
                0.5 + rng.random_range(-0.35..0.35),
                1.01,
                0.5 + rng.random_range(-0.35..0.35),
            )
        };
        let entity = Entity::new(world.clone(), item_pos, &EntityType::ITEM);
        world.spawn_entity(Arc::new(ItemEntity::new(entity, item_before_popping_out)));
        self.on_song_changed(world);
    }

    fn should_loop(&self, world: &World) -> bool {
        is_music_disc(&self.get_the_item()) && Self::is_in_playlist_mode(world, &self.position)
    }

    #[must_use]
    pub fn is_in_playlist_mode(world: &World, pos: &BlockPos) -> bool {
        let above = pos.up();
        let (block_above, state_above) = world.get_block_and_state_id(&above);
        block_above.has_tag(&tag::Block::MINECRAFT_JUKEBOX_CONTAINERS)
            && world
                .get_block_entity(&above)
                .is_some_and(|entity| entity.get_inventory().is_some())
            && (!block_above.has_tag(&tag::Block::MINECRAFT_COPPER_CHESTS)
                && block_above != &Block::CHEST
                && block_above != &Block::TRAPPED_CHEST
                || ChestLikeProperties::from_state_id(state_above).r#type == ChestType::Single)
    }

    #[must_use]
    pub fn find_next_playlist_position(
        container: &dyn Inventory,
        start_position: i32,
    ) -> Option<i32> {
        let size = container.size() as i32;
        let start_index = start_position.clamp(-1, size);
        (1..=size)
            .map(|offset| (start_index + offset).rem_euclid(size))
            .find(|&slot| is_music_disc(&container.get_stack(slot as usize)))
    }

    fn try_to_advance_playlist(&self, world: &Arc<World>, replay_current_song_otherwise: bool) {
        let Some(container) = world
            .get_block_entity(&self.position.up())
            .and_then(BlockEntity::get_inventory)
        else {
            return;
        };
        let position = Self::find_next_playlist_position(
            container.as_ref(),
            self.playlist_position.load().unwrap_or(NO_PLAYLIST_POS),
        );
        self.playlist_position.store(position);
        match position {
            Some(new_position) => {
                let record_item = container.get_stack(new_position as usize);
                container.set_stack(new_position as usize, self.get_the_item());
                self.set_the_item(world, record_item);
            }
            None if replay_current_song_otherwise => {
                self.set_the_item(world, self.get_the_item());
            }
            None => {}
        }
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }
}

struct JukeboxMenuData(Arc<dyn BlockEntity>);

impl PropertyDelegate for JukeboxMenuData {
    fn get_property(&self, index: i32) -> i32 {
        self.0
            .as_any()
            .downcast_ref::<JukeboxBlockEntity>()
            .map_or(NO_PLAYLIST_POS, |jukebox| jukebox.get_property(index))
    }

    fn set_property(&self, index: i32, value: i32) {
        if let Some(jukebox) = self.0.as_any().downcast_ref::<JukeboxBlockEntity>() {
            jukebox.set_property(index, value);
        }
    }

    fn get_properties_size(&self) -> i32 {
        NUM_DATA
    }
}

impl JukeboxBlockEntity {
    #[must_use]
    pub fn menu_data_below(
        world: &World,
        position: &BlockPos,
    ) -> Option<Arc<dyn PropertyDelegate>> {
        let below = world.get_block_entity(&position.down())?;
        below.as_any().downcast_ref::<Self>()?;
        Some(Arc::new(JukeboxMenuData(below)))
    }
}

impl PropertyDelegate for JukeboxBlockEntity {
    fn get_property(&self, index: i32) -> i32 {
        if index == DATA_PLAYLIST_POS {
            self.playlist_position.load().unwrap_or(NO_PLAYLIST_POS)
        } else {
            0
        }
    }

    fn set_property(&self, index: i32, value: i32) {
        if index == DATA_PLAYLIST_POS {
            self.playlist_position.store(Some(value));
        }
    }

    fn get_properties_size(&self) -> i32 {
        NUM_DATA
    }
}

impl Inventory for JukeboxBlockEntity {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.get_the_item().is_empty()
    }

    fn get_stack(&self, _slot: usize) -> ItemStack {
        self.get_the_item()
    }

    fn remove_stack(&self, _slot: usize) -> ItemStack {
<<<<<<< HEAD
        let transition = self.lock_record_transition();
        let taken = std::mem::replace(
            &mut *self
                .record_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            ItemStack::EMPTY.clone(),
        );
        self.push_effect(if taken.is_empty() {
            RecordEffect::Stop
        } else {
            RecordEffect::Changed {
                has_record: false,
                song: None,
            }
        });
        self.mark_dirty();
        drop(transition);
        self.drain_effects();
        taken
=======
        self.world().map_or_else(
            || {
                std::mem::replace(
                    &mut *self
                        .item
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                    ItemStack::EMPTY.clone(),
                )
            },
            |world| self.remove_the_item(&world),
        )
>>>>>>> upstream/master
    }

    fn remove_stack_specific(&self, _slot: usize, _amount: u8) -> ItemStack {
        self.remove_stack(0)
    }

    fn set_stack(&self, _slot: usize, stack: ItemStack) {
<<<<<<< HEAD
        let transition = self.lock_record_transition();
        let effect = Self::changed_effect(&stack);
        *self
            .record_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        self.push_effect(effect);
        self.mark_dirty();
        drop(transition);
        self.drain_effects();
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot >= self.size() {
            return false;
        }
        let transition = self.lock_record_transition();
        let (updated, inserted_or_removed, record) = {
            let mut record = self
                .record_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let had_record = !record.is_empty();
            let updated = update(&mut record);
            let changed = updated && had_record == record.is_empty();
            (updated, changed, record.clone())
        };
        if inserted_or_removed {
            self.push_effect(Self::changed_effect(&record));
        }
        drop(transition);
        self.drain_effects();
        updated
=======
        match self.world() {
            Some(world) => self.set_the_item(&world, stack),
            None => {
                *self
                    .item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
            }
        }
        self.mark_dirty();
>>>>>>> upstream/master
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_valid_slot_for(&self, _slot: usize, stack: &ItemStack) -> bool {
        is_music_disc(stack) && self.is_empty()
    }

    fn can_transfer_to(&self, into: &dyn Inventory, _slot: usize, _stack: &ItemStack) -> bool {
        (0..into.size()).any(|slot| into.get_stack(slot).is_empty())
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for JukeboxBlockEntity {
    fn clear(&self) {
<<<<<<< HEAD
        let transition = self.lock_record_transition();
        *self
            .record_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
        self.push_effect(RecordEffect::Stop);
        self.mark_dirty();
        drop(transition);
        self.drain_effects();
=======
        self.remove_stack(0);
>>>>>>> upstream/master
    }
}

/// Builds the Bedrock block-actor NBT for jukeboxes.
#[must_use]
pub fn build_jukebox_actor(
    position: BlockPos,
    record: Option<&ItemStack>,
    ticks_since_song_started: u64,
) -> NbtCompound {
    let mut builder = super::bedrock::BedrockBlockActorBuilder::new("Jukebox", position)
        .put_long("TicksSinceSongStarted", ticks_since_song_started as i64);

    if let Some(record_stack) = record
        && !record_stack.is_empty()
    {
        let mut rec_nbt = NbtCompound::new();
        rec_nbt.put_string(
            "Name",
            super::bedrock::bedrock_item_name(record_stack.item.registry_key),
        );
        rec_nbt.put_byte("Count", 1);
        builder = builder.put_compound("RecordItem", rec_nbt);
    }

    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support::world, passive::allay::AllayEntity};
    use pumpkin_data::{entity::EntityType, item::Item};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

    #[test]
    fn jukebox_actor_builder() {
        let pos = BlockPos::new(8, 64, 8);
        let record = ItemStack::new(1, &Item::MUSIC_DISC_CAT);
        let nbt = build_jukebox_actor(pos, Some(&record), 100);
        assert_eq!(nbt.get_string("id"), Some("Jukebox"));
        assert_eq!(nbt.get_long("TicksSinceSongStarted"), Some(100));
        let rec = nbt.get_compound("RecordItem").expect("RecordItem missing");
        assert_eq!(rec.get_string("Name"), Some("minecraft:music_disc_cat"));
    }

    #[tokio::test]
    async fn removing_the_record_through_inventory_stops_allay_dancing()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.level.loaded_chunks.insert(
            Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let allay = AllayEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.5),
            &EntityType::ALLAY,
        ));
        world.add_entity_silent(allay.clone());
        let jukebox = JukeboxBlockEntity::new_in(&world, BlockPos::new(0, 64, 0));
        jukebox.set_stack(0, ItemStack::new(1, &Item::MUSIC_DISC_CAT));
        jukebox.tick_song_player(&world);
        assert!(allay.is_dancing());
        jukebox.remove_stack(0);
        assert!(!allay.is_dancing());
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn next_playlist_position_wraps_and_skips_non_discs() {
        let container = pumpkin_inventory::SimpleInventory::new(27);
        container.set_stack(3, ItemStack::new(1, &Item::MUSIC_DISC_CAT));
        container.set_stack(20, ItemStack::new(1, &Item::DIRT));
        assert_eq!(
            JukeboxBlockEntity::find_next_playlist_position(&container, NO_PLAYLIST_POS),
            Some(3)
        );
        assert_eq!(
            JukeboxBlockEntity::find_next_playlist_position(&container, 3),
            Some(3)
        );
        assert_eq!(
            JukeboxBlockEntity::find_next_playlist_position(&container, 25),
            Some(3)
        );
        container.set_stack(3, ItemStack::EMPTY.clone());
        assert_eq!(
            JukeboxBlockEntity::find_next_playlist_position(&container, NO_PLAYLIST_POS),
            None
        );
    }
}
