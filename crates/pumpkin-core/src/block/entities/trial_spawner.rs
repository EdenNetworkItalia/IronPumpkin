use rustc_hash::FxHashSet;
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, Weak,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::block_properties::{Facing, TrialSpawnerLikeProperties, TrialSpawnerState};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::trial_spawner::TrialSpawnerKey;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockStateId};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::Difficulty;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::io::Dirtiable;
use rand::RngExt;
use rand::seq::IndexedRandom;
use uuid::Uuid;

use super::{BlockEntity, spawn_data::SpawnData};
use crate::block::blocks::redstone::dispenser::DispenserBlock;
use crate::entity::{EntityBase, living::LivingEntity};
use crate::world::{World, game_event::GameEventContext};

/// Flame particle type used by trial spawners for world events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialSpawnerFlameParticle {
    Normal = 0,
    Ominous = 1,
}

impl TrialSpawnerFlameParticle {
    #[must_use]
    pub const fn encode(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn decode(data: i32) -> Self {
        if data == 1 {
            Self::Ominous
        } else {
            Self::Normal
        }
    }
}

/// Player detector strategies for the trial spawner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PlayerDetector {
    #[default]
    NoCreativePlayers,
    Sheep,
}

impl PlayerDetector {
    #[must_use]
    pub fn detect(&self, world: &World, spawner_pos: BlockPos, range: i32) -> Vec<Uuid> {
        self.detect_players(world, spawner_pos, range, false)
    }

    fn detect_players(
        self,
        world: &World,
        spawner_pos: BlockPos,
        range: i32,
        require_line_of_sight: bool,
    ) -> Vec<Uuid> {
        let center = spawner_pos.to_centered_f64();
        let max_dist_sq = f64::from(range).powi(2);
        let can_see_spawner = |eye_pos| {
            !require_line_of_sight || TrialSpawner::in_line_of_sight(world, center, eye_pos)
        };

        match self {
            Self::NoCreativePlayers => {
                let players = world.players.load();
                players
                    .iter()
                    .filter_map(|player| {
                        let mode = player.gamemode.load();
                        if mode == pumpkin_util::GameMode::Creative
                            || mode == pumpkin_util::GameMode::Spectator
                        {
                            return None;
                        }
                        let ent = player.get_entity();
                        let pos = ent.block_pos.load().to_f64();
                        (pos.squared_distance_to_vec(&spawner_pos.to_f64()) < max_dist_sq
                            && can_see_spawner(player.eye_position()))
                        .then_some(player.gameprofile.id)
                    })
                    .collect()
            }
            Self::Sheep => {
                let entities = world.entities.load();
                entities
                    .iter()
                    .filter_map(|e| {
                        let ent = e.get_entity();
                        (ent.entity_type.id == EntityType::SHEEP.id
                            && ent.is_alive()
                            && ent.pos.load().squared_distance_to_vec(&center) <= max_dist_sq
                            && can_see_spawner(e.get_eye_pos()))
                        .then_some(ent.entity_uuid)
                    })
                    .collect()
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct WeightedSpawnData {
    pub(crate) data: SpawnData,
    pub weight: i32,
}

#[derive(Clone, Debug)]
pub struct WeightedLootTable {
    pub data: String,
    pub weight: i32,
}

/// Trial spawner configuration for a mode (normal or ominous).
#[derive(Clone, Debug)]
pub struct TrialSpawnerConfig {
    registry_key: Option<String>,
    /// No data pack has the config of `registry_key`.
    missing: bool,
    /// The inline config as it was read. It is written back as it is, with the entries that do
    /// not load.
    saved: Option<NbtCompound>,
    pub spawn_range: i32,
    pub total_mobs: f32,
    pub simultaneous_mobs: f32,
    pub total_mobs_added_per_player: f32,
    pub simultaneous_mobs_added_per_player: f32,
    pub ticks_between_spawn: i32,
    pub spawn_potentials: Vec<WeightedSpawnData>,
    pub loot_tables_to_eject: Vec<WeightedLootTable>,
    pub items_to_drop_when_ominous: Option<String>,
}

impl Default for TrialSpawnerConfig {
    fn default() -> Self {
        Self {
            registry_key: None,
            missing: false,
            saved: None,
            spawn_range: 4,
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ticks_between_spawn: 40,
            spawn_potentials: Vec::new(),
            loot_tables_to_eject: [
                "minecraft:spawners/trial_chamber/consumables",
                "minecraft:spawners/trial_chamber/key",
            ]
            .into_iter()
            .map(|key| WeightedLootTable {
                data: key.to_owned(),
                weight: 1,
            })
            .collect(),
            items_to_drop_when_ominous: Some(Self::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS.to_owned()),
        }
    }
}

impl From<&pumpkin_data::trial_spawner::TrialSpawnerConfigData> for TrialSpawnerConfig {
    fn from(data: &pumpkin_data::trial_spawner::TrialSpawnerConfigData) -> Self {
        let spawn_potentials = data
            .spawn_potentials
            .iter()
            .map(|sp| {
                let equipment = sp.equipment_loot_table.map(|loot_table| {
                    let mut cmp = NbtCompound::new();
                    cmp.put_string("loot_table", loot_table.to_string());
                    if let Some(chances) = sp.equipment_slot_drop_chances {
                        cmp.put_float("slot_drop_chances", chances);
                    }
                    cmp
                });
                let mut entity = NbtCompound::new();
                entity.put_string("id", sp.entity_id.to_string());
                if let Some(size) = sp.size {
                    entity.put_int("Size", size);
                }
                if let Some(baby) = sp.is_baby {
                    entity.put_byte("IsBaby", baby);
                }
                let mut tag = NbtCompound::new();
                tag.put_compound("entity", entity);
                if let Some(table) = equipment {
                    tag.put_compound("equipment", table);
                }
                WeightedSpawnData {
                    data: SpawnData::from_nbt(&tag).unwrap_or_default(),
                    weight: sp.weight,
                }
            })
            .collect();

        let loot_tables_to_eject: Vec<_> = data
            .loot_tables_to_eject
            .iter()
            .map(|lt| WeightedLootTable {
                data: lt.loot_table.to_string(),
                weight: lt.weight,
            })
            .collect();

        Self {
            registry_key: None,
            missing: false,
            saved: None,
            spawn_range: data.spawn_range,
            total_mobs: data.total_mobs,
            simultaneous_mobs: data.simultaneous_mobs,
            total_mobs_added_per_player: data.total_mobs_added_per_player,
            simultaneous_mobs_added_per_player: data.simultaneous_mobs_added_per_player,
            ticks_between_spawn: data.ticks_between_spawn,
            spawn_potentials,
            loot_tables_to_eject: if loot_tables_to_eject.is_empty() {
                Self::default().loot_tables_to_eject
            } else {
                loot_tables_to_eject
            },
            items_to_drop_when_ominous: Some(
                data.items_to_drop_when_ominous
                    .unwrap_or(Self::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS)
                    .to_owned(),
            ),
        }
    }
}

impl TrialSpawnerConfig {
    pub const DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS: &'static str =
        "minecraft:spawners/trial_chamber/items_to_drop_when_ominous";
    pub const TICKS_BETWEEN_ITEM_SPAWNERS: i64 = 160;

    fn from_registry(key: &str, mode: &str) -> Self {
        let key = TrialSpawnerKey::from_name(key).map_or_else(
            || {
                if key.contains(':') {
                    key.to_owned()
                } else {
                    format!("minecraft:{key}")
                }
            },
            |pair| format!("minecraft:{}/{mode}", pair.name()),
        );
        let builtin = pumpkin_data::trial_spawner::get_trial_spawner_config(&key);
        Self {
            missing: builtin.is_none(),
            registry_key: Some(key),
            ..builtin.map(Self::from).unwrap_or_default()
        }
    }

    fn resolve_datapack(&mut self, world: &World) {
        let Some(key) = self.registry_key.as_deref() else {
            return;
        };
        let Some(bytes) = world
            .server
            .upgrade()
            .and_then(|server| {
                server
                    .datapack_manager
                    .get_custom_registry_entry("minecraft:trial_spawner", key)
            })
            .and_then(|entry| entry.data)
        else {
            return;
        };
        let mut cursor = std::io::Cursor::new(&bytes[..]);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        if let Ok(nbt) = pumpkin_nbt::Nbt::read_unnamed(&mut reader) {
            let mut config = Self::from_nbt(&nbt.root_tag);
            config.saved = None;
            config.registry_key = self.registry_key.take();
            *self = config;
        }
    }

    #[must_use]
    pub fn calculate_target_total_mobs(&self, player_count: usize) -> i32 {
        let additional = player_count.saturating_sub(1) as f32 * self.total_mobs_added_per_player;
        (self.total_mobs + additional).floor() as i32
    }

    #[must_use]
    pub fn calculate_target_simultaneous_mobs(&self, player_count: usize) -> i32 {
        let additional =
            player_count.saturating_sub(1) as f32 * self.simultaneous_mobs_added_per_player;
        (self.simultaneous_mobs + additional).floor() as i32
    }

    #[must_use]
    fn pick_spawn_data(&self) -> Option<SpawnData> {
        self.spawn_potentials
            .choose_weighted(&mut rand::rng(), |p| p.weight)
            .ok()
            .map(|p| p.data.clone())
    }

    #[must_use]
    pub fn pick_loot_table(&self) -> Option<String> {
        self.loot_tables_to_eject
            .choose_weighted(&mut rand::rng(), |p| p.weight)
            .ok()
            .map(|p| p.data.clone())
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut cfg = Self {
            saved: Some(nbt.clone()),
            ..Self::default()
        };
        if let Some(range) = nbt
            .get_numeric_int("spawn_range")
            .filter(|n| (1..=128).contains(n))
        {
            cfg.spawn_range = range;
        }
        for (key, field) in [
            ("total_mobs", &mut cfg.total_mobs),
            ("simultaneous_mobs", &mut cfg.simultaneous_mobs),
            (
                "total_mobs_added_per_player",
                &mut cfg.total_mobs_added_per_player,
            ),
            (
                "simultaneous_mobs_added_per_player",
                &mut cfg.simultaneous_mobs_added_per_player,
            ),
        ] {
            if let Some(value) = nbt
                .get_numeric_float(key)
                .filter(|v| v.is_finite() && *v >= 0.0)
            {
                *field = value;
            }
        }
        if let Some(ticks) = nbt
            .get_numeric_int("ticks_between_spawn")
            .filter(|n| *n >= 0)
        {
            cfg.ticks_between_spawn = ticks;
        }

        if let Some(list) = nbt.get_list("spawn_potentials") {
            let potentials: Vec<WeightedSpawnData> = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data_compound = compound.get_compound("data")?;
                    let weight = compound.get_numeric_int("weight").filter(|n| *n >= 0)?;
                    Some(WeightedSpawnData {
                        data: SpawnData::from_nbt(data_compound)?,
                        weight,
                    })
                })
                .collect();
            if !potentials.is_empty() {
                cfg.spawn_potentials = potentials;
            }
        }

        if let Some(list) = nbt.get_list("loot_tables_to_eject") {
            cfg.loot_tables_to_eject = list
                .iter()
                .filter_map(|tag| {
                    let compound = tag.extract_compound()?;
                    let data = compound.get_string("data")?.to_string();
                    let weight = compound.get_numeric_int("weight").filter(|n| *n >= 0)?;
                    Some(WeightedLootTable { data, weight })
                })
                .collect();
        }

        if let Some(drop) = nbt.get_string("items_to_drop_when_ominous") {
            cfg.items_to_drop_when_ominous = Some(drop.to_string());
        }

        cfg
    }

    /// Whether a value or an entry of the saved config did not load.
    fn has_unread_values(&self) -> bool {
        let Some(saved) = &self.saved else {
            return false;
        };
        let int = |key, value| {
            saved
                .get(key)
                .is_some_and(|tag| tag.as_numeric_int() != Some(value))
        };
        let float = |key, value| {
            saved
                .get(key)
                .is_some_and(|tag| tag.as_numeric_float() != Some(value))
        };
        let list = |key, len| {
            saved
                .get(key)
                .is_some_and(|tag| tag.extract_list().map(<[_]>::len) != Some(len))
        };
        int("spawn_range", self.spawn_range)
            || int("ticks_between_spawn", self.ticks_between_spawn)
            || float("total_mobs", self.total_mobs)
            || float("simultaneous_mobs", self.simultaneous_mobs)
            || float(
                "total_mobs_added_per_player",
                self.total_mobs_added_per_player,
            )
            || float(
                "simultaneous_mobs_added_per_player",
                self.simultaneous_mobs_added_per_player,
            )
            || list("spawn_potentials", self.spawn_potentials.len())
            || list("loot_tables_to_eject", self.loot_tables_to_eject.len())
            || saved
                .get("items_to_drop_when_ominous")
                .is_some_and(|tag| tag.extract_string().is_none())
    }

    /// Vanilla `withSpawning`: the config with one mob. The other values stay, also the saved ones
    /// that do not load.
    fn set_spawn_data(&mut self, data: SpawnData) {
        self.registry_key = None;
        self.spawn_potentials = vec![WeightedSpawnData { data, weight: 1 }];
        let potentials = self.spawn_potentials_nbt();
        if let Some(saved) = &mut self.saved {
            saved.put("spawn_potentials", potentials);
        }
    }

    fn spawn_potentials_nbt(&self) -> NbtTag {
        let potential = |potential: &WeightedSpawnData| {
            let mut tag = NbtCompound::new();
            tag.put_int("weight", potential.weight);
            tag.put_compound("data", potential.data.to_nbt());
            NbtTag::Compound(tag)
        };
        NbtTag::List(self.spawn_potentials.iter().map(potential).collect())
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        if let Some(saved) = &self.saved {
            nbt.merge(saved);
            return;
        }
        nbt.put_int("spawn_range", self.spawn_range);
        nbt.put_float("total_mobs", self.total_mobs);
        nbt.put_float("simultaneous_mobs", self.simultaneous_mobs);
        nbt.put_float(
            "total_mobs_added_per_player",
            self.total_mobs_added_per_player,
        );
        nbt.put_float(
            "simultaneous_mobs_added_per_player",
            self.simultaneous_mobs_added_per_player,
        );
        nbt.put_int("ticks_between_spawn", self.ticks_between_spawn);

        nbt.put("spawn_potentials", self.spawn_potentials_nbt());

        let mut loot_list = Vec::new();
        for loot in &self.loot_tables_to_eject {
            let mut loot_cmp = NbtCompound::new();
            loot_cmp.put_string("data", loot.data.clone());
            loot_cmp.put_int("weight", loot.weight);
            loot_list.push(NbtTag::Compound(loot_cmp));
        }
        nbt.put("loot_tables_to_eject", NbtTag::List(loot_list));

        if let Some(drop) = &self.items_to_drop_when_ominous {
            nbt.put_string("items_to_drop_when_ominous", drop.clone());
        }
    }
}

/// Combined normal and ominous configuration with shared range and cooldown parameters.
#[derive(Clone, Debug)]
pub struct TrialSpawnerFullConfig {
    pub normal: TrialSpawnerConfig,
    pub ominous: TrialSpawnerConfig,
    pub target_cooldown_length: i64,
    pub required_player_range: i32,
    /// The saved values that a default replaces. They are written back as they are.
    unread: NbtCompound,
}

impl Default for TrialSpawnerFullConfig {
    fn default() -> Self {
        Self {
            normal: TrialSpawnerConfig::default(),
            ominous: TrialSpawnerConfig::default(),
            target_cooldown_length: TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH,
            required_player_range: TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE,
            unread: NbtCompound::new(),
        }
    }
}

impl TrialSpawnerFullConfig {
    #[must_use]
    pub fn from_key(key: &pumpkin_data::trial_spawner::TrialSpawnerKey) -> Self {
        Self {
            normal: TrialSpawnerConfig::from_registry(key.name(), "normal"),
            ominous: TrialSpawnerConfig::from_registry(key.name(), "ominous"),
            target_cooldown_length: TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH,
            required_player_range: TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE,
            unread: NbtCompound::new(),
        }
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        if let Some(key_str) = nbt.get_string("key").or_else(|| nbt.get_string("config"))
            && let Some(trial_key) = TrialSpawnerKey::from_name(key_str)
        {
            return Self::from_key(&trial_key);
        }

        let read_config = |field, mode| {
            nbt.get_string(field).map_or_else(
                || {
                    nbt.get_compound(field)
                        .map(TrialSpawnerConfig::from_nbt)
                        .unwrap_or_default()
                },
                |key| TrialSpawnerConfig::from_registry(key, mode),
            )
        };
        let normal = read_config("normal_config", "normal");
        let ominous = read_config("ominous_config", "ominous");

        let target_cooldown_length = nbt
            .get_numeric_int("target_cooldown_length")
            .filter(|n| *n >= 0)
            .map_or(TrialSpawner::DEFAULT_TARGET_COOLDOWN_LENGTH, i64::from);

        let required_player_range = nbt
            .get_numeric_int("required_player_range")
            .filter(|n| (1..=128).contains(n))
            .unwrap_or(TrialSpawner::DEFAULT_PLAYER_SCAN_RANGE);

        let mut unread = NbtCompound::new();
        for (key, value) in [
            ("target_cooldown_length", target_cooldown_length as i32),
            ("required_player_range", required_player_range),
        ] {
            if let Some(tag) = nbt.get(key)
                && tag.as_numeric_int() != Some(value)
            {
                unread.put(key, tag.clone());
            }
        }

        Self {
            normal,
            ominous,
            target_cooldown_length,
            required_player_range,
            unread,
        }
    }

    /// The config key that no data pack has. Such a spawner is inactive: it does not tick and no
    /// spawn egg converts it, so it works again when the data pack returns.
    fn missing_key(&self) -> Option<&str> {
        [&self.normal, &self.ominous]
            .into_iter()
            .find(|config| config.missing)
            .and_then(|config| config.registry_key.as_deref())
    }

    fn resolve_datapack(&mut self, world: &World) {
        self.normal.resolve_datapack(world);
        self.ominous.resolve_datapack(world);
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (name, config) in [
            ("normal_config", &self.normal),
            ("ominous_config", &self.ominous),
        ] {
            if let Some(key) = &config.registry_key {
                nbt.put_string(name, key.clone());
            } else {
                let mut tag = NbtCompound::new();
                config.write_nbt(&mut tag);
                nbt.put_compound(name, tag);
            }
        }

        nbt.put_int("target_cooldown_length", self.target_cooldown_length as i32);
        nbt.put_int("required_player_range", self.required_player_range);
        nbt.merge(&self.unread);
    }
}

#[derive(Clone, Default)]
struct DispensingCache(Option<Vec<(ItemStack, i32)>>);

impl std::fmt::Debug for DispensingCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("DispensingCache")
            .field(&self.0.as_ref().map(Vec::len))
            .finish()
    }
}

/// Dynamic state data tracking current progress of a trial spawner.
#[derive(Clone, Debug, Default)]
pub struct TrialSpawnerStateData {
    pub registered_players: FxHashSet<Uuid>,
    pub current_mobs: FxHashSet<Uuid>,
    pub cooldown_ends_at: i64,
    pub next_mob_spawns_at: i64,
    pub total_mobs_spawned: i32,
    pub(crate) next_spawn_data: Option<SpawnData>,
    pub ejecting_loot_table: Option<String>,
    dispensing: DispensingCache,
    /// The first saved `spawn_data` that did not load. The spawner chooses other spawn data, so
    /// the save keeps this one under [`Self::UNREAD_SPAWN_DATA`].
    unread_spawn_data: Option<NbtTag>,
    /// The saved `total_mobs_spawned` out of its range, until the spawner sets the count.
    unread_total: Option<NbtTag>,
}

/// What [`TrialSpawnerStateData::count_mob`] changed.
#[derive(Clone, Copy)]
struct CountedMob {
    mob: Uuid,
    is_new: bool,
    previous_spawn: i64,
}

impl TrialSpawnerStateData {
    const UNREAD_SPAWN_DATA: &str = "ironpumpkin:unread_spawn_data";

    pub fn reset(&mut self) {
        self.current_mobs.clear();
        self.next_spawn_data = None;
        self.reset_statistics();
    }

    fn reset_statistics(&mut self) {
        self.registered_players.clear();
        self.total_mobs_spawned = 0;
        self.unread_total = None;
        self.next_mob_spawns_at = 0;
        self.cooldown_ends_at = 0;
    }

    /// Counts and tracks `mob` once.
    fn count_mob(&mut self, mob: Uuid, next_mob_spawns_at: i64) -> CountedMob {
        let is_new = self.current_mobs.insert(mob);
        if is_new {
            self.total_mobs_spawned += 1;
            self.unread_total = None;
        }
        CountedMob {
            mob,
            is_new,
            previous_spawn: std::mem::replace(&mut self.next_mob_spawns_at, next_mob_spawns_at),
        }
    }

    /// Takes back a mob that did not spawn.
    fn uncount_mob(&mut self, counted: CountedMob) {
        if counted.is_new && self.current_mobs.remove(&counted.mob) {
            self.total_mobs_spawned = (self.total_mobs_spawned - 1).max(0);
        }
        self.next_mob_spawns_at = counted.previous_spawn;
    }

    /// Rolls the items that an ominous spawner drops. The spawner keeps the result, as vanilla
    /// `getDispensingItems`.
    fn roll_dispensing_items(
        world: &Arc<World>,
        loot_table: &str,
        pos: BlockPos,
    ) -> Vec<(ItemStack, i32)> {
        let Some(loot_table) = world.get_loot_table(loot_table) else {
            return Vec::new();
        };
        let low_res = BlockPos::new(
            (pos.0.x as f32 / 30.0).floor() as i32,
            (pos.0.y as f32 / 20.0).floor() as i32,
            (pos.0.z as f32 / 30.0).floor() as i32,
        );
        let seed = (world.level.seed.0 as i64).wrapping_add(low_res.as_long());
        crate::world::loot::roll_loot(
            &loot_table,
            seed,
            &crate::world::loot::LootContextParameters {
                world: Some(world),
                ..Default::default()
            },
        )
        .into_iter()
        .filter(|drop| !drop.is_empty())
        .map(|drop| {
            let weight = i32::from(drop.item_count).max(1);
            (drop.copy_with_count(1), weight)
        })
        .collect()
    }

    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let mut data = Self::default();

        let read_uuid_list = |name: &str| -> FxHashSet<Uuid> {
            nbt.get_list(name)
                .unwrap_or_default()
                .iter()
                .filter_map(|tag| {
                    tag.extract_uuid()
                        .or_else(|| Uuid::parse_str(tag.extract_string()?).ok())
                })
                .collect()
        };
        data.registered_players = read_uuid_list("registered_players");
        data.current_mobs = read_uuid_list("current_mobs");
        let time = |key| {
            nbt.get_long(key)
                .or_else(|| nbt.get_numeric_double(key).map(|v| v as i64))
                .unwrap_or_default()
        };
        data.cooldown_ends_at = time("cooldown_ends_at");
        data.next_mob_spawns_at = time("next_mob_spawns_at");
        data.total_mobs_spawned = nbt
            .get_numeric_int("total_mobs_spawned")
            .unwrap_or_default()
            .max(0);
        data.unread_total = nbt
            .get("total_mobs_spawned")
            .filter(|tag| tag.as_numeric_int() != Some(data.total_mobs_spawned))
            .cloned();
        data.unread_spawn_data = nbt.get(Self::UNREAD_SPAWN_DATA).cloned();
        if let Some(saved) = nbt.get("spawn_data") {
            data.next_spawn_data = saved.extract_compound().and_then(SpawnData::from_nbt);
            if data.next_spawn_data.is_none() && data.unread_spawn_data.is_none() {
                data.unread_spawn_data = Some(saved.clone());
            }
        }

        if let Some(loot) = nbt.get_string("ejecting_loot_table") {
            data.ejecting_loot_table = Some(loot.to_string());
        }

        data
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        for (key, set) in [
            ("registered_players", &self.registered_players),
            ("current_mobs", &self.current_mobs),
        ] {
            if !set.is_empty() {
                nbt.put_list(key, set.iter().copied().map(NbtTag::uuid).collect());
            }
        }
        nbt.put_long("cooldown_ends_at", self.cooldown_ends_at);
        nbt.put_long("next_mob_spawns_at", self.next_mob_spawns_at);
        nbt.put_int("total_mobs_spawned", self.total_mobs_spawned);
        if self.total_mobs_spawned == 0
            && let Some(unread) = &self.unread_total
        {
            nbt.put("total_mobs_spawned", unread.clone());
        }

        if let Some(spawn_data) = &self.next_spawn_data {
            nbt.put_compound("spawn_data", spawn_data.to_nbt());
        }
        if let Some(unread) = &self.unread_spawn_data {
            nbt.put(Self::UNREAD_SPAWN_DATA, unread.clone());
        }

        if let Some(loot) = &self.ejecting_loot_table {
            nbt.put_string("ejecting_loot_table", loot.clone());
        }
    }

    fn update_tag_fields(&self) -> UpdateTagFields {
        UpdateTagFields {
            next_mob_spawns_at: self.next_mob_spawns_at,
            spawn_data: self.next_spawn_data.as_ref().map(SpawnData::to_nbt),
        }
    }
}

/// The fields of vanilla `TrialSpawnerStateData.getUpdateTag`, copied after each change of the
/// spawner, so a packet encoded while a thread holds the spawner lock still has them.
#[derive(Default)]
struct UpdateTagFields {
    next_mob_spawns_at: i64,
    spawn_data: Option<NbtCompound>,
}

impl UpdateTagFields {
    fn update_tag(&self, state: TrialSpawnerState) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        if state == TrialSpawnerState::Active {
            nbt.put_long("next_mob_spawns_at", self.next_mob_spawns_at);
        }
        if let Some(spawn_data) = &self.spawn_data {
            nbt.put_compound("spawn_data", spawn_data.clone());
        }
        nbt
    }
}

/// The spawner state of the block state `state_id`, inactive for another block.
pub(crate) fn spawner_state(state_id: BlockStateId) -> TrialSpawnerState {
    if Block::from_state_id(state_id).id == pumpkin_data::BlockId::TRIAL_SPAWNER {
        TrialSpawnerLikeProperties::from_state_id(state_id).trial_spawner_state
    } else {
        TrialSpawnerState::Inactive
    }
}

/// Core Trial Spawner engine and state machine logic.
#[derive(Default)]
pub struct TrialSpawner {
    pub data: TrialSpawnerStateData,
    pub config: TrialSpawnerFullConfig,
    pub player_detector: PlayerDetector,
    pub override_peaceful_and_mob_spawn_rule: bool,
    pub is_ominous: bool,
    /// Counts the changes to another mob or config. A tick that sees a new count stops, because
    /// its values belong to the old config.
    conversions: u32,
    /// [`Self::log_unread_data`] ran for the loaded data.
    unread_data_logged: bool,
}

/// A mob that the spawner chose. `spawn` runs with the spawner unlocked, because it fires events
/// whose handlers can read the block entity.
struct TrialSpawnerRequest {
    entity_type: &'static EntityType,
    spawn_range: i32,
    data: SpawnData,
    is_ominous: bool,
}

/// What the spawner takes over when the mob of a [`TrialSpawnerRequest`] is in the world.
#[derive(Clone, Copy)]
struct AfterSpawn {
    next_mob_spawns_at: i64,
    /// Which config gives the next spawn data: the active one before the tick looked for players.
    ominous_config: bool,
}

/// Why a [`TrialSpawnerRequest`] spawned no mob.
enum SpawnFailure {
    /// The place or the mob does not fit. The next tick tries again.
    Attempt,
    /// A plugin cancelled the spawn. The spawner waits before it tries again.
    Cancelled,
}

pub(crate) struct TrialSpawnerSpawn {
    pub(crate) entity: Arc<dyn EntityBase>,
    position: BlockPos,
}

impl TrialSpawnerSpawn {
    fn emit_place_event(&self, world: &World) {
        world.emit_game_event_with_context(
            GameEvent::EntityPlace.name(),
            self.position.to_centered_f64(),
            &GameEventContext::new(Some(self.entity.as_ref()), None),
        );
    }
}

impl TrialSpawner {
    const DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB: f32 = 40.0;
    const TIME_BETWEEN_EACH_EJECTION: f32 = 30.0;
    const DELAY_BETWEEN_PLAYER_SCANS: i64 = 20;
    const TRIAL_OMEN_PER_BAD_OMEN_LEVEL: i32 = 18000;
    pub const DETECT_PLAYER_SPAWN_BUFFER: i64 = 40;
    pub const DEFAULT_TARGET_COOLDOWN_LENGTH: i64 = 36000;
    pub const DEFAULT_PLAYER_SCAN_RANGE: i32 = 14;
    pub const MAX_MOB_TRACKING_DISTANCE: f64 = 47.0;
    pub const MAX_MOB_TRACKING_DISTANCE_SQR: f64 =
        Self::MAX_MOB_TRACKING_DISTANCE * Self::MAX_MOB_TRACKING_DISTANCE;
    pub const SPAWNING_AMBIENT_SOUND_CHANCE: f32 = 0.02;

    #[must_use]
    pub fn new(config: TrialSpawnerFullConfig, player_detector: PlayerDetector) -> Self {
        Self {
            data: TrialSpawnerStateData::default(),
            config,
            player_detector,
            override_peaceful_and_mob_spawn_rule: false,
            is_ominous: false,
            conversions: 0,
            unread_data_logged: false,
        }
    }

    #[must_use]
    pub const fn active_config(&self) -> &TrialSpawnerConfig {
        if self.is_ominous {
            &self.config.ominous
        } else {
            &self.config.normal
        }
    }

    #[must_use]
    pub const fn normal_config(&self) -> &TrialSpawnerConfig {
        &self.config.normal
    }

    #[must_use]
    pub const fn ominous_config(&self) -> &TrialSpawnerConfig {
        &self.config.ominous
    }

    pub fn load(&mut self, nbt: &NbtCompound) {
        if let Some(spawner_data_cmp) = nbt.get_compound("spawner_data") {
            self.data = TrialSpawnerStateData::from_nbt(spawner_data_cmp);
        } else {
            self.data = TrialSpawnerStateData::from_nbt(nbt);
        }
        self.config = TrialSpawnerFullConfig::from_nbt(nbt);
        self.unread_data_logged = false;
    }

    pub fn store(&self, nbt: &mut NbtCompound) {
        self.config.write_nbt(nbt);
        self.data.write_nbt(nbt);
    }

    fn log_unread_data(&mut self, spawner_pos: BlockPos) {
        if std::mem::replace(&mut self.unread_data_logged, true) {
            return;
        }
        if let Some(key) = self.config.missing_key() {
            tracing::warn!(
                "The trial spawner at {spawner_pos} uses the config {key}, which no data pack has. It stays inactive and a spawn egg does not change it."
            );
        }
        if self.data.unread_spawn_data.is_some() {
            tracing::warn!(
                "The trial spawner at {spawner_pos} has spawn data that does not load. The save keeps it as `{}`.",
                TrialSpawnerStateData::UNREAD_SPAWN_DATA
            );
        }
        if self.config.normal.has_unread_values()
            || self.config.ominous.has_unread_values()
            || !self.config.unread.is_empty()
            || self.data.unread_total.is_some()
        {
            tracing::warn!(
                "The trial spawner at {spawner_pos} has saved values that do not load. The save keeps them and the spawner uses the defaults."
            );
        }
    }

    fn mark_updated(world: &World, pos: BlockPos) {
        // The chunk sender reads the saved snapshot, not the live update packet.
        if let Some(entity) = world.get_live_block_entity(&pos)
            && let Some(trial) = entity.as_any().downcast_ref::<TrialSpawnerBlockEntity>()
        {
            trial.dirty.store(true, Ordering::Relaxed);
        }
        world
            .level
            .read_chunk_sync(&pos.chunk_position(), |chunk| chunk.mark_dirty(true));
        world.register_block_change(pos, world.get_block_state_id(&pos));
    }

    /// Chooses the next spawn data when there is none, and returns whether it did.
    fn fill_next_spawn_data(&mut self) -> bool {
        if self.data.next_spawn_data.is_some() {
            return false;
        }
        self.data.next_spawn_data =
            Some(self.active_config().pick_spawn_data().unwrap_or_default());
        true
    }

    #[must_use]
    pub const fn is_ominous(&self) -> bool {
        self.is_ominous
    }

    #[must_use]
    pub const fn target_cooldown_length(&self) -> i64 {
        self.config.target_cooldown_length
    }

    #[must_use]
    pub const fn required_player_range(&self) -> i32 {
        self.config.required_player_range
    }

    #[must_use]
    pub fn get_state(world: &World, spawner_pos: BlockPos) -> TrialSpawnerState {
        spawner_state(world.get_block_state_id(&spawner_pos))
    }

    pub fn set_state(world: &Arc<World>, spawner_pos: BlockPos, state: TrialSpawnerState) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = block_id.to_block();
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.trial_spawner_state != state {
                props.trial_spawner_state = state;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    pub fn set_ominous(world: &Arc<World>, spawner_pos: BlockPos, ominous: bool) {
        let block_id = world.get_block_state_id(&spawner_pos);
        let block = block_id.to_block();
        if block.id == pumpkin_data::BlockId::TRIAL_SPAWNER {
            let mut props = TrialSpawnerLikeProperties::from_state_id(block_id);
            if props.ominous != ominous {
                props.ominous = ominous;
                world.set_block_state(
                    &spawner_pos,
                    props.to_state_id(block),
                    pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                );
            }
        }
    }

    #[must_use]
    pub fn can_spawn_in_level(&self, world: &World) -> bool {
        let level_info = world.level_info.load();
        if !level_info.game_rules.spawner_blocks_work {
            return false;
        }
        if self.override_peaceful_and_mob_spawn_rule {
            return true;
        }
        if level_info.difficulty == Difficulty::Peaceful {
            return false;
        }
        level_info.game_rules.spawn_mobs
    }

    /// Spawns one mob of a spawner that no block entity holds. A block entity spawns through
    /// [`TrialSpawnerBlockEntity::spawn_mob`], which does not hold its lock.
    pub(crate) fn spawn_mob(
        &mut self,
        world: &Arc<World>,
        spawner_pos: BlockPos,
    ) -> Option<TrialSpawnerSpawn> {
        self.fill_next_spawn_data();
        Self::spawn(self.choose_mob()?, world, spawner_pos, |_| true).ok()
    }

    fn choose_mob(&self) -> Option<TrialSpawnerRequest> {
        let data = self.data.next_spawn_data.as_ref()?;
        Some(TrialSpawnerRequest {
            entity_type: data.entity_type()?,
            spawn_range: self.active_config().spawn_range,
            data: data.clone(),
            is_ominous: self.is_ominous,
        })
    }

    /// Counts a spawned mob, and returns whether the spawner has new spawn data.
    fn record_spawn(&mut self, mob: Uuid, after_spawn: AfterSpawn) -> bool {
        self.data.count_mob(mob, after_spawn.next_mob_spawns_at);
        let config = if after_spawn.ominous_config {
            self.ominous_config()
        } else {
            self.normal_config()
        };
        let Some(data) = config.pick_spawn_data() else {
            return false;
        };
        self.data.next_spawn_data = Some(data);
        true
    }

    /// `reserve` gets the mob before its first event, and answers whether the spawner still wants
    /// it.
    fn spawn(
        request: TrialSpawnerRequest,
        world: &Arc<World>,
        spawner_pos: BlockPos,
        reserve: impl FnOnce(Uuid) -> bool,
    ) -> Result<TrialSpawnerSpawn, SpawnFailure> {
        let TrialSpawnerRequest {
            entity_type,
            spawn_range,
            data,
            is_ominous,
        } = request;
        let entity_nbt = &data.entity;
        let mut rng = rand::rng();
        let spawn_pos =
            super::mob_spawner::spawn_position(Some(entity_nbt), spawner_pos, spawn_range);
        let spawn_block_pos = BlockPos::floored_v(spawn_pos);
        if !Self::can_spawn_at(
            world,
            spawner_pos,
            spawn_pos,
            spawn_block_pos,
            entity_type,
            &data,
        ) {
            return Err(SpawnFailure::Attempt);
        }

        let entity =
            super::spawn_data::load_spawner_entity(entity_type, spawn_pos, entity_nbt, world)
                .ok_or(SpawnFailure::Attempt)?;
        let entities = crate::entity::r#type::self_and_passengers(&entity);
        for loaded in &entities {
            let base = loaded.get_entity();
            base.set_pos(spawn_pos);
            base.set_rotation(rng.random::<f32>() * 360.0, 0.0);
        }

        if entity
            .get_mob()
            .is_some_and(|mob| !mob.check_spawn_obstruction(world.as_ref()))
            || !reserve(entity.get_entity().entity_uuid)
        {
            return Err(SpawnFailure::Attempt);
        }

        if world.cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent::new(
                entity.get_entity().entity_id,
                spawner_pos,
            )
        }) {
            return Err(SpawnFailure::Cancelled);
        }

        if let Some(mob) = entity.get_mob() {
            if entity_nbt.child_tags.len() == 1 {
                crate::entity::mob::spawn::finalize_spawn(
                    &entity,
                    world,
                    crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
                    None,
                );
            }
            mob.get_mob_entity().set_persistence_required();
            if let Some(equipment) = &data.equipment {
                equipment.equip(world, entity.as_ref());
            }
        }

        if !super::mob_spawner::spawn_with_passengers(world, &entities) {
            // A duplicate UUID is an ordinary failed attempt, not a plugin veto.
            if !entities.iter().any(|e| {
                world
                    .get_entity_by_uuid(e.get_entity().entity_uuid)
                    .is_some()
            }) {
                return Err(SpawnFailure::Cancelled);
            }
            return Err(SpawnFailure::Attempt);
        }

        let flame_data = i32::from(is_ominous);
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawn,
            spawner_pos,
            flame_data,
        );
        world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
            spawn_block_pos,
            flame_data,
        );
        Ok(TrialSpawnerSpawn {
            entity,
            position: spawn_block_pos,
        })
    }

    fn can_spawn_at(
        world: &World,
        spawner_pos: BlockPos,
        spawn_pos: Vector3<f64>,
        spawn_block_pos: BlockPos,
        entity_type: &'static EntityType,
        data: &SpawnData,
    ) -> bool {
        if !World::is_valid(spawn_block_pos) || !world.is_loaded(&spawn_block_pos) {
            return false;
        }
        let spawn_box = entity_type.get_spawn_bounding_box(spawn_pos.x, spawn_pos.y, spawn_pos.z);
        // Include the overhanging shapes scanned by World::no_block_collision.
        let min = spawn_box.min_block_pos().0;
        let max = spawn_box.max_block_pos().0;
        if !world.has_chunks_at(min.x - 1, min.z - 1, max.x + 1, max.z + 1)
            || !world.no_block_collision(None, spawn_box)
            || !world.no_entity_collision(None, spawn_box)
            || !Self::in_line_of_sight(world, spawner_pos.to_centered_f64(), spawn_pos)
            || !crate::entity::r#type::check_spawn_rules(
                entity_type,
                world,
                &spawn_block_pos,
                world.is_thundering(),
                crate::entity::mob::spawn::EntitySpawnReason::TrialSpawner,
            )
        {
            return false;
        }

        data.custom_spawn_rules
            .as_ref()
            .is_none_or(|rules| rules.is_valid_position(world, &spawn_block_pos))
    }

    fn delay_cancelled_spawn(&mut self, now: i64) {
        let delay = i64::from(self.active_config().ticks_between_spawn);
        // Zero- and one-tick custom configurations must not flood plugin listeners.
        let delay = if delay > 1 {
            delay
        } else {
            Self::DELAY_BETWEEN_PLAYER_SCANS
        };
        self.data.next_mob_spawns_at = now.saturating_add(delay);
    }

    fn in_line_of_sight(world: &World, origin: Vector3<f64>, dest: Vector3<f64>) -> bool {
        // Unloaded blocks read as air. Check only chunks the ray actually crosses.
        let mut previous = None;
        if pumpkin_world::clip::traverse_blocks(dest, origin, |block| {
            let chunk = block.chunk_position();
            (previous.replace(chunk) != Some(chunk) && !world.level.is_chunk_loaded(&chunk))
                .then_some(())
        })
        .is_some()
        {
            return false;
        }
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            dest,
            origin,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let origin_block = BlockPos::floored(origin.x, origin.y, origin.z);
        hit.is_miss || hit.block_pos == origin_block
    }

    fn calculate_position_to_spawn_spawner(
        world: &World,
        spawner_pos: BlockPos,
        required_player_range: i32,
        registered_players: &FxHashSet<Uuid>,
        current_mobs: &FxHashSet<Uuid>,
    ) -> Option<Vector3<f64>> {
        let center = spawner_pos.to_centered_f64();
        let max_dist_sq = f64::from(required_player_range.pow(2));

        let nearby_players: Vec<(Vector3<f64>, f32)> = registered_players
            .iter()
            .filter_map(|&uuid| {
                let player = world.get_player_by_uuid(uuid)?;
                let mode = player.gamemode.load();
                if mode == pumpkin_util::GameMode::Creative
                    || mode == pumpkin_util::GameMode::Spectator
                {
                    return None;
                }
                let ent = player.get_entity();
                let pos = ent.pos.load();
                (player.living_entity.is_alive()
                    && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();
        if nearby_players.is_empty() {
            return None;
        }

        let nearby_mobs: Vec<(Vector3<f64>, f32)> = current_mobs
            .iter()
            .filter_map(|&uuid| {
                let entity = world.get_entity_by_uuid(uuid)?;
                let ent = entity.get_entity();
                let pos = ent.pos.load();
                (Self::is_alive(entity.as_ref())
                    && pos.squared_distance_to_vec(&center) <= max_dist_sq)
                    .then_some((pos, ent.height()))
            })
            .collect();

        let mut rng = rand::rng();
        let eligible = if rng.random_bool(0.5) {
            &nearby_mobs
        } else {
            &nearby_players
        };
        if eligible.is_empty() {
            return None;
        }
        let (entity_pos, entity_height) = if eligible.len() == 1 {
            eligible[0]
        } else {
            eligible[rng.random_range(0..eligible.len())]
        };

        let try_spawn_pos = Vector3::new(
            entity_pos.x,
            entity_pos.y + f64::from(entity_height + 2.0 + rng.random_range(0..4) as f32),
            entity_pos.z,
        );
        let hit = world.clip(&pumpkin_world::clip::ClipContext::new(
            entity_pos,
            try_spawn_pos,
            pumpkin_world::clip::ClipBlock::Visual,
            pumpkin_world::clip::ClipFluid::None,
        ));
        let down = hit
            .block_pos
            .to_centered_f64()
            .sub(&Vector3::new(0.0, 1.0, 0.0));
        let block_pos_down = BlockPos::floored_v(down);
        world
            .get_block_state_if_loaded(&block_pos_down)?
            .collision_shapes
            .is_empty()
            .then_some(down)
    }

    fn eject_reward(world: &Arc<World>, spawner_pos: BlockPos, loot_table: &str) {
        let Some(loot_table) = world.get_loot_table(loot_table) else {
            return;
        };
        let items = crate::world::loot::roll_loot(
            &loot_table,
            0,
            &crate::world::loot::LootContextParameters {
                world: Some(world),
                ..Default::default()
            },
        );
        if items.is_empty() {
            return;
        }
        for stack in items {
            DispenserBlock::spawn_item(
                world,
                stack,
                2.0,
                Facing::Up,
                spawner_pos.to_centered_f64() + Vector3::new(0.0, 0.7, 0.0),
                0,
                |entity, stack| world.fire_item_spawn_event(entity, stack),
            );
        }
        world.sync_world_event(WorldEvent::AnimationTrialSpawnerEjectItem, spawner_pos, 0);
    }

    fn is_alive(entity: &dyn EntityBase) -> bool {
        entity.get_entity().is_alive()
            && entity
                .get_living_entity()
                .is_none_or(LivingEntity::is_alive)
    }

    /// Drops the mobs that died or went away. The next spawn then waits, as in vanilla.
    fn untrack_lost_mobs(&mut self, world: &Arc<World>, spawner_pos: BlockPos, game_time: i64) {
        let previous_count = self.data.current_mobs.len();
        self.data.current_mobs.retain(|id| {
            world.get_entity_by_uuid(*id).is_some_and(|entity| {
                let ent = entity.get_entity();
                Self::is_alive(entity.as_ref())
                    && Arc::ptr_eq(&ent.world.load(), world)
                    && ent
                        .block_pos
                        .load()
                        .to_f64()
                        .squared_distance_to_vec(&spawner_pos.to_f64())
                        <= Self::MAX_MOB_TRACKING_DISTANCE_SQR
            })
        });
        if previous_count != self.data.current_mobs.len() {
            self.data.next_mob_spawns_at =
                game_time + i64::from(self.active_config().ticks_between_spawn);
        }
    }

    fn reset_for_conversion(&mut self) {
        self.conversions = self.conversions.wrapping_add(1);
        self.data.reset();
        self.data.unread_spawn_data = None;
    }

    fn override_entity_to_spawn(&mut self, data: SpawnData) {
        self.reset_for_conversion();
        self.config.normal.set_spawn_data(data.clone());
        self.config.ominous.set_spawn_data(data);
    }

    pub const fn set_player_detector(&mut self, player_detector: PlayerDetector) {
        self.player_detector = player_detector;
    }

    pub const fn override_peaceful_and_mob_spawn_rule(&mut self) {
        self.override_peaceful_and_mob_spawn_rule = true;
    }
}

/// One tick of a [`TrialSpawnerBlockEntity`].
///
/// A block change, a sound, a world event, a loot roll and an entity run mod handlers, and a
/// handler can read, change or break the spawner. So each of them runs with the spawner unlocked,
/// and [`Self::look`] and [`Self::update`] answer `None`, which ends the tick, when the spawner
/// is gone or converted. Another thread can also save and unload the spawner between two locked
/// steps, so a reward, an item spawner and a mob count before their first event, not after it.
struct SpawnerTick<'a> {
    spawner: &'a TrialSpawnerBlockEntity,
    world: &'a Arc<World>,
    pos: BlockPos,
    game_time: i64,
    conversions: u32,
}

impl SpawnerTick<'_> {
    fn look<R>(&self, read: impl FnOnce(&TrialSpawner) -> R) -> Option<R> {
        if !self.spawner.is_live(self.world) {
            return None;
        }
        let spawner = self.spawner.lock();
        (spawner.conversions == self.conversions).then(|| read(&spawner))
    }

    fn update<R>(&self, change: impl FnOnce(&mut TrialSpawner) -> R) -> Option<R> {
        if !self.spawner.is_live(self.world) {
            return None;
        }
        self.spawner.with_spawner(|spawner| {
            (spawner.conversions == self.conversions).then(|| change(spawner))
        })
    }

    fn mark_updated(&self) {
        TrialSpawner::mark_updated(self.world, self.pos);
    }

    fn run(&self, state: TrialSpawnerState, previous_spawn: i64) -> Option<()> {
        let next_state = self.next_state(state)?;
        // The last effect of the state can have put another spawner in this place.
        self.look(|_| ())?;
        // A handler that set another state wins.
        if next_state != state && TrialSpawner::get_state(self.world, self.pos) == state {
            TrialSpawner::set_state(self.world, self.pos, next_state);
        }
        let next_spawn = self.look(|spawner| spawner.data.next_mob_spawns_at)?;
        if next_state != state || next_spawn != previous_spawn {
            self.mark_updated();
        }
        Some(())
    }

    fn next_state(&self, state: TrialSpawnerState) -> Option<TrialSpawnerState> {
        if matches!(
            state,
            TrialSpawnerState::WaitingForPlayers | TrialSpawnerState::Active
        ) {
            if !self.look(|spawner| spawner.can_spawn_in_level(self.world))? {
                self.update(|spawner| spawner.data.reset_statistics())?;
                return Some(TrialSpawnerState::WaitingForPlayers);
            }
            self.fill_next_spawn_data()?;
            let has_mob = self.look(|spawner| {
                let data = spawner.data.next_spawn_data.as_ref();
                data.is_some_and(|data| data.entity.get_string("id").is_some())
                    || !spawner.active_config().spawn_potentials.is_empty()
            })?;
            if !has_mob {
                return Some(TrialSpawnerState::Inactive);
            }
        }

        match state {
            TrialSpawnerState::Inactive => {
                self.fill_next_spawn_data()?;
                let has_entity = self.look(|spawner| spawner.choose_mob().is_some())?;
                Some(if has_entity {
                    TrialSpawnerState::WaitingForPlayers
                } else {
                    state
                })
            }
            TrialSpawnerState::WaitingForPlayers => {
                self.detect_players(state)?;
                Some(if self.has_players()? {
                    TrialSpawnerState::Active
                } else {
                    state
                })
            }
            TrialSpawnerState::Active => self.active_state(),
            TrialSpawnerState::WaitingForRewardEjection => {
                let opens_at = self.cooldown_start()? as f32
                    + TrialSpawner::DELAY_BEFORE_EJECT_AFTER_KILLING_LAST_MOB;
                if (self.game_time as f32) < opens_at {
                    return Some(state);
                }
                self.play_sound(Sound::BlockTrialSpawnerOpenShutter);
                Some(TrialSpawnerState::EjectingReward)
            }
            TrialSpawnerState::EjectingReward => self.ejecting_state(),
            TrialSpawnerState::Cooldown => {
                self.detect_players(state)?;
                if self.has_players()? {
                    self.update(|spawner| {
                        spawner.data.total_mobs_spawned = 0;
                        spawner.data.next_mob_spawns_at = 0;
                    })?;
                    return Some(TrialSpawnerState::Active);
                }
                if self.game_time < self.look(|spawner| spawner.data.cooldown_ends_at)? {
                    return Some(state);
                }
                TrialSpawner::set_ominous(self.world, self.pos, false);
                self.update(|spawner| {
                    spawner.is_ominous = false;
                    spawner.data.reset();
                })?;
                Some(TrialSpawnerState::WaitingForPlayers)
            }
        }
    }

    fn active_state(&self) -> Option<TrialSpawnerState> {
        // Detection can change both the player count and the active configuration.
        let (total_mobs, simultaneous_mobs, after_spawn) = self.look(|spawner| {
            let config = spawner.active_config();
            let players = spawner.data.registered_players.len();
            (
                config.calculate_target_total_mobs(players),
                config.calculate_target_simultaneous_mobs(players),
                AfterSpawn {
                    next_mob_spawns_at: self.game_time + i64::from(config.ticks_between_spawn),
                    ominous_config: spawner.is_ominous,
                },
            )
        })?;
        self.detect_players(TrialSpawnerState::Active)?;
        if self.look(TrialSpawner::is_ominous)? {
            self.spawn_item_spawner()?;
        }
        let (finished, ready) = self.look(|spawner| {
            let data = &spawner.data;
            let all_spawned = data.total_mobs_spawned >= total_mobs;
            (
                all_spawned && data.current_mobs.is_empty(),
                !all_spawned
                    && (data.current_mobs.len() as i32) < simultaneous_mobs
                    && self.game_time >= data.next_mob_spawns_at,
            )
        })?;
        if finished {
            self.update(|spawner| {
                spawner.data.cooldown_ends_at = self.game_time + spawner.target_cooldown_length();
                spawner.data.total_mobs_spawned = 0;
                spawner.data.next_mob_spawns_at = 0;
            })?;
            return Some(TrialSpawnerState::WaitingForRewardEjection);
        }
        if ready {
            self.spawn_mob(after_spawn)?;
        }
        Some(TrialSpawnerState::Active)
    }

    fn ejecting_state(&self) -> Option<TrialSpawnerState> {
        let state = TrialSpawnerState::EjectingReward;
        let since_start = self.game_time.wrapping_sub(self.cooldown_start()?);
        if since_start as f32 % TrialSpawner::TIME_BETWEEN_EACH_EJECTION != 0.0 {
            return Some(state);
        }
        // The player leaves before the reward, so a handler sees one player fewer than in vanilla.
        // A copy of the data that a handler or a save takes during the reward must not have the
        // player who gets it.
        let reward = self.update(|spawner| {
            let player = spawner.data.registered_players.iter().next().copied()?;
            spawner.data.registered_players.remove(&player);
            if spawner.data.ejecting_loot_table.is_none() {
                spawner.data.ejecting_loot_table = spawner.active_config().pick_loot_table();
            }
            Some(spawner.data.ejecting_loot_table.clone())
        })?;
        let Some(loot_table) = reward else {
            self.play_sound(Sound::BlockTrialSpawnerCloseShutter);
            self.update(|spawner| spawner.data.ejecting_loot_table = None)?;
            return Some(TrialSpawnerState::Cooldown);
        };
        if let Some(loot_table) = loot_table {
            TrialSpawner::eject_reward(self.world, self.pos, &loot_table);
        }
        Some(state)
    }

    fn has_players(&self) -> Option<bool> {
        self.look(|spawner| !spawner.data.registered_players.is_empty())
    }

    fn cooldown_start(&self) -> Option<i64> {
        self.look(|spawner| {
            spawner
                .data
                .cooldown_ends_at
                .wrapping_sub(spawner.target_cooldown_length())
        })
    }

    fn play_sound(&self, sound: Sound) {
        self.world
            .play_sound(sound, SoundCategory::Blocks, &self.pos.to_centered_f64());
    }

    fn fill_next_spawn_data(&self) -> Option<()> {
        if self.look(|spawner| spawner.data.next_spawn_data.is_none())?
            && self.update(TrialSpawner::fill_next_spawn_data)?
        {
            self.mark_updated();
        }
        Some(())
    }

    fn spawn_mob(&self, after_spawn: AfterSpawn) -> Option<()> {
        self.fill_next_spawn_data()?;
        let Some(request) = self.look(TrialSpawner::choose_mob)? else {
            return Some(());
        };
        let mut counted = None;
        let spawned = TrialSpawner::spawn(request, self.world, self.pos, |mob| {
            counted =
                self.update(|spawner| spawner.data.count_mob(mob, after_spawn.next_mob_spawns_at));
            counted.is_some()
        });
        match spawned {
            Ok(spawned) => {
                let mob = spawned.entity.get_entity().entity_uuid;
                let recorded = self.update(|spawner| spawner.record_spawn(mob, after_spawn));
                if recorded == Some(true) {
                    self.mark_updated();
                }
                // Vanilla counts the mob after this event.
                spawned.emit_place_event(self.world);
            }
            Err(failure) => {
                if let Some(counted) = counted {
                    self.update(|spawner| {
                        spawner.data.uncount_mob(counted);
                        if matches!(failure, SpawnFailure::Cancelled) {
                            spawner.delay_cancelled_spawn(self.game_time);
                        }
                    })?;
                }
            }
        }
        Some(())
    }

    fn detect_players(&self, state: TrialSpawnerState) -> Option<()> {
        if self.pos.as_long().wrapping_add(self.game_time)
            % TrialSpawner::DELAY_BETWEEN_PLAYER_SCANS
            != 0
        {
            return Some(());
        }
        let (is_ominous, detector, range) = self.look(|spawner| {
            (
                spawner.is_ominous,
                spawner.player_detector,
                spawner.required_player_range(),
            )
        })?;
        if state == TrialSpawnerState::Cooldown && is_ominous {
            return Some(());
        }

        let visible_players = detector.detect_players(self.world, self.pos, range, true);
        let became_ominous = !is_ominous && self.take_omen(&visible_players)?;
        if state == TrialSpawnerState::Cooldown && !became_ominous {
            return Some(());
        }

        let detected = if self.has_players()? {
            detector.detect(self.world, self.pos, range)
        } else {
            visible_players
        };
        let new_players = self.update(|spawner| {
            let data = &mut spawner.data;
            let previous_count = data.registered_players.len();
            data.registered_players.extend(detected);
            let count = data.registered_players.len();
            if count == previous_count {
                return None;
            }
            data.next_mob_spawns_at = data
                .next_mob_spawns_at
                .max(self.game_time + TrialSpawner::DETECT_PLAYER_SPAWN_BUFFER);
            Some((count, spawner.is_ominous))
        })?;
        if let Some((count, is_ominous)) = new_players
            && !became_ominous
        {
            let event = if is_ominous {
                WorldEvent::ParticlesTrialSpawnerDetectPlayerOminous
            } else {
                WorldEvent::ParticlesTrialSpawnerDetectPlayer
            };
            self.world.sync_world_event(event, self.pos, count as i32);
        }
        Some(())
    }

    /// Makes the spawner ominous when one of `players` has an omen, and returns whether it did.
    fn take_omen(&self, players: &[Uuid]) -> Option<bool> {
        let mut ominous_player = None;
        for &uuid in players {
            if let Some(player) = self.world.get_player_by_uuid(uuid) {
                if player.has_effect(&StatusEffect::TRIAL_OMEN) {
                    ominous_player = Some((player, false));
                    break;
                }
                if player.has_effect(&StatusEffect::BAD_OMEN) {
                    ominous_player = Some((player, true));
                }
            }
        }
        let Some((player, has_bad_omen)) = ominous_player else {
            return Some(false);
        };
        if has_bad_omen && let Some(bad_omen) = player.get_effect(&StatusEffect::BAD_OMEN) {
            let amplifier = i32::from(bad_omen.amplifier) + 1;
            let duration = TrialSpawner::TRIAL_OMEN_PER_BAD_OMEN_LEVEL * amplifier;
            player.remove_effect(&StatusEffect::BAD_OMEN);
            player.add_effect(Effect {
                effect_type: &StatusEffect::TRIAL_OMEN,
                duration,
                amplifier: 0,
                ambient: false,
                show_particles: true,
                show_icon: true,
                blend: true,
            });
        }
        let eye_pos = player.eye_position();
        self.world.sync_world_event(
            WorldEvent::ParticlesTrialSpawnerBecomeOminous,
            BlockPos::floored(eye_pos.x, eye_pos.y, eye_pos.z),
            0,
        );
        self.become_ominous()?;
        Some(true)
    }

    fn become_ominous(&self) -> Option<()> {
        self.look(|_| ())?;
        TrialSpawner::set_ominous(self.world, self.pos, true);
        self.world
            .sync_world_event(WorldEvent::ParticlesTrialSpawnerBecomeOminous, self.pos, 1);
        let mobs = self.update(|spawner| {
            spawner.is_ominous = true;
            spawner.data.current_mobs.clone()
        })?;
        for id in mobs {
            if let Some(entity) = self.world.get_entity_by_uuid(id) {
                self.world.sync_world_event(
                    WorldEvent::ParticlesTrialSpawnerSpawnMobAt,
                    entity.get_entity().block_pos.load(),
                    TrialSpawnerFlameParticle::Normal.encode(),
                );
                if let Some(mob) = entity.get_mob() {
                    mob.get_mob_entity().drop_preserved_equipment();
                }
                self.world.remove_entity(entity.as_ref());
            }
        }
        self.update(|spawner| {
            if !spawner.ominous_config().spawn_potentials.is_empty() {
                spawner.data.next_spawn_data = None;
            }
            spawner.data.current_mobs.clear();
            spawner.data.total_mobs_spawned = 0;
            spawner.data.next_mob_spawns_at =
                self.game_time + i64::from(spawner.ominous_config().ticks_between_spawn);
            spawner.data.cooldown_ends_at =
                self.game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
        })?;
        self.mark_updated();
        Some(())
    }

    fn spawn_item_spawner(&self) -> Option<()> {
        let unrolled = self.look(|spawner| {
            spawner.data.dispensing.0.is_none().then(|| {
                spawner
                    .ominous_config()
                    .items_to_drop_when_ominous
                    .clone()
                    .unwrap_or_else(|| {
                        TrialSpawnerConfig::DEFAULT_ITEMS_TO_DROP_WHEN_OMINOUS.to_owned()
                    })
            })
        })?;
        if let Some(loot_table) = unrolled {
            let items =
                TrialSpawnerStateData::roll_dispensing_items(self.world, &loot_table, self.pos);
            if items.is_empty() {
                return Some(());
            }
            self.update(|spawner| spawner.data.dispensing.0 = Some(items))?;
        }

        let chosen = self.look(|spawner| {
            let data = &spawner.data;
            if self.game_time < data.cooldown_ends_at {
                return None;
            }
            let items = data.dispensing.0.as_deref().unwrap_or(&[]);
            let (item, _) = items
                .choose_weighted(&mut rand::rng(), |(_, weight)| *weight)
                .ok()?;
            Some((
                item.clone(),
                spawner.required_player_range(),
                data.registered_players.clone(),
                data.current_mobs.clone(),
            ))
        })?;
        let Some((item, range, players, mobs)) = chosen else {
            return Some(());
        };
        let Some(pos) = TrialSpawner::calculate_position_to_spawn_spawner(
            self.world, self.pos, range, &players, &mobs,
        ) else {
            return Some(());
        };

        self.update(|spawner| {
            spawner.data.cooldown_ends_at =
                self.game_time + TrialSpawnerConfig::TICKS_BETWEEN_ITEM_SPAWNERS;
        })?;
        let item_spawner = crate::entity::ominous_item_spawner::OminousItemSpawnerEntity::create(
            self.world.clone(),
            pos,
            item,
        );
        self.world.spawn_entity(item_spawner);

        let mut rng = rand::rng();
        let pitch = (rng.random::<f32>() - rng.random::<f32>()) * 0.2 + 1.0;
        self.world.play_sound_fine(
            Sound::BlockTrialSpawnerSpawnItemBegin,
            SoundCategory::Blocks,
            &BlockPos::floored_v(pos).to_centered_f64(),
            1.0,
            pitch,
        );
        Some(())
    }
}

pub struct TrialSpawnerBlockEntity {
    pub position: BlockPos,
    trial_spawner: Mutex<TrialSpawner>,
    update_tag_fields: Mutex<UpdateTagFields>,
    dirty: AtomicBool,
}

impl BlockEntity for TrialSpawnerBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let block_id = world.get_block_state_id(&self.position);
        if block_id.to_block().id != pumpkin_data::BlockId::TRIAL_SPAWNER {
            return;
        }
        let block = TrialSpawnerLikeProperties::from_state_id(block_id);
        let game_time = world.get_world_age();
        let started = self.with_spawner(|spawner| {
            if spawner.config.missing_key().is_some() {
                return None;
            }
            spawner.is_ominous = block.ominous;
            let previous_spawn = spawner.data.next_mob_spawns_at;
            spawner.untrack_lost_mobs(world, self.position, game_time);
            Some((spawner.conversions, previous_spawn))
        });
        let Some((conversions, previous_spawn)) = started else {
            return;
        };
        let tick = SpawnerTick {
            spawner: self,
            world,
            pos: self.position,
            game_time,
            conversions,
        };
        // `None`: a handler broke, replaced or converted the spawner, and the tick stopped.
        let _ = tick.run(block.trial_spawner_state, previous_spawn);
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut spawner = TrialSpawner::default();
        spawner.load(nbt);
        Self::with_spawner_state(position, spawner)
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        if self.is_dirty() {
            return true;
        }
        let Ok(spawner) = self.trial_spawner.try_lock() else {
            return true;
        };
        let data = &spawner.data;
        saved.get_long("cooldown_ends_at") != Some(data.cooldown_ends_at)
            || saved.get_long("next_mob_spawns_at") != Some(data.next_mob_spawns_at)
            || saved.get_int("total_mobs_spawned") != Some(data.total_mobs_spawned)
            || saved.get_list("registered_players").map_or(0, <[_]>::len)
                != data.registered_players.len()
            || saved.get_list("current_mobs").map_or(0, <[_]>::len) != data.current_mobs.len()
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.lock().store(nbt);
    }

    /// A picked item goes to the client.
    fn remove_components_from_tag(&self, nbt: &mut NbtCompound) {
        nbt.child_tags
            .remove(TrialSpawnerStateData::UNREAD_SPAWN_DATA);
    }

    fn set_world(&self, world: Weak<World>) {
        if let Some(level) = world.upgrade() {
            self.with_spawner(|spawner| {
                spawner.config.resolve_datapack(&level);
                spawner.log_unread_data(self.position);
            });
        }
    }

    fn update_tag(&self, state: BlockStateId) -> Option<NbtCompound> {
        let fields = self
            .update_tag_fields
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(fields.update_tag(spawner_state(state)))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl TrialSpawnerBlockEntity {
    pub const ID: &'static str = "minecraft:trial_spawner";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self::with_spawner_state(position, TrialSpawner::default())
    }

    #[must_use]
    pub fn with_config(position: BlockPos, config: TrialSpawnerFullConfig) -> Self {
        Self::with_spawner_state(
            position,
            TrialSpawner::new(config, PlayerDetector::default()),
        )
    }

    /// Runs `body` while the spawner lock is held, as another thread can hold it.
    #[cfg(test)]
    pub(crate) fn hold_spawner_for_test<R>(&self, body: impl FnOnce() -> R) -> R {
        let _spawner = self.lock();
        body()
    }

    fn with_spawner_state(position: BlockPos, spawner: TrialSpawner) -> Self {
        Self {
            position,
            update_tag_fields: Mutex::new(spawner.data.update_tag_fields()),
            trial_spawner: Mutex::new(spawner),
            dirty: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, TrialSpawner> {
        self.trial_spawner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `change` with the spawner locked, then copies the update tag fields. The fields lock
    /// is taken last and held only for the copy.
    fn with_spawner<R>(&self, change: impl FnOnce(&mut TrialSpawner) -> R) -> R {
        let mut spawner = self.lock();
        let result = change(&mut spawner);
        *self
            .update_tag_fields
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = spawner.data.update_tag_fields();
        result
    }

    /// Loads the data of a `/data` command into this spawner. A handler can run the command during
    /// the tick, which then goes on with the new data, as after vanilla
    /// `BlockDataAccessor.setData`.
    pub(crate) fn load_additional(&self, nbt: &NbtCompound, world: &World) {
        let spawn_data =
            |spawner: &TrialSpawner| spawner.data.next_spawn_data.as_ref().map(SpawnData::to_nbt);
        self.with_spawner(|spawner| {
            let previous = spawn_data(spawner);
            let unread = spawner.data.unread_spawn_data.take();
            let dispensing = std::mem::take(&mut spawner.data.dispensing);
            spawner.load(nbt);
            spawner.data.dispensing = dispensing;
            // The command read the unread spawn data from this spawner. New spawn data replaces it.
            let loaded = spawn_data(spawner);
            if loaded.is_some() && loaded != previous && spawner.data.unread_spawn_data == unread {
                spawner.data.unread_spawn_data = None;
            }
            spawner.config.resolve_datapack(world);
        });
    }

    /// Whether the block at the position of this spawner is still this spawner. A spawner that an
    /// unload took out of the world is not: its saved copy goes on.
    fn is_live(&self, world: &World) -> bool {
        world.get_block_state_id(&self.position).to_block().id
            == pumpkin_data::BlockId::TRIAL_SPAWNER
            && world
                .get_live_block_entity(&self.position)
                .is_some_and(|live| std::ptr::addr_eq(Arc::as_ptr(&live), self))
    }

    /// Sets the block of a converted spawner inactive, as vanilla `overrideEntityToSpawn`.
    fn restart(&self, world: &Arc<World>) {
        TrialSpawner::set_state(world, self.position, TrialSpawnerState::Inactive);
        if self.is_live(world) {
            TrialSpawner::mark_updated(world, self.position);
        }
    }

    /// Spawns one mob of the spawner now, as a tick does, and returns its UUID.
    pub fn spawn_mob(&self, world: &Arc<World>) -> Option<Uuid> {
        let (filled, request) =
            self.with_spawner(|spawner| (spawner.fill_next_spawn_data(), spawner.choose_mob()));
        if filled {
            TrialSpawner::mark_updated(world, self.position);
        }
        let spawned = TrialSpawner::spawn(request?, world, self.position, |_| true).ok()?;
        spawned.emit_place_event(world);
        Some(spawned.entity.get_entity().entity_uuid)
    }

    #[must_use]
    pub fn from_key(position: BlockPos, key: &TrialSpawnerKey) -> Self {
        Self::with_config(position, TrialSpawnerFullConfig::from_key(key))
    }

    /// Converts the spawner to another mob. Returns `false` and changes nothing when the data pack
    /// of its config is missing.
    pub fn set_entity_type(
        &self,
        entity_type: &'static EntityType,
        data: Option<&NbtCompound>,
        world: &Arc<World>,
    ) -> bool {
        let spawn_data = data.map_or_else(
            || SpawnData::from_entity_type(entity_type),
            |tag| {
                let mut spawn_data = SpawnData::default();
                spawn_data.set_entity(entity_type, Some(tag));
                spawn_data
            },
        );
        let converted = self.with_spawner(|spawner| {
            let has_config = spawner.config.missing_key().is_none();
            if has_config {
                spawner.override_entity_to_spawn(spawn_data);
            }
            has_config
        });
        if converted {
            self.restart(world);
        }
        converted
    }

    pub fn set_trial_spawner_key(&self, key: &TrialSpawnerKey, world: &Arc<World>) {
        self.with_spawner(|spawner| {
            spawner.config = TrialSpawnerFullConfig::from_key(key);
            spawner.config.resolve_datapack(world);
            spawner.reset_for_conversion();
        });
        self.restart(world);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::entity::{
        Entity,
        ai::test_support,
        mob::{Mob, MobEntity},
    };
    use crate::world::game_event::GameEventListener;
    use pumpkin_data::{Block, dimension::Dimension};
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;

    struct SpawnEvents {
        listener: MobEntity,
        spawner: Arc<TrialSpawnerBlockEntity>,
        placements: Mutex<Vec<(Vector3<f64>, Option<Uuid>)>>,
    }

    impl Mob for SpawnEvents {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.listener
        }

        fn for_each_game_event_listener(&self, visit: &mut dyn FnMut(&dyn GameEventListener)) {
            visit(self);
        }
    }

    impl GameEventListener for SpawnEvents {
        fn listener_position(&self) -> Vector3<f64> {
            self.get_entity().pos.load()
        }

        fn listener_radius(&self) -> i32 {
            GameEvent::EntityPlace.notification_radius()
        }

        fn handle_game_event(
            &self,
            _world: &World,
            event: GameEvent,
            context: &GameEventContext<'_>,
            position: Vector3<f64>,
        ) -> bool {
            if event != GameEvent::EntityPlace {
                return false;
            }
            let source = context
                .source_entity
                .map(|entity| entity.get_entity().entity_uuid);
            // World::post_game_event calls listeners inline during the block entity tick.
            let recorded_spawn = self
                .spawner
                .trial_spawner
                .try_lock()
                .ok()
                .and_then(|spawner| spawner.data.current_mobs.iter().next().copied());
            assert_eq!(source, recorded_spawn);
            self.placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((position, source));
            true
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flooded_trial_spawner_counts_only_the_spawn_after_draining()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let below = BlockPos::new(8, 63, 8);
        let above = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(&below, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(&above, Block::WATER.default_state.id, BlockFlags::empty());

        let mut config = TrialSpawnerFullConfig::from_key(&TrialSpawnerKey::Breeze);
        config.normal.spawn_range = 0;
        let mut trial = TrialSpawner::new(config, PlayerDetector::default());
        trial.data.registered_players.insert(Uuid::new_v4());
        TrialSpawner::set_state(&world, pos, TrialSpawnerState::Active);
        let spawner = Arc::new(TrialSpawnerBlockEntity::with_spawner_state(pos, trial));
        world.add_block_entity(spawner.clone());
        let events = Arc::new(SpawnEvents {
            listener: MobEntity::new(Entity::new(
                world.clone(),
                Vector3::new(12.5, 65.0, 8.5),
                &EntityType::ZOMBIE,
            )),
            spawner: spawner.clone(),
            placements: Mutex::new(Vec::new()),
        });
        assert!(world.add_entity_silent(events.clone()));

        let spawn_count = || {
            spawner
                .trial_spawner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .data
                .total_mobs_spawned
        };
        for _ in 0..64 {
            spawner.tick(&world);
        }
        assert_eq!(spawn_count(), 0);
        assert!(
            events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );

        world.set_block_state(&above, Block::AIR.default_state.id, BlockFlags::empty());
        for _ in 0..64 {
            spawner.tick(&world);
            if spawn_count() > 0 {
                break;
            }
        }
        assert_eq!(spawn_count(), 1);
        let placements = std::mem::take(
            &mut *events
                .placements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let [(position, Some(uuid))] = placements.as_slice() else {
            return Err(
                "Expected one entity placement event after releasing the spawner lock".into(),
            );
        };
        let breeze = world
            .get_entity_by_uuid(*uuid)
            .ok_or("Missing spawned Breeze")?;
        assert_eq!(breeze.get_entity().entity_type, &EntityType::BREEZE);
        assert_eq!(*position, above.to_centered_f64());

        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn trial_spawner_resumes_ejection_from_cooldown_start()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );

        let mut saved = NbtCompound::new();
        saved.put_long("cooldown_ends_at", 36_100);
        saved.put_list(
            "registered_players",
            vec![NbtTag::uuid(Uuid::new_v4()), NbtTag::uuid(Uuid::new_v4())],
        );
        saved.put_string(
            "ejecting_loot_table",
            "minecraft:spawners/trial_chamber/key".to_owned(),
        );
        let mut trial = TrialSpawner::default();
        trial.load(&saved);
        TrialSpawner::set_state(&world, pos, TrialSpawnerState::WaitingForRewardEjection);
        let spawner = Arc::new(TrialSpawnerBlockEntity::with_spawner_state(pos, trial));
        world.add_block_entity(spawner.clone());
        for (time, state, players) in [
            (139, TrialSpawnerState::WaitingForRewardEjection, 2),
            (140, TrialSpawnerState::EjectingReward, 2),
            (160, TrialSpawnerState::EjectingReward, 1),
            (180, TrialSpawnerState::EjectingReward, 1),
            (190, TrialSpawnerState::EjectingReward, 0),
            (220, TrialSpawnerState::Cooldown, 0),
        ] {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
            spawner.tick(&world);
            assert_eq!(TrialSpawner::get_state(&world, pos), state, "tick {time}");
            let registered = spawner.with_spawner(|spawner| spawner.data.registered_players.len());
            assert_eq!(registered, players, "tick {time}");
        }
        assert_eq!(
            spawner.with_spawner(|spawner| spawner.data.ejecting_loot_table.clone()),
            None
        );
        assert_eq!(
            world
                .entities
                .load()
                .iter()
                .filter(|e| e.get_entity().entity_type == &EntityType::ITEM)
                .count(),
            2
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn trial_spawner_activation_and_omen() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "TrialOne")?;
        let (other, _other_peer) = test_support::java_sound_recipient(&server, &world, "TrialTwo")?;
        player.get_entity().set_pos(Vector3::new(10.5, 64.0, 8.5));
        other.get_entity().set_pos(Vector3::new(12.5, 64.0, 8.5));
        let start = (-pos.as_long()).rem_euclid(20);
        let age = |time| {
            world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .world_age = time;
        };
        age(start);
        let be = Arc::new(TrialSpawnerBlockEntity::from_key(
            pos,
            &TrialSpawnerKey::MeleeZombie,
        ));
        be.set_world(Arc::downgrade(&world));
        world.add_block_entity(be.clone());
        be.tick(&world);
        let waiting = be
            .update_tag(world.get_block_state_id(&pos))
            .ok_or("no update")?;
        assert_eq!(waiting.child_tags.len(), 1);
        assert!(waiting.get_compound("spawn_data").is_some());
        be.tick(&world);
        let update = be
            .update_tag(world.get_block_state_id(&pos))
            .ok_or("no active update")?;
        assert_eq!(update.get_long("next_mob_spawns_at"), Some(start + 40));
        assert_eq!(update.child_tags.len(), 2);
        let mut saved = NbtCompound::new();
        be.write_nbt(&mut saved);
        assert_eq!(
            saved.get_list("registered_players").map(<[_]>::len),
            Some(2)
        );
        assert_eq!(
            saved.get_string("normal_config"),
            Some("minecraft:trial_chamber/melee/zombie/normal")
        );
        player.add_effect(Effect {
            effect_type: &StatusEffect::BAD_OMEN,
            duration: 1000,
            amplifier: 2,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: true,
        });
        age(start + 20);
        be.tick(&world);
        assert!(!player.has_effect(&StatusEffect::BAD_OMEN));
        assert_eq!(
            player
                .get_effect(&StatusEffect::TRIAL_OMEN)
                .map(|e| e.duration),
            Some(54_000)
        );
        let mut saved = NbtCompound::new();
        be.write_nbt(&mut saved);
        assert_eq!(saved.get_long("cooldown_ends_at"), Some(start + 180));
        assert!(saved.get_compound("spawn_data").is_none());
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn trial_spawner_config_scaling() {
        let config = TrialSpawnerConfig {
            total_mobs: 6.0,
            simultaneous_mobs: 2.0,
            total_mobs_added_per_player: 2.0,
            simultaneous_mobs_added_per_player: 1.0,
            ..Default::default()
        };

        // 1 player
        assert_eq!(config.calculate_target_total_mobs(1), 6);
        assert_eq!(config.calculate_target_simultaneous_mobs(1), 2);

        // 2 players
        assert_eq!(config.calculate_target_total_mobs(2), 8);
        assert_eq!(config.calculate_target_simultaneous_mobs(2), 3);

        // 3 players
        assert_eq!(config.calculate_target_total_mobs(3), 10);
        assert_eq!(config.calculate_target_simultaneous_mobs(3), 4);
    }

    #[test]
    fn trial_spawner_nbt_roundtrip() {
        let mut original = TrialSpawner::default();
        let test_uuid = Uuid::new_v4();
        original.data.registered_players.insert(test_uuid);
        original.data.total_mobs_spawned = 3;
        original.data.cooldown_ends_at = 12345;
        original.config.target_cooldown_length = 36000;
        original.config.required_player_range = 14;

        let mut nbt = NbtCompound::new();
        original.store(&mut nbt);

        let mut loaded = TrialSpawner::default();
        loaded.load(&nbt);

        assert_eq!(loaded.data.total_mobs_spawned, 3);
        assert_eq!(loaded.data.cooldown_ends_at, 12345);
        assert_eq!(loaded.config.target_cooldown_length, 36000);
        assert_eq!(loaded.config.required_player_range, 14);
        assert!(loaded.data.registered_players.contains(&test_uuid));
    }

    /// Spawn data and config entries of a missing mod stay in the save as they are, also after the
    /// spawner chose other spawn data.
    #[test]
    fn saved_data_that_does_not_load_is_written_back() {
        let mut unread = NbtCompound::new();
        unread.put_string("missing:field", "kept".to_owned());
        let mut entry = unread.clone();
        entry.put_int("weight", 3);
        let mut config = NbtCompound::new();
        config.put_list("spawn_potentials", vec![entry.into()]);
        config.put_string("missing:config", "kept".to_owned());
        let mut saved = NbtCompound::new();
        saved.put_compound("spawn_data", unread.clone());
        saved.put_compound("normal_config", config.clone());

        let mut spawner = TrialSpawner::default();
        spawner.load(&saved);
        assert!(spawner.data.next_spawn_data.is_none());
        assert!(spawner.normal_config().spawn_potentials.is_empty());
        for _ in 0..2 {
            let mut written = NbtCompound::new();
            spawner.store(&mut written);
            assert_eq!(
                written.get_compound(TrialSpawnerStateData::UNREAD_SPAWN_DATA),
                Some(&unread)
            );
            assert_eq!(written.get_compound("normal_config"), Some(&config));
            spawner.data.next_spawn_data = Some(SpawnData::from_entity_type(&EntityType::HUSK));
        }
    }

    /// A handler that panics must not make the save lose the spawner.
    #[test]
    fn a_poisoned_spawner_is_saved() {
        let spawner =
            TrialSpawnerBlockEntity::from_key(BlockPos::new(8, 64, 8), &TrialSpawnerKey::Breeze);
        let mut before = NbtCompound::new();
        spawner.write_nbt(&mut before);
        std::thread::scope(|scope| {
            let holder = scope.spawn(|| spawner.hold_spawner_for_test::<()>(|| panic!("poison")));
            assert!(holder.join().is_err());
        });
        assert!(spawner.trial_spawner.is_poisoned());
        let mut after = NbtCompound::new();
        spawner.write_nbt(&mut after);
        assert_eq!(after, before);
    }

    /// Answers whether another thread can read the saved data of the spawner during the event.
    struct ReadsTheSpawner {
        world: Arc<World>,
        pos: BlockPos,
        readable: Mutex<Vec<bool>>,
    }

    impl
        crate::plugin::EventHandler<
            crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent,
        > for ReadsTheSpawner
    {
        fn handle_blocking<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            _event: &'a mut crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            let (send, receive) = std::sync::mpsc::channel();
            let (world, pos) = (self.world.clone(), self.pos);
            std::thread::spawn(move || {
                let _ = send.send(world.get_block_entity_nbt(&pos).is_some());
            });
            let read = receive.recv_timeout(std::time::Duration::from_secs(3)) == Ok(true);
            self.readable.lock().unwrap().push(read);
            Box::pin(async {})
        }
    }

    /// A handler can read the block entity whose spawn it hears.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_spawn_event_runs_without_the_spawner_lock()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &pos,
            Block::TRIAL_SPAWNER.default_state.id,
            BlockFlags::empty(),
        );
        let mut config = TrialSpawnerFullConfig::from_key(&TrialSpawnerKey::Breeze);
        config.normal.spawn_range = 0;
        let mut trial = TrialSpawner::new(config, PlayerDetector::default());
        trial.data.registered_players.insert(Uuid::new_v4());
        TrialSpawner::set_state(&world, pos, TrialSpawnerState::Active);
        let spawner = Arc::new(TrialSpawnerBlockEntity::with_spawner_state(pos, trial));
        world.add_block_entity(spawner.clone());
        let handler = Arc::new(ReadsTheSpawner {
            world: world.clone(),
            pos,
            readable: Mutex::new(Vec::new()),
        });
        server.plugin_manager.register::<
            crate::plugin::api::events::entity::trial_spawner_spawn::TrialSpawnerSpawnEvent,
            _,
        >(handler.clone(), crate::plugin::EventPriority::Normal, true);
        for _ in 0..64 {
            spawner.tick(&world);
            if !handler.readable.lock().unwrap().is_empty() {
                break;
            }
        }
        let readable = handler.readable.lock().unwrap().clone();
        server.shutdown().await;
        assert_eq!(readable, [true]);
        Ok(())
    }
}
