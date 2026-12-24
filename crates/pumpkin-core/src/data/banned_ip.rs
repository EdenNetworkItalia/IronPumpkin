use std::{net::IpAddr, path::Path};

use serde::{Serialize, Serializer};
use time::OffsetDateTime;

use super::{
    LoadJSONConfiguration, SaveJSONConfiguration,
    banlist_serializer::{BadEntry, BannedIpEntry, read_ban_list, serialize_ban_list},
};

/// Not `Deserialize`: the default list of [`LoadJSONConfiguration::load`] would let banned
/// players join.
#[derive(Default)]
pub struct BannedIpList {
    pub banned_ips: Vec<BannedIpEntry>,
    /// The entries of the file that do not read.
    bad: Vec<BadEntry<BannedIpEntry>>,
}

impl Serialize for BannedIpList {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_ban_list(&self.banned_ips, &self.bad, serializer)
    }
}

impl BannedIpList {
    /// See [`read_ban_list`].
    pub(super) fn read(path: &Path) -> Result<Option<Self>, String> {
        Ok(read_ban_list(path)?.map(|(banned_ips, bad)| Self { banned_ips, bad }))
    }

    #[must_use]
    pub fn get_entry(&mut self, ip: &IpAddr) -> Option<&BannedIpEntry> {
        self.remove_invalid_entries();
        let ip = ip.to_canonical();
        self.banned_ips.iter().find(|entry| entry.ip == ip)
    }

    fn remove_invalid_entries(&mut self) {
        let original_len = self.banned_ips.len();

        self.banned_ips.retain(|entry| {
            entry
                .expires
                .is_none_or(|expires| expires >= OffsetDateTime::now_utc())
        });

        if original_len != self.banned_ips.len() {
            self.save();
        }
    }
}

impl LoadJSONConfiguration for BannedIpList {
    fn get_path() -> &'static Path {
        Path::new("banned-ips.json")
    }
    fn validate(&self) {
        // TODO: Validate the list
    }
}

impl SaveJSONConfiguration for BannedIpList {}
