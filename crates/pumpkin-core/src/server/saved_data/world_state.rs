//! `world_clocks.dat` (vanilla `ServerClockManager`) and `weather.dat` (vanilla `WeatherData`).
//! The server has one of each: the worlds that share its `level.dat` give them and take them.
//! Another world folder keeps its clocks, which the server reads and does not write.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_world::data::safe_file::keep_unreadable;
use pumpkin_world::world_info::WorldInfoError;
use pumpkin_world::world_info::data_files::{minecraft_data_dir, weather_path};
use tracing::{error, warn};

use super::codec::{decimal, number};
use super::{DataFile, found, lay_over, lock};
use crate::server::Server;
use crate::world::World;
use crate::world::time::{ClockInstance, LevelTime};
use crate::world::weather::Weather;

const CLOCKS_FILE: &str = "world_clocks.dat";
const WEATHER_FILE: &str = "weather.dat";

/// The clocks of vanilla and the dimension that shows each one. The index is the id on the wire.
pub const CLOCKS: [(&str, Dimension); 2] = [
    ("minecraft:overworld", Dimension::OVERWORLD),
    ("minecraft:the_end", Dimension::THE_END),
];

const CLOCK_KEYS: [&str; 4] = ["total_ticks", "partial_tick", "rate", "paused"];
const WEATHER_KEYS: [&str; 5] = [
    "clear_weather_time",
    "rain_time",
    "thunder_time",
    "raining",
    "thundering",
];

/// The values of `weather.dat`.
#[derive(Clone, Copy)]
pub(super) struct WeatherState {
    clear_weather_time: i32,
    rain_time: i32,
    thunder_time: i32,
    raining: bool,
    thundering: bool,
}

impl WeatherState {
    const fn of(weather: &Weather) -> Self {
        Self {
            clear_weather_time: weather.clear_weather_time,
            rain_time: weather.rain_time,
            thunder_time: weather.thunder_time,
            raining: weather.raining,
            thundering: weather.thundering,
        }
    }

    const fn apply(self, weather: &mut Weather) {
        weather.clear_weather_time = self.clear_weather_time;
        weather.rain_time = self.rain_time;
        weather.thunder_time = self.thunder_time;
        weather.raining = self.raining;
        weather.thundering = self.thundering;
        // Vanilla `ServerLevel.prepareWeather`: no fade in after a start.
        if self.raining {
            weather.rain_level = 1.0;
            weather.old_rain_level = 1.0;
            if self.thundering {
                weather.thunder_level = 1.0;
                weather.old_thunder_level = 1.0;
            }
        }
    }

    /// `None`: vanilla `WeatherData.CODEC` does not read the record.
    fn decode(data: &NbtCompound) -> Option<Self> {
        let value = |key| data.get(key).and_then(number);
        let int = |key| value(key).and_then(|value| i32::try_from(value).ok());
        Some(Self {
            clear_weather_time: int("clear_weather_time")?,
            rain_time: int("rain_time")?,
            thunder_time: int("thunder_time")?,
            raining: value("raining")? != 0,
            thundering: value("thundering")? != 0,
        })
    }

    fn encode(self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_int("clear_weather_time", self.clear_weather_time);
        data.put_int("rain_time", self.rain_time);
        data.put_int("thunder_time", self.thunder_time);
        data.put_bool("raining", self.raining);
        data.put_bool("thundering", self.thundering);
        data
    }
}

/// `None`: vanilla `ClockState.CODEC` does not read the entry.
fn decode_clock(tag: &NbtTag) -> Option<ClockInstance> {
    let entry = tag.extract_compound()?;
    let float = |key, absent| {
        entry
            .get(key)
            .map_or(Some(absent), |tag| decimal(tag).map(|value| value as f32))
    };
    Some(ClockInstance {
        total_ticks: number(entry.get("total_ticks")?)?,
        partial_tick: float("partial_tick", 0.0)?,
        rate: float("rate", 1.0).filter(|rate| *rate > 0.0)?,
        paused: entry
            .get("paused")
            .map_or(Some(0), number)
            .map(|paused| paused != 0)?,
    })
}

/// Vanilla leaves the default values out.
fn encode_clock(clock: &ClockInstance) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.put_long("total_ticks", clock.total_ticks);
    if clock.partial_tick.to_bits() != 0.0f32.to_bits() {
        entry.put_float("partial_tick", clock.partial_tick);
    }
    if clock.rate.to_bits() != 1.0f32.to_bits() {
        entry.put_float("rate", clock.rate);
    }
    if clock.paused {
        entry.put_bool("paused", true);
    }
    entry
}

/// The `data` compound at `path` as it was read, without the version that earlier builds wrote
/// into it, and the file that was read.
fn load_data(path: &Path) -> Result<(NbtCompound, NbtCompound, Option<PathBuf>), WorldInfoError> {
    let (read, read_from) = match found(path)? {
        Some((read, read_from)) => (read, Some(read_from)),
        None => (NbtCompound::new(), None),
    };
    let mut data = read.clone();
    data.child_tags.remove("DataVersion");
    Ok((read, data, read_from))
}

fn warn_unused(path: &Path, data: &NbtCompound, known: &[&str]) {
    for key in data.child_tags.keys() {
        if !known.contains(&&**key) {
            warn!("{}: {key} stays unused", path.display());
        }
    }
}

/// What `world_clocks.dat` holds. A clock without a loaded world stays as it is.
pub(super) struct ClocksFile(NbtCompound);

impl ClocksFile {
    pub(super) fn load(world: &Path) -> Result<(Self, DataFile), WorldInfoError> {
        let path = minecraft_data_dir(world).join(CLOCKS_FILE);
        let (written, data, read_from) = load_data(&path)?;
        let ids = CLOCKS.map(|(id, _)| id);
        warn_unused(&path, &data, &ids);
        let mut broken = false;
        for id in ids {
            let Some(tag) = data.get(id) else {
                continue;
            };
            broken |= decode_clock(tag).is_none();
            if let Some(entry) = tag.extract_compound() {
                warn_unused(&path, entry, &CLOCK_KEYS);
            }
        }
        if broken && let Some(read_from) = read_from {
            keep_unreadable(&read_from, &"a clock does not read");
        }
        Ok((Self(data), DataFile { path, written }))
    }

    fn clock(&self, id: &str) -> Option<ClockInstance> {
        self.0.get(id).and_then(decode_clock)
    }

    /// The `data` compound with the clocks of `now`.
    pub(super) fn content(&mut self, now: &[(&str, ClockInstance)]) -> NbtCompound {
        for (id, clock) in now {
            let entry = self.0.get_compound(id).cloned().unwrap_or_default();
            let read = self.clock(id).map(|read| encode_clock(&read));
            let entry = lay_over(&entry, read, &encode_clock(clock), &CLOCK_KEYS);
            self.0.put_compound(id, entry);
        }
        self.0.clone()
    }
}

/// What `weather.dat` holds.
pub(super) struct WeatherFile(NbtCompound);

impl WeatherFile {
    pub(super) fn load(world: &Path) -> Result<(Self, DataFile), WorldInfoError> {
        // Paper's place is read, the root is written.
        let (written, data, read_from) = load_data(&weather_path(world))?;
        let path = minecraft_data_dir(world).join(WEATHER_FILE);
        if let Some(read_from) = read_from {
            warn_unused(&read_from, &data, &WEATHER_KEYS);
            if WeatherState::decode(&data).is_none() {
                keep_unreadable(&read_from, &"a value of the weather does not read");
            }
        }
        Ok((Self(data), DataFile { path, written }))
    }

    /// The `data` compound with the weather of `now`, as it is without an overworld.
    pub(super) fn content(&mut self, now: Option<WeatherState>) -> NbtCompound {
        if let Some(now) = now {
            let read = WeatherState::decode(&self.0).map(WeatherState::encode);
            self.0 = lay_over(&self.0, read, &now.encode(), &WEATHER_KEYS);
        }
        self.0.clone()
    }
}

/// The clocks and the weather that the loaded worlds have.
pub(super) type WorldState = (Vec<(&'static str, ClockInstance)>, Option<WeatherState>);

impl World {
    /// Vanilla `ServerClockManager.createFullSyncPacket`: every clock of the server with its id on
    /// the wire. The one that this world shows comes first: a client before 26.1 reads only that.
    pub(crate) fn client_clocks(&self) -> Vec<(i32, LevelTime)> {
        let mut clocks = Vec::new();
        // The Nether has no clock of its own.
        if self.dimension != Dimension::THE_NETHER {
            let own = i32::from(self.dimension == Dimension::THE_END);
            clocks.push((own, lock(&self.level_time).clone()));
        }
        if let Some(server) = self.server.upgrade() {
            let worlds = server.worlds.load();
            for (id, (_, dimension)) in (0..).zip(&CLOCKS) {
                if clocks.iter().any(|(shown, _)| *shown == id) {
                    continue;
                }
                if let Some(world) = worlds.iter().find(|world| {
                    world.dimension == *dimension
                        && Arc::ptr_eq(&world.level_info, &server.level_info)
                }) {
                    clocks.push((id, lock(&world.level_time).clone()));
                }
            }
        }
        if clocks.is_empty() {
            clocks.push((0, lock(&self.level_time).clone()));
        }
        clocks
    }
}

impl Server {
    pub(super) fn copy_world_state(&self) -> WorldState {
        let mut clocks = Vec::new();
        let mut weather = None;
        for world in self.worlds.load().iter() {
            if !Arc::ptr_eq(&world.level_info, &self.level_info) {
                continue;
            }
            if let Some((id, _)) = CLOCKS.iter().find(|clock| clock.1 == world.dimension) {
                let time = lock(&world.level_time);
                let clock = ClockInstance {
                    total_ticks: time.time_of_day,
                    partial_tick: time.partial_tick,
                    rate: time.rate,
                    paused: time.paused,
                };
                clocks.push((*id, clock));
            }
            if world.dimension == Dimension::OVERWORLD {
                weather = Some(WeatherState::of(&lock(&world.weather)));
            }
        }
        (clocks, weather)
    }

    /// Gives a world that loads the saved clock of its dimension and, to the overworld, the saved
    /// weather.
    pub(crate) fn restore_world_state(&self, world: &World) {
        let Some((id, _)) = CLOCKS.iter().find(|clock| clock.1 == world.dimension) else {
            return;
        };
        let overworld = world.dimension == Dimension::OVERWORLD;
        let (clock, weather) = if Arc::ptr_eq(&world.level_info, &self.level_info) {
            let written = lock(&self.saved_data.0);
            let weather = WeatherState::decode(&written.weather.0.0);
            (written.clocks.0.clock(id), weather.filter(|_| overworld))
        } else {
            match ClocksFile::load(&world.level.level_folder.root_folder) {
                Ok((clocks, _)) => (clocks.clock(id), None),
                Err(err) => {
                    error!("The world keeps the time of its level.dat: {err}");
                    (None, None)
                }
            }
        };
        if let Some(clock) = clock {
            let mut time = lock(&world.level_time);
            time.time_of_day = clock.total_ticks;
            time.partial_tick = clock.partial_tick;
            time.rate = clock.rate;
            time.paused = clock.paused;
        }
        if let Some(weather) = weather {
            weather.apply(&mut lock(&world.weather));
        }
    }
}
