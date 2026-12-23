use std::path::Path;

use serde::{Serialize, Serializer};
use time::OffsetDateTime;

use crate::net::GameProfile;

use super::{
    LoadJSONConfiguration, SaveJSONConfiguration,
    banlist_serializer::{BadEntry, BannedPlayerEntry, read_ban_list, serialize_ban_list},
};

/// Not `Deserialize`: the default list of [`LoadJSONConfiguration::load`] would let banned
/// players join.
#[derive(Default)]
pub struct BannedPlayerList {
    pub banned_players: Vec<BannedPlayerEntry>,
    /// The entries of the file that do not read.
    bad: Vec<BadEntry<BannedPlayerEntry>>,
}

impl Serialize for BannedPlayerList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_ban_list(&self.banned_players, &self.bad, serializer)
    }
}

impl BannedPlayerList {
    /// See [`read_ban_list`].
    pub(super) fn read(path: &Path) -> Result<Option<Self>, String> {
        Ok(read_ban_list(path)?.map(|(banned_players, bad)| Self {
            banned_players,
            bad,
        }))
    }

    #[must_use]
    pub fn get_entry(&mut self, profile: &GameProfile) -> Option<&BannedPlayerEntry> {
        self.remove_invalid_entries();
        self.banned_players
            .iter()
            .find(|entry| entry.uuid == profile.id)
    }

    fn remove_invalid_entries(&mut self) {
        let original_len = self.banned_players.len();

        self.banned_players.retain(|entry| {
            entry
                .expires
                .is_none_or(|expires| expires >= OffsetDateTime::now_utc())
        });

        if original_len != self.banned_players.len() {
            self.save();
        }
    }
}

impl LoadJSONConfiguration for BannedPlayerList {
    fn get_path() -> &'static Path {
        Path::new("banned-players.json")
    }
    fn validate(&self) {
        // TODO: Validate the list
    }
}

impl SaveJSONConfiguration for BannedPlayerList {}
