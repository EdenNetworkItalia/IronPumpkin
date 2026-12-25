use super::{
    Arc, Block, BlockBreakEvent, BlockFlags, BlockPos, BlockState, BlockStateId, CLevelEvent,
    CWorldEvent, Entity, EntityBase, FxHashMap, FxHashSet, ItemStack, LevelEvent, NbtCompound,
    Ordering, Player, RemovalReason, SaveScope, StructureKeys, StructureStart, Uuid, VarInt,
    Vector2, Vector3, World, WorldEvent, cause_id, has_exactly_one_player_passenger,
    is_saved_as_passenger, load_entity_from_nbt, saved_chunk_pos, self_and_passengers,
};

use std::cell::{Cell, RefCell};

use pumpkin_data::entity::EntityType;
use pumpkin_world::chunk::entity_record_uuids;
use tracing::error;

use crate::entity::item::ItemEntity;
use crate::plugin::api::events::living::ItemDrop;

use super::sound::is_closer_than;

/// Collects `entity` and its passengers, without the players and what rides them.
fn collect_ride(entity: &Arc<dyn EntityBase>, ride: &mut Vec<Arc<dyn EntityBase>>) {
    if entity.get_player().is_some() {
        return;
    }
    ride.push(entity.clone());
    let passengers = entity
        .get_entity()
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for passenger in &passengers {
        collect_ride(passenger, ride);
    }
}

/// Whether the entity is removed, or its ride leaves the world with its player.
pub(super) fn left_the_world(entity: &dyn EntityBase) -> bool {
    let mut vehicle = entity.get_entity().get_vehicle();
    // An entity on a player is not part of the ride: it stays when the player leaves.
    while let Some(current) = vehicle.filter(|vehicle| vehicle.get_player().is_none()) {
        if current.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedWithPlayer) {
            return true;
        }
        vehicle = current.get_entity().get_vehicle();
    }
    // After the vehicles: a passenger is claimed before its vehicle lets it go.
    entity.get_entity().is_removed()
}

/// Drops each record whose entity is also a passenger in another record: it entered a vehicle
/// between the write of both.
pub(super) fn drop_repeated_roots(records: &mut Vec<(Vector2<i32>, NbtCompound)>) {
    let mut holders: FxHashMap<Uuid, Vec<usize>> = FxHashMap::default();
    for (index, (_, record)) in records.iter().enumerate() {
        let mut uuids = Vec::new();
        entity_record_uuids(record, &mut uuids);
        let own = usize::from(record.get_uuid("UUID").is_some());
        for passenger in uuids.into_iter().skip(own) {
            holders.entry(passenger).or_default().push(index);
        }
    }
    if holders.is_empty() {
        return;
    }
    let mut kept = vec![true; records.len()];
    for (index, (_, record)) in records.iter().enumerate() {
        // Two entities that hold each other keep one record.
        kept[index] = !record
            .get_uuid("UUID")
            .and_then(|uuid| holders.get(&uuid))
            .is_some_and(|holders| holders.iter().any(|&other| other != index && kept[other]));
    }
    let mut kept = kept.into_iter();
    records.retain(|_| kept.next().unwrap_or(true));
}

impl World {
    /// Runs what `set_block_state` held back for the blocks of a capture, after no handler
    /// cancelled the placement: for each snapshot in order the `placed` callback of the block
    /// that is there now, then the client sync, neighbour and POI updates with the flags of the
    /// change. This is the success branch of `CommonHooks.onPlaceItemIntoWorld`:
    /// `newBlock.onPlace(...)`, then `markAndNotifyBlock(...)`. The `SKIP_BLOCK_ADDED_CALLBACK`
    /// flag still skips `placed`: `NeoForge` calls `onPlace` for it anyway.
    pub fn apply_captured_block_updates(self: &Arc<Self>, snapshots: &[BlockSnapshot]) {
        for snapshot in snapshots {
            let current = self.get_block_state_id(&snapshot.pos);
            let new_block = Block::from_state_id(current);
            if !snapshot
                .flags
                .contains(BlockFlags::SKIP_BLOCK_ADDED_CALLBACK)
                && Block::from_state_id(snapshot.state) != new_block
            {
                self.on_block_placed(
                    &snapshot.pos,
                    new_block,
                    current,
                    snapshot.state,
                    snapshot.flags.contains(BlockFlags::MOVED),
                );
            }
            self.notify_block_state_set(&snapshot.pos, snapshot.state, current, snapshot.flags);
        }
    }

    /// Calls `f` for each player of this world, except `excluded`, who is closer than `range` to
    /// `position`.
    ///
    /// `PlayerList.broadcast` picks the players with the same test: the dimension of the world,
    /// another player than the excluded one, and a distance below the range. `f` runs on a
    /// snapshot of the player list: it holds no lock of the world.
    pub fn for_each_player_near(
        &self,
        excluded: Option<&Player>,
        position: &Vector3<f64>,
        range: f64,
        mut f: impl FnMut(&Arc<Player>),
    ) {
        for player in self.players.load().iter() {
            if !excluded.is_some_and(|excluded| std::ptr::eq(excluded, player.as_ref()))
                && is_closer_than(player, position, range)
            {
                f(player);
            }
        }
    }

    /// Vanilla `ServerLevel.isPositionEntityTicking`: the loading level of the chunk is entity
    /// ticking, and the chunk is in the simulation distance.
    pub fn is_position_entity_ticking(&self, pos: &BlockPos) -> bool {
        let chunk = pos.chunk_position();
        self.can_position_tick(chunk)
            && self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&chunk)
    }

    /// Calls `f` for each player whose client holds the chunk at `pos`: the chunk is in their
    /// view and the server sent it. `f` runs on a snapshot of the player list: it holds no lock
    /// of the world.
    ///
    /// `ChunkMap.getPlayers(pos, false)`, which tests `isChunkTracked`.
    pub fn for_each_player_tracking_chunk(
        &self,
        pos: Vector2<i32>,
        mut f: impl FnMut(&Arc<Player>),
    ) {
        for player in self.players.load().iter() {
            if player
                .watched_section
                .load()
                .is_within_distance(pos.x, pos.y)
                && player
                    .chunk_sender
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_chunk_ready(&pos)
            {
                f(player);
            }
        }
    }

    /// Makes the entities of a record of a loaded chunk live, the root and its passengers, and
    /// returns them. A record without a known type gives none, and an entity whose
    /// [`EntitySpawnEvent`] a handler cancelled stays out.
    ///
    /// [`EntitySpawnEvent`]: crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent
    pub fn load_chunk_entity(
        self: &Arc<Self>,
        entity_nbt: &NbtCompound,
    ) -> Vec<Arc<dyn EntityBase>> {
        // Pos is zero since it will be read from nbt.
        let Some(root) = load_entity_from_nbt(entity_nbt, Vector3::default(), self) else {
            return Vec::new();
        };
        let mut loaded = Vec::new();
        for entity in self_and_passengers(&root) {
            match entity.get_mob() {
                Some(mob) => mob.mob_init_data_tracker(),
                None => entity.init_data_tracker(),
            }

            // Clear velocity so the client does not replay the drop
            // animation; residual velocity from the original drop is
            // stale data.
            entity.get_entity().velocity.store(Vector3::default());

            // NeoForge fires `EntityJoinLevelEvent` for each loaded entity, passengers too, and a
            // cancel keeps it out of the world, so its chunk no longer saves it.
            if self.spawn_cancelled(entity.as_ref(), true) {
                continue;
            }

            // UUID-dedupes if another watcher already loaded this entity. Only the entities that
            // joined are returned, so a vehicle restore never seats a player on a copy that is
            // not in the world. Tracker owns pairing (spawn packets + vehicle restore).
            if self.add_entity_silent(entity.clone()) {
                loaded.push(entity);
            }
        }
        loaded
    }

    /// Whether the ride with the root `root` is saved with its player and not in the chunk, as
    /// `Entity.shouldBeSaved` decides. The player file holds the ride when this returns `true`: a
    /// crash after the save of the chunk does not lose it. A ride that the file cannot hold stays
    /// in the chunk. With `all_chunks`, the caller writes all entity chunks after this.
    fn is_saved_with_player(&self, root: &Arc<dyn EntityBase>, all_chunks: bool) -> bool {
        has_exactly_one_player_passenger(root)
            && self.server.upgrade().is_some_and(|server| {
                self_and_passengers(root)
                    .iter()
                    .find_map(|rider| rider.get_player())
                    .is_some_and(|player| {
                        server.player_data_storage.save_ride(
                            player,
                            root.get_entity().entity_uuid,
                            all_chunks,
                        )
                    })
            })
    }

    /// The record of `entity` with the chunk that holds it, or `None` when it left the world: a
    /// ride that left with its player is in the player file.
    fn entity_record(
        entity: &dyn EntityBase,
        scope: SaveScope<'_>,
    ) -> Option<(Vector2<i32>, NbtCompound)> {
        let mut record = NbtCompound::new();
        entity.write_nbt(&mut record);
        // After the write: a ride that leaves later rewrites its chunk itself.
        if !matches!(scope, SaveScope::Unload) && left_the_world(entity) {
            return None;
        }
        Some((entity.get_entity().chunk_pos.load(), record))
    }

    /// One record for each of `entities`, as a root or inside the record of its vehicle. The world
    /// ticks meanwhile: an entity can enter or leave a vehicle between its own check and the write
    /// of the vehicle.
    pub(super) fn entity_records(
        &self,
        entities: &[Arc<dyn EntityBase>],
        scope: SaveScope<'_>,
    ) -> Vec<(Vector2<i32>, NbtCompound)> {
        let all_chunks = matches!(scope, SaveScope::World);
        let mut records = Vec::new();
        let mut in_player_files = FxHashSet::default();
        for entity in entities {
            if entity.get_entity().is_removed() || is_saved_as_passenger(entity.as_ref()) {
                continue;
            }
            if !matches!(scope, SaveScope::Unload) && self.is_saved_with_player(entity, all_chunks)
            {
                let ride = self_and_passengers(entity);
                in_player_files.extend(ride.iter().map(|entity| entity.get_entity().entity_uuid));
                continue;
            }
            records.extend(Self::entity_record(entity.as_ref(), scope));
        }
        drop_repeated_roots(&mut records);

        let mut saved = Vec::new();
        for (_, record) in &records {
            entity_record_uuids(record, &mut saved);
        }
        let mut saved: FxHashSet<_> = saved.into_iter().collect();
        saved.extend(in_player_files);
        let roots = records.len();
        for entity in entities {
            let base = entity.get_entity();
            if base.is_removed() || saved.contains(&base.entity_uuid) {
                continue;
            }
            // The save of the chunk of its vehicle writes this passenger.
            if let SaveScope::Chunks(chunks) = scope
                && is_saved_as_passenger(entity.as_ref())
                && !chunks.contains(&saved_chunk_pos(entity.as_ref()))
            {
                continue;
            }
            if let Some(record) = Self::entity_record(entity.as_ref(), scope) {
                let mut uuids = Vec::new();
                entity_record_uuids(&record.1, &mut uuids);
                saved.extend(uuids);
                records.push(record);
            }
        }
        if records.len() > roots {
            drop_repeated_roots(&mut records);
        }
        records
    }

    /// The periodic save of the world data and of the live entities, as `ServerLevel.save` with
    /// `PersistentEntitySectionManager.autoSave`.
    pub(super) async fn autosave(self: &Arc<Self>) {
        if let Err(error) = self.write_dimension_data(false).await {
            error!("Failed to autosave dimension: {error}");
        }
        if let Err(error) = self.save_live_entities().await {
            error!("Failed to autosave the entities: {error}");
        }
    }

    /// Writes the live entities of all loaded chunks to the region files.
    pub(crate) async fn save_live_entities(self: &Arc<Self>) -> Result<(), String> {
        let world = self.clone();
        let runtime = tokio::runtime::Handle::current();
        // The snapshot of many entities would block an async worker.
        tokio::task::spawn_blocking(move || runtime.block_on(world.write_live_entities()))
            .await
            .map_err(|err| format!("Entity save task failed: {err}"))?
    }

    async fn write_live_entities(&self) -> Result<(), String> {
        // Held until the write ends: an activation meanwhile then keeps the records that the write
        // reads.
        let _save_guard = self.dimension_data_save_lock.lock().await;
        // The final save of the world has every entity.
        if self.closing.load(Ordering::Acquire) {
            return Ok(());
        }
        self.snapshot_entities(true, &[]).await?;
        self.level
            .save_dirty_entity_chunks(false)
            .await
            .map_err(|err| err.to_string())
    }

    /// Writes the chunks that hold these entities, in their region file or in the world.
    pub(crate) async fn save_chunks_of(&self, uuids: &FxHashSet<Uuid>) -> Result<(), String> {
        let _save_guard = self.dimension_data_save_lock.lock().await;
        // The final save of the world has every entity.
        if self.closing.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut chunks = self.level.entity_chunks_holding(uuids);
        for entity in self.entities.load().iter() {
            if uuids.contains(&entity.get_entity().entity_uuid) {
                chunks.push(saved_chunk_pos(entity.as_ref()));
            }
        }
        let chunks = self.snapshot_entities(false, &chunks).await?;
        self.level
            .save_entity_chunks(&chunks)
            .await
            .map_err(|err| err.to_string())
    }

    /// Makes the saved entities of the chunk live, and returns whether no activation runs. Another
    /// loader that fires the spawn events holds the activation, and its entities are live only
    /// once it lets go: then call this again. With `only_full`, a chunk that is not full keeps its
    /// saved entities.
    pub(crate) fn settle_entity_chunk(
        self: &Arc<Self>,
        chunk: &pumpkin_world::level::SyncEntityChunk,
        only_full: bool,
    ) -> bool {
        let held = chunk.activation.load(Ordering::Acquire) != 0;
        self.activate_saved_entities(chunk, only_full);
        !held && chunk.activation.load(Ordering::Acquire) == 0
    }

    /// Takes a ride and its only player apart and the ride out of the world, as
    /// `PlayerList.remove` does. An entity that rides the player stays in the world. Returns
    /// `false` when something else removed the root before.
    pub(crate) fn remove_ride(&self, root: &Arc<dyn EntityBase>, player: &Player) -> bool {
        // The claim comes before the dismount: until then a chunk unload leaves the ride to its
        // player, and after it a save skips the ride, so no chunk gets a second copy.
        let claim = |entity: &Arc<dyn EntityBase>| {
            entity
                .get_entity()
                .removal_reason
                .compare_exchange(None, Some(RemovalReason::UnloadedWithPlayer))
                .is_ok()
        };
        let mut ride = Vec::new();
        collect_ride(root, &mut ride);
        if !claim(root) {
            return root.get_entity().removal_reason.load()
                == Some(RemovalReason::UnloadedWithPlayer);
        }
        ride.retain(|entity| Arc::ptr_eq(entity, root) || claim(entity));
        if let Some(vehicle) = player.get_entity().get_vehicle() {
            vehicle
                .get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        }
        for entity in ride.iter().rev() {
            self.finish_entity_removal(entity.as_ref(), RemovalReason::UnloadedWithPlayer);
        }
        true
    }

    /// Loads a ride from player data and returns its root, as `EntityType.loadEntityRecursive`
    /// with `ServerLevel.addWithUUID`: an entity that does not join leaves out its passengers.
    pub(crate) fn load_ride(
        self: &Arc<Self>,
        entity_nbt: &NbtCompound,
    ) -> Option<Arc<dyn EntityBase>> {
        // Pos is zero since it will be read from nbt.
        let root = load_entity_from_nbt(entity_nbt, Vector3::default(), self)?;
        self.add_ride_entity(&root).then_some(root)
    }

    fn add_ride_entity(self: &Arc<Self>, entity: &Arc<dyn EntityBase>) -> bool {
        match entity.get_mob() {
            Some(mob) => mob.mob_init_data_tracker(),
            None => entity.init_data_tracker(),
        }
        // NeoForge fires `EntityJoinLevelEvent` with `loadedFromDisk` false for `addWithUUID`.
        if self.spawn_cancelled(entity.as_ref(), false) || !self.add_restored_entity(entity) {
            return false;
        }
        let riders = || {
            entity
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let passengers = riders().clone();
        for passenger in passengers {
            if !self.add_ride_entity(&passenger) {
                riders().retain(|rider| !Arc::ptr_eq(rider, &passenger));
            }
        }
        true
    }

    /// Fires [`EntitySpawnEvent`] for `entity` and returns whether a handler cancelled it.
    ///
    /// [`EntitySpawnEvent`]: crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent
    pub(super) fn spawn_cancelled(
        self: &Arc<Self>,
        entity: &dyn EntityBase,
        loaded_from_disk: bool,
    ) -> bool {
        let Some(server) = self.server.upgrade() else {
            return false;
        };
        server
            .plugin_manager
            .fire_blocking_with(&server, || {
                let base = entity.get_entity();
                let mut event =
                    crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent::new(
                        base.entity_id,
                        base.entity_type.id.to_string(),
                        base.pos.load(),
                        self.clone(),
                    );
                event.loaded_from_disk = loaded_from_disk;
                event
            })
            .is_some_and(|event| event.cancelled)
    }

    /// The particles and the sound of the break of `state_id` at `position`, for each edition
    /// (world event 2001).
    pub(super) fn destroy_block_effect(
        position: &BlockPos,
        state_id: BlockStateId,
    ) -> (CWorldEvent, CLevelEvent) {
        (
            CWorldEvent::new(
                WorldEvent::ParticlesAndSoundDestroyBlock as i32,
                *position,
                state_id.as_u16().into(),
                false,
            ),
            CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(state_id) as i32),
            },
        )
    }

    /// Breaks the block at `position` as vanilla `Level.destroyBlock` does: a break without a
    /// player dig, by a projectile, a mob or a machine. Fires [`BlockBreakEvent`] with the player
    /// behind `breaker`: the breaker itself, or the player that owns it, as the shooter of a
    /// projectile. A block entity passes no breaker. Returns `false` when the block is air or a
    /// handler cancels the break.
    pub fn destroy_block(
        self: &Arc<Self>,
        position: &BlockPos,
        drop: bool,
        breaker: Option<&dyn EntityBase>,
    ) -> bool {
        let (block, state) = self.get_block_and_state(position);
        if state.is_air() {
            return false;
        }

        let event = self.server.upgrade().and_then(|server| {
            server.plugin_manager.fire_blocking_with(&server, || {
                let player = breaker.and_then(|breaker| self.get_player_by_id(cause_id(breaker)));
                let exp = if drop {
                    crate::block::experience_to_drop(block, None)
                } else {
                    0
                };
                BlockBreakEvent::new(self.clone(), player, block, state, *position, exp, drop)
            })
        });
        // Without a handler the experience is `None` and `drop_loot` rolls it.
        let (drop, exp) = match event {
            Some(event) if event.cancelled => return false,
            Some(event) => (event.drop, Some(event.exp)),
            None => (drop, None),
        };

        let mut params = crate::world::loot::LootContextParameters {
            block_state: Some(state),
            this_entity: breaker,
            ..Default::default()
        };
        let items = drop.then(|| crate::block::roll_loot(self, block, position, &params));
        // A handler, or another break at the same time, can have changed the block.
        let Some((change, replacement)) = self.claim_block(position, state.id) else {
            return false;
        };
        // Vanilla skips the break effect for a `BaseFireBlock`.
        if block != &Block::FIRE && block != &Block::SOUL_FIRE {
            let (je_packet, be_packet) = Self::destroy_block_effect(position, state.id);
            self.broadcast_to_chunk_editioned(position.chunk_position(), &je_packet, &be_packet);
        }
        if let Some(items) = items {
            params.block_entity = change.block_entity();
            crate::block::drop_rolled_loot(self, block, position, exp.is_none(), &params, items);
            if let Some(exp) = exp {
                crate::block::drop_experience(self, position, exp);
            }
        }
        self.on_block_state_set(position, change, replacement, BlockFlags::NOTIFY_ALL);
        self.emit_game_event_with_context(
            pumpkin_data::game_event::GameEvent::BlockDestroy.name(),
            position.to_centered_f64(),
            &crate::world::game_event::GameEventContext::of_entity_state(breaker, state.id),
        );
        true
    }

    /// Places `state_id` at `position` for `placer`, as `NeoForge` `EventHooks.onBlockPlace` before
    /// `Level.setBlock`. The cause is the placer itself, or the entity that owns it: a player
    /// fires [`BlockPlaceEvent`], another entity [`BlockEventEntityPlaceEvent`]. Returns `false`
    /// when a handler cancels the place.
    ///
    /// [`BlockPlaceEvent`]: crate::plugin::api::events::block::block_place::BlockPlaceEvent
    /// [`BlockEventEntityPlaceEvent`]: crate::plugin::api::events::level::BlockEventEntityPlaceEvent
    pub fn place_block(
        self: &Arc<Self>,
        position: &BlockPos,
        state_id: BlockStateId,
        placer: &dyn EntityBase,
    ) -> bool {
        if let Some(server) = self.server.upgrade() {
            let cause = cause_id(placer);
            let placed = self.get_player_by_id(cause).map_or_else(
                || {
                    !server
                        .plugin_manager
                        .has_handlers::<crate::plugin::api::events::level::BlockEventEntityPlaceEvent>()
                        || self
                            .get_entity_by_id(cause)
                            .or_else(|| self.get_entity_by_id(placer.get_entity().entity_id))
                            .is_none_or(|entity| {
                                crate::plugin::level_events::entity_place(
                                    self, &entity, *position, state_id,
                                )
                            })
                },
                |player| {
                    crate::plugin::level_events::player_place_one(
                        &server,
                        self,
                        &player,
                        Block::from_state_id(state_id),
                        self.get_block(&position.down()),
                        *position,
                        state_id,
                    )
                },
            );
            if !placed {
                return false;
            }
        }
        self.set_block_state(position, state_id, BlockFlags::NOTIFY_ALL);
        true
    }

    /// The structure starts whose bounding box contains `pos`, as vanilla
    /// `StructureManager.startsForStructure` and `BoundingBox.isInside` select them.
    ///
    /// Loads or generates the chunk that holds `pos` and the chunks of the starts it
    /// references, like vanilla. For commands and one-off queries, not for tick or worldgen
    /// paths: each fetch loads or generates up to 121 chunks, see [`Level::structure_starts_at`].
    pub async fn structure_starts_at(&self, pos: &BlockPos) -> Vec<StructureStart> {
        self.level.structure_starts_at(pos).await
    }

    /// Whether a start of `structure` contains `pos`: vanilla
    /// `StructureManager.getStructureAt(pos, structure).isValid()`. Loads chunks like
    /// [`Self::structure_starts_at`]: for commands and one-off queries, not for tick or
    /// worldgen paths.
    pub async fn is_inside_structure(&self, pos: &BlockPos, structure: StructureKeys) -> bool {
        self.structure_starts_at(pos)
            .await
            .iter()
            .any(|start| start.structure == structure)
    }

    /// Fires [`ItemSpawnEvent`] for the item entity `entity` of `stack` and returns whether a
    /// handler cancelled it.
    ///
    /// [`ItemSpawnEvent`]: crate::plugin::api::events::entity::item_spawn::ItemSpawnEvent
    pub(super) fn item_spawn_cancelled(&self, entity: &Entity, stack: &ItemStack) -> bool {
        let Some(server) = self.server.upgrade() else {
            return false;
        };
        server
            .plugin_manager
            .fire_blocking_with(&server, || {
                crate::plugin::api::events::entity::item_spawn::ItemSpawnEvent::new(
                    entity.entity_id,
                    entity.pos.load(),
                    stack.item.registry_key.to_string(),
                )
            })
            .is_some_and(|event| event.cancelled)
    }
}

thread_local! {
    static CAPTURING: Cell<bool> = const { Cell::new(false) };
    static SNAPSHOTS: RefCell<Vec<BlockSnapshot>> = const { RefCell::new(Vec::new()) };
}

/// A block that a capture saw changing: the state it had, and the flags of the change.
#[derive(Clone, Copy, Debug)]
pub struct BlockSnapshot {
    pub pos: BlockPos,
    /// The state before the change.
    pub state: BlockStateId,
    pub flags: BlockFlags,
}

/// Records the blocks that this thread sets while it lives, as `Level.captureBlockSnapshots`
/// does for `CommonHooks.onPlaceItemIntoWorld`.
///
/// While a capture lives, `World::set_block_state` writes the chunk and runs the removal side
/// effects of the old block, but holds back the `placed` callback and the client sync, the
/// neighbour updates and the POI update of the new block, as `LevelChunk.setBlockState` and
/// `Level.setBlock` do. The owner of the capture runs them with
/// [`World::apply_captured_block_updates`] when no handler cancels the placement.
///
/// Captures do not nest, as in `NeoForge`: `start` clears the snapshots of a capture that is
/// open, and `finish` ends it.
pub struct BlockCapture;

impl BlockCapture {
    /// Starts to record on this thread.
    #[must_use]
    pub fn start() -> Self {
        SNAPSHOTS.with_borrow_mut(Vec::clear);
        CAPTURING.set(true);
        Self
    }

    /// Stops the capture and returns the changes in the order they happened.
    #[must_use]
    pub fn finish(self) -> Vec<BlockSnapshot> {
        CAPTURING.set(false);
        SNAPSHOTS.with_borrow_mut(std::mem::take)
    }
}

impl Drop for BlockCapture {
    fn drop(&mut self) {
        CAPTURING.set(false);
    }
}

impl BlockSnapshot {
    /// Records the change of `pos` from `state`, if this thread captures. Returns whether it
    /// did: the caller then holds back `onPlace` and the neighbour updates.
    pub(super) fn capture(pos: &BlockPos, state: BlockStateId, flags: BlockFlags) -> bool {
        if !CAPTURING.get() {
            return false;
        }
        SNAPSHOTS.with_borrow_mut(|snapshots| {
            snapshots.push(Self {
                pos: *pos,
                state,
                flags,
            });
        });
        true
    }
}

thread_local! {
    static CAPTURED_DROPS: RefCell<Option<Vec<ItemDrop>>> = const { RefCell::new(None) };
}

/// Runs `f` and returns what it returns with the item drops that it made on this thread, held back
/// from the level, as `Entity.captureDrops(new ArrayList<>())` does for a death.
///
/// `World::spawn_item_at` and `Entity::spawn_at_location` record a drop while a capture runs
/// instead of firing `ItemSpawnEvent` and spawning the item entity. The owner of the capture
/// spawns the drops that no handler removed with [`World::spawn_item_drops`]. A capture inside a
/// capture keeps its own drops and gives the outer capture back its list.
pub fn capture_item_drops<R>(f: impl FnOnce() -> R) -> (R, Vec<ItemDrop>) {
    struct Restore(Option<Vec<ItemDrop>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURED_DROPS.with_borrow_mut(|captured| *captured = self.0.take());
        }
    }

    let _restore = Restore(CAPTURED_DROPS.replace(Some(Vec::new())));
    let result = f();
    let drops = CAPTURED_DROPS
        .with_borrow_mut(Option::take)
        .unwrap_or_default();
    (result, drops)
}

/// Takes the item drop capture of this thread out until the guard drops, then puts it back.
///
/// `Entity.captureDrops` of `NeoForge` is a field of the dying entity, so an item that an event
/// handler spawns while a death runs is never a drop of that death. Handlers run on the thread
/// of the death, so a blocking dispatch suspends the capture around them. A death that a handler
/// causes opens its own capture.
#[must_use = "the capture comes back when the guard drops"]
pub fn suspend_item_drop_capture() -> SuspendedItemDropCapture {
    SuspendedItemDropCapture(CAPTURED_DROPS.replace(None))
}

/// The capture that [`suspend_item_drop_capture`] took out.
pub struct SuspendedItemDropCapture(Option<Vec<ItemDrop>>);

impl Drop for SuspendedItemDropCapture {
    fn drop(&mut self) {
        CAPTURED_DROPS.with_borrow_mut(|captured| *captured = self.0.take());
    }
}

/// Records the drop of `stack` at `position` when this thread captures, and returns `None`. Else
/// returns the stack, which the caller spawns.
pub fn hold_back_item_drop(
    position: Vector3<f64>,
    stack: ItemStack,
    extended_lifetime: bool,
) -> Option<ItemStack> {
    CAPTURED_DROPS.with_borrow_mut(|captured| match captured {
        Some(drops) => {
            drops.push(ItemDrop {
                stack,
                position,
                velocity: crate::entity::item::ItemEntity::default_velocity(),
                extended_lifetime,
            });
            None
        }
        None => Some(stack),
    })
}

impl World {
    /// Spawns the item entities of `drops`, which a capture held back: for each drop
    /// `ItemSpawnEvent`, then the item entity with the velocity of the drop, which fires
    /// `EntityJoinLevelEvent`. An empty stack spawns nothing.
    pub fn spawn_item_drops(self: &Arc<Self>, drops: Vec<ItemDrop>) {
        for drop in drops {
            if drop.stack.is_empty() {
                continue;
            }
            let entity = Entity::new(self.clone(), drop.position, &EntityType::ITEM);
            if self.item_spawn_cancelled(&entity, &drop.stack) {
                continue;
            }
            let item_entity = ItemEntity::new_with_velocity(
                entity,
                drop.stack,
                drop.velocity,
                ItemEntity::DEFAULT_PICKUP_DELAY,
            );
            if drop.extended_lifetime {
                item_entity.set_extended_lifetime();
            }
            self.spawn_entity(Arc::new(item_entity));
        }
    }
}
