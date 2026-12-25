//! Saved data of entities and block entities, as a client gets it: without the entries of effects,
//! attributes, entities, items and components that this server does not have. The save keeps them.

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

use crate::attributes::Attributes;
use crate::dynamic::namespaced_name;
use crate::effect::StatusEffect;
use crate::entity_type::EntityType;
use crate::item_stack::{ItemStack, for_client, for_save};

/// The keys of a saved item in an entity or a block entity.
const ITEM_KEYS: [&str; 9] = [
    "Item",
    "item",
    "Book",
    "RecordItem",
    "weapon",
    "Inventory",
    "buy",
    "buyB",
    "sell",
];

/// Removes from `data` what a client does not get, at any depth.
pub fn strip_unknown(data: &mut NbtCompound) {
    data.child_tags.retain(|name, tag| clean(name, tag));
}

/// The form of `data` for a client, see [`strip_unknown`].
pub(crate) fn client_data(data: &NbtCompound) -> NbtCompound {
    let mut data = data.clone();
    strip_unknown(&mut data);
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

/// Cleans the value `name`. `false` when nothing of it is left for a client.
fn clean(name: &str, tag: &mut NbtTag) -> bool {
    let is_known: fn(&str) -> bool = match name {
        "active_effects" | "custom_effects" | "stew_effects" | "hidden_effect"
        | "primary_effect" | "secondary_effect" => is_known_effect,
        "attributes" => |id| Attributes::from_name(id).is_some(),
        "Passengers" | "entity" | "entity_data" => is_known_entity,
        _ => |_| true,
    };
    match tag {
        NbtTag::Compound(compound) if name == "components" => clean_components(compound),
        NbtTag::Compound(compound) if name == "equipment" => {
            compound.child_tags.retain(|_, item| match item {
                NbtTag::Compound(item) => clean_item(item),
                _ => true,
            });
            true
        }
        NbtTag::Compound(compound) => clean_entry(name, compound, is_known),
        NbtTag::List(list) => {
            list.retain_mut(|entry| match entry {
                NbtTag::Compound(entry) => {
                    clean_entry(name, entry, is_known)
                        && (name != "SpawnPotentials" || entry.has("data"))
                }
                entry => clean("", entry),
            });
            true
        }
        NbtTag::String(id) => is_known(id),
        _ => true,
    }
}

/// Cleans a compound of the value `name`, which is the compound or a list of such compounds.
fn clean_entry(name: &str, entry: &mut NbtCompound, is_known: fn(&str) -> bool) -> bool {
    let id = entry.get_string("id");
    if id.is_some_and(|id| !is_known(id)) {
        return false;
    }
    let is_item = id.is_some()
        && name != "TileEntityData"
        && (ITEM_KEYS.contains(&name)
            || ["count", "Slot", "components"]
                .iter()
                .any(|key| entry.has(key)));
    if is_item {
        return clean_item(entry);
    }
    // An occupant of a hive and the data of a spawner are nothing without their entity.
    let entity = ["entity_data", "entity"]
        .into_iter()
        .find(|key| entry.get_compound(key).is_some());
    strip_unknown(entry);
    entity.is_none_or(|key| entry.has(key))
}

/// Gives an item the form that a client gets, when it has a part that did not load.
fn clean_item(item: &mut NbtCompound) -> bool {
    let Some(stack) = for_client(|| ItemStack::read_item_stack(item)) else {
        // An empty slot, or an item that no stack can hold.
        return !item.has("id");
    };
    let shown = for_client(|| stack.to_nbt());
    if for_save(|| stack.to_nbt()) == shown {
        return true;
    }
    let slot = item.child_tags.remove("Slot");
    *item = shown.unwrap_or_default();
    if let Some(slot) = slot {
        item.put("Slot", slot);
    }
    true
}

/// Cleans the components that a block entity keeps, with the rules of those of an item.
fn clean_components(components: &mut NbtCompound) -> bool {
    let mut item = NbtCompound::new();
    item.put_string("id", "minecraft:stone".to_owned());
    item.put_int("count", 1);
    item.put_compound("components", components.clone());
    clean_item(&mut item);
    match item.child_tags.remove("components") {
        Some(NbtTag::Compound(shown)) => {
            *components = shown;
            true
        }
        _ => false,
    }
}
