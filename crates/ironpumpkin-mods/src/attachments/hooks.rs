//! The engine side of attachments: saving, the player clone, the initial syncs and the deferred
//! block entity syncs.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use pumpkin_core::{
    block::entities::BlockEntity,
    entity::{Entity, EntityBase, player::Player},
    plugin::attachments::{
        ATTACHMENT_HOOKS, ATTACHMENTS_NBT_KEY, AttachmentHooks, AttachmentValue, Attachments,
        REPLACED_NBT_KEY, SaveJob, new_cell,
    },
    world::World,
};
use pumpkin_data::item_stack::CLIENT_ATTACHMENT;
use pumpkin_nbt::{
    compound::NbtCompound, nbt_compress::write_gzip_compound_tag_to_bytes, tag::NbtTag,
};
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    CURRENT_MC_DATA_VERSION,
    attachments::{CHUNK_ATTACHMENT_CODEC, ChunkAttachmentCodec},
    chunk::ChunkData,
    data::safe_file::{keep_unreadable, read_gzip_or_old, try_exists_with_old, write_replacing},
};

use super::{
    AttachmentHolder, SYNC_ATTACHMENTS_CHANNEL, sync,
    types::{ErasedType, ReadEntries, TYPES, Types, log_replaced},
};

struct Hooks;

static HOOKS: Hooks = Hooks;

/// Installs the engine hooks. Called once, at the freeze, when a mod registered a type.
pub(super) fn install() {
    let _ = ATTACHMENT_HOOKS.set(&HOOKS);
    let _ = CHUNK_ATTACHMENT_CODEC.set(&HOOKS);
    // An item carries saved holder data to a client: only the entries of a type with a
    // serializer go with it.
    let _ = CLIENT_ATTACHMENT.set(|name| {
        types()
            .and_then(|types| types.by_name(name))
            .is_some_and(ErasedType::has_serializer)
    });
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
    store_read(slot, holder, types, types.read_map(holder, nbt));
}

fn store_read(
    slot: &Attachments,
    holder: &AttachmentHolder<'_>,
    types: &Types,
    read: ReadEntries<'_>,
) {
    store(slot, holder, types, read.values);
    if read.unread.is_empty() {
        return;
    }
    let mut replaced = Vec::new();
    {
        let mut guard = slot.lock();
        let map = guard.get_or_insert_with(Box::default);
        for (name, tag, unreadable) in read.unread {
            map.unread.keep(name, tag.clone());
            // A value that is there, of an `EntityConstructing` handler for example, replaces
            // a saved entry that does not read.
            if unreadable.is_some_and(|index| map.contains(index)) && map.replace_unread(name) {
                replaced.push(name);
            }
        }
    }
    for name in replaced {
        log_replaced(name, holder);
    }
}

fn store(
    slot: &Attachments,
    holder: &AttachmentHolder<'_>,
    types: &Types,
    values: Vec<(u32, AttachmentValue)>,
) {
    if values.is_empty() {
        return;
    }
    let mut replaced = Vec::new();
    {
        let mut guard = slot.lock();
        let map = guard.get_or_insert_with(Box::default);
        for (index, value) in values {
            if let Some(entry) = types.get(index)
                && map.replace_unread(entry.name())
            {
                replaced.push(entry);
            }
            map.insert(index, new_cell(value));
        }
    }
    for entry in replaced {
        log_replaced(entry.name(), holder);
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
    sync::with_initial(holder, slot, types, to, |payload| {
        if let Some(payload) = payload {
            sync::send(to, payload);
        }
    });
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
                &AttachmentHolder::BlockEntity(block_entity.as_ref()),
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
        if let Some(replaced) = root.get(REPLACED_NBT_KEY) {
            world.attachments.level.keep_replaced(replaced);
        }
        match root.get_compound("data") {
            Some(data) => read_into(
                &world.attachments.level,
                &AttachmentHolder::Level(world),
                data,
            ),
            None => keep_unreadable(&path, &"it has no data compound"),
        }
    }

    fn save_level(&self, world: &World) -> Option<SaveJob> {
        let path = level_file(world);
        let data = world
            .attachments
            .level
            .saved(write_slot(&world.attachments.level));
        let replaced = world.attachments.level.saved_replaced();
        // `LevelAttachmentsSavedData` is always dirty; a level that never had a saved
        // attachment writes no file.
        if data.is_none() && replaced.is_none() && matches!(try_exists_with_old(&path), Ok(false)) {
            return None;
        }
        let mut root = NbtCompound::new();
        root.put(
            "data",
            data.unwrap_or_else(|| NbtTag::Compound(NbtCompound::new())),
        );
        if let Some(replaced) = replaced {
            root.put(REPLACED_NBT_KEY, replaced);
        }
        root.put_int("DataVersion", CURRENT_MC_DATA_VERSION);
        let write = move |path: &Path| -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let bytes = write_gzip_compound_tag_to_bytes(root).map_err(std::io::Error::other)?;
            write_replacing(path, &bytes)
        };
        Some(Box::new(move || {
            write(&path).map_err(|err| format!("{}: {err}", path.display()))
        }))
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
        let cells = old.take_cells();
        // The saved entries go to the new player before the copy handlers run, so a removal by
        // one of them holds.
        if !old.is_bare() {
            entity.attachments.replace(Some(old));
        }
        let kept = |entry: &dyn ErasedType| !was_death || entry.copy_on_death();
        let copies = types.copy_map(&cells, &AttachmentHolder::Entity(entity), kept);
        store(
            &entity.attachments,
            &AttachmentHolder::Entity(entity),
            types,
            copies,
        );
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
        let replaced = to.attachments.lock().as_mut().map_or_else(Vec::new, |map| {
            types.forget_not_copied(&mut map.unread);
            types.replace_under_values(map)
        });
        for name in replaced {
            log_replaced(name, &AttachmentHolder::Entity(to));
        }
        let copies = types.copy_map(
            &from.attachments.cells(),
            &AttachmentHolder::Entity(to),
            |entry| entry.copy_on_death(),
        );
        store(
            &to.attachments,
            &AttachmentHolder::Entity(to),
            types,
            copies,
        );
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

    fn sync_entity(
        &self,
        entity: &Entity,
        player: &Arc<Player>,
        queue: &mut dyn FnMut(Option<CCustomPayload<'_>>),
    ) {
        let holder = AttachmentHolder::Entity(entity);
        match types() {
            Some(types) => {
                sync::with_initial(&holder, &entity.attachments, types, player, |payload| {
                    queue(payload.map(|data| CCustomPayload::new(SYNC_ATTACHMENTS_CHANNEL, data)));
                });
            }
            None => queue(None),
        }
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
