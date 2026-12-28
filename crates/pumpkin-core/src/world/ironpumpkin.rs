use super::{
    Arc, Block, BlockBreakEvent, BlockFlags, BlockPos, BlockState, BlockStateId, CLevelEvent,
    CWorldEvent, Entity, EntityBase, EntityChunkRecords, ItemStack, LevelEvent, NbtCompound,
    Ordering, Player, RemovalReason, StructureKeys, StructureStart, Uuid, VarInt, Vector2, Vector3,
    World, WorldEvent, cause_id, load_entity_from_nbt, self_and_passengers, snapshot::claim,
};

use std::cell::{Cell, RefCell};

use pumpkin_data::entity::EntityType;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::chunk::{ChunkData, entity_record_uuids};
use rustc_hash::FxHashSet;

use crate::entity::{item::ItemEntity, unread::warn_kept};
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

/// The records of [`World::keep_unread_passengers`] that a snapshot writes. The ones that it does
/// not write go back to their world when this drops.
pub(super) struct UnreadEntities {
    world: Arc<World>,
    records: Vec<(Vector2<i32>, NbtCompound)>,
}

impl UnreadEntities {
    pub(super) const fn new(world: Arc<World>) -> Self {
        Self {
            world,
            records: Vec::new(),
        }
    }

    /// Takes the records of the chunks in `chunks` from the world. A record whose vehicle is in
    /// `chunks` still carries it, because the vehicle was destroyed during the snapshot: it waits
    /// for the next one.
    /// The same for a record that the file of a player holds, as long as the snapshot does not
    /// write this file.
    pub(super) fn collect(
        &mut self,
        chunks: &EntityChunkRecords,
        writes_file_of: impl Fn(&Uuid) -> bool,
    ) {
        let mut waiting = self.world.unread_entities();
        if waiting.is_empty() {
            return;
        }
        let mut written = Vec::new();
        if let Some(server) = self.world.server.upgrade() {
            for ride in server.player_data_storage.file_rides().iter() {
                if !writes_file_of(ride.key()) {
                    written.extend_from_slice(ride.value());
                }
            }
        }
        for record in chunks.values().flat_map(|(_, records)| records) {
            entity_record_uuids(record, &mut written);
        }
        let written: FxHashSet<_> = written.into_iter().collect();
        let taken = waiting.extract_if(.., |(pos, record)| {
            chunks.contains_key(pos)
                && record
                    .get_uuid("UUID")
                    .is_none_or(|uuid| !written.contains(&uuid))
        });
        self.records.extend(taken);
    }

    /// Gives the records of the entities in `held` back to the world: a player file that could not
    /// be written still holds them.
    pub(super) fn give_back(&mut self, held: &[Uuid]) {
        let is_held = |record: &NbtCompound| {
            let uuid = record.get_uuid("UUID");
            uuid.is_some_and(|uuid| held.contains(&uuid))
        };
        let records = self.records.extract_if(.., |(_, record)| is_held(record));
        self.world.unread_entities().extend(records);
    }

    pub(super) fn is_in(&self, pos: Vector2<i32>) -> bool {
        self.records.iter().any(|(chunk, _)| *chunk == pos)
    }

    pub(super) fn take(&mut self, pos: Vector2<i32>) -> Vec<NbtCompound> {
        let taken = self.records.extract_if(.., |(chunk, _)| *chunk == pos);
        taken.map(|(_, record)| record).collect()
    }
}

impl Drop for UnreadEntities {
    fn drop(&mut self) {
        if !self.records.is_empty() {
            self.world.unread_entities().append(&mut self.records);
        }
    }
}

/// Removes the record of an entity, also from the passengers of the other records.
fn remove_record(records: &mut Vec<NbtCompound>, uuid: Uuid) {
    fn remove_passenger(record: &mut NbtCompound, uuid: Uuid) {
        if let Some(NbtTag::List(passengers)) = record.child_tags.get_mut("Passengers") {
            passengers.retain_mut(|passenger| match passenger {
                NbtTag::Compound(passenger) if passenger.get_uuid("UUID") == Some(uuid) => false,
                NbtTag::Compound(passenger) => {
                    remove_passenger(passenger, uuid);
                    true
                }
                _ => true,
            });
        }
    }
    records.retain(|record| record.get_uuid("UUID") != Some(uuid));
    for record in records {
        remove_passenger(record, uuid);
    }
}

fn record_position(record: &NbtCompound) -> Option<Vector3<f64>> {
    let [x, y, z] = record.get_list("Pos")? else {
        return None;
    };
    Some(Vector3::new(
        x.as_numeric_double()?,
        y.as_numeric_double()?,
        z.as_numeric_double()?,
    ))
}

/// Prepares a record from below the dimension for [`World::unread_entities`].
fn keep_below(record: &mut NbtCompound, dimension: &str) {
    if record.get_uuid("UUID").is_none() {
        // As a loaded entity without one. The saves count the copies by it.
        record.put_uuid("UUID", Uuid::new_v4());
    }
    let id = record.get_string("id").unwrap_or_default();
    let holder = format!("the entity {id} at {:?}", record_position(record));
    warn_kept("the depth below the dimension", dimension, holder);
}

/// Removes from `records` the entities that have a record in `fresh`.
pub(super) fn replace_records(records: &mut Vec<NbtCompound>, fresh: &[NbtCompound]) {
    for uuid in fresh.iter().filter_map(|record| record.get_uuid("UUID")) {
        remove_record(records, uuid);
    }
}

/// What became of a saved ride: see [`World::load_ride`].
pub enum LoadedRide {
    Joined(Arc<dyn EntityBase>),
    /// Its type is absent, or a plugin cancelled the spawn: the save keeps it.
    Refused,
    /// The world has the entity already, so the saved copy goes.
    InWorld,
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
                && snapshot.state != current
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
                self.keep_unread_passengers(entity.get_entity());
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

    /// The snapshot of an autosave.
    #[cfg(test)]
    pub(crate) async fn save_live_entities(self: &Arc<Self>) -> Result<(), String> {
        let request = super::snapshot::Request::of_world(self);
        let saves = self.saves();
        let outcome = saves.save(request, super::snapshot::Wait::ForTick).await;
        outcome.world(self)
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
    /// `PlayerList.remove` does. An entity that rides the player stays in the world. `ride` comes
    /// from [`claim`](super::snapshot::claim).
    pub(crate) fn finish_ride_removal(ride: &[Arc<dyn EntityBase>], player: &Player) {
        if let Some(vehicle) = player.get_entity().get_vehicle() {
            vehicle
                .get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        }
        for entity in ride.iter().rev() {
            let world = entity.get_entity().world.load_full();
            world.finish_entity_removal(entity.as_ref(), RemovalReason::UnloadedWithPlayer);
        }
    }

    /// The end of the join of a player with a saved ride that is live now. The player data stops
    /// to hold the ride in the same step. A player that left meanwhile keeps it in the data, and
    /// the live ride goes. `joined` are the entities that [`Self::load_ride`] made live.
    pub(crate) fn finish_ride_join(
        &self,
        player: &Arc<Player>,
        root: Option<&Arc<dyn EntityBase>>,
        joined: &[Arc<dyn EntityBase>],
    ) {
        let saves = self.saves();
        let ride = saves.between_passes(|| {
            saves.ride_joined(player);
            if player.drop_kept_ride() {
                for entity in joined {
                    entity.open_container();
                }
                return Vec::new();
            }
            let mut ride = Vec::new();
            if let Some(root) = root {
                collect_ride(root, &mut ride);
            }
            claim(ride, RemovalReason::UnloadedWithPlayer)
        });
        if !ride.is_empty() {
            Self::finish_ride_removal(&ride, player);
        }
    }

    /// Keeps the inactive passengers of a vehicle that leaves the game. They become records of the
    /// chunk where the vehicle was.
    pub(crate) fn keep_unread_passengers(&self, vehicle: &Entity) {
        // A snapshot that runs now finds them on the vehicle or in the list.
        let mut unread = self.unread_entities();
        let passengers = vehicle.drop_unread_passengers();
        if !passengers.is_empty() {
            let pos = vehicle.block_pos.load().chunk_position();
            unread.extend(passengers.into_iter().map(|record| (pos, record)));
        }
    }

    /// Forgets the waiting records of the entities in `ride`: they come back with a player file
    /// that could not be written since.
    fn forget_unread_entities(&self, ride: &NbtCompound) {
        let mut uuids = Vec::new();
        entity_record_uuids(ride, &mut uuids);
        let is_other = |record: &NbtCompound| {
            let uuid = record.get_uuid("UUID");
            uuid.is_none_or(|uuid| !uuids.contains(&uuid))
        };
        let server = self.server.upgrade();
        for world in server
            .iter()
            .flat_map(|server| server.worlds.load().to_vec())
        {
            world
                .unread_entities()
                .retain(|(_, record)| is_other(record));
        }
    }

    /// Puts the records of a snapshot from [`UnreadEntities`] into the saved data of a chunk. A
    /// record of a known type, whose spawn a plugin cancelled, is no live entity, so each save of a
    /// `live` chunk adds it again.
    pub(super) fn add_unread_records(
        &self,
        pos: Vector2<i32>,
        records: Vec<NbtCompound>,
        live: bool,
        data: &mut Vec<NbtCompound>,
    ) {
        for record in records {
            if let Some(uuid) = record.get_uuid("UUID") {
                remove_record(data, uuid);
            }
            if live && !crate::content::is_inactive_record(&record) {
                let uuid = record.get_uuid("UUID");
                let mut waiting = self.unread_entities();
                // After a crash, the spawn stage of the chunk can give the same record again.
                waiting.retain(|(_, other)| uuid.is_none() || other.get_uuid("UUID") != uuid);
                waiting.push((pos, record.clone()));
            }
            data.push(record);
        }
    }

    /// Takes the records out of `records` whose root stands in the saved part of its chunk below this
    /// dimension: the dimension was deeper. They stay in the save, as the blocks around them, and go
    /// back with [`Self::add_unread_records`]. The root can stand in another chunk than the one that
    /// holds its record. Without the terrain there, each entity below the dimension stays.
    pub(super) fn take_records_below(&self, records: &mut Vec<NbtCompound>) -> Vec<NbtCompound> {
        let is_below = |record: &mut NbtCompound| {
            record_position(record).is_some_and(|place| {
                let place = BlockPos::floored_v(place);
                let is_saved = |chunk: &Arc<_>| ChunkData::is_below_dimension(chunk, place.0.y);
                let saved = || {
                    self.level
                        .read_chunk_sync(&place.chunk_position(), is_saved)
                };
                place.0.y < self.min_y && saved().unwrap_or(true)
            })
        };
        let mut below: Vec<_> = records.extract_if(.., is_below).collect();
        for record in &mut below {
            keep_below(record, self.dimension.minecraft_name);
        }
        below
    }

    /// Keeps a structure entity of a half generated chunk that stands below this dimension, as
    /// [`Self::take_records_below`], and gives back any other one.
    pub(super) fn keep_structure_entity_below(
        &self,
        mut record: NbtCompound,
    ) -> Option<NbtCompound> {
        let place = record_position(&record).map(BlockPos::floored_v);
        let Some(place) = place.filter(|place| place.0.y < self.min_y) else {
            return Some(record);
        };
        keep_below(&mut record, self.dimension.minecraft_name);
        self.unread_entities()
            .push((place.chunk_position(), record));
        None
    }

    /// Whether the saved place of a joining player is in the part of the save below this dimension.
    /// The player joins at the world spawn then. A ride counts with the place of its root vehicle: it
    /// becomes a record of its chunk, in the same step as the player data drops it.
    pub(crate) async fn leaves_place_below(&self, player: &Arc<Player>) -> bool {
        let ride = player.kept_ride();
        let ride = ride.and_then(|root_vehicle| root_vehicle.get_compound("Entity").cloned());
        let place = ride.as_ref().and_then(record_position);
        let place = BlockPos::floored_v(place.unwrap_or_else(|| player.position()));
        let pos = place.chunk_position();
        if place.0.y >= self.min_y
            || !self
                .level
                .try_get_or_fetch_chunk(pos, |chunk| chunk.is_below_dimension(place.0.y))
                .await
                .unwrap_or(true)
        {
            return false;
        }
        player.forget_saved_attach();
        if let Some(mut ride) = ride {
            keep_below(&mut ride, self.dimension.minecraft_name);
            self.saves().between_passes(|| {
                self.forget_unread_entities(&ride);
                if player.drop_kept_ride() {
                    self.unread_entities().push((pos, ride));
                }
            });
        }
        true
    }

    fn unread_entities(&self) -> std::sync::MutexGuard<'_, Vec<(Vector2<i32>, NbtCompound)>> {
        self.unread_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The chunks and the UUIDs of the records of [`Self::keep_unread_passengers`].
    pub(super) fn unread_entity_places(&self) -> Vec<(Vector2<i32>, Vec<Uuid>)> {
        let places = self.unread_entities();
        let places = places.iter().map(|(pos, record)| {
            let mut uuids = Vec::new();
            entity_record_uuids(record, &mut uuids);
            (*pos, uuids)
        });
        places.collect()
    }

    /// Loads a ride from player data and returns its root, as `EntityType.loadEntityRecursive`
    /// with `ServerLevel.addWithUUID`: an entity that does not join leaves out its passengers.
    /// The ride keeps the data of a passenger whose spawn a plugin cancelled.
    pub(crate) fn load_ride(self: &Arc<Self>, entity_nbt: &NbtCompound) -> LoadedRide {
        self.forget_unread_entities(entity_nbt);
        if crate::content::is_inactive_record(entity_nbt) {
            crate::content::warn_unregistered_type(entity_nbt);
            return LoadedRide::Refused;
        }
        // Pos is zero since it will be read from nbt.
        let Some(root) = load_entity_from_nbt(entity_nbt, Vector3::default(), self) else {
            return LoadedRide::Refused;
        };
        self.add_ride_entity(root)
    }

    fn add_ride_entity(self: &Arc<Self>, entity: Arc<dyn EntityBase>) -> LoadedRide {
        match entity.get_mob() {
            Some(mob) => mob.mob_init_data_tracker(),
            None => entity.init_data_tracker(),
        }
        // NeoForge fires `EntityJoinLevelEvent` with `loadedFromDisk` false for `addWithUUID`.
        if self.spawn_cancelled(entity.as_ref(), false) {
            return LoadedRide::Refused;
        }
        // The player data hold the items until `finish_ride_join`.
        entity.close_container();
        if !self.add_restored_entity(&entity) {
            return LoadedRide::InWorld;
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
            let refused = match self.add_ride_entity(passenger.clone()) {
                LoadedRide::Joined(_) => continue,
                LoadedRide::Refused => true,
                LoadedRide::InWorld => false,
            };
            riders().retain(|rider| !Arc::ptr_eq(rider, &passenger));
            if refused {
                let mut nbt = NbtCompound::new();
                passenger.save_nbt(&mut nbt);
                entity.get_entity().keep_unread_passenger(nbt);
            }
        }
        LoadedRide::Joined(entity)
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
            params.block_entity = change.block_entity().map(AsRef::as_ref);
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
    /// Deletes an unloaded chunk and its entities. A load finds them missing at once, and the files
    /// change with the next save: a stack that came out of the chunk is saved in the same moment.
    /// `false` when the chunk is loaded or does not exist.
    pub async fn delete_chunk(&self, pos: Vector2<i32>) -> bool {
        if !self.level.is_chunk_stored(pos).await {
            return false;
        }
        let saves = self.saves();
        saves.between_saves(|| self.level.delete_chunk(pos)).await
    }

    /// Spawns the item entities of `drops`, which a capture held back: for each drop
    /// `ItemSpawnEvent`, then the item entity with the velocity of the drop, which fires
    /// `EntityJoinLevelEvent`. An empty stack spawns nothing.
    pub fn spawn_item_drops(self: &Arc<Self>, drops: Vec<ItemDrop>) {
        self.spawn_item_drops_with_delay(drops, ItemEntity::DEFAULT_PICKUP_DELAY);
    }

    /// [`Self::spawn_item_drops`] with `pickup_delay` for each item entity.
    pub(crate) fn spawn_item_drops_with_delay(
        self: &Arc<Self>,
        drops: Vec<ItemDrop>,
        pickup_delay: u8,
    ) {
        for drop in drops {
            if drop.stack.is_empty() {
                continue;
            }
            let entity = Entity::new(self.clone(), drop.position, &EntityType::ITEM);
            if self.item_spawn_cancelled(&entity, &drop.stack) {
                continue;
            }
            let item_entity =
                ItemEntity::new_with_velocity(entity, drop.stack, drop.velocity, pickup_delay);
            if drop.extended_lifetime {
                item_entity.set_extended_lifetime();
            }
            self.spawn_entity(Arc::new(item_entity));
        }
    }
}
