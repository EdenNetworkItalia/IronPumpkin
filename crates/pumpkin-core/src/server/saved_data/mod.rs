//! The saved data that the server holds in memory. The snapshot of a save takes an owned copy, and
//! its writer writes it, as vanilla `SavedDataStorage.scheduleSave`: the tick does not wait for the
//! disk.
//!
//! Fail-safe data: a file keeps what the server does not use (see [`overlay`]), and a file that
//! does not read is copied before anything replaces it.

mod bossbars;
mod codec;
pub mod command_storage;
mod overlay;
mod scheduled_events;
mod scoreboard;
mod stopwatches;
pub mod world_border;
mod world_state;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use pumpkin_world::data::safe_file::{keep_unreadable, old_path, try_exists_with_old};
use pumpkin_world::world_info::data_files::{
    RandomSequencesData, minecraft_data_dir, read_random_sequences, read_saved_data_at,
    scheduled_events_path, write_random_sequences, write_saved_data_at,
};
use pumpkin_world::world_info::old_data::prepare_saved_data;
use pumpkin_world::world_info::{MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldInfoError};
use tracing::warn;

use self::bossbars::BossbarsFile;
use self::command_storage::StorageFiles;
use self::scheduled_events::EventsFile;
use self::scoreboard::ScoreboardFile;
use self::stopwatches::StopwatchesFile;
use self::world_state::{ClocksFile, WeatherFile, WorldState};
use super::Server;
use super::scheduler::{ScheduledFunctionEvent, ScheduledFunctionQueue};
use crate::world::bossbar::custom_bossbar::{CustomBossbar, CustomBossbars};
use crate::world::random_sequences::{RandomSequences, RandomSequencesSnapshot};
use crate::world::scoreboard::Scoreboard;
use crate::world::snapshot::{SaveJob, all_of, guarded};
use crate::world::stopwatches::Stopwatches;

const STORAGE_FILE: &str = "command_storage.dat";

/// The files that a write could not save.
pub type SaveResult = Result<(), String>;

/// The state that the files gave at the start.
pub struct Loaded {
    pub sequences: RandomSequences,
    pub bossbars: CustomBossbars,
    pub scheduled_functions: ScheduledFunctionQueue,
    pub stopwatches: Stopwatches,
    pub command_storage: HashMap<String, NbtCompound>,
}

/// The file whose write panics.
#[cfg(test)]
pub static BREAKS: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A saved data file and the `data` compound that it holds. It is written only for new content.
struct DataFile {
    path: PathBuf,
    written: NbtCompound,
}

impl DataFile {
    fn write(&mut self, data: NbtCompound) -> SaveResult {
        #[cfg(test)]
        assert!(lock(&BREAKS).as_ref() != Some(&self.path), "a test");
        if data == self.written {
            return Ok(());
        }
        // A save moves what is there to `_old`: a folder of another namespace must stay.
        if self.path.is_dir() {
            return Err(format!("{}: a folder is there", self.path.display()));
        }
        write_saved_data_at(&self.path, data.clone())
            .map_err(|err| format!("{}: {err}", self.path.display()))?;
        self.written = data;
        Ok(())
    }
}

/// The `data` compound of the file at `path` and the file that was read: `path` or its `_old`
/// copy. `None`: there is none, or it is broken and has its copy now.
fn found(path: &Path) -> Result<Option<(NbtCompound, PathBuf)>, WorldInfoError> {
    match read_saved_data_at(path.to_path_buf()) {
        Ok(found) => Ok(found),
        Err(error @ WorldInfoError::Unreadable { .. }) => Err(error),
        Err(_) => Ok(None),
    }
}

/// The `data` compound of the file at `path`, empty without one. A collection of the wrong type
/// makes the file broken: a copy keeps its bytes and the server starts without it.
fn read(path: &Path, lists: &[&str], compounds: &[&str]) -> Result<NbtCompound, WorldInfoError> {
    let Some((data, read_from)) = found(path)? else {
        return Ok(NbtCompound::new());
    };
    let fits = lists
        .iter()
        .all(|key| matches!(data.get(key), None | Some(NbtTag::List(_))))
        && compounds
            .iter()
            .all(|key| matches!(data.get(key), None | Some(NbtTag::Compound(_))));
    if fits {
        return Ok(data);
    }
    // The `_old` copy, when that is what was read.
    keep_unreadable(&read_from, &"a collection has the wrong type");
    Ok(NbtCompound::new())
}

/// `file` with the values of `keys` as the server has them `now`. `read` is what the server writes
/// for the unchanged `file`, `None` for a `file` that does not read: see [`overlay::overlay`].
fn lay_over(
    file: &NbtCompound,
    read: Option<NbtCompound>,
    now: &NbtCompound,
    keys: &[&str],
) -> NbtCompound {
    let read = read.unwrap_or_else(|| {
        let mut known = file.clone();
        known.child_tags.retain(|key, _| keys.contains(&&**key));
        known
    });
    overlay::overlay(file, &read, now)
}

/// Whether the namespace `.` of vanilla has a file, which is `data/command_storage.dat`. A folder
/// of that name belongs to the namespace `command_storage.dat`.
fn has_dot_storage(data: &Path) -> std::io::Result<bool> {
    let file = data.join(STORAGE_FILE);
    for path in [old_path(&file), file] {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => return Ok(true),
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

/// The namespaces with a command storage file.
fn storage_namespaces(data: &Path) -> std::io::Result<Vec<String>> {
    let folders = match std::fs::read_dir(data) {
        Ok(folders) => folders,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut namespaces = Vec::new();
    if has_dot_storage(data)? {
        namespaces.push(".".to_string());
    }
    for folder in folders {
        let folder = folder?;
        // A plain file in `data` is no namespace.
        if folder.path().is_dir() && try_exists_with_old(&folder.path().join(STORAGE_FILE))? {
            match folder.file_name().into_string() {
                Ok(name) if Identifier::new(name.clone(), "a".to_string()).is_ok() => {
                    namespaces.push(name);
                }
                _ => warn!("{} is no namespace folder", folder.path().display()),
            }
        }
    }
    namespaces.sort_unstable();
    Ok(namespaces)
}

/// What the files hold.
struct Written {
    world: PathBuf,
    sequences: RandomSequencesData,
    scoreboard: (ScoreboardFile, DataFile),
    bossbars: (BossbarsFile, DataFile),
    events: (EventsFile, DataFile),
    stopwatches: (StopwatchesFile, DataFile),
    storage: StorageFiles,
    storage_files: BTreeMap<String, DataFile>,
    clocks: (ClocksFile, DataFile),
    weather: (WeatherFile, DataFile),
}

impl Written {
    fn load(world: &Path) -> Result<(Self, Loaded), WorldInfoError> {
        prepare_saved_data(world)?;
        let data = minecraft_data_dir(world);
        let file = |name: &str| data.join(name);

        let sequences = RandomSequences::from_data(&read_random_sequences(world));

        let path = file("scoreboard.dat");
        let content = read(
            &path,
            &["Objectives", "PlayerScores", "Teams"],
            &["DisplaySlots"],
        )?;
        let written = NbtCompound::new();
        let scoreboard_file = (ScoreboardFile::new(content), DataFile { path, written });

        let path = file("custom_boss_events.dat");
        let content = read(&path, &[], &[])?;
        let mut bossbars = CustomBossbars::new();
        let mut bossbars_file = BossbarsFile::load(&content, &mut bossbars);
        let written = bossbars_file.content(&bossbars.get_all_bossbars(), &BTreeSet::new());
        let bossbars_file = (bossbars_file, DataFile { path, written });

        let path = file("scheduled_events.dat");
        let content = read(&scheduled_events_path(world), &["events"], &[])?;
        let scheduled_functions = ScheduledFunctionQueue::new();
        let mut events_file = EventsFile::load(content, &scheduled_functions);
        let written = events_file.content(&scheduled_functions.events(), &BTreeSet::new());
        let events_file = (events_file, DataFile { path, written });

        let path = file("stopwatches.dat");
        let content = read(&path, &[], &["stopwatches"])?;
        let (mut stopwatches_file, stopwatches) = StopwatchesFile::load(content);
        let written = stopwatches_file.content(&stopwatches.pack(), &BTreeSet::new());
        let stopwatches_file = (stopwatches_file, DataFile { path, written });

        let mut storage = StorageFiles::default();
        let mut command_storage = HashMap::new();
        let mut storage_files = BTreeMap::new();
        let data = world.join("data");
        for namespace in storage_namespaces(&data).map_err(WorldInfoError::IoError)? {
            let path = data.join(&namespace).join(STORAGE_FILE);
            let content = read(&path, &[], &["contents"])?;
            storage.load(&namespace, content, &mut command_storage);
            let written = NbtCompound::new();
            storage_files.insert(namespace, DataFile { path, written });
        }
        for (namespace, content) in storage.content(command_storage.clone()) {
            if let Some(file) = storage_files.get_mut(&namespace) {
                file.written = content;
            }
        }

        let clocks = ClocksFile::load(world)?;
        let weather = WeatherFile::load(world)?;

        let written = Self {
            world: world.to_path_buf(),
            sequences: sequences
                .snapshot()
                .into_data(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION),
            scoreboard: scoreboard_file,
            bossbars: bossbars_file,
            events: events_file,
            stopwatches: stopwatches_file,
            storage,
            storage_files,
            clocks,
            weather,
        };
        let loaded = Loaded {
            sequences,
            bossbars,
            scheduled_functions,
            stopwatches,
            command_storage,
        };
        Ok((written, loaded))
    }

    fn write_sequences(&mut self, data: RandomSequencesData) -> SaveResult {
        if data == self.sequences {
            return Ok(());
        }
        write_random_sequences(&self.world, &data)
            .map_err(|err| format!("random_sequences.dat: {err}"))?;
        self.sequences = data;
        Ok(())
    }
}

/// The owned copy of one save.
struct Copies {
    sequences: RandomSequencesSnapshot,
    scoreboard: Scoreboard,
    bossbars: (Vec<CustomBossbar>, BTreeSet<String>),
    events: (Vec<ScheduledFunctionEvent>, BTreeSet<String>),
    stopwatches: (HashMap<String, u64>, BTreeSet<String>),
    command_storage: HashMap<String, NbtCompound>,
    world_state: WorldState,
}

impl Copies {
    /// Writes each file. One that fails or panics keeps its old content and does not stop the others.
    fn write(self, written: &mut Written) -> SaveResult {
        let sequences = self.sequences;
        let mut results = vec![guarded("random_sequences.dat", || {
            written.write_sequences(sequences.into_data(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION))
        })];
        let (kept, file) = &mut written.scoreboard;
        results.push(guarded("scoreboard.dat", || {
            file.write(kept.content(&self.scoreboard))
        }));
        let (kept, file) = &mut written.bossbars;
        results.push(guarded("custom_boss_events.dat", || {
            file.write(kept.content(&self.bossbars.0, &self.bossbars.1))
        }));
        let (kept, file) = &mut written.events;
        results.push(guarded("scheduled_events.dat", || {
            file.write(kept.content(&self.events.0, &self.events.1))
        }));
        let (kept, file) = &mut written.stopwatches;
        results.push(guarded("stopwatches.dat", || {
            file.write(kept.content(&self.stopwatches.0, &self.stopwatches.1))
        }));
        let (clocks, weather) = self.world_state;
        let (kept, file) = &mut written.clocks;
        results.push(guarded("world_clocks.dat", || {
            file.write(kept.content(&clocks))
        }));
        let (kept, file) = &mut written.weather;
        results.push(guarded("weather.dat", || file.write(kept.content(weather))));
        let storage = &mut written.storage;
        let contents = guarded("the command storage", || {
            Ok(storage.content(self.command_storage))
        });
        let contents = contents.unwrap_or_else(|err| {
            results.push(Err(err));
            Vec::new()
        });
        for (namespace, data) in contents {
            let file = written
                .storage_files
                .entry(namespace)
                .or_insert_with_key(|namespace| DataFile {
                    path: written
                        .world
                        .join("data")
                        .join(namespace)
                        .join(STORAGE_FILE),
                    written: NbtCompound::new(),
                });
            results.push(guarded("a command storage", || file.write(data)));
        }
        all_of(results)
    }
}

/// What the files hold, for the write of the next copy.
pub struct SavedData(Arc<Mutex<Written>>);

impl SavedData {
    /// Puts `scoreboard.dat` into `scoreboard`. A criterion can name content of a mod, so this
    /// runs after the registries freeze.
    pub(crate) fn load_scoreboard(&self, scoreboard: &mut Scoreboard) {
        let mut written = lock(&self.0);
        let (kept, file) = &mut written.scoreboard;
        kept.load(scoreboard);
        file.written = kept.content(scoreboard);
    }
}

/// Reads the saved data of the world. The scoreboard waits for [`SavedData::load_scoreboard`].
pub fn load(world: &Path) -> Result<(SavedData, Loaded), WorldInfoError> {
    let (written, loaded) = Written::load(world)?;
    Ok((SavedData(Arc::new(Mutex::new(written))), loaded))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    /// A copy of the saved data, for its write. The error names the files that did not write.
    pub(crate) fn copy_saved_data(&self) -> SaveJob {
        // One statement for each copy: the guard of a temporary lives to the end of its
        // statement, and two locks at once can close a cycle with a command.
        let sequences = lock(&self.random_sequences).snapshot();
        let scoreboard = lock(&self.scoreboard).save_copy();
        let bossbars = lock(&self.bossbars).save_copy();
        let events = self.scheduled_functions.save_copy();
        let stopwatches = lock(&self.stopwatches).save_copy();
        let command_storage = lock(&self.command_storage).clone();
        let world_state = self.copy_world_state();
        let copies = Copies {
            sequences,
            scoreboard,
            bossbars,
            events,
            stopwatches,
            command_storage,
            world_state,
        };
        let written = self.saved_data.0.clone();
        Box::new(move || copies.write(&mut lock(&written)))
    }
}
