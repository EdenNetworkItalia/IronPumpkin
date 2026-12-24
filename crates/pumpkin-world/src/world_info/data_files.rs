use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};
use pumpkin_nbt::{
    compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag, unread::Unread,
};
use pumpkin_util::math::vector2::Vector2;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::data::safe_file::{
    ReadError, keep_unreadable, read_gzip_or_old, try_exists_with_old, write_replacing,
};
use crate::world_info::{
    LevelData, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldGenSettings, WorldInfoError,
    start_checks::has_region_files,
};

// Vanilla ChunkMap.FORCED_TICKET_LEVEL is the entity-ticking level (31 in 26.4).
const FORCED_TICKET_LEVEL: i32 = 31;
const CHUNK_TICKETS_FILE: &str = "chunk_tickets.dat";
const RAIDS_FILE: &str = "raids.dat";
/// The names of `RaidStatus`. A raid with another one is kept as it was saved.
const RAID_STATUSES: [&str; 4] = ["ongoing", "victory", "loss", "stopped"];
const MAP_INDEX_FILE: &str = "maps/last_id.dat";
pub const NO_MAP_ID: i32 = -1;
pub const MAP_COLORS_LEN: usize = 128 * 128;
pub const MAX_MAP_SCALE: i8 = 4;

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct DataFileRoot<T> {
    #[serde(rename = "data")]
    pub data: T,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WeatherData {
    #[serde(rename = "rain_time", default)]
    pub rain_time: i32,
    #[serde(rename = "raining", default)]
    pub raining: bool,
    #[serde(rename = "thundering", default)]
    pub thundering: bool,
    #[serde(rename = "thunder_time", default)]
    pub thunder_time: i32,
    #[serde(rename = "clear_weather_time", default)]
    pub clear_weather_time: i32,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
}

impl Default for WeatherData {
    fn default() -> Self {
        Self {
            rain_time: 0,
            raining: false,
            thundering: false,
            thunder_time: 0,
            clear_weather_time: -1,
            data_version: 0,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WorldGenSettingsData {
    #[serde(flatten)]
    pub settings: WorldGenSettings,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
    #[serde(rename = "bonus_chest", default)]
    pub bonus_chest: bool,
    #[serde(rename = "generate_structures", default = "default_true")]
    pub generate_structures: bool,
}

const fn default_true() -> bool {
    true
}

impl WorldGenSettingsData {
    #[must_use]
    pub const fn new(settings: WorldGenSettings, data_version: i32) -> Self {
        Self {
            settings,
            data_version,
            bonus_chest: false,
            generate_structures: true,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DimensionClock {
    pub total_ticks: i64,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WorldClocksData {
    pub clocks: std::collections::HashMap<String, DimensionClock>,
    pub data_version: i32,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WanderingTraderData {
    #[serde(rename = "spawn_delay", default = "default_wandering_trader_delay")]
    pub spawn_delay: i32,
    #[serde(rename = "spawn_chance", default = "default_wandering_trader_chance")]
    pub spawn_chance: i32,
    #[serde(rename = "DataVersion", default)]
    pub data_version: i32,
}

pub const DEFAULT_WANDERING_TRADER_SPAWN_DELAY: i32 = 24_000;
pub const DEFAULT_WANDERING_TRADER_SPAWN_CHANCE: i32 = 25;

#[must_use]
pub const fn default_wandering_trader_delay() -> i32 {
    DEFAULT_WANDERING_TRADER_SPAWN_DELAY
}
#[must_use]
pub const fn default_wandering_trader_chance() -> i32 {
    DEFAULT_WANDERING_TRADER_SPAWN_CHANCE
}

impl Default for WanderingTraderData {
    fn default() -> Self {
        Self {
            spawn_delay: default_wandering_trader_delay(),
            spawn_chance: default_wandering_trader_chance(),
            data_version: 0,
        }
    }
}

#[must_use]
pub fn minecraft_data_dir(level_folder: &Path) -> PathBuf {
    level_folder.join("data").join("minecraft")
}

/// Finds overworld data, keeping an existing root copy authoritative over Paper's layout.
pub(super) fn find_overworld_data_file(level_folder: &Path, name: &str) -> Option<PathBuf> {
    let root = minecraft_data_dir(level_folder).join(name);
    // An inspection error is not absence; let the reader report it rather than use stale data.
    // A file that only has its `_old` copy counts as existing: a crash during a save leaves that.
    match try_exists_with_old(&root) {
        Ok(true) | Err(_) => return Some(root),
        Ok(false) => {}
    }

    let overworld = level_folder
        .join("dimensions")
        .join("minecraft")
        .join("overworld");
    let path = minecraft_data_dir(&overworld).join(name);
    match try_exists_with_old(&path) {
        Ok(true) | Err(_) => Some(path),
        Ok(false) => None,
    }
}

/// Ensures the `<world>/data/minecraft/` directory exists.
pub fn ensure_minecraft_data_dir(level_folder: &Path) -> Result<PathBuf, WorldInfoError> {
    let dir = minecraft_data_dir(level_folder);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Saves a data file so that a crash leaves a readable file, and keeps the previous file as `_old`.
fn write_data_file(path: &Path, root: NbtCompound) -> Result<(), WorldInfoError> {
    let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(root)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))?;
    write_replacing(path, &bytes)?;
    Ok(())
}

/// Reads a data file of the world. `Ok(None)`: the file is absent, or it is broken and kept as a
/// copy. `Err`: the read itself failed, so a caller must not put defaults in its place.
fn read_world_file(path: &Path) -> Result<Option<NbtCompound>, WorldInfoError> {
    match read_gzip_or_old(path) {
        Ok(root) => Ok(root),
        Err(ReadError::Io(cause)) => Err(WorldInfoError::Unreadable {
            path: path.to_path_buf(),
            cause,
        }),
        Err(ReadError::Nbt(_)) => Ok(None),
    }
}

/// Reads weather from the root data directory, falling back to Paper's overworld directory.
///
/// Returns defaults if neither file exists or the selected file and its `_old` copy cannot be read.
/// An unreadable root file remains authoritative; it does not trigger the Paper fallback.
#[must_use]
pub fn read_weather(level_folder: &Path) -> WeatherData {
    let Some(path) = find_overworld_data_file(level_folder, "weather.dat") else {
        return WeatherData::default();
    };
    // The read logs a failure and keeps a copy of the unreadable file.
    let Ok(Some(compound)) = read_gzip_or_old(&path) else {
        return WeatherData::default();
    };
    let data_compound = compound.get_compound("data");
    let c = data_compound.as_ref().map_or(&compound, |v| v);
    WeatherData {
        clear_weather_time: c.get_int("clear_weather_time").unwrap_or(0),
        rain_time: c.get_int("rain_time").unwrap_or(0),
        thunder_time: c.get_int("thunder_time").unwrap_or(0),
        raining: c.get_bool("raining").unwrap_or(false),
        thundering: c.get_bool("thundering").unwrap_or(false),
        data_version: compound
            .get_int("DataVersion")
            .or_else(|| c.get_int("DataVersion"))
            .unwrap_or(0),
    }
}

pub fn write_weather(level_folder: &Path, data: &WeatherData) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("weather.dat");
    let mut data_comp = NbtCompound::new();
    data_comp.put_int("clear_weather_time", data.clear_weather_time);
    data_comp.put_int("rain_time", data.rain_time);
    data_comp.put_int("thunder_time", data.thunder_time);
    data_comp.put_bool("raining", data.raining);
    data_comp.put_bool("thundering", data.thundering);
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data.data_version);
    root.put_compound("data", data_comp);
    write_data_file(&path, root)
}

/// Reads persistent `/forceload` chunks for one dimension.
pub fn read_forced_chunks(dimension_folder: &Path) -> Vec<Vector2<i32>> {
    let path = minecraft_data_dir(dimension_folder).join(CHUNK_TICKETS_FILE);
    match read_ticket_storage(&path) {
        Ok(Some(root)) => match root
            .get_compound("data")
            .ok_or_else(|| {
                WorldInfoError::DeserializationError(
                    "chunk_tickets.dat has no data compound".to_string(),
                )
            })
            .and_then(ticket_list)
        {
            Ok(tickets) => tickets
                .iter()
                .filter_map(|tag| match tag {
                    NbtTag::Compound(ticket) if is_forced_ticket(ticket) => {
                        match ticket.get_int_array("chunk_pos") {
                            Some([x, z]) => Some(Vector2::new(*x, *z)),
                            _ => None,
                        }
                    }
                    _ => None,
                })
                .collect(),
            Err(error) => {
                warn!(
                    "Failed to read forced chunks from {}: {error}",
                    path.display()
                );
                Vec::new()
            }
        },
        Ok(None) => match migrate_legacy_forced_chunks(dimension_folder) {
            Ok(chunks) => chunks,
            Err(error) => {
                warn!("Failed to migrate forced chunks: {error}");
                Vec::new()
            }
        },
        Err(error) => {
            warn!(
                "Failed to read forced chunks from {}: {error}",
                path.display()
            );
            Vec::new()
        }
    }
}

fn read_ticket_storage(path: &Path) -> Result<Option<NbtCompound>, WorldInfoError> {
    read_gzip_or_old(path).map_err(|error| WorldInfoError::DeserializationError(error.to_string()))
}

fn ticket_list(data: &NbtCompound) -> Result<&[NbtTag], WorldInfoError> {
    match data.get("tickets") {
        None => Ok(&[]),
        Some(NbtTag::List(tickets))
            if tickets.iter().all(|tag| matches!(tag, NbtTag::Compound(_))) =>
        {
            Ok(tickets)
        }
        _ => Err(WorldInfoError::DeserializationError(
            "chunk_tickets.dat has an invalid tickets list".to_string(),
        )),
    }
}

fn is_forced_ticket(ticket: &NbtCompound) -> bool {
    matches!(
        ticket.get_string("type"),
        Some("minecraft:forced" | "forced")
    )
}

fn migrate_legacy_forced_chunks(
    dimension_folder: &Path,
) -> Result<Vec<Vector2<i32>>, WorldInfoError> {
    let path = minecraft_data_dir(dimension_folder).join("forced_chunks.dat");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let root = read_gzip_compound_tag(file)
        .map_err(|error| WorldInfoError::DeserializationError(error.to_string()))?;
    let chunks = root.get_list("chunks").ok_or_else(|| {
        WorldInfoError::DeserializationError("forced_chunks.dat has no chunks list".to_string())
    })?;
    let chunks: Vec<_> = chunks
        .iter()
        .map(|tag| match tag {
            NbtTag::IntArray(coords) if coords.len() == 2 => Ok(Vector2::new(coords[0], coords[1])),
            _ => Err(WorldInfoError::DeserializationError(
                "forced_chunks.dat has an invalid chunk position".to_string(),
            )),
        })
        .collect::<Result<_, _>>()?;

    // The imported file stays. `chunk_tickets.dat` is read instead of it from now on.
    write_forced_chunks(dimension_folder, chunks.iter().copied())?;
    Ok(chunks)
}

/// Saves persistent `/forceload` chunks for one dimension.
pub fn write_forced_chunks(
    dimension_folder: &Path,
    chunks: impl IntoIterator<Item = Vector2<i32>>,
) -> Result<(), WorldInfoError> {
    let directory = ensure_minecraft_data_dir(dimension_folder)?;
    let path = directory.join(CHUNK_TICKETS_FILE);
    let existing = read_ticket_storage(&path)?;
    let is_new = existing.is_none();
    let mut root = existing.unwrap_or_else(|| {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        root
    });
    let mut data = match root.get("data") {
        Some(NbtTag::Compound(data)) => data.clone(),
        None if is_new => NbtCompound::new(),
        _ => {
            return Err(WorldInfoError::DeserializationError(
                "chunk_tickets.dat has an invalid data compound".to_string(),
            ));
        }
    };
    let mut tickets = ticket_list(&data)?.to_vec();
    tickets.retain(|tag| !matches!(tag, NbtTag::Compound(ticket) if is_forced_ticket(ticket)));

    let mut forced_chunks: Vec<_> = chunks.into_iter().collect();
    forced_chunks.sort_unstable_by_key(|pos| (pos.x, pos.y));
    forced_chunks.dedup();
    for pos in forced_chunks {
        let mut ticket = NbtCompound::new();
        ticket.put("chunk_pos", NbtTag::IntArray(vec![pos.x, pos.y]));
        ticket.put_string("type", "minecraft:forced".to_string());
        ticket.put_int("level", FORCED_TICKET_LEVEL);
        tickets.push(NbtTag::Compound(ticket));
    }
    data.put_list("tickets", tickets);
    root.put_compound("data", data);
    write_data_file(&path, root)
}

#[must_use]
pub fn json_to_nbt_tag(val: &serde_json::Value) -> NbtTag {
    match val {
        serde_json::Value::Null => NbtTag::End,
        serde_json::Value::Bool(b) => NbtTag::Byte(i8::from(*b)),
        serde_json::Value::Number(n) => n.as_i64().map_or_else(
            || n.as_f64().map_or(NbtTag::End, NbtTag::Double),
            |i| i32::try_from(i).map_or(NbtTag::Long(i), NbtTag::Int),
        ),
        serde_json::Value::String(s) => NbtTag::String(s.clone().into()),
        serde_json::Value::Array(arr) => NbtTag::List(arr.iter().map(json_to_nbt_tag).collect()),
        serde_json::Value::Object(map) => {
            let mut compound = NbtCompound::new();
            for (k, v) in map {
                compound.put(k, json_to_nbt_tag(v));
            }
            NbtTag::Compound(compound)
        }
    }
}

#[must_use]
pub fn nbt_tag_to_json(tag: &NbtTag) -> serde_json::Value {
    match tag {
        NbtTag::Byte(b) => serde_json::Value::Number((*b).into()),
        NbtTag::Short(s) => serde_json::Value::Number((*s).into()),
        NbtTag::Int(i) => serde_json::Value::Number((*i).into()),
        NbtTag::Long(l) => serde_json::Value::Number((*l).into()),
        NbtTag::Float(f) => serde_json::Number::from_f64(*f as f64)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtTag::Double(d) => serde_json::Number::from_f64(*d)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtTag::String(s) => serde_json::Value::String(s.to_string()),
        NbtTag::List(list) => serde_json::Value::Array(list.iter().map(nbt_tag_to_json).collect()),
        NbtTag::Compound(comp) => {
            let mut map = serde_json::Map::new();
            for (k, v) in &comp.child_tags {
                map.insert(k.to_string(), nbt_tag_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        NbtTag::ByteArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|b| serde_json::Value::Number((*b).into()))
                .collect(),
        ),
        NbtTag::IntArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|i| serde_json::Value::Number((*i).into()))
                .collect(),
        ),
        NbtTag::LongArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|l| serde_json::Value::Number((*l).into()))
                .collect(),
        ),
        NbtTag::End => serde_json::Value::Null,
    }
}

fn world_gen_settings_paths(level_folder: &Path) -> [PathBuf; 2] {
    // Support world generation settings locations used by vanilla and Paper-derived 26.x worlds.
    [
        minecraft_data_dir(level_folder).join("world_gen_settings.dat"),
        level_folder
            .join("dimensions")
            .join("minecraft")
            .join("overworld")
            .join("data")
            .join("minecraft")
            .join("world_gen_settings.dat"),
    ]
}

/// The generation settings of a world, or `None` when the world has none.
///
/// # Errors
/// The file cannot be read now, or it is broken and the world has region files: another generator
/// would make other terrain next to them. Without region files a broken file gives `None`.
pub fn load_world_gen_settings(
    level_folder: &Path,
) -> Result<Option<WorldGenSettings>, WorldInfoError> {
    for path in world_gen_settings_paths(level_folder) {
        if !try_exists_with_old(&path)? {
            continue;
        }
        let root = read_world_file(&path)?;
        if let Some(settings) = root.as_ref().and_then(parse_world_gen_settings) {
            return Ok(Some(settings));
        }
        if root.is_some() {
            keep_unreadable(&path, &"it has no seed");
        }
        if has_region_files(level_folder)? {
            return Err(WorldInfoError::BrokenWorldGenSettings { path });
        }
        return Ok(None);
    }
    Ok(None)
}

#[must_use]
pub fn read_world_gen_settings(level_folder: &Path) -> Option<WorldGenSettings> {
    load_world_gen_settings(level_folder).unwrap_or_else(|error| {
        warn!("{error}");
        None
    })
}

fn parse_dimension(name: &str, dimension: &NbtCompound) -> Option<crate::world_info::Dimension> {
    let dim_type = dimension.get_string("type").unwrap_or(name).to_string();
    let gen_c = dimension.get_compound("generator")?;
    let generator_type = gen_c
        .get_string("type")
        .unwrap_or("minecraft:noise")
        .to_string();
    let settings = gen_c
        .get_string("settings")
        .map(|s| crate::world_info::GeneratorSettings::Reference(s.to_string()))
        .or_else(|| {
            gen_c.get_compound("settings").map(|settings_c| {
                let json_val = nbt_tag_to_json(&NbtTag::Compound(settings_c.clone()));
                crate::world_info::GeneratorSettings::Compound(json_val)
            })
        });
    let biome_source = gen_c.get_compound("biome_source").map(|bs_c| {
        let biome_type = bs_c
            .get_string("type")
            .unwrap_or("minecraft:multi_noise")
            .to_string();
        if let Some(preset) = bs_c.get_string("preset") {
            crate::world_info::BiomeSource::WithPreset {
                preset: preset.to_string(),
                biome_type,
            }
        } else if let Some(biome) = bs_c.get_string("biome") {
            crate::world_info::BiomeSource::Fixed {
                biome: biome.to_string(),
                biome_type,
            }
        } else {
            crate::world_info::BiomeSource::Simple { biome_type }
        }
    });
    Some(crate::world_info::Dimension {
        generator: crate::world_info::Generator {
            settings,
            biome_source,
            generator_type,
        },
        dimension_type: dim_type,
    })
}

fn parse_world_gen_settings(root: &NbtCompound) -> Option<WorldGenSettings> {
    let c = world_gen_settings_payload(root)?;
    let seed = c.get_long("seed")?;
    let mut dimensions = std::collections::HashMap::new();
    if let Some(dims_comp) = c.get_compound("dimensions") {
        for (dim_name, dim_tag) in &dims_comp.child_tags {
            if let NbtTag::Compound(dim_c) = dim_tag
                && let Some(dimension) = parse_dimension(dim_name, dim_c)
            {
                dimensions.insert(dim_name.to_string(), dimension);
            }
        }
    }
    Some(WorldGenSettings { seed, dimensions })
}

fn world_gen_settings_payload(mut compound: &NbtCompound) -> Option<&NbtCompound> {
    loop {
        if compound.get_long("seed").is_some() {
            return Some(compound);
        }

        compound = compound
            .get_compound("data")
            .or_else(|| compound.get_compound("Data"))?;
    }
}

/// Writes `world_gen_settings.dat`. The keys of the saved file that this server does not model
/// stay, and a dimension that did not change stays as it was saved.
pub fn write_world_gen_settings(
    level_folder: &Path,
    settings: &WorldGenSettings,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("world_gen_settings.dat");

    let mut inner = NbtCompound::new();
    for saved in world_gen_settings_paths(level_folder) {
        if try_exists_with_old(&saved)? {
            if let Some(root) = read_world_file(&saved)?
                && let Some(payload) = world_gen_settings_payload(&root)
            {
                inner = payload.clone();
            }
            break;
        }
    }
    inner.child_tags.remove("DataVersion");
    inner.put_long("seed", settings.seed);
    if !inner.has("generate_structures") {
        inner.put_bool("generate_structures", true);
    }
    if !inner.has("bonus_chest") {
        inner.put_bool("bonus_chest", false);
    }

    let mut dims_comp = inner
        .get_compound("dimensions")
        .cloned()
        .unwrap_or_default();
    for (dim_name, dim) in &settings.dimensions {
        let saved = dims_comp.get_compound(dim_name);
        let parsed = saved.and_then(|saved| parse_dimension(dim_name, saved));
        if parsed.as_ref() != Some(dim) {
            let saved = saved.cloned().unwrap_or_default();
            dims_comp.put_compound(dim_name, dimension_to_nbt(saved, parsed.as_ref(), dim));
        }
    }
    inner.put_compound("dimensions", dims_comp);

    write_data_file(&path, saved_data(inner, data_version))
}

/// Changes the modelled keys of a saved dimension in which `saved` differs from `dim`.
fn dimension_to_nbt(
    mut dim_comp: NbtCompound,
    saved: Option<&crate::world_info::Dimension>,
    dim: &crate::world_info::Dimension,
) -> NbtCompound {
    if saved.is_none_or(|saved| saved.dimension_type != dim.dimension_type) {
        dim_comp.put_string("type", dim.dimension_type.clone());
    }
    let saved = saved.map(|saved| &saved.generator);
    let mut gen_comp = dim_comp
        .get_compound("generator")
        .cloned()
        .unwrap_or_default();
    if saved.is_none_or(|saved| saved.generator_type != dim.generator.generator_type) {
        gen_comp.put_string("type", dim.generator.generator_type.clone());
    }
    if saved.is_none_or(|saved| saved.settings != dim.generator.settings) {
        gen_comp.child_tags.remove("settings");
        match &dim.generator.settings {
            Some(crate::world_info::GeneratorSettings::Reference(r)) => {
                gen_comp.put_string("settings", r.clone());
            }
            Some(crate::world_info::GeneratorSettings::Compound(json_val)) => {
                gen_comp.put("settings", json_to_nbt_tag(json_val));
            }
            None => {}
        }
    }
    if saved.is_none_or(|saved| saved.biome_source != dim.generator.biome_source) {
        gen_comp.child_tags.remove("biome_source");
        if let Some(bs) = &dim.generator.biome_source {
            let mut bs_comp = NbtCompound::new();
            match bs {
                crate::world_info::BiomeSource::WithPreset { preset, biome_type } => {
                    bs_comp.put_string("preset", preset.clone());
                    bs_comp.put_string("type", biome_type.clone());
                }
                crate::world_info::BiomeSource::Fixed { biome, biome_type } => {
                    bs_comp.put_string("biome", biome.clone());
                    bs_comp.put_string("type", biome_type.clone());
                }
                crate::world_info::BiomeSource::Simple { biome_type } => {
                    bs_comp.put_string("type", biome_type.clone());
                }
            }
            gen_comp.put_compound("biome_source", bs_comp);
        }
    }
    dim_comp.put_compound("generator", gen_comp);
    dim_comp
}

/// Vanilla `SavedDataStorage.encodeUnchecked`: the version is beside the value. Inside `data`, a
/// codec that reads every key as an entry (game rules, clocks) reports it as an error.
fn saved_data(data: NbtCompound, data_version: i32) -> NbtCompound {
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", data);
    root
}

#[must_use]
pub fn game_rules_to_nbt(level: &LevelData, data_version: i32) -> NbtCompound {
    let mut inner = NbtCompound::new();
    for rule in GameRule::all() {
        if !level.is_game_rule_enabled(rule) {
            continue;
        }
        let key = format!("minecraft:{rule}");
        match level.game_rules.get(rule) {
            GameRuleValue::Bool(b) => inner.put(&key, NbtTag::Byte(i8::from(*b))),
            GameRuleValue::Int(i) => inner.put(&key, NbtTag::Int(*i as i32)),
        }
    }

    saved_data(inner, data_version)
}

#[must_use]
pub fn game_rules_from_nbt(root: &NbtCompound) -> GameRuleRegistry {
    parse_game_rules(root).0
}

/// The registry of a saved file, and whether the file has a value that the registry does not take.
fn parse_game_rules(root: &NbtCompound) -> (GameRuleRegistry, bool) {
    let mut registry = GameRuleRegistry::default();
    let mut rejected = false;

    let Some(inner) = root.get_compound("data") else {
        warn!("game_rules.dat missing 'data' compound, using defaults");
        return (registry, true);
    };

    for rule in GameRule::all() {
        let key = format!("minecraft:{rule}");
        if !inner.has(&key) {
            continue;
        }
        match registry.get_mut(rule) {
            GameRuleValue::Bool(b) => {
                if let Some(v) = inner.get_byte(&key) {
                    *b = v != 0;
                } else {
                    warn!("Game rule {key} has no boolean value, using the default");
                    rejected = true;
                }
            }
            GameRuleValue::Int(i) => {
                let Some(v) = inner.get_int(&key) else {
                    warn!("Game rule {key} has no integer value, using the default");
                    rejected = true;
                    continue;
                };
                // Vanilla `Codec.intRange`: an out of range value keeps the default.
                if rule
                    .int_bounds()
                    .is_some_and(|(min, max)| !(min..=max).contains(&v))
                {
                    warn!("Game rule {key} value {v} is out of range, using the default");
                    rejected = true;
                } else {
                    *i = i64::from(v);
                }
            }
        }
    }

    (registry, rejected)
}

/// Reads gamerules from the root data directory, falling back to Paper's overworld directory.
///
/// Missing or invalid rules retain their defaults, and a file with an invalid value is kept as a
/// copy. File access or decoding failures of the file and its `_old` copy also return defaults
/// rather than falling back from an unreadable root file to a Paper copy.
#[must_use]
pub fn read_game_rules(level_folder: &Path) -> GameRuleRegistry {
    let Some(path) = find_overworld_data_file(level_folder, "game_rules.dat") else {
        return GameRuleRegistry::default();
    };

    // The read logs a failure and keeps a copy of the unreadable file.
    let Ok(Some(compound)) = read_gzip_or_old(&path) else {
        return GameRuleRegistry::default();
    };
    let (registry, rejected) = parse_game_rules(&compound);
    if rejected {
        keep_unreadable(&path, &"a game rule does not read");
    }
    registry
}

/// Writes `game_rules.dat`. A saved key that this world does not write stays: a rule of an absent
/// mod, and a rule whose feature is off.
pub fn write_game_rules(
    level_folder: &Path,
    level: &LevelData,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("game_rules.dat");

    let mut root = game_rules_to_nbt(level, data_version);
    if let Some(saved_path) = find_overworld_data_file(level_folder, "game_rules.dat")
        && let Some(saved) = read_world_file(&saved_path)?
        && let Some(saved) = saved.get_compound("data")
        && let Some(NbtTag::Compound(data)) = root.child_tags.get_mut("data")
    {
        let mut unread = Unread::<NbtCompound>::default();
        for (key, tag) in &saved.child_tags {
            // Older builds wrote the version inside `data`.
            if &**key != "DataVersion" {
                unread.keep(key, tag.clone());
            }
        }
        unread.write_into(data);
    }

    write_data_file(&path, root)
}

#[must_use]
pub fn read_world_clocks(level_folder: &Path) -> WorldClocksData {
    let path = minecraft_data_dir(level_folder).join("world_clocks.dat");
    // The read logs a failure and keeps a copy of the unreadable file.
    match read_gzip_or_old(&path) {
        Ok(Some(compound)) => world_clocks_from_nbt(&compound),
        Ok(None) | Err(_) => WorldClocksData::default(),
    }
}

fn world_clocks_from_nbt(root: &NbtCompound) -> WorldClocksData {
    let mut result = WorldClocksData::default();

    let Some(inner) = root.get_compound("data") else {
        return result;
    };

    // Older builds wrote the version inside `data`.
    result.data_version = root
        .get_int("DataVersion")
        .or_else(|| inner.get_int("DataVersion"))
        .unwrap_or(0);

    for (key, tag) in &inner.child_tags {
        if let NbtTag::Compound(dim_compound) = tag {
            let total_ticks = dim_compound.get_long("total_ticks").unwrap_or(0);
            result
                .clocks
                .insert(key.to_string(), DimensionClock { total_ticks });
        }
    }

    result
}

pub fn write_world_clocks(
    level_folder: &Path,
    clocks: &WorldClocksData,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("world_clocks.dat");

    // Vanilla `ClockState` also has `partial_tick`, `rate` and `paused`: they stay as saved.
    let mut inner = read_world_file(&path)?
        .and_then(|root| root.get_compound("data").cloned())
        .unwrap_or_default();
    // Older builds wrote the version inside `data`.
    inner.child_tags.remove("DataVersion");
    for (dim_name, clock) in &clocks.clocks {
        let mut dim_compound = inner.get_compound(dim_name).cloned().unwrap_or_default();
        dim_compound.put_long("total_ticks", clock.total_ticks);
        inner.put_compound(dim_name, dim_compound);
    }

    write_data_file(&path, saved_data(inner, clocks.data_version))
}

/// Reads trader spawn settings, preferring root data over Paper's overworld copy.
///
/// Accepts current and legacy field names in wrapped or unwrapped payloads. Missing data
/// and file access or decoding failures of the file and its `_old` copy use defaults without
/// bypassing an existing root file.
#[must_use]
pub fn read_wandering_trader(level_folder: &Path) -> WanderingTraderData {
    let Some(path) = find_overworld_data_file(level_folder, "wandering_trader.dat") else {
        return WanderingTraderData::default();
    };
    // The read logs a failure and keeps a copy of the unreadable file.
    let Ok(Some(compound)) = read_gzip_or_old(&path) else {
        return WanderingTraderData::default();
    };
    let data_compound = compound.get_compound("data");
    let c = data_compound.as_ref().map_or(&compound, |v| v);
    let data_version = compound
        .get_int("DataVersion")
        .or_else(|| c.get_int("DataVersion"))
        .unwrap_or(0);
    WanderingTraderData {
        spawn_delay: c
            .get_int("spawn_delay")
            .or_else(|| c.get_int("WanderingTraderSpawnDelay"))
            .unwrap_or(24_000),
        spawn_chance: c
            .get_int("spawn_chance")
            .or_else(|| c.get_int("WanderingTraderSpawnChance"))
            .unwrap_or(25),
        data_version,
    }
}

pub fn write_wandering_trader(
    level_folder: &Path,
    data: &WanderingTraderData,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("wandering_trader.dat");
    let mut data_comp = NbtCompound::new();
    data_comp.put_int("spawn_delay", data.spawn_delay);
    data_comp.put_int("spawn_chance", data.spawn_chance);
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data.data_version);
    root.put_compound("data", data_comp);
    write_data_file(&path, root)
}

pub fn write_custom_boss_events_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("custom_boss_events.dat");
    if try_exists_with_old(&path).unwrap_or(true) {
        return Ok(());
    }

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", NbtCompound::new());

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

/// Creates an empty root scheduled-events file only when neither supported layout has one.
///
/// Preserves imported events without loading or executing them. A path inspection error
/// also prevents stub creation so potentially existing events are not shadowed.
///
/// # Errors
/// Returns an error if directory creation, file creation, or NBT serialization fails.
pub fn write_scheduled_events_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    // Until events can be loaded, do not shadow imported events with an empty root file.
    if find_overworld_data_file(level_folder, "scheduled_events.dat").is_some() {
        return Ok(());
    }
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("scheduled_events.dat");

    let mut inner = NbtCompound::new();
    inner.put("events", NbtTag::List(vec![]));
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_random_sequences_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("random_sequences.dat");
    if try_exists_with_old(&path).unwrap_or(true) {
        return Ok(());
    }

    let mut inner = NbtCompound::new();
    inner.put_int("salt", 0);
    inner.put_compound("sequences", NbtCompound::new());
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

/// The content of `random_sequences.dat`, in the shape of vanilla `RandomSequences.CODEC`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RandomSequencesData {
    pub salt: i32,
    pub include_world_seed: bool,
    pub include_sequence_id: bool,
    /// The 128-bit Xoroshiro state `(lo, hi)` of each sequence, by sequence id.
    pub sequences: BTreeMap<String, (i64, i64)>,
    pub data_version: i32,
}

impl Default for RandomSequencesData {
    fn default() -> Self {
        Self {
            salt: 0,
            include_world_seed: true,
            include_sequence_id: true,
            sequences: BTreeMap::new(),
            data_version: 0,
        }
    }
}

/// Reads `random_sequences.dat`. A missing file, or an unreadable file with an unreadable `_old`
/// copy, gives the defaults. An entry with no valid `source` is skipped.
#[must_use]
pub fn read_random_sequences(level_folder: &Path) -> RandomSequencesData {
    let path = minecraft_data_dir(level_folder).join("random_sequences.dat");
    // The read logs a failure and keeps a copy of the unreadable file.
    let Ok(Some(compound)) = read_gzip_or_old(&path) else {
        return RandomSequencesData::default();
    };
    let data_compound = compound.get_compound("data");
    let c = data_compound.as_ref().map_or(&compound, |v| v);
    let mut data = RandomSequencesData {
        salt: c.get_int("salt").unwrap_or(0),
        include_world_seed: c.get_bool("include_world_seed").unwrap_or(true),
        include_sequence_id: c.get_bool("include_sequence_id").unwrap_or(true),
        sequences: BTreeMap::new(),
        data_version: compound.get_int("DataVersion").unwrap_or(0),
    };
    if let Some(sequences) = c.get_compound("sequences") {
        for (id, tag) in &sequences.child_tags {
            if let Some(state) = sequence_state(tag) {
                data.sequences.insert(id.to_string(), state);
            } else {
                warn!("random_sequences.dat: the sequence {id} has no source, it is kept");
            }
        }
    }
    data
}

fn sequence_state(entry: &NbtTag) -> Option<(i64, i64)> {
    match entry.extract_compound()?.get_long_array("source")? {
        [lo, hi] => Some((*lo, *hi)),
        _ => None,
    }
}

/// Writes `random_sequences.dat`. The file is complete or unchanged: a crash during the write
/// leaves the old file. A saved sequence that does not read stays.
pub fn write_random_sequences(
    level_folder: &Path,
    data: &RandomSequencesData,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let mut sequences = NbtCompound::new();
    for (id, (lo, hi)) in &data.sequences {
        let mut entry = NbtCompound::new();
        entry.put("source", NbtTag::LongArray(vec![*lo, *hi]));
        sequences.put_compound(id, entry);
    }
    let path = dir.join("random_sequences.dat");
    if let Some(saved) = read_world_file(&path)?
        && let Some(saved) = saved
            .get_compound("data")
            .unwrap_or(&saved)
            .get_compound("sequences")
    {
        let mut unread = Unread::<NbtCompound>::default();
        for (id, tag) in &saved.child_tags {
            if sequence_state(tag).is_none() {
                unread.keep(id, tag.clone());
            }
        }
        unread.write_into(&mut sequences);
    }
    let mut inner = NbtCompound::new();
    inner.put_int("salt", data.salt);
    // Vanilla leaves a default option out of the file.
    if !data.include_world_seed {
        inner.put_bool("include_world_seed", false);
    }
    if !data.include_sequence_id {
        inner.put_bool("include_sequence_id", false);
    }
    inner.put_compound("sequences", sequences);
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data.data_version);
    root.put_compound("data", inner);

    write_data_file(&path, root)
}

pub fn write_scoreboard_stub(level_folder: &Path, data_version: i32) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("scoreboard.dat");
    if try_exists_with_old(&path).unwrap_or(true) {
        return Ok(());
    }

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", NbtCompound::new());

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

pub fn write_stopwatches_stub(
    level_folder: &Path,
    data_version: i32,
) -> Result<(), WorldInfoError> {
    let dir = ensure_minecraft_data_dir(level_folder)?;
    let path = dir.join("stopwatches.dat");
    if try_exists_with_old(&path).unwrap_or(true) {
        return Ok(());
    }

    let mut inner = NbtCompound::new();
    inner.put_compound("stopwatches", NbtCompound::new());
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", data_version);
    root.put_compound("data", inner);

    let file = File::create(&path)?;
    pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, file)
        .map_err(|e| WorldInfoError::SerializationError(e.to_string()))
}

#[derive(Clone, PartialEq, Debug)]
pub struct RaidSaveEntry {
    pub id: i32,
    pub started: bool,
    pub active: bool,
    pub ticks_active: i64,
    pub raid_omen_level: i32,
    pub groups_spawned: i32,
    pub cooldown_ticks: i32,
    pub post_raid_ticks: i32,
    pub total_health: f32,
    pub group_count: i32,
    pub status: String,
    pub center: [i32; 3],
    pub heroes_of_the_village: Vec<uuid::Uuid>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RaidsData {
    pub raids: Vec<RaidSaveEntry>,
    pub next_id: i32,
    pub tick: i32,
}

impl Default for RaidsData {
    fn default() -> Self {
        Self {
            raids: Vec::new(),
            next_id: 1,
            tick: 0,
        }
    }
}

const fn uuid_to_int_array(uuid: uuid::Uuid) -> [i32; 4] {
    let bits = uuid.as_u128();
    [
        (bits >> 96) as i32,
        (bits >> 64) as i32,
        (bits >> 32) as i32,
        bits as i32,
    ]
}

fn int_array_to_uuid(arr: &[i32]) -> Option<uuid::Uuid> {
    if arr.len() != 4 {
        return None;
    }
    let bits = (u128::from(arr[0] as u32) << 96)
        | (u128::from(arr[1] as u32) << 64)
        | (u128::from(arr[2] as u32) << 32)
        | u128::from(arr[3] as u32);
    Some(uuid::Uuid::from_u128(bits))
}

fn parse_raid_entry(tag: &NbtTag) -> Option<RaidSaveEntry> {
    let compound = tag.extract_compound()?;
    let status = compound.get_string("status")?;
    if !RAID_STATUSES.contains(&status) {
        return None;
    }
    let center = match compound.get_int_array("center") {
        Some([x, y, z]) => [*x, *y, *z],
        _ => return None,
    };
    let heroes_of_the_village = compound
        .get_list("heroes_of_the_village")
        .map(|list| {
            list.iter()
                .filter_map(|tag| match tag {
                    NbtTag::IntArray(arr) => int_array_to_uuid(arr),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    Some(RaidSaveEntry {
        id: compound.get_int("id")?,
        started: compound.get_bool("started")?,
        active: compound.get_bool("active")?,
        ticks_active: compound.get_long("ticks_active")?,
        raid_omen_level: compound.get_int("raid_omen_level")?,
        groups_spawned: compound.get_int("groups_spawned")?,
        cooldown_ticks: compound.get_int("cooldown_ticks")?,
        post_raid_ticks: compound.get_int("post_raid_ticks")?,
        total_health: compound.get_float("total_health")?,
        group_count: compound.get_int("group_count")?,
        status: status.to_string(),
        center,
        heroes_of_the_village,
    })
}

/// Reads the `data` compound of a saved data file in `data/minecraft`. A failed read logs the
/// failure, keeps a copy of the unreadable file and reads its `_old` copy instead.
pub fn read_saved_data(
    dimension_folder: &Path,
    name: &str,
) -> Result<Option<NbtCompound>, WorldInfoError> {
    let path = minecraft_data_dir(dimension_folder).join(name);
    let root = match read_gzip_or_old(&path) {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(None),
        Err(ReadError::Io(cause)) => return Err(WorldInfoError::Unreadable { path, cause }),
        Err(error) => return Err(WorldInfoError::DeserializationError(error.to_string())),
    };
    let Some(data) = root.get_compound("data") else {
        keep_unreadable(&path, &"missing 'data' compound");
        return Err(WorldInfoError::DeserializationError(
            "missing 'data' compound".into(),
        ));
    };
    Ok(Some(data.clone()))
}

/// The saved `data` compound whose unread entries a write keeps. A broken file has none: its copy
/// is kept. A file that cannot be read now stops the write.
fn saved_data_to_keep(
    dimension_folder: &Path,
    name: &str,
) -> Result<Option<NbtCompound>, WorldInfoError> {
    match read_saved_data(dimension_folder, name) {
        Ok(data) => Ok(data),
        Err(error @ WorldInfoError::Unreadable { .. }) => Err(error),
        Err(_) => Ok(None),
    }
}

/// The highest map id with a file in `data/minecraft/maps`, `_old` copies included, or
/// [`NO_MAP_ID`].
pub fn highest_map_file(level_folder: &Path) -> io::Result<i32> {
    let entries = match fs::read_dir(minecraft_data_dir(level_folder).join("maps")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(NO_MAP_ID),
        Err(error) => return Err(error),
    };
    let mut highest = NO_MAP_ID;
    for entry in entries {
        let name = entry?.file_name();
        let id = name.to_str().and_then(|name| {
            name.strip_suffix(".dat")
                .or_else(|| name.strip_suffix(".dat_old"))?
                .parse()
                .ok()
        });
        highest = highest.max(id.unwrap_or(NO_MAP_ID));
    }
    Ok(highest)
}

fn get_lenient_i32(compound: &NbtCompound, key: &str) -> Option<i32> {
    match compound.get(key)? {
        NbtTag::Byte(v) => Some(i32::from(*v)),
        NbtTag::Short(v) => Some(i32::from(*v)),
        NbtTag::Int(v) => Some(*v),
        NbtTag::Long(v) => Some(*v as i32),
        _ => None,
    }
}

fn get_lenient_i8(compound: &NbtCompound, key: &str) -> Option<i8> {
    match compound.get(key)? {
        NbtTag::Byte(v) => Some(*v),
        NbtTag::Short(v) => Some(*v as i8),
        NbtTag::Int(v) => Some(*v as i8),
        NbtTag::Long(v) => Some(*v as i8),
        _ => None,
    }
}

fn get_lenient_bool(compound: &NbtCompound, key: &str) -> Option<bool> {
    get_lenient_i32(compound, key).map(|v| v != 0)
}

#[derive(Clone, PartialEq, Debug)]
pub struct MapBannerSaveData {
    pub pos: [i32; 3],
    pub color: String,
    pub name: Option<NbtTag>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MapFrameSaveData {
    pub pos: [i32; 3],
    pub rotation: i32,
    pub entity_id: i32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct MapSavedData {
    pub dimension: String,
    pub center_x: i32,
    pub center_z: i32,
    pub scale: i8,
    pub colors: Box<[u8; MAP_COLORS_LEN]>,
    pub tracking_position: bool,
    pub unlimited_tracking: bool,
    pub locked: bool,
    pub banners: Vec<MapBannerSaveData>,
    pub frames: Vec<MapFrameSaveData>,
}

/// Reads the last allocated map ID from `data/minecraft/maps/last_id.dat` (vanilla `MapIndex.CODEC`).
pub fn read_map_index(level_folder: &Path) -> Result<Option<i32>, WorldInfoError> {
    let Some(data) = read_saved_data(level_folder, MAP_INDEX_FILE)? else {
        return Ok(None);
    };
    Ok(Some(get_lenient_i32(&data, "map").unwrap_or(NO_MAP_ID)))
}

/// Saves the last allocated map ID to `data/minecraft/maps/last_id.dat` (vanilla `MapIndex.CODEC`).
pub fn write_map_index(level_folder: &Path, last_map_id: i32) -> Result<(), WorldInfoError> {
    let mut inner = NbtCompound::new();
    inner.put_int("map", last_map_id);
    write_saved_data(level_folder, MAP_INDEX_FILE, inner)
}

fn parse_block_pos_array(compound: &NbtCompound, key: &str) -> Option<[i32; 3]> {
    let pos = compound.get_int_array(key)?;
    if pos.len() != 3 {
        return None;
    }
    Some([pos[0], pos[1], pos[2]])
}

fn parse_banner(tag: &NbtTag) -> Option<MapBannerSaveData> {
    let compound = tag.extract_compound()?;
    let pos = parse_block_pos_array(compound, "pos")?;
    let color = compound.get_string("color").unwrap_or("white").to_string();
    let name = compound.get("name").cloned();
    Some(MapBannerSaveData { pos, color, name })
}

fn parse_frame(tag: &NbtTag) -> Option<MapFrameSaveData> {
    let compound = tag.extract_compound()?;
    Some(MapFrameSaveData {
        pos: parse_block_pos_array(compound, "pos")?,
        rotation: get_lenient_i32(compound, "rotation")?,
        entity_id: get_lenient_i32(compound, "entity_id")?,
    })
}

/// Reads one saved map from `data/minecraft/maps/<id>.dat` (vanilla `MapItemSavedData.CODEC`).
pub fn read_map_data(
    level_folder: &Path,
    map_id: i32,
) -> Result<Option<MapSavedData>, WorldInfoError> {
    let name = format!("maps/{map_id}.dat");
    let Some(data) = read_saved_data(level_folder, &name)? else {
        return Ok(None);
    };

    let dimension = data
        .get_string("dimension")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'dimension'".into()))?
        .to_string();
    let center_x = get_lenient_i32(&data, "xCenter")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'xCenter'".into()))?;
    let center_z = get_lenient_i32(&data, "zCenter")
        .ok_or_else(|| WorldInfoError::DeserializationError("missing 'zCenter'".into()))?;
    let scale = get_lenient_i8(&data, "scale")
        .unwrap_or(0)
        .clamp(0, MAX_MAP_SCALE);

    let mut colors = Box::new([0u8; MAP_COLORS_LEN]);
    if data.has("colors") {
        let Some(raw_colors) = data
            .get_byte_array("colors")
            .filter(|raw| raw.len() == MAP_COLORS_LEN)
        else {
            // A default would be saved over the pixels of the file.
            let path = minecraft_data_dir(level_folder).join(&name);
            let error = format!("'colors' is not a byte array of {MAP_COLORS_LEN}");
            keep_unreadable(&path, &error);
            return Err(WorldInfoError::DeserializationError(error));
        };
        for (dst, src) in colors.iter_mut().zip(raw_colors.iter()) {
            *dst = *src as u8;
        }
    }

    let tracking_position = get_lenient_bool(&data, "trackingPosition").unwrap_or(true);
    let unlimited_tracking = get_lenient_bool(&data, "unlimitedTracking").unwrap_or(false);
    let locked = get_lenient_bool(&data, "locked").unwrap_or(false);

    let banners = data
        .get_list("banners")
        .map(|list| list.iter().filter_map(parse_banner).collect())
        .unwrap_or_default();

    let frames = data
        .get_list("frames")
        .map(|list| list.iter().filter_map(parse_frame).collect())
        .unwrap_or_default();

    Ok(Some(MapSavedData {
        dimension,
        center_x,
        center_z,
        scale,
        colors,
        tracking_position,
        unlimited_tracking,
        locked,
        banners,
        frames,
    }))
}

/// Saves one map to `data/minecraft/maps/<id>.dat` (vanilla `MapItemSavedData.CODEC`).
pub fn write_map_data(
    level_folder: &Path,
    map_id: i32,
    data: &MapSavedData,
) -> Result<(), WorldInfoError> {
    let mut inner = NbtCompound::new();
    inner.put_string("dimension", data.dimension.clone());
    inner.put_int("xCenter", data.center_x);
    inner.put_int("zCenter", data.center_z);
    inner.put_byte("scale", data.scale.clamp(0, MAX_MAP_SCALE));

    let raw_colors: Vec<i8> = data.colors.iter().map(|&b| b as i8).collect();
    inner.put("colors", NbtTag::ByteArray(raw_colors.into_boxed_slice()));
    inner.put_bool("trackingPosition", data.tracking_position);
    inner.put_bool("unlimitedTracking", data.unlimited_tracking);
    inner.put_bool("locked", data.locked);

    let name = format!("maps/{map_id}.dat");
    let saved = saved_data_to_keep(level_folder, &name)?;
    let unread = |key: &str, parses: fn(&NbtTag) -> bool| {
        let mut unread = Unread::<Vec<NbtTag>>::default();
        let list = saved.as_ref().and_then(|saved| saved.get_list(key));
        for tag in list.into_iter().flatten().filter(|tag| !parses(tag)) {
            unread.keep(tag.clone());
        }
        unread
    };

    let mut banners_list: Vec<NbtTag> = data
        .banners
        .iter()
        .map(|banner| {
            let mut compound = NbtCompound::new();
            compound.put("pos", NbtTag::IntArray(banner.pos.to_vec()));
            compound.put_string("color", banner.color.clone());
            if let Some(name) = &banner.name {
                compound.put("name", name.clone());
            }
            NbtTag::Compound(compound)
        })
        .collect();
    unread("banners", |tag| parse_banner(tag).is_some()).write_into(&mut banners_list);
    inner.put_list("banners", banners_list);

    let mut frames_list: Vec<NbtTag> = data
        .frames
        .iter()
        .map(|frame| {
            let mut compound = NbtCompound::new();
            compound.put("pos", NbtTag::IntArray(frame.pos.to_vec()));
            compound.put_int("rotation", frame.rotation);
            compound.put_int("entity_id", frame.entity_id);
            NbtTag::Compound(compound)
        })
        .collect();
    unread("frames", |tag| parse_frame(tag).is_some()).write_into(&mut frames_list);
    inner.put_list("frames", frames_list);

    write_saved_data(level_folder, &name, inner)
}

/// Reads persistent raids for one dimension from `data/minecraft/raids.dat` (vanilla `Raids.CODEC`).
#[must_use]
pub fn read_raids(dimension_folder: &Path) -> RaidsData {
    let data = match read_saved_data(dimension_folder, RAIDS_FILE) {
        Ok(Some(data)) => data,
        Ok(None) => return RaidsData::default(),
        Err(error) => {
            warn!(
                "Failed to load raids in {}: {error}",
                dimension_folder.display()
            );
            return RaidsData::default();
        }
    };
    let list = data.get_list("raids").unwrap_or_default();
    let raids = list.iter().filter_map(parse_raid_entry).collect();
    // A new raid must not take the id of one that is kept unread.
    let next_id = list
        .iter()
        .filter_map(|tag| tag.extract_compound()?.get_int("id"))
        .fold(data.get_int("next_id").unwrap_or(1), i32::max);
    RaidsData {
        raids,
        next_id,
        tick: data.get_int("tick").unwrap_or(0),
    }
}

/// Saves persistent raids for one dimension to `data/minecraft/raids.dat` (vanilla `Raids.CODEC`).
pub fn write_raids(dimension_folder: &Path, data: &RaidsData) -> Result<(), WorldInfoError> {
    let mut raids_list = Vec::with_capacity(data.raids.len());
    for entry in &data.raids {
        let mut compound = NbtCompound::new();
        compound.put_int("id", entry.id);
        compound.put_bool("started", entry.started);
        compound.put_bool("active", entry.active);
        compound.put_long("ticks_active", entry.ticks_active);
        compound.put_int("raid_omen_level", entry.raid_omen_level);
        compound.put_int("groups_spawned", entry.groups_spawned);
        compound.put_int("cooldown_ticks", entry.cooldown_ticks);
        compound.put_int("post_raid_ticks", entry.post_raid_ticks);
        compound.put_float("total_health", entry.total_health);
        compound.put_int("group_count", entry.group_count);
        compound.put_string("status", entry.status.clone());
        compound.put("center", NbtTag::IntArray(entry.center.to_vec()));
        let heroes: Vec<NbtTag> = entry
            .heroes_of_the_village
            .iter()
            .map(|uuid| NbtTag::IntArray(uuid_to_int_array(*uuid).to_vec()))
            .collect();
        compound.put_list("heroes_of_the_village", heroes);
        raids_list.push(NbtTag::Compound(compound));
    }
    let mut unread = Unread::<Vec<NbtTag>>::default();
    let saved = saved_data_to_keep(dimension_folder, RAIDS_FILE)?;
    let list = saved.as_ref().and_then(|saved| saved.get_list("raids"));
    for tag in list.into_iter().flatten() {
        if parse_raid_entry(tag).is_none() {
            unread.keep(tag.clone());
        }
    }
    unread.write_into(&mut raids_list);

    let mut inner = NbtCompound::new();
    inner.put_list("raids", raids_list);
    inner.put_int("next_id", data.next_id);
    inner.put_int("tick", data.tick);

    write_saved_data(dimension_folder, RAIDS_FILE, inner)
}

pub fn write_saved_data(
    dimension_folder: &Path,
    name: &str,
    inner: NbtCompound,
) -> Result<(), WorldInfoError> {
    let directory = ensure_minecraft_data_dir(dimension_folder)?;
    let path = directory.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    write_data_file(
        &path,
        saved_data(inner, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raids_dat_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_raids(dir.path()), RaidsData::default());

        let hero = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210);
        let saved = RaidsData {
            raids: vec![RaidSaveEntry {
                id: 3,
                started: true,
                active: true,
                ticks_active: 1234,
                raid_omen_level: 4,
                groups_spawned: 2,
                cooldown_ticks: 150,
                post_raid_ticks: 0,
                total_health: 96.5,
                group_count: 7,
                status: "ongoing".to_string(),
                center: [120, 65, -44],
                heroes_of_the_village: vec![hero],
            }],
            next_id: 4,
            tick: 9876,
        };
        write_raids(dir.path(), &saved)?;
        let loaded = read_raids(dir.path());
        assert_eq!(loaded, saved);
        Ok(())
    }

    #[test]
    fn map_index_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_map_index(dir.path())?, None);

        write_map_index(dir.path(), 5)?;
        let path = dir.path().join("data/minecraft/maps/last_id.dat");
        assert!(path.exists());

        let root = read_gzip_compound_tag(File::open(&path)?)?;
        assert_eq!(
            root.get_int("DataVersion"),
            Some(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)
        );
        assert_eq!(
            root.get_compound("data").and_then(|d| d.get_int("map")),
            Some(5)
        );
        assert_eq!(read_map_index(dir.path())?, Some(5));
        Ok(())
    }

    #[test]
    fn map_data_round_trip_and_vanilla_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        assert_eq!(read_map_data(dir.path(), 7)?, None);

        let mut colors = Box::new([0u8; MAP_COLORS_LEN]);
        colors[0] = 4;
        colors[129] = 200; // high bit set to verify i8 <-> u8 preservation
        colors[MAP_COLORS_LEN - 1] = 255;

        let saved = MapSavedData {
            dimension: "minecraft:the_nether".to_string(),
            center_x: -64,
            center_z: 192,
            scale: 2,
            colors,
            tracking_position: false,
            unlimited_tracking: true,
            locked: true,
            banners: vec![MapBannerSaveData {
                pos: [10, 64, -20],
                color: "red".to_string(),
                name: Some(NbtTag::String("Base".into())),
            }],
            frames: vec![MapFrameSaveData {
                pos: [12, 65, -20],
                rotation: 90,
                entity_id: 42,
            }],
        };

        write_map_data(dir.path(), 7, &saved)?;
        let path = dir.path().join("data/minecraft/maps/7.dat");
        assert!(path.exists());

        let root = read_gzip_compound_tag(File::open(&path)?)?;
        assert_eq!(
            root.get_int("DataVersion"),
            Some(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION)
        );
        let inner = root.get_compound("data").unwrap();
        assert_eq!(inner.get_string("dimension"), Some("minecraft:the_nether"));
        assert_eq!(inner.get_int("xCenter"), Some(-64));
        assert_eq!(inner.get_int("zCenter"), Some(192));
        assert_eq!(inner.get_byte("scale"), Some(2));
        assert_eq!(inner.get_bool("trackingPosition"), Some(false));
        assert_eq!(inner.get_bool("unlimitedTracking"), Some(true));
        assert_eq!(inner.get_bool("locked"), Some(true));

        let loaded = read_map_data(dir.path(), 7)?.unwrap();
        assert_eq!(loaded, saved);

        // Verify uncompressed NBT fallback, vanilla defaults and scale clamping.
        let mut minimal_inner = NbtCompound::new();
        minimal_inner.put_string("dimension", "minecraft:overworld".to_string());
        minimal_inner.put_int("xCenter", 0);
        minimal_inner.put_int("zCenter", 0);
        minimal_inner.put_byte("scale", 9);
        let mut minimal_root = NbtCompound::new();
        minimal_root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        minimal_root.put_compound("data", minimal_inner);
        let uncompressed_path = dir.path().join("data/minecraft/maps/9.dat");
        let mut file = File::create(&uncompressed_path)?;
        pumpkin_nbt::Nbt::new(String::new(), minimal_root).write_to_writer(&mut file)?;

        let minimal_loaded = read_map_data(dir.path(), 9)?.unwrap();
        assert_eq!(minimal_loaded.scale, MAX_MAP_SCALE);
        assert!(minimal_loaded.tracking_position);
        assert!(!minimal_loaded.unlimited_tracking);
        assert!(!minimal_loaded.locked);
        assert!(minimal_loaded.colors.iter().all(|&b| b == 0));
        Ok(())
    }
}

#[cfg(test)]
mod random_sequences_tests {
    use super::*;
    use tempfile::TempDir;

    fn written_file(dir: &TempDir) -> NbtCompound {
        read_gzip_compound_tag(
            File::open(minecraft_data_dir(dir.path()).join("random_sequences.dat")).unwrap(),
        )
        .unwrap()
    }

    /// The shape of vanilla 26.3 `RandomSequences.CODEC`: `salt`, the `sequences` map of ids to
    /// a `source` long array `[lo, hi]`, and the two options only when they are not the default.
    #[test]
    fn the_file_has_the_vanilla_shape() {
        let dir = TempDir::new().unwrap();
        let mut data = RandomSequencesData {
            salt: -4,
            data_version: 5023,
            ..RandomSequencesData::default()
        };
        data.sequences
            .insert("minecraft:blocks/stone".to_string(), (i64::MIN, 7));
        write_random_sequences(dir.path(), &data).unwrap();

        let root = written_file(&dir);
        assert_eq!(root.get_int("DataVersion"), Some(5023));
        let inner = root.get_compound("data").unwrap();
        assert_eq!(inner.get_int("salt"), Some(-4));
        assert!(!inner.has("include_world_seed") && !inner.has("include_sequence_id"));
        let source = inner
            .get_compound("sequences")
            .and_then(|sequences| sequences.get_compound("minecraft:blocks/stone"))
            .and_then(|entry| entry.get_long_array("source"));
        assert_eq!(source, Some(&[i64::MIN, 7][..]));
        assert_eq!(read_random_sequences(dir.path()), data);

        data.include_world_seed = false;
        data.include_sequence_id = false;
        write_random_sequences(dir.path(), &data).unwrap();
        let root = written_file(&dir);
        let inner = root.get_compound("data").unwrap();
        assert_eq!(inner.get_bool("include_world_seed"), Some(false));
        assert_eq!(inner.get_bool("include_sequence_id"), Some(false));
        assert_eq!(read_random_sequences(dir.path()), data);
        assert_eq!(
            files_of(&dir),
            ["random_sequences.dat", "random_sequences.dat_old"]
        );
    }

    fn files_of(dir: &TempDir) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(minecraft_data_dir(dir.path()))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Two saves at once never share a temporary file: each save leaves a whole file, and no
    /// temporary file stays. The files are the file and its `_old` copy.
    #[test]
    fn saves_at_the_same_time_leave_one_whole_file() {
        let dir = TempDir::new().unwrap();
        std::thread::scope(|scope| {
            for salt in 0..16 {
                let dir = &dir;
                scope.spawn(move || {
                    let mut data = RandomSequencesData {
                        salt,
                        ..RandomSequencesData::default()
                    };
                    for sequence in 0..200 {
                        data.sequences.insert(
                            format!("minecraft:sequence_{sequence}"),
                            (i64::from(salt), 1),
                        );
                    }
                    for _ in 0..5 {
                        write_random_sequences(dir.path(), &data).unwrap();
                    }
                });
            }
        });
        let data = read_random_sequences(dir.path());
        assert_eq!(data.sequences.len(), 200);
        assert!(
            data.sequences
                .values()
                .all(|(lo, _)| *lo == i64::from(data.salt))
        );
        assert_eq!(
            files_of(&dir),
            ["random_sequences.dat", "random_sequences.dat_old"]
        );
    }

    #[test]
    fn a_missing_file_or_a_bad_entry_does_not_stop_the_load() {
        let dir = TempDir::new().unwrap();
        assert_eq!(
            read_random_sequences(dir.path()),
            RandomSequencesData::default()
        );

        // The stub of a new world has no sequence.
        write_random_sequences_stub(dir.path(), 5023).unwrap();
        assert!(read_random_sequences(dir.path()).sequences.is_empty());

        let mut good = NbtCompound::new();
        good.put("source", NbtTag::LongArray(vec![1, 2]));
        let mut short = NbtCompound::new();
        short.put("source", NbtTag::LongArray(vec![1]));
        let mut sequences = NbtCompound::new();
        sequences.put_compound("minecraft:good", good);
        sequences.put_compound("minecraft:short", short);
        sequences.put_compound("minecraft:empty", NbtCompound::new());
        let mut inner = NbtCompound::new();
        inner.put_int("salt", 9);
        inner.put_compound("sequences", sequences);
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", 5023);
        root.put_compound("data", inner);
        let path = minecraft_data_dir(dir.path()).join("random_sequences.dat");
        pumpkin_nbt::nbt_compress::write_gzip_compound_tag(root, File::create(path).unwrap())
            .unwrap();

        let data = read_random_sequences(dir.path());
        assert_eq!(data.salt, 9);
        assert_eq!(
            data.sequences.into_iter().collect::<Vec<_>>(),
            [("minecraft:good".to_string(), (1, 2))]
        );
    }
}

/// The place of `DataVersion` in the files that vanilla reads with `SavedDataStorage`.
#[cfg(test)]
mod data_version_tests {
    use super::*;
    use pumpkin_util::world_seed::Seed;
    use tempfile::TempDir;

    fn level() -> LevelData {
        let mut level = LevelData::default(Seed(270));
        level.game_rules.random_tick_speed = 7;
        level
    }

    fn clocks() -> WorldClocksData {
        let clock = DimensionClock { total_ticks: 270 };
        WorldClocksData {
            clocks: [("minecraft:overworld".to_string(), clock)].into(),
            data_version: 5023,
        }
    }

    fn write_all(dir: &TempDir) {
        write_game_rules(dir.path(), &level(), 5023).unwrap();
        write_world_clocks(dir.path(), &clocks()).unwrap();
        write_world_gen_settings(dir.path(), &level().world_gen_settings, 5023).unwrap();
        write_weather(
            dir.path(),
            &WeatherData {
                rain_time: 12,
                data_version: 5023,
                ..WeatherData::default()
            },
        )
        .unwrap();
    }

    fn assert_content(dir: &TempDir) {
        assert_eq!(read_game_rules(dir.path()).random_tick_speed, 7);
        assert_eq!(read_world_clocks(dir.path()), clocks());
        let settings = read_world_gen_settings(dir.path()).unwrap();
        assert_eq!(settings, level().world_gen_settings);
        let weather = read_weather(dir.path());
        assert_eq!((weather.rain_time, weather.data_version), (12, 5023));
    }

    const FILES: [&str; 4] = [
        "game_rules.dat",
        "world_clocks.dat",
        "world_gen_settings.dat",
        "weather.dat",
    ];

    fn read(path: &Path) -> NbtCompound {
        read_gzip_or_old(path).unwrap().unwrap()
    }

    #[test]
    fn the_version_is_beside_the_data() {
        let dir = TempDir::new().unwrap();
        write_all(&dir);
        for name in FILES {
            let root = read(&minecraft_data_dir(dir.path()).join(name));
            assert_eq!(root.get_int("DataVersion"), Some(5023), "{name}");
            let data = root.get_compound("data").unwrap();
            assert!(!data.has("DataVersion"), "{name}");
        }
        assert_content(&dir);
    }

    /// Older builds wrote the version into `data`.
    #[test]
    fn a_file_with_the_version_inside_the_data_still_loads() {
        let dir = TempDir::new().unwrap();
        write_all(&dir);
        for name in FILES {
            let path = minecraft_data_dir(dir.path()).join(name);
            let mut data = read(&path).get_compound("data").unwrap().clone();
            data.put_int("DataVersion", 5023);
            let mut root = NbtCompound::new();
            root.put_compound("data", data);
            write_data_file(&path, root).unwrap();
        }
        assert_content(&dir);
    }
}
