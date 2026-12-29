use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use pumpkin_data::chunk::Biome;
use pumpkin_data::placed_feature::PlacedFeature;

use super::feature::mod_features::biome_features;

// The order of biomes in this array is used by FeatureSorter to break ties between otherwise independent features.
const OVERWORLD_BIOMES: &[&Biome] = &[
    &Biome::MUSHROOM_FIELDS,
    &Biome::DEEP_FROZEN_OCEAN,
    &Biome::FROZEN_OCEAN,
    &Biome::DEEP_COLD_OCEAN,
    &Biome::COLD_OCEAN,
    &Biome::DEEP_OCEAN,
    &Biome::OCEAN,
    &Biome::DEEP_LUKEWARM_OCEAN,
    &Biome::LUKEWARM_OCEAN,
    &Biome::WARM_OCEAN,
    &Biome::STONY_SHORE,
    &Biome::SWAMP,
    &Biome::MANGROVE_SWAMP,
    &Biome::SNOWY_SLOPES,
    &Biome::SNOWY_PLAINS,
    &Biome::SNOWY_BEACH,
    &Biome::WINDSWEPT_GRAVELLY_HILLS,
    &Biome::GROVE,
    &Biome::WINDSWEPT_HILLS,
    &Biome::SNOWY_TAIGA,
    &Biome::WINDSWEPT_FOREST,
    &Biome::TAIGA,
    &Biome::PLAINS,
    &Biome::MEADOW,
    &Biome::BEACH,
    &Biome::FOREST,
    &Biome::OLD_GROWTH_SPRUCE_TAIGA,
    &Biome::FLOWER_FOREST,
    &Biome::BIRCH_FOREST,
    &Biome::DARK_FOREST,
    &Biome::PALE_GARDEN,
    &Biome::SAVANNA_PLATEAU,
    &Biome::SAVANNA,
    &Biome::JUNGLE,
    &Biome::BADLANDS,
    &Biome::DESERT,
    &Biome::WOODED_BADLANDS,
    &Biome::JAGGED_PEAKS,
    &Biome::STONY_PEAKS,
    &Biome::FROZEN_RIVER,
    &Biome::RIVER,
    &Biome::ICE_SPIKES,
    &Biome::DAPPLED_FOREST,
    &Biome::OLD_GROWTH_PINE_TAIGA,
    &Biome::SUNFLOWER_PLAINS,
    &Biome::OLD_GROWTH_BIRCH_FOREST,
    &Biome::SPARSE_JUNGLE,
    &Biome::BAMBOO_JUNGLE,
    &Biome::ERODED_BADLANDS,
    &Biome::WINDSWEPT_SAVANNA,
    &Biome::CHERRY_GROVE,
    &Biome::FROZEN_PEAKS,
    &Biome::DRIPSTONE_CAVES,
    &Biome::LUSH_CAVES,
    &Biome::SULFUR_CAVES,
    &Biome::DEEP_DARK,
    &Biome::ICE_CAVES,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FeatureData {
    step: usize,
    encounter_index: usize,
    feature: PlacedFeature,
}

impl Ord for FeatureData {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.step, self.encounter_index, self.feature).cmp(&(
            other.step,
            other.encounter_index,
            other.feature,
        ))
    }
}

impl PartialOrd for FeatureData {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

const NETHER_BIOMES: &[&Biome] = &[
    &Biome::NETHER_WASTES,
    &Biome::SOUL_SAND_VALLEY,
    &Biome::CRIMSON_FOREST,
    &Biome::WARPED_FOREST,
    &Biome::BASALT_DELTAS,
];

const END_BIOMES: &[&Biome] = &[
    &Biome::THE_END,
    &Biome::END_HIGHLANDS,
    &Biome::END_MIDLANDS,
    &Biome::SMALL_END_ISLANDS,
    &Biome::END_BARRENS,
];

static OVERWORLD_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(OVERWORLD_BIOMES));
static OVERWORLD_BIOME_IDS: LazyLock<HashSet<u8>> =
    LazyLock::new(|| OVERWORLD_BIOMES.iter().map(|biome| biome.id).collect());

static NETHER_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(NETHER_BIOMES));
static NETHER_BIOME_IDS: LazyLock<HashSet<u8>> =
    LazyLock::new(|| NETHER_BIOMES.iter().map(|biome| biome.id).collect());

static END_FEATURES_PER_STEP: LazyLock<Vec<Vec<PlacedFeature>>> =
    LazyLock::new(|| sort_features_per_step(END_BIOMES));
static END_BIOME_IDS: LazyLock<HashSet<u8>> =
    LazyLock::new(|| END_BIOMES.iter().map(|biome| biome.id).collect());

pub fn select_features(biome_ids: &[u8], step: usize) -> Vec<(usize, PlacedFeature)> {
    if biome_ids.iter().any(|b| NETHER_BIOME_IDS.contains(b)) {
        select_features_for_dimension(
            biome_ids,
            step,
            &NETHER_BIOME_IDS,
            &NETHER_FEATURES_PER_STEP,
        )
    } else if biome_ids.iter().any(|b| END_BIOME_IDS.contains(b)) {
        select_features_for_dimension(biome_ids, step, &END_BIOME_IDS, &END_FEATURES_PER_STEP)
    } else {
        select_features_for_dimension(
            biome_ids,
            step,
            &OVERWORLD_BIOME_IDS,
            &OVERWORLD_FEATURES_PER_STEP,
        )
    }
}

fn select_features_for_dimension(
    biome_ids: &[u8],
    step: usize,
    allowed_biomes: &HashSet<u8>,
    features_per_step: &[Vec<PlacedFeature>],
) -> Vec<(usize, PlacedFeature)> {
    let mut selected = HashSet::new();

    for biome_id in biome_ids {
        if !allowed_biomes.contains(biome_id) {
            continue;
        }
        if let Some(features) =
            Biome::from_id(*biome_id).and_then(|biome| biome_features(biome).get(step))
        {
            selected.extend(features.iter().copied());
        }
    }

    features_per_step
        .get(step)
        .into_iter()
        .flatten()
        .copied()
        .enumerate()
        .filter(|(_, feature)| selected.contains(feature))
        .collect()
}

/// Vanilla `FeatureSorter.buildFeaturesPerStep`.
#[expect(clippy::panic, reason = "vanilla stops the server on this error")]
fn sort_features_per_step(biomes: &[&Biome]) -> Vec<Vec<PlacedFeature>> {
    if let Some(per_step) = try_sort_features_per_step(biomes) {
        return per_step;
    }

    // Only the biomes that the cycle needs stay.
    let mut sources = biomes.to_vec();
    loop {
        let last_size = sources.len();
        let mut index = 0;
        while index < sources.len() {
            let source = sources.remove(index);
            if try_sort_features_per_step(&sources).is_some() {
                sources.insert(index, source);
                index += 1;
            }
        }
        if sources.len() == last_size {
            break;
        }
    }
    let names: Vec<_> = sources
        .iter()
        .map(|biome| format!("minecraft:{}", biome.registry_id))
        .collect();
    panic!(
        "Feature order cycle found, involved sources: [{}]",
        names.join(", ")
    );
}

/// The sorted features of each step, or `None` for a cycle.
fn try_sort_features_per_step(biomes: &[&Biome]) -> Option<Vec<Vec<PlacedFeature>>> {
    let mut feature_indices = HashMap::new();
    let mut edges: BTreeMap<FeatureData, BTreeSet<FeatureData>> = BTreeMap::new();
    let mut max_steps = 0;

    for biome in biomes {
        let features_per_step = biome_features(biome);
        max_steps = max_steps.max(features_per_step.len());
        let mut biome_features = Vec::new();

        for (step, features) in features_per_step.iter().enumerate() {
            for &feature in *features {
                let next_index = feature_indices.len();
                let encounter_index = *feature_indices.entry(feature).or_insert(next_index);
                let data = FeatureData {
                    step,
                    encounter_index,
                    feature,
                };
                edges.entry(data).or_default();
                biome_features.push(data);
            }
        }

        for pair in biome_features.windows(2) {
            edges.entry(pair[0]).or_default().insert(pair[1]);
        }
    }

    let mut discovered = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut sorted = Vec::with_capacity(edges.len());
    for &feature in edges.keys() {
        if visit_feature(feature, &edges, &mut discovered, &mut visiting, &mut sorted) {
            return None;
        }
    }
    sorted.reverse();

    let mut per_step = vec![Vec::new(); max_steps];
    for feature in sorted {
        per_step[feature.step].push(feature.feature);
    }
    Some(per_step)
}

/// Vanilla `Graph.depthFirstSearch`: whether the search finds a cycle.
fn visit_feature(
    feature: FeatureData,
    edges: &BTreeMap<FeatureData, BTreeSet<FeatureData>>,
    discovered: &mut BTreeSet<FeatureData>,
    visiting: &mut BTreeSet<FeatureData>,
    sorted: &mut Vec<FeatureData>,
) -> bool {
    if discovered.contains(&feature) {
        return false;
    }
    if !visiting.insert(feature) {
        return true;
    }
    if let Some(next_features) = edges.get(&feature) {
        for &next in next_features {
            if visit_feature(next, edges, discovered, visiting, sorted) {
                return true;
            }
        }
    }
    visiting.remove(&feature);
    discovered.insert(feature);
    sorted.push(feature);
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::feature::mod_features;
    use pumpkin_data::{dynamic::namespaced_name, dynamic_features};

    const VEGETAL_DECORATION: usize = 9;

    /// The lines of a capture of `tools/vanilla-oracle/record-feature-order.sh`.
    fn order() -> Vec<String> {
        let dimensions = [
            ("overworld", &*OVERWORLD_FEATURES_PER_STEP),
            ("the_nether", &*NETHER_FEATURES_PER_STEP),
            ("the_end", &*END_FEATURES_PER_STEP),
        ];
        let mut lines = Vec::new();
        for (dimension, steps) in dimensions {
            for (step, features) in steps.iter().enumerate() {
                for (index, feature) in features.iter().enumerate() {
                    let name = namespaced_name(feature.to_name());
                    lines.push(format!("minecraft:{dimension} {step} {index} {name}"));
                }
            }
        }
        lines
    }

    fn mod_feature(name: &str) -> PlacedFeature {
        PlacedFeature::from_name(name).unwrap()
    }

    /// Adds `features` to the end of the vegetal decoration of `biome`, as `add_features` does.
    fn add_features(biome: &Biome, features: &[PlacedFeature]) {
        let mut steps: Vec<Vec<_>> = biome.features.iter().map(|step| step.to_vec()).collect();
        steps[VEGETAL_DECORATION].extend(features);
        mod_features::set_biome_features(biome, steps).unwrap();
    }

    #[test]
    fn feature_order_matches_vanilla_without_a_mod_feature() {
        let expected = include_str!("feature/testdata/vanilla_feature_order.txt");
        assert_eq!(order(), expected.lines().collect::<Vec<_>>());
    }

    // The tests below freeze the overlay, so each one needs its own process.

    /// `ServerLifecycleHooks.runModifiers`, then `FeatureSorter.buildFeaturesPerStep`.
    #[test]
    fn feature_order_matches_neoforge_with_one_added_feature() {
        dynamic_features::freeze_placed_features(["oracle:marker".into()].into()).unwrap();
        add_features(&Biome::PLAINS, &[mod_feature("oracle:marker")]);
        mod_features::freeze();

        let expected = include_str!("feature/testdata/neoforge_feature_order.txt");
        assert_eq!(order(), expected.lines().collect::<Vec<_>>());

        // Each vanilla feature of the biome still runs, with its index of the capture.
        let mut plains: Vec<_> = Biome::PLAINS.features[VEGETAL_DECORATION]
            .iter()
            .map(|feature| namespaced_name(feature.to_name()).into_owned())
            .collect();
        plains.push("oracle:marker".into());
        let selected_expected: Vec<_> = expected
            .lines()
            .filter_map(|line| line.strip_prefix("minecraft:overworld 9 "))
            .filter(|line| {
                plains
                    .iter()
                    .any(|name| line.ends_with(&format!(" {name}")))
            })
            .map(str::to_owned)
            .collect();
        let selected: Vec<_> = select_features(&[Biome::PLAINS.id], VEGETAL_DECORATION)
            .into_iter()
            .map(|(index, feature)| format!("{index} {}", namespaced_name(feature.to_name())))
            .collect();
        assert_eq!(selected.len(), plains.len());
        assert_eq!(selected, selected_expected);
    }

    /// The order of a `NeoForge` 26.4.1.5-beta server with a `remove_features` of `glow_lichen` for
    /// `#minecraft:is_overworld`: `trees_grove` moves from 47 to 83 and the others keep their order.
    #[test]
    fn feature_order_matches_neoforge_without_one_vanilla_feature() {
        for biome in OVERWORLD_BIOMES {
            let steps = biome.features.iter().map(|step| {
                let mut step = step.to_vec();
                step.retain(|feature| *feature != PlacedFeature::GlowLichen);
                step
            });
            mod_features::set_biome_features(biome, steps.collect()).unwrap();
        }
        mod_features::freeze();

        let mut expected: Vec<_> = include_str!("feature/testdata/vanilla_feature_order.txt")
            .lines()
            .filter_map(|line| line.strip_prefix("minecraft:overworld 9 "))
            .map(|line| line.split_once(' ').unwrap().1)
            .filter(|name| !matches!(*name, "minecraft:glow_lichen" | "minecraft:trees_grove"))
            .collect();
        expected.insert(83, "minecraft:trees_grove");
        let step: Vec<_> = OVERWORLD_FEATURES_PER_STEP[VEGETAL_DECORATION]
            .iter()
            .map(|feature| namespaced_name(feature.to_name()))
            .collect();
        assert_eq!(step, expected);
    }

    /// The error of `FeatureSorter.buildFeaturesPerStep` with `tryReducingError`.
    #[test]
    #[should_panic(
        expected = "Feature order cycle found, involved sources: [minecraft:plains, minecraft:desert]"
    )]
    fn a_feature_order_cycle_names_its_biomes() {
        let names = ["examplemod:a".into(), "examplemod:b".into()];
        dynamic_features::freeze_placed_features(names.into()).unwrap();
        let (a, b) = (mod_feature("examplemod:a"), mod_feature("examplemod:b"));
        add_features(&Biome::PLAINS, &[a, b]);
        add_features(&Biome::DESERT, &[b, a]);
        mod_features::freeze();

        select_features(&[Biome::FOREST.id], VEGETAL_DECORATION);
    }

    #[test]
    fn dry_grass_uses_vanilla_global_feature_index() {
        let step = &OVERWORLD_FEATURES_PER_STEP[9];
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::PatchDryGrassDesert),
            Some(72)
        );
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::PatchDryGrassBadlands),
            Some(74)
        );
        assert_eq!(
            step.iter()
                .position(|feature| *feature == PlacedFeature::TreesJungle),
            Some(10)
        );
    }

    #[test]
    fn biome_selection_keeps_global_indices_and_order() {
        let selected = select_features(&[Biome::SAVANNA.id, Biome::DESERT.id], 9);
        assert!(selected.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(selected.contains(&(72, PlacedFeature::PatchDryGrassDesert)));
        assert!(
            !selected
                .iter()
                .any(|(_, feature)| { *feature == PlacedFeature::PatchDryGrassBadlands })
        );

        let savanna_grass = selected
            .iter()
            .find(|(_, feature)| *feature == PlacedFeature::PatchGrassSavanna)
            .expect("savanna grass must be selected");
        assert_eq!(savanna_grass.0, 15);
    }

    #[test]
    fn selection_deduplicates_biomes_from_neighbor_chunks() {
        let once = select_features(&[Biome::DESERT.id], 9);
        let repeated = select_features(&[Biome::DESERT.id, Biome::DESERT.id, Biome::DESERT.id], 9);
        assert_eq!(once, repeated);
    }

    #[test]
    fn non_overworld_selection_preserves_local_indexing() {
        let selected = select_features(&[Biome::NETHER_WASTES.id], 9);
        assert!(!selected.is_empty());
        assert!(
            selected
                .iter()
                .enumerate()
                .all(|(index, (feature_index, _))| index == *feature_index)
        );
    }
}
