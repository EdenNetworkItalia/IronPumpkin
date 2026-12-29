//! A `custom_name` on its way between an item, an entity and a block entity. A saved name that
//! does not load in full goes with it, and the next holder writes it back unchanged.

use std::borrow::Cow;

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{CustomNameImpl, get};
use pumpkin_data::item_stack::{ItemStack, read_saved_component};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::entity::{Entity, EntityBase};

#[derive(Clone, Debug)]
pub struct SavedName {
    pub name: TextComponent,
    /// The saved tag, when it did not load in full.
    saved: Option<NbtTag>,
}

impl From<TextComponent> for SavedName {
    fn from(name: TextComponent) -> Self {
        Self { name, saved: None }
    }
}

impl SavedName {
    pub(crate) const fn with_saved(name: TextComponent, saved: Option<NbtTag>) -> Self {
        Self { name, saved }
    }

    pub(crate) const fn saved_tag(&self) -> Option<&NbtTag> {
        self.saved.as_ref()
    }

    /// Reads the saved name of `holder`, which names it in the log.
    #[must_use]
    pub fn read(holder: &'static str, tag: &NbtTag) -> Self {
        read_saved_component(holder, DataComponent::CustomName, tag).map_or_else(
            || Self::with_saved(TextComponent::empty(), Some(tag.clone())),
            |value| {
                Self::with_saved(
                    get::<CustomNameImpl>(value.as_ref()).name.clone(),
                    value.saved_form().map(Cow::into_owned),
                )
            },
        )
    }

    /// The tag that goes to a client: the form that it decodes.
    #[must_use]
    pub fn client_tag(&self) -> NbtTag {
        self.name
            .to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4)
    }

    /// The tag that a holder saves.
    #[must_use]
    pub fn write(&self) -> NbtTag {
        self.saved.clone().unwrap_or_else(|| self.client_tag())
    }

    /// The name of an item.
    #[must_use]
    pub fn of_item(stack: &ItemStack) -> Option<Self> {
        let saved = stack
            .saved_component(DataComponent::CustomName)
            .map(Cow::into_owned);
        match stack.get_data_component::<CustomNameImpl>() {
            Some(value) => Some(Self::with_saved(value.name.clone(), saved)),
            // A name that is no text at all stays on the stack as it is.
            None => saved.map(|saved| Self::with_saved(TextComponent::empty(), Some(saved))),
        }
    }

    pub fn put_on(self, stack: &mut ItemStack) {
        match self.saved {
            Some(saved) => stack.set_saved_component(DataComponent::CustomName, &saved),
            None => stack.set_data_component(CustomNameImpl { name: self.name }),
        }
    }

    /// The name of an entity.
    #[must_use]
    pub fn of_entity(entity: &Entity) -> Option<Self> {
        let current = entity.custom_name.load_full();
        let name = current.as_ref().clone()?;
        Some(Self::with_saved(name, entity.kept_name_tag(&current)))
    }

    pub fn set_on(self, entity: &dyn EntityBase) {
        entity.set_saved_custom_name(self.name, self.saved);
    }
}

/// [`SavedName::read`] for a holder that keeps a text and its saved tag apart.
#[must_use]
pub fn read_saved_text(holder: &'static str, tag: &NbtTag) -> (TextComponent, Option<NbtTag>) {
    let SavedName { name, saved } = SavedName::read(holder, tag);
    (name, saved)
}

/// [`read_saved_text`] for a holder that older Pumpkin saves give a JSON string.
#[must_use]
pub fn read_legacy_text(holder: &'static str, tag: &NbtTag) -> (TextComponent, Option<NbtTag>) {
    let legacy = match tag {
        NbtTag::String(json) if json.starts_with('{') => {
            pumpkin_util::serde_json::from_str::<TextComponent>(json).ok()
        }
        _ => None,
    };
    legacy.map_or_else(
        || read_saved_text(holder, tag),
        |legacy| {
            let component = legacy.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4);
            let (text, filtered) = read_saved_text(holder, &component);
            (text, filtered.map(|_| tag.clone()))
        },
    )
}

/// The tag that [`read_legacy_text`] reads back as `text`. A string that starts with `{` reads
/// there as JSON, so such a text is a compound.
#[must_use]
pub fn write_legacy_text(text: &TextComponent) -> NbtTag {
    match text.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4) {
        NbtTag::String(plain) if plain.starts_with('{') => {
            NbtTag::Compound(text.to_nbt_compound_for_version(&JavaMinecraftVersion::V_26_4))
        }
        form => form,
    }
}
