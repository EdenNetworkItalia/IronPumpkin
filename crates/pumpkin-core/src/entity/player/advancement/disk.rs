use super::{AdvancementDataError, AdvancementProgress, CriterionProgress};
use pumpkin_data::game_version::WORLD_VERSION;
use pumpkin_util::identifier::Identifier;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use time::{OffsetDateTime, format_description::FormatItem, macros::format_description};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Progress {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub criteria: BTreeMap<Arc<str>, Date>,
    #[serde(default = "default_done")]
    pub done: bool,
}

const fn default_done() -> bool {
    true
}

#[derive(Deserialize, Serialize)]
struct VanillaFile {
    #[serde(rename = "DataVersion")]
    data_version: i32,
    #[serde(flatten)]
    progress: BTreeMap<Identifier, Progress>,
}

#[derive(Clone, Copy)]
pub(super) struct Date(pub SystemTime);

const DATE_FORMAT: &[FormatItem<'static>] = format_description!(
    "[year]-[month]-[day] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
);

impl Serialize for Date {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let nanos = match self.0.duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos() as i128,
            Err(error) => -(error.duration().as_nanos() as i128),
        };
        let date =
            OffsetDateTime::from_unix_timestamp_nanos(nanos).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(
            &date
                .format(DATE_FORMAT)
                .map_err(serde::ser::Error::custom)?,
        )
    }
}

impl<'de> Deserialize<'de> for Date {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let seconds = OffsetDateTime::parse(&text, DATE_FORMAT)
            .map_err(serde::de::Error::custom)?
            .unix_timestamp();
        let duration = Duration::from_secs(seconds.unsigned_abs());
        let instant = if seconds < 0 {
            UNIX_EPOCH.checked_sub(duration)
        } else {
            UNIX_EPOCH.checked_add(duration)
        };
        instant
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom("invalid advancement date"))
    }
}

/// The advancement ids that vanilla `DataFixers` renames, by the data version of the fix
/// (`AdvancementsRenameFix`). The fix of version 1501 (`AdvancementsFix`) is left out: it renames
/// only recipe advancements of 1.12.
const ID_RENAMES: &[(i32, &str, &str)] = &[
    (
        2100,
        "recipes/misc/sugar",
        "recipes/misc/sugar_from_sugar_cane",
    ),
    (
        2503,
        "recipes/misc/composter",
        "recipes/decorations/composter",
    ),
    (
        2846,
        "husbandry/play_jukebox_in_meadows",
        "adventure/play_jukebox_in_meadows",
    ),
    (
        2846,
        "adventure/caves_and_cliff",
        "adventure/fall_from_world_height",
    ),
    (
        2846,
        "adventure/ride_strider_in_overworld_lava",
        "nether/ride_strider_in_overworld_lava",
    ),
    (4311, "nether/use_lodestone", "adventure/use_lodestone"),
    (
        4769,
        "recipes/building_blocks/chiseled_stone_bricks_stone_from_stonecutting",
        "recipes/building_blocks/chiseled_stone_bricks_from_stone_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/end_stone_brick_slab_from_end_stone_brick_stonecutting",
        "recipes/building_blocks/end_stone_brick_slab_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/end_stone_brick_stairs_from_end_stone_brick_stonecutting",
        "recipes/building_blocks/end_stone_brick_stairs_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/decorations/end_stone_brick_wall_from_end_stone_brick_stonecutting",
        "recipes/decorations/end_stone_brick_wall_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_slab_from_mossy_stone_brick_stonecutting",
        "recipes/building_blocks/mossy_stone_brick_slab_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_stairs_from_mossy_stone_brick_stonecutting",
        "recipes/building_blocks/mossy_stone_brick_stairs_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_wall_from_mossy_stone_brick_stonecutting",
        "recipes/decorations/mossy_stone_brick_wall_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/prismarine_brick_slab_from_prismarine_stonecutting",
        "recipes/building_blocks/prismarine_brick_slab_from_prismarine_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/prismarine_brick_stairs_from_prismarine_stonecutting",
        "recipes/building_blocks/prismarine_brick_stairs_from_prismarine_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/quartz_slab_from_stonecutting",
        "recipes/building_blocks/quartz_slab_from_quartz_block_stonecutting",
    ),
    (
        4769,
        "recipes/decorations/stone_brick_walls_from_stone_stonecutting",
        "recipes/decorations/stone_brick_wall_from_stone_stonecutting",
    ),
];

/// The advancement whose criteria vanilla `CriteriaRenameFix` renames.
const CATALOGUE: &str = "husbandry/complete_catalogue";

/// The criteria of [`CATALOGUE`] that vanilla renames, by the data version of the fix.
const CATALOGUE_RENAMES: &[(i32, &str, &str)] = &[
    (3086, "textures/entity/cat/tabby.png", "minecraft:tabby"),
    (3086, "textures/entity/cat/black.png", "minecraft:black"),
    (3086, "textures/entity/cat/red.png", "minecraft:red"),
    (3086, "textures/entity/cat/siamese.png", "minecraft:siamese"),
    (
        3086,
        "textures/entity/cat/british_shorthair.png",
        "minecraft:british",
    ),
    (3086, "textures/entity/cat/calico.png", "minecraft:calico"),
    (3086, "textures/entity/cat/persian.png", "minecraft:persian"),
    (3086, "textures/entity/cat/ragdoll.png", "minecraft:ragdoll"),
    (3086, "textures/entity/cat/white.png", "minecraft:white"),
    (3086, "textures/entity/cat/jellie.png", "minecraft:jellie"),
    (
        3086,
        "textures/entity/cat/all_black.png",
        "minecraft:all_black",
    ),
    (3097, "minecraft:british", "minecraft:british_shorthair"),
];

/// Upgrades the records of an older file (vanilla `DataFixTypes.ADVANCEMENTS`).
fn upgrade(progress: &mut BTreeMap<Identifier, Progress>, from_version: i32) {
    for &(version, from, to) in ID_RENAMES {
        if version > from_version
            && let Some(record) = progress.remove(&Identifier::vanilla_static(from))
        {
            progress
                .entry(Identifier::vanilla_static(to))
                .or_insert(record);
        }
    }
    let Some(catalogue) = progress.get_mut(&Identifier::vanilla_static(CATALOGUE)) else {
        return;
    };
    for &(version, from, to) in CATALOGUE_RENAMES {
        if version > from_version
            && let Some(date) = catalogue.criteria.remove(from)
        {
            catalogue.criteria.entry(Arc::from(to)).or_insert(date);
        }
    }
}

pub(super) fn decode(bytes: &[u8]) -> Result<BTreeMap<Identifier, Progress>, AdvancementDataError> {
    let json: serde_json::Value =
        serde_json::from_slice(bytes).map_err(AdvancementDataError::Json)?;
    if json.get("DataVersion").is_some() {
        let mut file: VanillaFile =
            serde_json::from_value(json).map_err(AdvancementDataError::Json)?;
        if file.data_version > WORLD_VERSION {
            return Err(AdvancementDataError::Version(file.data_version));
        }
        upgrade(&mut file.progress, file.data_version);
        return Ok(file.progress);
    }

    let legacy: BTreeMap<Identifier, AdvancementProgress> =
        serde_json::from_value(json).map_err(AdvancementDataError::Json)?;
    Ok(legacy
        .into_iter()
        .map(|(id, progress)| {
            let criteria = progress
                .criteria
                .into_iter()
                .filter_map(|(name, CriterionProgress(date))| date.map(|date| (name, Date(date))))
                .collect();
            (
                id,
                Progress {
                    criteria,
                    done: false,
                },
            )
        })
        .collect())
}

pub(super) fn encode(
    progress: BTreeMap<Identifier, Progress>,
) -> Result<String, AdvancementDataError> {
    serde_json::to_string_pretty(&VanillaFile {
        data_version: WORLD_VERSION,
        progress,
    })
    .map_err(AdvancementDataError::Json)
}
