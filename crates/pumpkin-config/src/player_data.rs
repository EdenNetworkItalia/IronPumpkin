use serde::{Deserialize, Serialize};

/// Configuration for player data persistence.
///
/// Controls whether player data is saved. The autosave of the worlds saves the players too:
/// `autosave_ticks` is the interval.
#[derive(Deserialize, Serialize, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct PlayerDataConfig {
    /// Whether saving player data is enabled.
    #[toml(default = Self::default().save_player_data)]
    pub save_player_data: bool,
}

impl Default for PlayerDataConfig {
    fn default() -> Self {
        Self {
            save_player_data: true,
        }
    }
}
