//! The names of the placed features of mods.
//!
//! The server freezes the name list before it reads the placed features, because a feature can
//! name other placed features. [`PlacedFeature::from_name`] and [`PlacedFeature::to_name`] read it
//! for a mod feature. The index of [`PlacedFeature::Mod`] is the position in name order. It is an
//! identity only: saves hold the name, and the generation order and the seeds do not use it.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::OnceLock;

use pumpkin_util::identifier::Identifier;

use crate::placed_feature::PlacedFeature;

static PLACED_FEATURES: OnceLock<Vec<String>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeatureNamesError {
    /// The name list is frozen already.
    Frozen,
    /// The name is not a `namespace:path` outside the `minecraft` namespace.
    InvalidName(String),
    /// More names than [`PlacedFeature::Mod`] can hold.
    TooMany(usize),
}

impl fmt::Display for FeatureNamesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frozen => f.write_str("the placed feature names are frozen"),
            Self::InvalidName(name) => write!(
                f,
                "invalid placed feature name \"{name}\": expected namespace:path outside the minecraft namespace"
            ),
            Self::TooMany(count) => write!(f, "{count} placed features do not fit"),
        }
    }
}

impl std::error::Error for FeatureNamesError {}

/// Freezes the names of all placed features of mods, for example `mymod:ruby_ore`.
///
/// # Errors
///
/// [`FeatureNamesError`], and then the list stays as it was.
pub fn freeze_placed_features(names: BTreeSet<String>) -> Result<(), FeatureNamesError> {
    if let Some(name) = names.iter().find(|name| !is_mod_name(name)) {
        return Err(FeatureNamesError::InvalidName(name.clone()));
    }
    if names.len() > usize::from(u16::MAX) + 1 {
        return Err(FeatureNamesError::TooMany(names.len()));
    }
    PLACED_FEATURES
        .set(names.into_iter().collect())
        .map_err(|_| FeatureNamesError::Frozen)
}

fn is_mod_name(name: &str) -> bool {
    name.split_once(':').is_some_and(|(namespace, path)| {
        !matches!(namespace, "" | "minecraft")
            && Identifier::is_valid_namespace(namespace)
            && !path.is_empty()
            && Identifier::is_valid_path(path)
    })
}

/// The mod placed feature `name`, a full `namespace:path`.
pub(crate) fn placed_feature(name: &str) -> Option<PlacedFeature> {
    let index = PLACED_FEATURES
        .get()?
        .binary_search_by(|entry| entry.as_str().cmp(name))
        .ok()?;
    u16::try_from(index).ok().map(PlacedFeature::Mod)
}

/// The full name of [`PlacedFeature::Mod`] with this index.
pub(crate) fn placed_feature_name(index: u16) -> &'static str {
    PLACED_FEATURES
        .get()
        .and_then(|names| names.get(usize::from(index)))
        .expect("the index comes from the frozen names")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Freezes the names, so it needs its own process.
    #[test]
    fn a_mod_name_resolves_beside_the_vanilla_names() {
        for name in ["ruby_ore", ":ruby_ore", "minecraft:ruby_ore", "mymod:Ruby"] {
            assert_eq!(
                freeze_placed_features([name.to_owned()].into()),
                Err(FeatureNamesError::InvalidName(name.to_owned()))
            );
        }
        let names = ["mymod:ruby_ore", "mymod:acacia"].map(str::to_owned);
        freeze_placed_features(names.clone().into()).unwrap();
        assert_eq!(
            freeze_placed_features(names.into()),
            Err(FeatureNamesError::Frozen)
        );

        for name in ["mymod:acacia", "mymod:ruby_ore"] {
            assert_eq!(PlacedFeature::from_name(name).unwrap().to_name(), name);
        }
        assert_eq!(
            PlacedFeature::from_name("minecraft:acacia"),
            Some(PlacedFeature::Acacia)
        );
        assert_eq!(PlacedFeature::from_name("mymod:absent"), None);
        assert_eq!(PlacedFeature::from_name("ruby_ore"), None);
    }
}
