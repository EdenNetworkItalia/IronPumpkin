//! The data of a world that an older Minecraft version wrote, at the start of the server.

use std::path::Path;

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use tracing::{info, warn};

use super::WorldInfoError;
use super::anvil::level_dat_data;
use super::data_files::{minecraft_data_dir, scheduled_events_path, write_saved_data_at};
use crate::data::safe_file::try_exists_with_old;

/// Looks for the data of an old world before the server reads the saved data.
///
/// # Errors
/// A folder of the world cannot be read, or a file cannot be written.
pub fn prepare_saved_data(level_folder: &Path) -> Result<(), WorldInfoError> {
    let ignored = pumpkin_datafix::file_fixes::legacy_data_files(level_folder)?;
    if !ignored.is_empty() {
        let files: Vec<_> = ignored
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        warn!(
            "The server does not read these files of the old world layout: {}. Start it once \
             with --force-upgrade to move them.",
            files.join(", ")
        );
    }
    import_level_dat(level_folder)
}

/// Vanilla `LevelDatToSavedDataFileFix` for the two collections that the server reads from their
/// own files. `level.dat` keeps them.
fn import_level_dat(level_folder: &Path) -> Result<(), WorldInfoError> {
    let Some(data) = level_dat_data(level_folder) else {
        return Ok(());
    };
    if let Some(events) = data.get_list("ScheduledEvents")
        && !events.is_empty()
    {
        let mut file = NbtCompound::new();
        file.put_list("events", events.iter().map(renamed_event).collect());
        import(&scheduled_events_path(level_folder), file)?;
    }
    if let Some(bars) = data.get_compound("CustomBossEvents")
        && !bars.is_empty()
    {
        let path = minecraft_data_dir(level_folder).join("custom_boss_events.dat");
        import(&path, bars.clone())?;
    }
    Ok(())
}

/// Writes a saved data file that is absent.
fn import(path: &Path, data: NbtCompound) -> Result<(), WorldInfoError> {
    if !try_exists_with_old(path)? {
        info!("Creating {} from level.dat", path.display());
        write_saved_data_at(path, data)?;
    }
    Ok(())
}

fn rename(compound: &mut NbtCompound, from: &str, to: &str) {
    if let Some(value) = compound.child_tags.remove(from) {
        compound.put(to, value);
    }
}

/// The renames of vanilla `LevelDatToSavedDataPreparationFix`.
fn renamed_event(event: &NbtTag) -> NbtTag {
    let NbtTag::Compound(event) = event else {
        return event.clone();
    };
    let mut event = event.clone();
    rename(&mut event, "Name", "id");
    rename(&mut event, "TriggerTime", "trigger_time");
    if let Some(NbtTag::Compound(mut callback)) = event.child_tags.remove("Callback") {
        rename(&mut callback, "Type", "type");
        rename(&mut callback, "Name", "id");
        event.put_compound("callback", callback);
    }
    NbtTag::Compound(event)
}
