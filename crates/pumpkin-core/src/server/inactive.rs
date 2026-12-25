//! The names of saved data that the server cannot use, for example of an absent mod. They stay in
//! the file. No new entry takes such a name, and only the remove command of an operator drops them.

use std::collections::BTreeMap;

use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;
use tracing::warn;

use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::LiteralCommandErrorType;

static INACTIVE_NAME: LiteralCommandErrorType =
    LiteralCommandErrorType::new("The name belongs to inactive saved data");

/// The inactive names of one kind, with what the file holds under each.
#[derive(Clone, Debug, Default)]
pub struct Inactive(BTreeMap<String, Vec<NbtTag>>);

impl Inactive {
    pub(crate) const fn new() -> Self {
        Self(BTreeMap::new())
    }

    pub(crate) fn keep(&mut self, name: String, tag: NbtTag) {
        self.0.entry(name).or_default().push(tag);
    }

    #[must_use]
    pub fn holds(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Drops `name` on the request of an operator, after its data is in the log. Returns how many
    /// parts of the file it had.
    pub(crate) fn release(&mut self, kind: &str, name: &str) -> usize {
        let Some(tags) = self.0.remove(name) else {
            return 0;
        };
        warn!("An operator removes the inactive {kind} {name} from the saved data: {tags:?}");
        tags.len()
    }
}

/// An id as vanilla reads it from a file: `boss` is `minecraft:boss`.
pub(crate) fn full_id(id: &str) -> String {
    Identifier::parse(id).map_or_else(|_| id.to_string(), |id| id.to_string())
}

/// Why a command cannot create `name`, and the way out.
pub(crate) fn name_is_inactive(kind: &str, name: &str, remove: &str) -> CommandSyntaxError {
    let message = format!(
        "The saved data holds an inactive {kind} named {name}. Its mod or data pack can be \
         absent. /{remove} {name} removes it for good."
    );
    CommandSyntaxError::create_without_context(&INACTIVE_NAME, TextComponent::text(message))
}
