//! The data of a world that an older Minecraft version wrote, at the start of the server.

use std::path::Path;

use tracing::warn;

use super::WorldInfoError;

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
    Ok(())
}
