//! The engine side of attachments: saving, the player clone, the initial syncs and the deferred
//! block entity syncs.

use std::{path::PathBuf, sync::Arc};

use pumpkin_core::{
    block::entities::BlockEntity,
    entity::{Entity, EntityBase, player::Player},
    plugin::attachments::{
        ATTACHMENT_HOOKS, ATTACHMENTS_NBT_KEY, AttachmentHooks, AttachmentValue, Attachments,
        new_cell,
    },
    world::World,
};
use pumpkin_nbt::{
    compound::NbtCompound, nbt_compress::write_gzip_compound_tag_to_bytes, tag::NbtTag,
};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    CURRENT_MC_DATA_VERSION,
    attachments::{CHUNK_ATTACHMENT_CODEC, ChunkAttachmentCodec},
    chunk::ChunkData,
    data::safe_file::{keep_unreadable, read_gzip_or_old, try_exists_with_old, write_replacing},
};
use tracing::error;

use super::{
    AttachmentHolder, sync,
    types::{ErasedType, ReadEntries, TYPES, Types},
};

struct Hooks;

static HOOKS: Hooks = Hooks;

/// Installs the engine hooks. Called once, at the freeze, when a mod registered a type.
pub(super) fn install() {
    let _ = ATTACHMENT_HOOKS.set(&HOOKS);
    let _ = CHUNK_ATTACHMENT_CODEC.set(&HOOKS);
}

fn types() -> Option<&'static Types> {
    TYPES.get()
}

/// Writes the attachments of `slot`, `None` when nothing is saved.
fn write_slot(slot: &Attachments) -> Option<NbtCompound> {
    types()?.write_map(&slot.cells())
}

/// Reads `nbt` into `slot`. The reads run with the lock released, so a serializer can read the
/// holder.
fn read_into(slot: &Attachments, holder: &AttachmentHolder<'_>, nbt: &NbtCompound) {
    let Some(types) = types() else {
        return;
    };
    store_read(slot, types, types.read_map(holder, nbt));
}

fn store_read(slot: &Attachments, types: &Types, read: ReadEntries<'_>) {
    store(slot, types, read.values);
    if read.unread.is_empty() {
        return;
    }
    let mut guard = slot.lock();
    let map = guard.get_or_insert_with(Box::default);
    for (name, tag, unreadable) in read.unread {
        // A value from before the load, of an `EntityConstructing` handler for example, must not
        // be saved over a saved entry that does not read.
        if let Some(index) = unreadable {
            map.remove(index);
        }
        map.unread.keep(name, tag.clone());
    }
}

fn store(slot: &Attachments, types: &Types, values: Vec<(u32, AttachmentValue)>) {
    if values.is_empty() {
        return;
    }
    let mut guard = slot.lock();
    let map = guard.get_or_insert_with(Box::default);
    for (index, value) in values {
        if let Some(entry) = types.get(index) {
            map.unread.remove(entry.name());
        }
        map.insert(index, new_cell(value));
    }
}

/// `LevelAttachmentsSavedData`: `data/neoforge/data_attachments.dat` in the dimension folder.
fn level_file(world: &World) -> PathBuf {
    world
        .level
        .level_folder
        .dim_folder
        .join("data")
        .join("neoforge")
        .join("data_attachments.dat")
}

fn initial_sync(holder: &AttachmentHolder<'_>, slot: &Attachments, to: &Player) {
    let Some(types) = types() else {
        return;
    };
    sync::send_initial(holder, slot, types, to);
}

impl AttachmentHooks for Hooks {
    fn write_entity(&self, entity: &Entity, nbt: &mut NbtCompound) {
        if let Some(attachments) = write_slot(&entity.attachments) {
            nbt.put_compound(ATTACHMENTS_NBT_KEY, attachments);
        }
    }

    fn read_entity(&self, entity: &Entity, nbt: &NbtCompound) {
        if let Some(attachments) = nbt.get_compound(ATTACHMENTS_NBT_KEY) {
            read_into(
                &entity.attachments,
                &AttachmentHolder::Entity(entity),
                attachments,
            );
        }
    }

    fn write_block_entity(
        &self,
        world: &World,
        block_entity: &Arc<dyn BlockEntity>,
        nbt: &mut NbtCompound,
    ) {
        if let Some(slot) = world.attachments.block_entity(block_entity)
            && let Some(attachments) = write_slot(&slot)
        {
            nbt.put_compound(ATTACHMENTS_NBT_KEY, attachments);
        }
    }

    fn read_block_entity(
        &self,
        world: &World,
        block_entity: &Arc<dyn BlockEntity>,
        nbt: &NbtCompound,
    ) {
        let (Some(types), Some(attachments)) = (types(), nbt.get_compound(ATTACHMENTS_NBT_KEY))
        else {
            return;
        };
        let read = types.read_map(
            &AttachmentHolder::BlockEntity(block_entity.as_ref()),
            attachments,
        );
        if !read.values.is_empty() || !read.unread.is_empty() {
            store_read(
                &world.attachments.block_entity_or_insert(block_entity),
                types,
                read,
            );
        }
    }

    fn readable_block_entity(
        &self,
        block_entity: &dyn BlockEntity,
        attachments: &NbtCompound,
    ) -> Option<NbtCompound> {
        types()?.readable(&AttachmentHolder::BlockEntity(block_entity), attachments)
    }

    fn load_level(&self, world: &World) {
        let path = level_file(world);
        // A file that does not read is logged and copied there.
        let Ok(Some(root)) = read_gzip_or_old(&path) else {
            return;
        };
        match root.get_compound("data") {
            Some(data) => read_into(
                &world.attachments.level,
                &AttachmentHolder::Level(world),
                data,
            ),
            None => keep_unreadable(&path, &"it has no data compound"),
        }
    }

    fn save_level(&self, world: &World) {
        let path = level_file(world);
        let data = world
            .attachments
            .level
            .saved(write_slot(&world.attachments.level));
        // `LevelAttachmentsSavedData` is always dirty; a level that never had a saved
        // attachment writes no file.
        if data.is_none() && matches!(try_exists_with_old(&path), Ok(false)) {
            return;
        }
        let mut root = NbtCompound::new();
        root.put(
            "data",
            data.unwrap_or_else(|| NbtTag::Compound(NbtCompound::new())),
        );
        root.put_int("DataVersion", CURRENT_MC_DATA_VERSION);
        let write = || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let bytes = write_gzip_compound_tag_to_bytes(root).map_err(std::io::Error::other)?;
            write_replacing(&path, &bytes)
        };
        if let Err(err) = write() {
            error!("Failed to save {}: {err}", path.display());
        }
    }

    fn clone_player(&self, player: &Player, was_death: bool, keep_dropped: bool) -> Attachments {
        let Some(types) = types() else {
            return Attachments::default();
        };
        let entity = player.get_entity();
        // Pumpkin keeps the player, so the old attachments leave the holder first and the copy
        // handlers see the new player as `NeoForge` shows them the fresh `ServerPlayer`.
        let Some(mut old) = entity.attachments.take() else {
            return Attachments::default();
        };
        if was_death {
            types.forget_not_copied(&mut old.unread);
        }
        // Before the copy handlers run, so a removal by one of them holds.
        entity
            .attachments
            .keep_unread(std::mem::take(&mut old.unread));
        let cells = old.cells();
        let kept = |entry: &dyn ErasedType| !was_death || entry.copy_on_death();
        let copies = types.copy_map(&cells, &AttachmentHolder::Entity(entity), kept);
        store(&entity.attachments, types, copies);
        if !keep_dropped || !was_death {
            return Attachments::default();
        }
        // A type that the copy skips, or that has no serializer, is gone from the new player.
        Attachments::from_cells(
            cells
                .into_iter()
                .filter(|(index, _)| {
                    types
                        .get(*index)
                        .is_none_or(|entry| !(entry.has_serializer() && kept(entry)))
                })
                .collect(),
        )
    }

    fn copy_on_conversion(&self, from: &Entity, to: &Entity) {
        let Some(types) = types() else {
            return;
        };
        if let Some(map) = to.attachments.lock().as_mut() {
            types.forget_not_copied(&mut map.unread);
        }
        let copies = types.copy_map(
            &from.attachments.cells(),
            &AttachmentHolder::Entity(to),
            |entry| entry.copy_on_death(),
        );
        store(&to.attachments, types, copies);
    }

    fn sync_player(&self, player: &Arc<Player>) {
        let entity = player.get_entity();
        initial_sync(
            &AttachmentHolder::Entity(entity),
            &entity.attachments,
            player,
        );
    }

    fn sync_level(&self, world: &World, player: &Arc<Player>) {
        initial_sync(
            &AttachmentHolder::Level(world),
            &world.attachments.level,
            player,
        );
    }

    fn sync_entity(&self, entity: &Entity, player: &Arc<Player>) {
        initial_sync(
            &AttachmentHolder::Entity(entity),
            &entity.attachments,
            player,
        );
    }

    fn sync_chunks(&self, world: &World, chunks: &[Vector2<i32>], player: &Arc<Player>) {
        if !sync::has_channel(player) {
            return;
        }
        for chunk_pos in chunks {
            if let Some(chunk) = world.level.read_chunk_sync(chunk_pos, Arc::clone) {
                sync_chunk(world, &chunk, player);
            }
        }
    }

    fn flush_block_entities(&self, world: &World) {
        let pending = world.attachments.take_block_entity_sync();
        if pending.is_empty() {
            return;
        }
        let Some(types) = types() else {
            return;
        };
        for (pos, index) in pending {
            let chunk_pos = pos.chunk_position();
            let Some(block_entity) = world
                .block_entities
                .get(&chunk_pos)
                .and_then(|entities| entities.get(&pos).cloned())
            else {
                continue;
            };
            let (Some(entry), Some(slot)) = (
                types.get(index),
                world.attachments.block_entity(&block_entity),
            ) else {
                continue;
            };
            let players = sync::chunk_recipients(world, chunk_pos);
            sync::sync_update(
                &AttachmentHolder::BlockEntity(block_entity.as_ref()),
                &slot,
                entry,
                &players,
            );
        }
    }
}

impl ChunkAttachmentCodec for Hooks {
    fn write(&self, chunk: &ChunkData) -> Option<NbtCompound> {
        write_slot(&chunk.attachments)
    }

    fn read(&self, chunk: &ChunkData, nbt: &NbtCompound) {
        read_into(&chunk.attachments, &AttachmentHolder::Chunk(chunk), nbt);
    }
}

/// `AttachmentSync.onChunkSent`: the chunk, then each block entity of the chunk.
fn sync_chunk(world: &World, chunk: &ChunkData, player: &Arc<Player>) {
    initial_sync(&AttachmentHolder::Chunk(chunk), &chunk.attachments, player);
    let chunk_pos = Vector2::new(chunk.x, chunk.z);
    wake_block_entities_with_attachments(world, chunk);
    for (pos, slot) in world.attachments.block_entities_in(&chunk_pos) {
        let block_entity = world
            .block_entities
            .get(&chunk_pos)
            .and_then(|entities| entities.get(&pos).cloned());
        if let Some(block_entity) = block_entity
            && world
                .attachments
                .block_entity(&block_entity)
                .is_some_and(|live| Arc::ptr_eq(&live, &slot))
        {
            initial_sync(
                &AttachmentHolder::BlockEntity(block_entity.as_ref()),
                &slot,
                player,
            );
        }
    }
}

/// Wakes the block entities that sleep in the chunk data with saved attachments, so their
/// synced values reach the client as every block entity of a `LevelChunk` does on `NeoForge`.
/// Pumpkin wakes a block entity on first use; the other sleeping entries cost one key lookup.
fn wake_block_entities_with_attachments(world: &World, chunk: &ChunkData) {
    let sleeping: Vec<_> = chunk
        .pending_block_entities
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(_, nbt)| nbt.get_compound(ATTACHMENTS_NBT_KEY).is_some())
        .map(|(pos, _)| *pos)
        .collect();
    let chunk_pos = Vector2::new(chunk.x, chunk.z);
    for pos in sleeping {
        let live = world
            .block_entities
            .get(&chunk_pos)
            .is_some_and(|entities| entities.contains_key(&pos));
        if !live {
            let _ = world.get_block_entity(&pos);
        }
    }
}
