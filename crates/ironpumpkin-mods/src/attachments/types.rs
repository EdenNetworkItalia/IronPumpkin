//! The attachment types behind the typed handles: the registry, the NBT form of a holder's
//! attachments and the copy rules.

use std::{
    any::Any,
    collections::BTreeSet,
    sync::{Mutex, OnceLock, PoisonError},
};

use pumpkin_core::{
    entity::player::Player,
    plugin::attachments::{AttachmentCell, AttachmentMap, REPLACED_NBT_KEY, UnreadAttachments},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use rustc_hash::FxHashMap;
use tracing::{error, warn};

use super::{
    AttachmentCopyHandler, AttachmentHolder, AttachmentSerializer, AttachmentSyncHandler,
    AttachmentValue,
    cell::{self, guarded},
};

/// The default value or the default constructor of a type.
pub(super) type DefaultFn<T> = Box<dyn Fn(&AttachmentHolder<'_>) -> T + Send + Sync>;

/// One attachment type with its value type.
pub(super) struct TypedEntry<T> {
    pub(super) index: u32,
    pub(super) name: String,
    pub(super) synced_id: Option<u32>,
    pub(super) copy_on_death: bool,
    pub(super) default: DefaultFn<T>,
    pub(super) serializer: Option<Box<dyn AttachmentSerializer<T>>>,
    pub(super) copy_handler: Option<Box<dyn AttachmentCopyHandler<T>>>,
    pub(super) sync: Option<Box<dyn AttachmentSyncHandler<T>>>,
}

/// An attachment type without its value type, for the steps that visit every attachment of a
/// holder. A panic of a mod callback is an error, as `NeoForge` catches the exception of each
/// attachment.
pub trait ErasedType: Send + Sync {
    fn index(&self) -> u32;
    fn name(&self) -> &str;
    fn synced_id(&self) -> Option<u32>;
    fn copy_on_death(&self) -> bool;
    fn has_serializer(&self) -> bool;
    /// The serialized value, `Ok(None)` when the serializer skips it or the type has none.
    fn write(&self, value: &dyn Any) -> Result<Option<NbtCompound>, String>;
    /// The value read from `nbt`. Only a type with a serializer is read.
    fn read(
        &self,
        holder: &AttachmentHolder<'_>,
        nbt: &NbtCompound,
    ) -> Result<AttachmentValue, String>;
    /// The copy for `holder`, `Ok(None)` when the copy handler drops the value.
    fn copy(
        &self,
        value: &dyn Any,
        holder: &AttachmentHolder<'_>,
    ) -> Result<Option<AttachmentValue>, String>;
    /// Whether the sync handler sends the value of `holder` to `to`. A panic counts as no.
    fn send_to_player(&self, holder: &AttachmentHolder<'_>, to: &Player) -> bool;
    /// Writes the sync bytes of `value`. A type without a sync handler writes nothing.
    fn write_sync(
        &self,
        buf: &mut Vec<u8>,
        value: &dyn Any,
        initial_sync: bool,
    ) -> Result<(), String>;
}

fn wrong_type(name: &str) -> String {
    format!("the value of attachment type {name} has another type")
}

impl<T: Send + Sync + 'static> ErasedType for TypedEntry<T> {
    fn index(&self) -> u32 {
        self.index
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn synced_id(&self) -> Option<u32> {
        self.synced_id
    }

    fn copy_on_death(&self) -> bool {
        self.copy_on_death
    }

    fn has_serializer(&self) -> bool {
        self.serializer.is_some()
    }

    fn write(&self, value: &dyn Any) -> Result<Option<NbtCompound>, String> {
        let Some(serializer) = &self.serializer else {
            return Ok(None);
        };
        let value = value
            .downcast_ref::<T>()
            .ok_or_else(|| wrong_type(&self.name))?;
        let mut nbt = NbtCompound::new();
        Ok(guarded(|| serializer.write(value, &mut nbt))?.then_some(nbt))
    }

    fn read(
        &self,
        holder: &AttachmentHolder<'_>,
        nbt: &NbtCompound,
    ) -> Result<AttachmentValue, String> {
        let serializer = self
            .serializer
            .as_ref()
            .ok_or_else(|| format!("attachment type {} has no serializer", self.name))?;
        Ok(Box::new(guarded(|| serializer.read(holder, nbt))??))
    }

    fn copy(
        &self,
        value: &dyn Any,
        holder: &AttachmentHolder<'_>,
    ) -> Result<Option<AttachmentValue>, String> {
        let value = value
            .downcast_ref::<T>()
            .ok_or_else(|| wrong_type(&self.name))?;
        if let Some(handler) = &self.copy_handler {
            return Ok(guarded(|| handler.copy(value, holder))?
                .map(|copy| Box::new(copy) as AttachmentValue));
        }
        // `AttachmentType.defaultCopyHandler`: a write and a read through the serializer.
        let Some(serializer) = &self.serializer else {
            return Err("Cannot copy non-serializable attachments".to_owned());
        };
        let mut nbt = NbtCompound::new();
        if !guarded(|| serializer.write(value, &mut nbt))? {
            return Ok(None);
        }
        Ok(Some(Box::new(guarded(|| serializer.read(holder, &nbt))??)))
    }

    fn send_to_player(&self, holder: &AttachmentHolder<'_>, to: &Player) -> bool {
        let Some(sync) = &self.sync else {
            return false;
        };
        guarded(|| sync.send_to_player(holder, to)).unwrap_or_else(|message| {
            error!(
                "Failed to check the sync of data attachment {}. Skipping. {message}",
                self.name
            );
            false
        })
    }

    fn write_sync(
        &self,
        buf: &mut Vec<u8>,
        value: &dyn Any,
        initial_sync: bool,
    ) -> Result<(), String> {
        let Some(sync) = &self.sync else {
            return Ok(());
        };
        let value = value
            .downcast_ref::<T>()
            .ok_or_else(|| wrong_type(&self.name))?;
        guarded(|| sync.write(buf, value, initial_sync))
    }
}

/// Whether the log line of `case` is new in this run. A world without one of its mods has the
/// same case in each of its holders.
fn first_time(case: String) -> bool {
    // The cases come from saved data, so their number is bounded.
    const CASES: usize = 1024;
    static LOGGED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    logged.len() < CASES && logged.insert(case)
}

/// Logs, once per type, where the saved entry of the type `name` that did not read is now.
pub(super) fn log_replaced(name: &str, holder: &AttachmentHolder<'_>) {
    if first_time(format!("replaced {name}")) {
        warn!(
            "The saved data attachment {name}, first of {holder:?}, did not read and is now \
             replaced or removed: the saved value stays in {REPLACED_NBT_KEY} of its holder. \
             Others of this type are not logged."
        );
    }
}

/// What [`Types::read_map`] made of the saved entries of a holder.
#[derive(Default)]
pub(super) struct ReadEntries<'a> {
    pub(super) values: Vec<(u32, AttachmentValue)>,
    /// The entries that stay as saved. The index marks an entry of a type that did not read.
    pub(super) unread: Vec<(&'a str, &'a NbtTag, Option<u32>)>,
}

/// The frozen attachment types, by index and by name.
pub(super) struct Types {
    list: Vec<&'static dyn ErasedType>,
    by_name: FxHashMap<String, u32>,
}

impl Types {
    pub(super) fn new(list: Vec<&'static dyn ErasedType>) -> Self {
        let by_name = list
            .iter()
            .map(|entry| (entry.name().to_owned(), entry.index()))
            .collect();
        Self { list, by_name }
    }

    pub(super) fn get(&self, index: u32) -> Option<&'static dyn ErasedType> {
        self.list.get(index as usize).copied()
    }

    pub(super) fn by_name(&self, name: &str) -> Option<&'static dyn ErasedType> {
        self.get(*self.by_name.get(name)?)
    }

    /// The names of the types with a sync handler, in the order of their synced ids.
    pub(super) fn synced_names(&self) -> Vec<Identifier> {
        let mut synced: Vec<_> = self
            .list
            .iter()
            .filter_map(|entry| Some((entry.synced_id()?, entry.name())))
            .collect();
        synced.sort_unstable_by_key(|(id, _)| *id);
        synced
            .into_iter()
            .filter_map(|(_, name)| Identifier::parse(name).ok())
            .collect()
    }

    /// `AttachmentHolder#serializeAttachments`: every attachment with a serializer, by type
    /// name, `None` when nothing is written. A failed write is logged and skipped. Each value
    /// is locked alone, so a serializer can read the other types of the holder.
    pub(super) fn write_map(&self, cells: &[(u32, AttachmentCell)]) -> Option<NbtCompound> {
        let mut out = NbtCompound::new();
        for (index, cell) in cells {
            let Some(entry) = self.get(*index) else {
                continue;
            };
            if !entry.has_serializer() {
                continue;
            }
            let written = entry.write(cell::lock(cell, entry.name()).as_ref());
            match written {
                Ok(Some(nbt)) => out.put_compound(entry.name(), nbt),
                Ok(None) => {}
                Err(message) => error!(
                    "Failed to serialize data attachment {}. Skipping. {message}",
                    entry.name()
                ),
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// `AttachmentHolder#deserializeAttachments`: the values of the known types with a
    /// serializer. `NeoForge` logs and skips an invalid key, an unknown type, a type without a
    /// serializer and a failed read, and reads a value that is not a compound as an empty one.
    /// Here those entries stay as saved. The caller stores the result after the reads, so a
    /// serializer can read the holder.
    pub(super) fn read_map<'a>(
        &self,
        holder: &AttachmentHolder<'_>,
        nbt: &'a NbtCompound,
    ) -> ReadEntries<'a> {
        let mut read = ReadEntries::default();
        for (key, tag) in &nbt.child_tags {
            let Some(entry) = self.by_name(key).filter(|entry| entry.has_serializer()) else {
                if first_time(format!("unknown {key}")) {
                    warn!(
                        "Unknown or non-serializable data attachment {key}, first seen on \
                         {holder:?}: it stays in the save, unused. Others of this type are not \
                         logged."
                    );
                }
                read.unread.push((key, tag, None));
                continue;
            };
            let value = match tag {
                NbtTag::Compound(child) => entry.read(holder, child),
                _ => Err("it is not a compound".to_owned()),
            };
            match value {
                Ok(value) => read.values.push((entry.index(), value)),
                Err(message) => {
                    if first_time(format!("failed {key} {message}")) {
                        error!(
                            "Failed to deserialize data attachment {key}, first of {holder:?}: \
                             it stays in the save, unused. Others that fail the same way are not \
                             logged. {message}"
                        );
                    }
                    read.unread.push((key, tag, Some(entry.index())));
                }
            }
        }
        read
    }

    /// The entries of `nbt` that their type reads, as saved: what `NeoForge` has loaded, and so
    /// puts in an update tag.
    pub(super) fn readable(
        &self,
        holder: &AttachmentHolder<'_>,
        nbt: &NbtCompound,
    ) -> Option<NbtCompound> {
        let mut readable = NbtCompound::new();
        for (key, tag) in &nbt.child_tags {
            if let NbtTag::Compound(child) = tag
                && let Some(entry) = self.by_name(key)
                && entry.read(holder, child).is_ok()
            {
                readable.put(key, tag.clone());
            }
        }
        (!readable.is_empty()).then_some(readable)
    }

    /// Drops the kept entries of the types whose values a death or a conversion does not copy.
    /// The rules of an absent type are not known, so its entry stays.
    pub(super) fn forget_not_copied(&self, unread: &mut UnreadAttachments) {
        for entry in &self.list {
            if entry.has_serializer() && !entry.copy_on_death() {
                unread.remove(entry.name());
            }
        }
    }

    /// Replaces the unread entries that a value of their type on the holder would be saved
    /// over, and returns their names.
    pub(super) fn replace_under_values(&self, map: &mut AttachmentMap) -> Vec<&'static str> {
        let mut replaced = Vec::new();
        for entry in &self.list {
            if entry.has_serializer()
                && map.contains(entry.index())
                && map.replace_unread(entry.name())
            {
                replaced.push(entry.name());
            }
        }
        replaced
    }

    /// `AttachmentInternals.copyAttachments`: the copies of the attachments of `from` with a
    /// serializer that `filter` accepts, for `to`. A copy handler that returns `None` drops the
    /// value, and a failed copy is logged and dropped.
    pub(super) fn copy_map(
        &self,
        from: &[(u32, AttachmentCell)],
        to: &AttachmentHolder<'_>,
        filter: impl Fn(&dyn ErasedType) -> bool,
    ) -> Vec<(u32, AttachmentValue)> {
        let mut copies = Vec::new();
        for (index, cell) in from {
            let Some(entry) = self.get(*index) else {
                continue;
            };
            if !entry.has_serializer() || !filter(entry) {
                continue;
            }
            let copied = entry.copy(cell::lock(cell, entry.name()).as_ref(), to);
            match copied {
                Ok(Some(copy)) => copies.push((*index, copy)),
                Ok(None) => {}
                Err(message) => error!(
                    "Failed to copy data attachment {}. Dropping it. {message}",
                    entry.name()
                ),
            }
        }
        copies
    }
}

/// The registrations before the freeze.
#[derive(Default)]
pub(super) struct Pending {
    pub(super) types: Vec<&'static dyn ErasedType>,
    pub(super) synced: u32,
    pub(super) error: Option<String>,
    pub(super) frozen: bool,
}

pub(super) static PENDING: Mutex<Pending> = Mutex::new(Pending {
    types: Vec::new(),
    synced: 0,
    error: None,
    frozen: false,
});

/// Set at the freeze when a mod registered a type.
pub(super) static TYPES: OnceLock<Types> = OnceLock::new();

pub(super) fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}
