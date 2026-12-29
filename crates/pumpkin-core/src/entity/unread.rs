//! Saved data of effects, attributes and passengers whose type this server does not have, for
//! example because their mod is absent. It is inactive: only `EntityBase::save_nbt` writes it.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::sync::{Mutex, MutexGuard, PoisonError};

use pumpkin_data::attributes::Attributes;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag, unread::Unread};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::block::state_nbt::{
    palette_entry_name, read_palette_entry, unregistered_block_name,
};
use tracing::warn;

use super::{Entity, attributes::AttributeInstance, living::LivingEntity};

const EFFECTS: &str = "active_effects";
const ATTRIBUTES: &str = "attributes";

/// The saved list entries of a living entity that this server does not read.
#[derive(Default)]
pub struct UnreadLivingData {
    effects: Unread<Vec<NbtTag>>,
    attributes: Unread<Vec<NbtTag>>,
}

/// Warns once per `kind` and `id` that saved data stays inactive in the save of `holder`.
pub fn warn_kept(kind: &str, id: &str, holder: impl Display) {
    static REPORTED: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());
    let first = REPORTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert((kind.to_owned(), id.to_owned()));
    if first {
        warn!(
            "[ironpumpkin] {kind} \"{id}\" is not known to this server: it stays in the save of {holder}, inactive. Other cases are not logged"
        );
    }
}

/// The saved block state of an entity that says more than the state the entity acts with: its
/// block is not registered, or it has a property that this server does not know. A save writes it
/// back until the block of the entity changes.
#[derive(Default)]
pub struct KeptBlockState(Mutex<Option<NbtTag>>);

impl KeptBlockState {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Keeps the saved block state `key` if no live state holds all of it, and forgets the one
    /// before. Call it after the live state is set from `nbt`.
    pub fn keep(&self, entity: &Entity, nbt: &NbtCompound, key: &str) {
        let kept = nbt.get(key).filter(|tag| !read_palette_entry(tag).1);
        if let Some(tag) = kept {
            let (kind, name) = unregistered_block_name(tag).map_or_else(
                || ("saved state of block", palette_entry_name(tag)),
                |name| ("block", Some(name)),
            );
            warn_kept(kind, name.unwrap_or_default(), holder(entity));
        }
        *self.lock() = kept.cloned();
    }

    pub fn forget(&self) {
        *self.lock() = None;
    }

    #[must_use]
    pub fn is_kept(&self) -> bool {
        self.lock().is_some()
    }

    /// Puts the kept state in place of the live one that the caller wrote to `key`.
    pub fn write_over(&self, nbt: &mut NbtCompound, key: &str) {
        if let Some(tag) = self.lock().clone() {
            nbt.put(key, tag);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<NbtTag>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn entry_id(entry: &NbtTag) -> Option<&str> {
    entry.extract_compound()?.get_string("id")
}

/// The place of `entity` for a log line.
fn holder(entity: &Entity) -> String {
    format!(
        "{} {} at {:?}",
        entity.entity_type.resource_name,
        entity.entity_uuid,
        entity.pos.load()
    )
}

/// Adds the entries of `unread` to the list `key`, except those with an id that is in the list.
fn write_list(unread: &Unread<Vec<NbtTag>>, key: &str, nbt: &mut NbtCompound) {
    if unread.is_empty() {
        return;
    }
    let mut kept = Vec::new();
    unread.write_into(&mut kept);
    let mut list = nbt.get_list(key).unwrap_or_default().to_vec();
    kept.retain(|entry| {
        entry_id(entry).is_none_or(|id| !list.iter().any(|typed| entry_id(typed) == Some(id)))
    });
    list.extend(kept);
    nbt.put_list(key, list);
}

/// The entries of the saved list `key` that `is_read` does not take.
fn unread_entries(
    entity: &Entity,
    nbt: &NbtCompound,
    key: &str,
    kind: &str,
    is_read: impl Fn(&str) -> bool,
) -> Unread<Vec<NbtTag>> {
    let mut unread = Unread::<Vec<NbtTag>>::default();
    for entry in nbt.get_list(key).unwrap_or_default() {
        let id = entry_id(entry);
        if !id.is_some_and(&is_read) {
            warn_kept(kind, id.unwrap_or_default(), holder(entity));
            unread.keep(entry.clone());
        }
    }
    unread
}

impl LivingEntity {
    fn unread(&self) -> MutexGuard<'_, UnreadLivingData> {
        self.unread.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn read_unread_effects(&self, nbt: &NbtCompound, is_read: impl Fn(&str) -> bool) {
        let effects = unread_entries(&self.entity, nbt, EFFECTS, "mob effect", is_read);
        self.unread().effects = effects;
    }

    pub(super) fn read_unread_attributes(&self, nbt: &NbtCompound, is_read: impl Fn(&str) -> bool) {
        let attributes = unread_entries(&self.entity, nbt, ATTRIBUTES, "attribute", is_read);
        self.unread().attributes = attributes;
    }

    /// A new instance of `attribute`, with its inactive saved entry if there is one. The entry
    /// stays: a save writes the instance in its place.
    pub(super) fn new_attribute_instance(
        &self,
        attribute: &Attributes,
        base: f64,
    ) -> AttributeInstance {
        let mut instance = AttributeInstance::new(base);
        let mut entries = Vec::new();
        self.unread().attributes.write_into(&mut entries);
        if let Some(saved) = entries
            .iter()
            .filter_map(NbtTag::extract_compound)
            .find(|entry| entry.get_string("id") == Some(attribute.name))
        {
            instance.apply(saved);
        }
        instance
    }

    /// Adds the inactive effects and attributes to `nbt`, after the live ones.
    pub(crate) fn write_unread(&self, nbt: &mut NbtCompound) {
        let unread = self.unread();
        write_list(&unread.effects, EFFECTS, nbt);
        write_list(&unread.attributes, ATTRIBUTES, nbt);
    }

    /// Drops the inactive effects, as everything that clears all effects does. Returns whether
    /// there was one.
    pub(crate) fn clear_unread_effects(&self) -> bool {
        !std::mem::take(&mut self.unread().effects).is_empty()
    }

    /// Drops the modifiers of the inactive attributes and keeps their base values, as vanilla
    /// `ServerPlayer.restoreFrom` does for a player that died.
    pub(crate) fn clear_unread_attribute_modifiers(&self) {
        let mut entries = Vec::new();
        let mut unread = self.unread();
        std::mem::take(&mut unread.attributes).write_into(&mut entries);
        for mut entry in entries {
            if let NbtTag::Compound(attribute) = &mut entry {
                attribute.child_tags.remove("modifiers");
            }
            unread.attributes.keep(entry);
        }
    }

    /// Drops the inactive attributes, as a reset of all attributes does.
    pub(crate) fn clear_unread_attributes(&self) {
        self.unread().attributes = Unread::default();
    }

    /// Drops the inactive entries of the saved lists `keys`.
    pub(crate) fn forget_unread(&self, keys: &[Box<str>]) {
        let mut unread = self.unread();
        if keys.iter().any(|key| &**key == EFFECTS) {
            unread.effects = Unread::default();
        }
        if keys.iter().any(|key| &**key == ATTRIBUTES) {
            unread.attributes = Unread::default();
        }
    }

    /// Takes the inactive data, for a reset that is no death: see [`Self::restore_unread`].
    pub(crate) fn take_unread(&self) -> UnreadLivingData {
        std::mem::take(&mut *self.unread())
    }

    pub(crate) fn restore_unread(&self, unread: UnreadLivingData) {
        *self.unread() = unread;
    }

    /// Copies the inactive effects of `from`, for a mob that changes its type.
    pub(crate) fn copy_unread_effects(&self, from: &Self) {
        let effects = from.unread().effects.clone();
        self.unread().effects = effects;
    }
}

impl Entity {
    fn unread_passengers(&self) -> MutexGuard<'_, Unread<Vec<NbtTag>>> {
        self.unread_passengers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps a saved passenger that cannot join the world. It stays with this vehicle in every
    /// save, and becomes a record of its own when the vehicle is destroyed.
    pub(crate) fn keep_unread_passenger(&self, mut passenger: NbtCompound) {
        if passenger.get_uuid("UUID").is_none() {
            // As a loaded entity without one. The saves count the copies by it.
            passenger.put_uuid("UUID", uuid::Uuid::new_v4());
        }
        self.unread_passengers().keep(NbtTag::Compound(passenger));
    }

    pub(crate) fn write_unread_passengers(&self, passengers: &mut Vec<NbtTag>) {
        self.unread_passengers().write_into(passengers);
    }

    /// Gives the inactive passengers to `to`, the same vehicle in another world.
    pub(crate) fn copy_unread_passengers(&self, to: &Self) {
        let passengers = self.unread_passengers().clone();
        *to.unread_passengers() = passengers;
    }

    /// Hands the inactive passengers to `to`, the mob that `self` becomes.
    pub(crate) fn move_unread_passengers(&self, to: &Self) {
        let passengers = std::mem::take(&mut *self.unread_passengers());
        *to.unread_passengers() = passengers;
    }

    pub(crate) fn has_unread_passengers(&self) -> bool {
        !self.unread_passengers().is_empty()
    }

    /// Takes the inactive passengers off a vehicle that is destroyed. They get its position, where
    /// the game puts the passengers down.
    pub(crate) fn drop_unread_passengers(&self) -> Vec<NbtCompound> {
        let mut passengers = Vec::new();
        std::mem::take(&mut *self.unread_passengers()).write_into(&mut passengers);
        let position = self.pos.load();
        passengers
            .into_iter()
            .filter_map(|passenger| match passenger {
                NbtTag::Compound(mut record) => {
                    place_record(&mut record, position);
                    Some(record)
                }
                _ => None,
            })
            .collect()
    }
}

/// Moves a saved entity with its passengers to `position`.
pub fn place_record(record: &mut NbtCompound, position: Vector3<f64>) {
    record.put_list(
        "Pos",
        [position.x, position.y, position.z]
            .map(NbtTag::Double)
            .to_vec(),
    );
    if let Some(NbtTag::List(passengers)) = record.child_tags.get_mut("Passengers") {
        for passenger in passengers {
            if let NbtTag::Compound(passenger) = passenger {
                place_record(passenger, position);
            }
        }
    }
}
