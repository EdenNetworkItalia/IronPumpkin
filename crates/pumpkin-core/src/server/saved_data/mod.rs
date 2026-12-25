//! The saved data that the server holds in memory. A save takes an owned copy, and one writer
//! thread writes the copies in the order in which they were taken, as vanilla
//! `SavedDataStorage.scheduleSave`: the tick does not wait for the disk.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, mpsc};

use pumpkin_world::world_info::data_files::{
    RandomSequencesData, read_random_sequences, write_random_sequences,
};
use pumpkin_world::world_info::{MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldInfoError};
use tokio::sync::oneshot;
use tracing::error;

use super::Server;
use crate::world::random_sequences::{RandomSequences, RandomSequencesSnapshot};

/// The files that a write could not save.
pub type SaveResult = Result<(), String>;

type Job = (
    Box<dyn FnOnce(&mut Written) -> SaveResult + Send>,
    oneshot::Sender<SaveResult>,
);

/// The state that the files gave at the start.
pub struct Loaded {
    pub sequences: RandomSequences,
}

/// What the files hold.
struct Written {
    world: PathBuf,
    sequences: RandomSequencesData,
}

impl Written {
    fn load(world: &Path) -> (Self, Loaded) {
        let sequences = RandomSequences::from_data(&read_random_sequences(world));

        let written = Self {
            world: world.to_path_buf(),
            sequences: sequences
                .snapshot()
                .into_data(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION),
        };
        let loaded = Loaded { sequences };
        (written, loaded)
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
}

impl Copies {
    fn write(self, written: &mut Written) -> SaveResult {
        written.write_sequences(
            self.sequences
                .into_data(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION),
        )
    }
}

/// The queue of the writer thread. The thread ends when the last sender drops.
pub struct SavedData {
    /// Held from the copy to the send, so that the queue has the order of the copies.
    queue: Mutex<mpsc::Sender<Job>>,
}

/// Reads the saved data of the world and starts the writer.
pub fn load(world: &Path) -> Result<(SavedData, Loaded), WorldInfoError> {
    let (mut written, loaded) = Written::load(world);
    let (queue, jobs) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("Saved-Data".to_string())
        .spawn(move || {
            for (write, done) in jobs {
                let result = write(&mut written);
                if let Err(err) = &result {
                    error!("Failed to save {err}");
                }
                // The autosave does not wait for the result.
                let _ = done.send(result);
            }
        })
        .map_err(WorldInfoError::IoError)?;
    Ok((
        SavedData {
            queue: Mutex::new(queue),
        },
        loaded,
    ))
}

impl SavedData {
    fn send<W>(&self, copy: impl FnOnce() -> W) -> oneshot::Receiver<SaveResult>
    where
        W: FnOnce(&mut Written) -> SaveResult + Send + 'static,
    {
        let (done, result) = oneshot::channel();
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        // A dead writer drops `done`, which the waiter reports.
        let _ = queue.send((Box::new(copy()), done));
        result
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    /// Takes the saved data of this moment and queues its write. It does not wait for the disk.
    pub fn queue_saved_data(&self) -> oneshot::Receiver<SaveResult> {
        self.saved_data.send(|| {
            // One statement for each copy: the guard of a temporary lives to the end of its
            // statement, and two locks at once can close a cycle with a command.
            let sequences = lock(&self.random_sequences).snapshot();
            let copies = Copies { sequences };
            move |written: &mut Written| copies.write(written)
        })
    }

    /// Saves the saved data and waits until it and all earlier saves are on the disk.
    ///
    /// # Errors
    /// Names the files that could not be written.
    pub async fn save_saved_data(&self) -> SaveResult {
        self.queue_saved_data()
            .await
            .unwrap_or_else(|_| Err("The writer of the saved data stopped".to_string()))
    }
}
