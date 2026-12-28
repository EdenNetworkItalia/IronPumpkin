//! `world_border.dat` (vanilla `WorldBorder.Settings`), one in each dimension folder.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::safe_file::keep_unreadable;
use pumpkin_world::world_info::data_files::minecraft_data_dir;
use tracing::{error, warn};

use super::codec::{decimal, number};
use super::{DataFile, SaveResult, found, lay_over, lock};
use crate::world::World;
use crate::world::border::Worldborder;
use crate::world::snapshot::SaveJob;

const FILE: &str = "world_border.dat";
const KEYS: [&str; 9] = [
    "center_x",
    "center_z",
    "damage_per_block",
    "safe_zone",
    "warning_blocks",
    "warning_time",
    "size",
    "lerp_time",
    "lerp_target",
];
/// Vanilla `WorldBorder.MAX_CENTER_COORDINATE`.
const MAX_CENTER: f64 = 2.999_998_4E7;

struct Settings {
    center_x: f64,
    center_z: f64,
    damage_per_block: f64,
    safe_zone: f64,
    warning_blocks: i32,
    warning_time: i32,
    size: f64,
    lerp_time: i64,
    lerp_target: f64,
}

/// Vanilla `WorldBorder.Settings.DEFAULT`.
impl Default for Settings {
    fn default() -> Self {
        Self {
            center_x: 0.0,
            center_z: 0.0,
            damage_per_block: 0.2,
            safe_zone: 5.0,
            warning_blocks: 5,
            warning_time: 300,
            size: 5.999_996_8E7,
            lerp_time: 0,
            lerp_target: 0.0,
        }
    }
}

/// The shortest decimal of `value`: a file gets 0.2 and not 0.20000000298023224.
fn widen(value: f32) -> f64 {
    value.to_string().parse().unwrap_or_else(|_| value.into())
}

impl Settings {
    /// `None`: vanilla `WorldBorder.Settings.CODEC` does not read the record.
    fn decode(data: &NbtCompound) -> Option<Self> {
        let double = |key| data.get(key).and_then(decimal);
        let center = |key| double(key).filter(|value| value.abs() <= MAX_CENTER);
        let long = |key| data.get(key).and_then(number);
        let int = |key| long(key).and_then(|value| i32::try_from(value).ok());
        Some(Self {
            center_x: center("center_x")?,
            center_z: center("center_z")?,
            damage_per_block: double("damage_per_block")?,
            safe_zone: double("safe_zone")?,
            warning_blocks: int("warning_blocks")?,
            warning_time: int("warning_time")?,
            size: double("size")?,
            lerp_time: long("lerp_time")?,
            lerp_target: double("lerp_target")?,
        })
    }

    fn encode(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        data.put_double("center_x", self.center_x);
        data.put_double("center_z", self.center_z);
        data.put_double("damage_per_block", self.damage_per_block);
        data.put_double("safe_zone", self.safe_zone);
        data.put_int("warning_blocks", self.warning_blocks);
        data.put_int("warning_time", self.warning_time);
        data.put_double("size", self.size);
        data.put_long("lerp_time", self.lerp_time);
        data.put_double("lerp_target", self.lerp_target);
        data
    }

    /// Vanilla `WorldBorder.applyInitialSettings`.
    const fn border(&self) -> Worldborder {
        let moving = self.lerp_time > 0 && self.lerp_target.to_bits() != self.size.to_bits();
        let time = if moving { self.lerp_time } else { 0 };
        let mut border = Worldborder::new(
            self.center_x,
            self.center_z,
            self.size,
            time,
            self.warning_blocks,
            self.warning_time,
        );
        if moving {
            border.new_diameter = self.lerp_target;
        }
        border.damage_per_block = self.damage_per_block as f32;
        border.buffer = self.safe_zone as f32;
        border
    }

    fn of(border: &Worldborder) -> Self {
        let size = border.diameter();
        let lerp_time = border.lerp_time();
        Self {
            center_x: border.center_x.clamp(-MAX_CENTER, MAX_CENTER),
            center_z: border.center_z.clamp(-MAX_CENTER, MAX_CENTER),
            damage_per_block: widen(border.damage_per_block),
            safe_zone: widen(border.buffer),
            warning_blocks: border.warning_blocks,
            warning_time: border.warning_time,
            size,
            lerp_time,
            lerp_target: if lerp_time > 0 {
                border.new_diameter
            } else {
                size
            },
        }
    }
}

/// What the file of one dimension holds beside the live [`Worldborder`].
pub struct BorderFile {
    file: NbtCompound,
    data: DataFile,
}

impl BorderFile {
    fn write(&mut self, now: &Settings) -> SaveResult {
        let read = Settings::decode(&self.file).map(|read| Settings::of(&read.border()).encode());
        self.file = lay_over(&self.file, read, &now.encode(), &KEYS);
        self.data.write(self.file.clone())
    }
}

impl Worldborder {
    /// The border of the dimension in `folder`, as its file has it.
    pub(crate) fn load(folder: &Path) -> Self {
        let path = minecraft_data_dir(folder).join(FILE);
        let (data, read_from) = match found(&path) {
            Ok(Some((data, read_from))) => (data, Some(read_from)),
            Ok(None) => (NbtCompound::new(), None),
            Err(err) => {
                // Without the file, the border is not saved.
                error!("The world border is not saved: {err}");
                return Settings::default().border();
            }
        };
        let settings = Settings::decode(&data);
        if let Some(read_from) = read_from {
            for key in data.child_tags.keys() {
                if !KEYS.contains(&&**key) {
                    warn!("{}: {key} stays unused", read_from.display());
                }
            }
            if settings.is_none() {
                keep_unreadable(&read_from, &"a value of the world border does not read");
            }
        }
        let mut border = settings.unwrap_or_default().border();
        let written = data.clone();
        border.file = Some(Arc::new(Mutex::new(BorderFile {
            file: data,
            data: DataFile { path, written },
        })));
        border
    }
}

impl World {
    /// The world border goes to `world_border.dat` of the dimension.
    pub(crate) fn copy_world_border(&self) -> SaveJob {
        let border = lock(&self.worldborder);
        let (now, file) = (Settings::of(&border), border.file.clone());
        drop(border);
        Box::new(move || {
            file.map_or(Ok(()), |file| {
                lock(&file)
                    .write(&now)
                    .map_err(|err| format!("The world border: {err}"))
            })
        })
    }
}
