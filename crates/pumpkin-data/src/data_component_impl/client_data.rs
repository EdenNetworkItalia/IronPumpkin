//! The form of saved data that a client gets. This is the only filter: the encoders and the hashes
//! of item components, update tags, chunk packets, tag queries and a picked block all use it. It
//! removes the items, components, effects, attributes, entities and attachments that this server
//! does not have. The save keeps them.
//!
//! The filter walks the NBT once and changes it in place. It never reads a nested item as a stack,
//! so its cost is linear in the size of the data. It counts the items inside each other with the
//! guard of the stack readers, and a client does not get the items below the limit.

use std::sync::OnceLock;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

use super::{CustomDataImpl, read_data};
use crate::attributes::Attributes;
use crate::block_properties::BLOCK_ENTITY_TYPES;
use crate::data_component::DataComponent;
use crate::dynamic::{self, namespaced_name};
use crate::effect::StatusEffect;
use crate::entity_type::EntityType;
use crate::item::Item;
use crate::item_stack::nesting::NestingGuard;
use crate::item_stack::{
    client_item_name, for_client, for_save, is_custom_component_name, partial,
};

/// The key of the saved `NeoForge` attachments of a holder.
pub const ATTACHMENTS_NBT_KEY: &str = "neoforge:attachments";

/// The key, beside [`ATTACHMENTS_NBT_KEY`], of the saved entries that did not read and that the
/// game then replaced or removed. They are never read as attachments again.
pub const REPLACED_NBT_KEY: &str = "ironpumpkin:replaced_attachments";

/// Whether an attachment type of this name is registered with a serializer. The host sets it at
/// the freeze of the attachment types. Without it, no saved attachment reaches a client.
pub static CLIENT_ATTACHMENT: OnceLock<fn(&str) -> bool> = OnceLock::new();

/// The keys of an item, or of a list of items, in the data of an entity or a block entity.
const ITEM_KEYS: [&str; 21] = [
    "ArmorItem",
    "ArmorItems",
    "Book",
    "ChargedProjectiles",
    "EnderItems",
    "FireworksItem",
    "HandItems",
    "Inventory",
    "Item",
    "Items",
    "RecordItem",
    "SaddleItem",
    "SelectedItem",
    "Trident",
    "buy",
    "buyB",
    "display_item",
    "item",
    "items_to_eject",
    "sell",
    "weapon",
];

/// Removes from the data of an entity or a block entity what a client does not get, at any depth.
pub fn strip_for_client(data: &mut NbtCompound) {
    data.child_tags.remove(REPLACED_NBT_KEY);
    data.child_tags.retain(|name, tag| match &**name {
        ATTACHMENTS_NBT_KEY => keep_attachments(tag),
        name => keep_field(name, tag),
    });
}

/// The data for a client, see [`strip_for_client`].
pub(super) fn client_data(data: &NbtCompound) -> NbtCompound {
    let mut data = data.clone();
    strip_for_client(&mut data);
    data
}

/// Whether a client gets the data of an entity of this type. A placeholder stands for the type of
/// a mod that is absent.
pub(crate) fn is_known_entity(id: &str) -> bool {
    EntityType::from_name(id).is_some_and(|entity| !entity.is_placeholder())
}

fn is_known_effect(id: &str) -> bool {
    StatusEffect::from_minecraft_name(&namespaced_name(id)).is_some()
}

fn is_known_attribute(id: &str) -> bool {
    Attributes::from_name(id).is_some()
}

fn keep_attachments(tag: &mut NbtTag) -> bool {
    let (NbtTag::Compound(entries), Some(is_known)) = (tag, CLIENT_ATTACHMENT.get()) else {
        return false;
    };
    entries.child_tags.retain(|name, _| is_known(name));
    !entries.is_empty()
}

/// Strips the field `name`. `false` when a client does not get it.
fn keep_field(name: &str, tag: &mut NbtTag) -> bool {
    match name {
        "active_effects" | "custom_effects" | "stew_effects" | "hidden_effect"
        | "primary_effect" | "secondary_effect" => keep_known(tag, is_known_effect),
        "attributes" => keep_known(tag, is_known_attribute),
        "Passengers" | "entity" | "entity_data" => keep_known(tag, is_known_entity),
        "potion_contents" => keep_value(DataComponent::PotionContents, tag),
        "components" => {
            if let NbtTag::Compound(components) = tag {
                strip_components(components);
            }
            true
        }
        "equipment" => {
            if let NbtTag::Compound(slots) = tag {
                slots.child_tags.retain(|_, item| keep_item(item));
            }
            true
        }
        "sherds" => keep_sherds(tag),
        name if ITEM_KEYS.contains(&name) => match tag {
            NbtTag::List(items) => {
                items.retain_mut(keep_item);
                true
            }
            NbtTag::Compound(_) => keep_item(tag),
            _ => true,
        },
        _ => keep_other(name, tag),
    }
}

/// Strips a holder, an id, or a list of them, whose ids belong to one registry.
fn keep_known(tag: &mut NbtTag, is_known: fn(&str) -> bool) -> bool {
    match tag {
        NbtTag::List(entries) => {
            entries.retain_mut(|entry| keep_known(entry, is_known));
            true
        }
        NbtTag::Compound(entry) => {
            let known = entry.get_string("id").is_none_or(is_known);
            if known {
                strip_for_client(entry);
            }
            known
        }
        NbtTag::String(id) => is_known(id),
        _ => true,
    }
}

/// Strips a field that has no own rule. An item is recognised by what only a saved item has.
fn keep_other(name: &str, tag: &mut NbtTag) -> bool {
    match tag {
        NbtTag::List(entries) => {
            entries.retain_mut(|entry| {
                keep_other(name, entry)
                    && (name != "SpawnPotentials"
                        || entry
                            .extract_compound()
                            .is_none_or(|entry| entry.has("data")))
            });
            true
        }
        NbtTag::Compound(entry) => {
            let is_item = name != "TileEntityData"
                && entry.get_string("id").is_some()
                && ["count", "Slot", "components"]
                    .iter()
                    .any(|key| entry.has(key));
            if is_item {
                return keep_item(tag);
            }
            // An occupant of a hive and the data of a spawner are nothing without their entity.
            let entity = ["entity_data", "entity"]
                .into_iter()
                .find(|key| entry.get_compound(key).is_some());
            strip_for_client(entry);
            entity.is_none_or(|key| entry.has(key))
        }
        _ => true,
    }
}

/// The name that a client has for the item of a saved id, `None` for an unknown item. A record
/// with the id of the placeholder itself is an unknown item too.
fn client_name(id: &str) -> Option<String> {
    Item::from_registry_key(id.strip_prefix("minecraft:").unwrap_or(id))
        .filter(|item| item.registry_key != dynamic::UNKNOWN_ITEM)
        .map(|item| client_item_name(item).into_owned())
}

/// Gives a saved stack or template the form that a client gets.
fn keep_item(tag: &mut NbtTag) -> bool {
    let Some(_level) = NestingGuard::enter() else {
        return false;
    };
    let unknown_name = || Some(client_item_name(dynamic::unknown_item()?).into_owned());
    match tag {
        NbtTag::String(id) => {
            let Some(name) = client_name(id).or_else(unknown_name) else {
                return false;
            };
            if *name != *namespaced_name(id) {
                *id = name.into();
            }
            true
        }
        NbtTag::Compound(item) => {
            let id = item.get_string("id").filter(|id| !id.is_empty());
            if id.is_none() && !item.has("components") {
                // An empty slot.
                return true;
            }
            let name = id
                .filter(|_| {
                    let components = item.get("components");
                    components.is_none_or(|tag| tag.extract_compound().is_some())
                })
                .and_then(client_name);
            let Some(name) = name else {
                let Some(name) = unknown_name() else {
                    return false;
                };
                let slot = item.child_tags.remove("Slot");
                *item = NbtCompound::new();
                item.put_string("id", name);
                item.put_int("count", 1);
                item.put_compound("components", NbtCompound::new());
                if let Some(slot) = slot {
                    item.put("Slot", slot);
                }
                return true;
            };
            if id.is_some_and(|id| *name != *namespaced_name(id)) {
                item.put_string("id", name);
            }
            if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components") {
                strip_components(components);
            }
            true
        }
        _ => true,
    }
}

/// The sides of a decorated pot: templates by side, or the four of the older list form, whose
/// places have a meaning.
fn keep_sherds(tag: &mut NbtTag) -> bool {
    match tag {
        NbtTag::Compound(sides) => sides.child_tags.retain(|_, side| keep_item(side)),
        NbtTag::List(sides) => {
            for side in sides {
                if !keep_item(side) {
                    *side = NbtTag::String("minecraft:brick".into());
                }
            }
        }
        _ => return false,
    }
    true
}

/// Strips the saved components of an item, or those that a block entity keeps.
fn strip_components(components: &mut NbtCompound) {
    components.child_tags.retain(|name, tag| {
        let removed = name.strip_prefix('!');
        let bare = removed.unwrap_or(name);
        if is_custom_component_name(bare) {
            return crate::dynamic_registries::data_component_type_by_name(bare).is_some_and(
                |entry| removed.is_some() || (entry.persistent && (entry.validate)(tag)),
            );
        }
        DataComponent::try_from_name(bare)
            .filter(|id| id.is_persistent())
            .is_some_and(|id| removed.is_some() || keep_component(id, tag))
    });
}

fn keep_component(id: DataComponent, tag: &mut NbtTag) -> bool {
    match id {
        DataComponent::BlockEntityData => {
            let Some(data) = holder_data(tag) else {
                return false;
            };
            let is_known = data.get_string("id").is_some_and(|id| {
                BLOCK_ENTITY_TYPES.contains(&id.strip_prefix("minecraft:").unwrap_or(id))
            });
            if is_known {
                strip_for_client(data);
            }
            is_known
        }
        DataComponent::EntityData => {
            holder_data(tag).is_some_and(|data| data.get_string("id").is_some())
                && keep_known(tag, is_known_entity)
        }
        DataComponent::BucketEntityData => {
            if let NbtTag::Compound(data) = tag {
                strip_for_client(data);
            }
            true
        }
        DataComponent::Bees => match tag {
            NbtTag::List(bees) => {
                bees.retain_mut(keep_bee);
                true
            }
            _ => false,
        },
        DataComponent::Container => match tag {
            NbtTag::List(slots) => {
                slots.retain_mut(|entry| {
                    let NbtTag::Compound(entry) = entry else {
                        return false;
                    };
                    entry
                        .get_numeric_int("slot")
                        .is_some_and(|slot| u8::try_from(slot).is_ok())
                        && entry.child_tags.get_mut("item").is_some_and(keep_template)
                });
                true
            }
            _ => false,
        },
        DataComponent::BundleContents | DataComponent::ChargedProjectiles => match tag {
            NbtTag::List(items) => {
                items.retain_mut(keep_template);
                true
            }
            _ => false,
        },
        DataComponent::UseRemainder | DataComponent::SulfurCubeContent => keep_template(tag),
        DataComponent::PotDecorations => keep_sherds(tag),
        id => keep_value(id, tag),
    }
}

/// A template always has an item.
fn keep_template(tag: &mut NbtTag) -> bool {
    let has_item = match tag {
        NbtTag::String(_) => true,
        NbtTag::Compound(item) => item.has("id") || item.has("components"),
        _ => false,
    };
    has_item && keep_item(tag)
}

/// The compound of a value of `CustomData.CODEC`, which can be saved as SNBT.
fn holder_data(tag: &mut NbtTag) -> Option<&mut NbtCompound> {
    if let NbtTag::String(_) = tag {
        *tag = NbtTag::Compound(CustomDataImpl::read_data(tag)?.data);
    }
    match tag {
        NbtTag::Compound(data) => Some(data),
        _ => None,
    }
}

/// Strips an occupant of a hive. One that does not load, or whose entity type is absent, is only
/// in the save.
pub(super) fn keep_bee(tag: &mut NbtTag) -> bool {
    let NbtTag::Compound(bee) = tag else {
        return false;
    };
    ["ticks_in_hive", "min_ticks_in_hive"]
        .iter()
        .all(|name| bee.get_numeric_int(name).is_some())
        && bee
            .child_tags
            .get_mut("entity_data")
            .is_some_and(|data| keep_component(DataComponent::EntityData, data))
}

/// Strips a component that holds no item and no holder data: a client gets what loads.
fn keep_value(id: DataComponent, tag: &mut NbtTag) -> bool {
    let (value, lost_a_part) = for_save(|| partial::silent(|| read_data(id, tag)));
    let Some(value) = value else {
        return false;
    };
    if lost_a_part {
        *tag = for_client(|| value.write_data());
    }
    true
}
