//! The world generation features of mods, and the feature lists of the biomes that a mod changes.
//!
//! The server fills this overlay from the data packs and freezes it before the first world loads.
//! Each reader of a biome feature list calls [`biome_features`], and
//! [`PLACED_FEATURES`](super::placed_features::PLACED_FEATURES) reads the mod placed features here.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, OnceLock, PoisonError};

use pumpkin_data::chunk::Biome;
use pumpkin_data::placed_feature::PlacedFeature as PlacedFeatureKey;

use super::configured_features::ConfiguredFeature;
use super::placed_features::PlacedFeature;

type BiomeFeatures = &'static [&'static [PlacedFeatureKey]];

struct ModFeatures {
    features: BTreeMap<String, ConfiguredFeature>,
    placed_features: BTreeMap<u16, PlacedFeature>,
    /// By biome id: the lists of all steps of each changed biome.
    biomes: BTreeMap<u8, BiomeFeatures>,
}

/// `None` after the freeze.
static PENDING: Mutex<Option<ModFeatures>> = Mutex::new(Some(ModFeatures {
    features: BTreeMap::new(),
    placed_features: BTreeMap::new(),
    biomes: BTreeMap::new(),
}));
static FROZEN: OnceLock<ModFeatures> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModFeatureError {
    /// The overlay is frozen: the worlds load.
    Frozen,
    /// The placed feature is a vanilla one.
    NotAModFeature(PlacedFeatureKey),
}

impl fmt::Display for ModFeatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frozen => f.write_str("the features of the mods are frozen"),
            Self::NotAModFeature(key) => {
                write!(f, "\"{}\" is a vanilla placed feature", key.to_name())
            }
        }
    }
}

impl std::error::Error for ModFeatureError {}

fn pending(change: impl FnOnce(&mut ModFeatures)) -> Result<(), ModFeatureError> {
    PENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .map(change)
        .ok_or(ModFeatureError::Frozen)
}

/// Adds the feature `name`, for example `mymod:ruby_ore`.
///
/// # Errors
///
/// [`ModFeatureError::Frozen`] after [`freeze`].
pub fn register_feature(name: String, feature: ConfiguredFeature) -> Result<(), ModFeatureError> {
    pending(|features| {
        features.features.insert(name, feature);
    })
}

/// Adds the placed feature `key`, which `PlacedFeature::from_name` gives for a name of
/// [`freeze_placed_features`](pumpkin_data::dynamic_features::freeze_placed_features).
///
/// # Errors
///
/// [`ModFeatureError`] after [`freeze`] and for a vanilla placed feature.
pub fn register_placed_feature(
    key: PlacedFeatureKey,
    feature: PlacedFeature,
) -> Result<(), ModFeatureError> {
    let PlacedFeatureKey::Mod(index) = key else {
        return Err(ModFeatureError::NotAModFeature(key));
    };
    pending(|features| {
        features.placed_features.insert(index, feature);
    })
}

/// Replaces the feature lists of all steps of `biome`.
///
/// # Errors
///
/// [`ModFeatureError::Frozen`] after [`freeze`].
pub fn set_biome_features(
    biome: &Biome,
    steps: Vec<Vec<PlacedFeatureKey>>,
) -> Result<(), ModFeatureError> {
    pending(|features| {
        let steps: Vec<&'static [PlacedFeatureKey]> = steps
            .into_iter()
            .map(|step| &*Box::leak(step.into_boxed_slice()))
            .collect();
        features
            .biomes
            .insert(biome.id, Box::leak(steps.into_boxed_slice()));
    })
}

/// Ends the registration. The first call decides, a later one changes nothing.
pub fn freeze() {
    let mut pending = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(features) = pending.take() {
        FROZEN.get_or_init(|| features);
    }
}

/// The feature `name` of a mod.
#[must_use]
pub fn feature(name: &str) -> Option<&'static ConfiguredFeature> {
    FROZEN.get()?.features.get(name)
}

pub(super) fn placed_feature(index: u16) -> Option<&'static PlacedFeature> {
    FROZEN.get()?.placed_features.get(&index)
}

/// The feature lists of `biome` per generation step, with the changes of the mods.
#[inline]
#[must_use]
pub fn biome_features(biome: &Biome) -> BiomeFeatures {
    FROZEN
        .get()
        .and_then(|features| features.biomes.get(&biome.id).copied())
        .unwrap_or(biome.features)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk_system::{Chunk, StagedChunkEnum, generate_single_chunk};
    use crate::generation::block_state_provider::{BlockStateProvider, SimpleStateProvider};
    use crate::generation::feature::features::simple_block::SimpleBlockFeature;
    use crate::generation::feature::placed_features::{
        BiomePlacementModifier, Feature, PlacementModifier, SquarePlacementModifier,
        tests::TestPortal,
    };
    use crate::generation::get_world_gen;
    use pumpkin_data::{Block, dimension::Dimension, dynamic_features};
    use pumpkin_util::world_seed::Seed;

    /// The feature is the last one of each overworld biome in the vegetal decoration. So it has the
    /// index 109, after the 109 vanilla features of the step. The position is the one of
    /// `InSquarePlacement` with a vanilla `WorldgenRandom` after `setDecorationSeed(42, 0, 0)` and
    /// `setFeatureSeed(seed, 109, 9)`. Freezes the overlay, so the test needs its own process.
    #[test]
    fn a_mod_feature_generates_with_the_seed_of_its_index() {
        dynamic_features::freeze_placed_features(["examplemod:marker".into()].into()).unwrap();
        let marker = PlacedFeatureKey::from_name("examplemod:marker").unwrap();
        let block = Block::DIAMOND_BLOCK.default_state;
        let feature = PlacedFeature {
            feature: Feature::Inlined(Box::new(ConfiguredFeature::SimpleBlock(
                SimpleBlockFeature {
                    to_place: BlockStateProvider::Simple(SimpleStateProvider { state: block }),
                    schedule_tick: None,
                },
            ))),
            placement: vec![
                PlacementModifier::InSquare(SquarePlacementModifier),
                PlacementModifier::Biome(BiomePlacementModifier),
            ],
        };
        register_placed_feature(marker, feature).unwrap();
        for biome in (0..=u8::MAX).filter_map(Biome::from_id) {
            if let Some(vegetation) = biome.features.get(9) {
                let mut steps: Vec<_> = biome.features.iter().map(|step| step.to_vec()).collect();
                steps[9] = [vegetation, &[marker][..]].concat();
                set_biome_features(biome, steps).unwrap();
            }
        }
        freeze();

        let generator = get_world_gen(
            Seed(42),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let Chunk::Proto(chunk) =
            generate_single_chunk(&generator, &TestPortal, 0, 0, StagedChunkEnum::Features)
        else {
            panic!("the features stage gives a proto chunk");
        };
        let mut placed = Vec::new();
        for x in 0..16 {
            for y in 0..i32::from(chunk.height()) {
                for z in 0..16 {
                    if chunk.get_block_state_raw(x, y, z) == block.id {
                        placed.push((x, y, z));
                    }
                }
            }
        }
        assert_eq!(placed, [(15, 0, 11)]);
    }
}
