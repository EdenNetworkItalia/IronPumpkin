//! The seam through which the engine reaches the data attachments of native mods
//! (`ironpumpkin_mods::attachments`).
//!
//! The engine calls these functions where `NeoForge` patches vanilla: entity, block entity and
//! level saving, the player clone on respawn, and the initial sync of an entity, a chunk, a
//! player and a level. `ironpumpkin-mods` installs the hooks only when a mod registers an
//! attachment type. Without them, a holder keeps its saved attachments and saves them again,
//! and every other function does nothing.

use std::{
    hash::BuildHasherDefault,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
};

use dashmap::DashMap;
use pumpkin_data::dynamic::ContentTables;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_util::{
    identifier::Identifier,
    math::{position::BlockPos, vector2::Vector2},
};
use pumpkin_world::attachments::report_kept;
pub use pumpkin_world::attachments::{
    ATTACHMENTS_NBT_KEY, AttachmentCell, AttachmentMap, AttachmentValue, Attachments,
    REPLACED_NBT_KEY, UnreadAttachments, new_cell,
};
use rustc_hash::{FxHashMap, FxHasher};

pub use crate::world::snapshot::SaveJob;

use crate::{block::entities::BlockEntity, entity::Entity, entity::player::Player, world::World};

/// The attachment host of `ironpumpkin-mods`.
///
/// The writes and the copies run inside the snapshot of a save, on the thread of the tick. A save, a
/// world unload or a leave that they wait for never starts, so `Server::save_all` and
/// `Server::unload_world` return an error there.
pub trait AttachmentHooks: Send + Sync {
    /// Writes the attachments of `entity` into its NBT.
    ///
    /// `NeoForge`: `Entity#saveWithoutId`, the `neoforge:attachments` child.
    fn write_entity(&self, entity: &Entity, nbt: &mut NbtCompound);
    /// Reads the attachments of `entity` from its NBT.
    ///
    /// `NeoForge`: `Entity#load`.
    fn read_entity(&self, entity: &Entity, nbt: &NbtCompound);
    /// Writes the attachments of `block_entity` into its NBT.
    ///
    /// `NeoForge`: `BlockEntity#saveAdditional`.
    fn write_block_entity(
        &self,
        world: &World,
        block_entity: &Arc<dyn BlockEntity>,
        nbt: &mut NbtCompound,
    );
    /// Reads the attachments of `block_entity` from its NBT.
    ///
    /// `NeoForge`: `BlockEntity#loadAdditional`.
    fn read_block_entity(
        &self,
        world: &World,
        block_entity: &Arc<dyn BlockEntity>,
        nbt: &NbtCompound,
    );
    /// The entries of the saved `attachments` of `block_entity` that its types read, for the
    /// update tag of a block entity that sleeps in the chunk data.
    fn readable_block_entity(
        &self,
        block_entity: &dyn BlockEntity,
        attachments: &NbtCompound,
    ) -> Option<NbtCompound>;
    /// Reads the saved attachments of `world`.
    ///
    /// `NeoForge`: `LevelAttachmentsSavedData.init`.
    fn load_level(&self, world: &World);
    /// Copies the attachments of `world` for their write. `None` when there is nothing to write.
    ///
    /// `NeoForge`: the save of `LevelAttachmentsSavedData`.
    fn save_level(&self, world: &World) -> Option<SaveJob>;
    /// Applies the copy rules of `PlayerEvent.Clone` to `player`, which is both the original
    /// and the new player in Pumpkin. With `keep_dropped`, returns a slot that holds the
    /// attachments that a death dropped from the old player, so a handler of the event can still
    /// read them. The slot is empty without a death and without `keep_dropped`.
    ///
    /// `NeoForge`: `AttachmentInternals.onPlayerClone`.
    fn clone_player(&self, player: &Player, was_death: bool, keep_dropped: bool) -> Attachments;
    /// Copies the copy-on-death attachments of a converted mob to the mob it became.
    ///
    /// `NeoForge`: `AttachmentInternals.onLivingConvert`.
    fn copy_on_conversion(&self, from: &Entity, to: &Entity);
    /// Sends the synced attachments of `player` to its own client.
    ///
    /// `NeoForge`: `AttachmentSync.syncInitialPlayerAttachments`.
    fn sync_player(&self, player: &Arc<Player>);
    /// Sends the synced attachments of `world` to `player`.
    ///
    /// `NeoForge`: `AttachmentSync.syncInitialLevelAttachments`.
    fn sync_level(&self, world: &World, player: &Arc<Player>);
    /// Gives `queue` the payload with the synced attachments of `entity` for `player`, which starts
    /// to track it, or `None` without one. Calls `queue` once, before a later change of an
    /// attachment can send its own payload: `queue` puts the payload into the pairing bundle.
    ///
    /// `NeoForge`: `AttachmentSync.syncInitialEntityAttachments`.
    fn sync_entity(
        &self,
        entity: &Entity,
        player: &Arc<Player>,
        queue: &mut dyn FnMut(Option<CCustomPayload<'_>>),
    );
    /// Sends the synced attachments of each chunk of `chunks` and of its block entities to
    /// `player`, which got the chunks.
    ///
    /// `NeoForge`: `AttachmentSync.onChunkSent`.
    fn sync_chunks(&self, world: &World, chunks: &[Vector2<i32>], player: &Arc<Player>);
    /// Sends the block entity attachment changes that wait for the end of the tick.
    ///
    /// `NeoForge`: `AttachmentSync.syncBlockEntityUpdates` from `ChunkHolder#broadcastChanges`.
    fn flush_block_entities(&self, world: &World);
}

/// Set once by `ironpumpkin-mods` at the freeze of the attachment types, when a mod registered
/// one.
pub static ATTACHMENT_HOOKS: OnceLock<&'static dyn AttachmentHooks> = OnceLock::new();

/// The names of the attachment types with a sync handler, in the order of their ids in
/// `neoforge:synced_attachment_types`. Set once by `ironpumpkin-mods` at the freeze.
pub static SYNCED_ATTACHMENT_TYPES: OnceLock<Vec<Identifier>> = OnceLock::new();

/// The registry snapshot of `neoforge:synced_attachment_types`, empty without mod types. The
/// content tables do not hold attachment types: the argument fits the snapshot table of the
/// registry sync.
#[must_use]
pub fn synced_types_snapshot(_tables: &ContentTables) -> Vec<(i32, Identifier)> {
    SYNCED_ATTACHMENT_TYPES
        .get()
        .map_or_else(Vec::new, |types| (0..).zip(types.iter().cloned()).collect())
}

/// The attachments of a world that do not live on an engine type: the level itself and its
/// block entities.
#[derive(Default)]
pub struct WorldAttachments {
    /// The attachments of the level.
    pub level: Attachments,
    /// The attachments of the block entities, by chunk, so an unloaded chunk drops its block
    /// entities in one step.
    block_entities: DashMap<Vector2<i32>, FxHashMap<BlockPos, BlockEntitySlot>>,
    /// The block entity attachment types to sync at the end of the tick.
    pending_block_entity_sync: Mutex<PendingSyncs>,
}

/// The queued block entity syncs, once each, in the order of their first change.
type PendingSyncs = indexmap::IndexSet<(BlockPos, u32), BuildHasherDefault<FxHasher>>;

#[derive(Clone)]
struct BlockEntitySlot {
    block_entity: Weak<dyn BlockEntity>,
    attachments: Arc<Attachments>,
    /// The entries of the saved `components` that the block entity does not write itself.
    components: NbtCompound,
}

impl WorldAttachments {
    /// The attachment slot of `block_entity`, `None` when it has none. A slot of another block
    /// entity at the same position does not count.
    #[must_use]
    pub fn block_entity(&self, block_entity: &Arc<dyn BlockEntity>) -> Option<Arc<Attachments>> {
        self.slot(block_entity).map(|slot| slot.attachments)
    }

    fn slot(&self, block_entity: &Arc<dyn BlockEntity>) -> Option<BlockEntitySlot> {
        let pos = block_entity.get_position();
        let chunk = self.block_entities.get(&pos.chunk_position())?;
        let slot = chunk.get(&pos)?;
        Weak::ptr_eq(&slot.block_entity, &Arc::downgrade(block_entity)).then(|| slot.clone())
    }

    /// Replaces the `components` entries that `block_entity` keeps.
    fn keep_components(&self, block_entity: &Arc<dyn BlockEntity>, components: NbtCompound) {
        if components.is_empty() && self.slot(block_entity).is_none() {
            return;
        }
        self.block_entity_or_insert(block_entity);
        let pos = block_entity.get_position();
        if let Some(mut chunk) = self.block_entities.get_mut(&pos.chunk_position())
            && let Some(slot) = chunk.get_mut(&pos)
        {
            slot.components = components;
        }
    }

    /// The attachment slot of `block_entity`, created when it has none. The slot of another
    /// block entity at the same position is dropped.
    pub fn block_entity_or_insert(&self, block_entity: &Arc<dyn BlockEntity>) -> Arc<Attachments> {
        let pos = block_entity.get_position();
        let weak = Arc::downgrade(block_entity);
        let mut chunk = self.block_entities.entry(pos.chunk_position()).or_default();
        let slot = chunk.entry(pos).or_insert_with(|| BlockEntitySlot {
            block_entity: weak.clone(),
            attachments: Arc::default(),
            components: NbtCompound::new(),
        });
        if !Weak::ptr_eq(&slot.block_entity, &weak) {
            *slot = BlockEntitySlot {
                block_entity: weak,
                attachments: Arc::default(),
                components: NbtCompound::new(),
            };
        }
        slot.attachments.clone()
    }

    /// The positions and attachment slots of the live block entities of `chunk_pos` that have
    /// a slot.
    #[must_use]
    pub fn block_entities_in(&self, chunk_pos: &Vector2<i32>) -> Vec<(BlockPos, Arc<Attachments>)> {
        self.block_entities
            .get(chunk_pos)
            .map_or_else(Vec::new, |chunk| {
                chunk
                    .iter()
                    .filter(|(_, slot)| slot.block_entity.strong_count() > 0)
                    .map(|(pos, slot)| (*pos, slot.attachments.clone()))
                    .collect()
            })
    }

    /// Gives the slot of `from` to `to`, a block entity at the same position: Pumpkin builds a
    /// new block entity where `NeoForge` loads into the one that is there.
    pub fn move_block_entity(&self, from: &Arc<dyn BlockEntity>, to: &Arc<dyn BlockEntity>) {
        let Some(mut slot) = self.slot(from) else {
            return;
        };
        slot.block_entity = Arc::downgrade(to);
        let pos = to.get_position();
        self.block_entities
            .entry(pos.chunk_position())
            .or_default()
            .insert(pos, slot);
    }

    /// Drops the attachments of the block entity at `pos`.
    pub fn remove_block_entity(&self, pos: &BlockPos) {
        let chunk_pos = pos.chunk_position();
        let empty = self
            .block_entities
            .get_mut(&chunk_pos)
            .is_some_and(|mut chunk| {
                chunk.remove(pos);
                chunk.is_empty()
            });
        if empty {
            self.block_entities
                .remove_if(&chunk_pos, |_, chunk| chunk.is_empty());
        }
    }

    /// Drops the attachments of the block entities of an unloaded chunk.
    pub fn unload_chunk(&self, chunk_pos: &Vector2<i32>) {
        self.block_entities.remove(chunk_pos);
    }

    /// Queues the attachment type `index` of the block entity at `pos` for the sync at the end
    /// of the tick.
    pub fn queue_block_entity_sync(&self, pos: BlockPos, index: u32) {
        let mut pending = self
            .pending_block_entity_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        pending.insert((pos, index));
    }

    /// Takes the queued block entity syncs.
    pub fn take_block_entity_sync(&self) -> Vec<(BlockPos, u32)> {
        std::mem::take(
            &mut *self
                .pending_block_entity_sync
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
        .into_iter()
        .collect()
    }
}

fn hooks() -> Option<&'static dyn AttachmentHooks> {
    ATTACHMENT_HOOKS.get().copied()
}

/// The entries of `saved` for the hooks to read, `None` when the holder keeps the value as it
/// is: without hooks, or for a value without entries.
fn readable(saved: &NbtTag) -> Option<&'static dyn AttachmentHooks> {
    hooks().filter(|_| matches!(saved, NbtTag::Compound(entries) if !entries.is_empty()))
}

/// See [`AttachmentHooks::write_entity`]. Also writes what the entity keeps.
pub fn write_entity(entity: &Entity, nbt: &mut NbtCompound) {
    if let Some(hooks) = hooks() {
        hooks.write_entity(entity, nbt);
    }
    entity.attachments.save_kept(nbt);
}

/// See [`AttachmentHooks::read_entity`].
pub fn read_entity(entity: &Entity, nbt: &NbtCompound) {
    // Before the entries: an entry that does not read now does not take the place of an old one.
    if let Some(replaced) = nbt.get(REPLACED_NBT_KEY) {
        entity.attachments.keep_replaced(replaced);
    }
    let Some(saved) = nbt.get(ATTACHMENTS_NBT_KEY) else {
        return;
    };
    if let Some(hooks) = readable(saved) {
        hooks.read_entity(entity, nbt);
    } else {
        entity.attachments.keep_saved(saved);
        report_kept(
            saved,
            hooks().is_some(),
            format_args!("the entity {}", entity.entity_uuid),
        );
    }
}

/// See [`AttachmentHooks::write_block_entity`]. Also writes what the block entity keeps.
pub fn write_block_entity(
    world: &World,
    block_entity: &Arc<dyn BlockEntity>,
    nbt: &mut NbtCompound,
) {
    write_update_tag(world, block_entity, nbt);
    if let Some(slot) = world.attachments.slot(block_entity) {
        slot.attachments.save_kept(nbt);
        write_components(&slot.components, nbt);
    }
}

/// The key of the component `name` as vanilla reads it.
fn component_id(name: &str) -> String {
    crate::server::inactive::full_id(name)
}

fn has_component(components: &NbtCompound, name: &str) -> bool {
    let id = component_id(name);
    components
        .child_tags
        .keys()
        .any(|key| component_id(key) == id)
}

/// Keeps the entries of the saved `components` that `block_entity` does not write itself.
/// Vanilla `BlockEntity` has a `components` map in every type. Here only some types read a part
/// of it.
fn keep_components(world: &World, block_entity: &Arc<dyn BlockEntity>, nbt: &NbtCompound) {
    let Some(saved) = nbt.get_compound("components") else {
        return;
    };
    let mut kept = NbtCompound::new();
    if !saved.is_empty() {
        let mut own = NbtCompound::new();
        block_entity.write_nbt(&mut own);
        let own = own.get_compound("components");
        for (name, value) in &saved.child_tags {
            if !own.is_some_and(|own| has_component(own, name)) {
                kept.put(name, value.clone());
            }
        }
    }
    world.attachments.keep_components(block_entity, kept);
}

/// Adds the kept entries to the `components` that the block entity wrote. Its own entry wins.
fn write_components(kept: &NbtCompound, nbt: &mut NbtCompound) {
    if kept.is_empty() {
        return;
    }
    let mut components = nbt.get_compound("components").cloned().unwrap_or_default();
    for (name, value) in &kept.child_tags {
        if !has_component(&components, name) {
            components.put(name, value.clone());
        }
    }
    nbt.put_compound("components", components);
}

/// The attachments of `block_entity` in its update tag: the values of its types. What the block
/// entity keeps never reaches a client.
pub fn write_update_tag(world: &World, block_entity: &Arc<dyn BlockEntity>, tag: &mut NbtCompound) {
    if let Some(hooks) = hooks() {
        hooks.write_block_entity(world, block_entity, tag);
    }
}

/// See [`AttachmentHooks::readable_block_entity`]. `saved` is the NBT of the block entity.
pub fn saved_for_client(
    block_entity: &dyn BlockEntity,
    saved: &NbtCompound,
) -> Option<NbtCompound> {
    hooks()?.readable_block_entity(block_entity, saved.get_compound(ATTACHMENTS_NBT_KEY)?)
}

/// See [`AttachmentHooks::read_block_entity`]. Also reads what the block entity keeps.
pub fn read_block_entity(world: &World, block_entity: &Arc<dyn BlockEntity>, nbt: &NbtCompound) {
    keep_components(world, block_entity, nbt);
    if let Some(replaced) = nbt.get(REPLACED_NBT_KEY) {
        world
            .attachments
            .block_entity_or_insert(block_entity)
            .keep_replaced(replaced);
    }
    let Some(saved) = nbt.get(ATTACHMENTS_NBT_KEY) else {
        return;
    };
    if let Some(hooks) = readable(saved) {
        hooks.read_block_entity(world, block_entity, nbt);
    } else {
        world
            .attachments
            .block_entity_or_insert(block_entity)
            .keep_saved(saved);
        report_kept(
            saved,
            hooks().is_some(),
            format_args!("the block entity at {:?}", block_entity.get_position()),
        );
    }
}

/// See [`AttachmentHooks::load_level`].
pub fn load_level(world: &World) {
    if let Some(hooks) = hooks() {
        hooks.load_level(world);
    }
}

/// See [`AttachmentHooks::save_level`].
pub fn save_level(world: &World) -> Option<SaveJob> {
    hooks()?.save_level(world)
}

/// See [`AttachmentHooks::clone_player`].
pub fn clone_player(player: &Player, was_death: bool, keep_dropped: bool) -> Attachments {
    hooks().map_or_else(Attachments::default, |hooks| {
        hooks.clone_player(player, was_death, keep_dropped)
    })
}

/// See [`AttachmentHooks::copy_on_conversion`]. The new mob also gets what the old one keeps,
/// and the hooks then drop the unread entries of the types that a conversion does not copy.
pub fn copy_on_conversion(from: &Entity, to: &Entity) {
    from.attachments.copy_kept(&to.attachments);
    if let Some(hooks) = hooks() {
        hooks.copy_on_conversion(from, to);
    }
}

/// See [`AttachmentHooks::sync_player`].
pub fn sync_player(player: &Arc<Player>) {
    if let Some(hooks) = hooks() {
        hooks.sync_player(player);
    }
}

/// See [`AttachmentHooks::sync_level`].
pub fn sync_level(world: &World, player: &Arc<Player>) {
    if let Some(hooks) = hooks() {
        hooks.sync_level(world, player);
    }
}

/// See [`AttachmentHooks::sync_entity`].
pub fn sync_entity(
    entity: &Entity,
    player: &Arc<Player>,
    queue: &mut dyn FnMut(Option<CCustomPayload<'_>>),
) {
    match hooks() {
        Some(hooks) => hooks.sync_entity(entity, player, queue),
        None => queue(None),
    }
}

/// See [`AttachmentHooks::sync_chunks`].
pub fn sync_chunks(world: &World, player: &Player, chunks: &[Vector2<i32>]) {
    let Some(hooks) = hooks() else {
        return;
    };
    if chunks.is_empty() {
        return;
    }
    let Some(player) = world.get_player_by_uuid(player.gameprofile.id) else {
        return;
    };
    hooks.sync_chunks(world, chunks, &player);
}

/// See [`AttachmentHooks::flush_block_entities`].
pub fn flush_block_entities(world: &World) {
    if let Some(hooks) = hooks() {
        hooks.flush_block_entities(world);
    }
}
