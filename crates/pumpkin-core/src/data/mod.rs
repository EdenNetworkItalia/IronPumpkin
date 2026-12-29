use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::RwLock,
};

use pumpkin_world::data::safe_file::{keep_unreadable, mark_readable, write_atomic};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

const DATA_FOLDER: &str = "data/";

pub mod op;

pub mod advancement_data;
pub mod banlist_serializer;
pub mod banned_ip;
pub mod banned_player;
pub mod datapack;
pub mod decoder_types;
pub mod player_server;
pub mod usercache;
pub mod whitelist;

#[derive(Default)]
pub struct VanillaData {
    pub banned_ip_list: RwLock<banned_ip::BannedIpList>,
    pub banned_player_list: RwLock<banned_player::BannedPlayerList>,
    pub operator_config: RwLock<op::OperatorConfig>,
    pub user_cache: RwLock<usercache::UserCache>,
    pub whitelist_config: RwLock<whitelist::WhitelistConfig>,
}

impl VanillaData {
    /// Loads the files of the `data` folder.
    ///
    /// # Errors
    /// A ban list does not read, see [`Self::check_ban_lists`].
    pub fn load() -> Result<Self, String> {
        // Both ban lists read before a file is written.
        let (banned_ips, banned_players) = Self::read_ban_lists()?;
        Ok(Self {
            banned_ip_list: RwLock::new(banned_ips.unwrap_or_else(new_file)),
            banned_player_list: RwLock::new(banned_players.unwrap_or_else(new_file)),
            operator_config: RwLock::new(op::OperatorConfig::load()),
            user_cache: RwLock::new(usercache::UserCache::load()),
            whitelist_config: RwLock::new(whitelist::WhitelistConfig::load()),
        })
    }

    /// Reads the ban lists and writes nothing, so that a start can check them before it changes
    /// any file.
    ///
    /// # Errors
    /// A ban list does not read. Without it banned players could join.
    pub fn check_ban_lists() -> Result<(), String> {
        Self::read_ban_lists().map(drop)
    }

    fn read_ban_lists() -> Result<
        (
            Option<banned_ip::BannedIpList>,
            Option<banned_player::BannedPlayerList>,
        ),
        String,
    > {
        let data_dir = data_dir();
        Ok((
            banned_ip::BannedIpList::read(&data_dir.join(banned_ip::BannedIpList::get_path()))?,
            banned_player::BannedPlayerList::read(
                &data_dir.join(banned_player::BannedPlayerList::get_path()),
            )?,
        ))
    }
}

/// The empty list of a missing file, which this writes.
fn new_file<T: Default + Serialize + SaveJSONConfiguration>() -> T {
    let list = T::default();
    list.save();
    list
}

fn data_dir() -> PathBuf {
    env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(DATA_FOLDER)
}

pub trait LoadJSONConfiguration {
    #[must_use]
    fn load() -> Self
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        let data_dir = data_dir();
        if !data_dir.exists() {
            debug!("creating new data root folder");
            let _ = fs::create_dir(&data_dir);
        }
        Self::load_from(&data_dir.join(Self::get_path()))
    }

    /// Loads the file, or the default when it is missing or unreadable. An unreadable file stays
    /// under a `_corrupted_` name, because the next save writes the default over it.
    #[must_use]
    fn load_from(path: &Path) -> Self
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        let unreadable = |cause: &dyn std::fmt::Display| {
            keep_unreadable(path, &cause);
            warn!("Using the default {}", Self::get_path().display());
            Self::default()
        };
        let config = match fs::read_to_string(path) {
            Ok(content) => match serde_json::from_str(&content) {
                Ok(config) => {
                    mark_readable(path);
                    config
                }
                Err(err) => unreadable(&err),
            },
            Err(err) if err.kind() == ErrorKind::NotFound && path.is_symlink() => {
                warn!(
                    "{} is a link to a missing file. Using the default, which is not written",
                    path.display()
                );
                Self::default()
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let content = Self::default();

                if let Ok(json_str) = serde_json::to_string_pretty(&content) {
                    let _ = write_atomic(path, json_str.as_bytes());
                }

                content
            }
            Err(err) => unreadable(&err),
        };

        config.validate();
        config
    }

    fn get_path() -> &'static Path;

    fn validate(&self);
}

pub trait SaveJSONConfiguration: LoadJSONConfiguration {
    fn save(&self)
    where
        Self: Sized + Serialize,
    {
        let data_dir = data_dir();
        if !data_dir.exists() {
            debug!("creating new data root folder");
            let _ = fs::create_dir(&data_dir);
        }
        self.save_to(&data_dir.join(Self::get_path()));
    }

    fn save_to(&self, path: &Path)
    where
        Self: Sized + Serialize,
    {
        let content = match serde_json::to_string_pretty(self) {
            Ok(content) => content,
            Err(err) => {
                warn!(
                    "Couldn't serialize operator data config to {}. Reason: {err}",
                    path.display()
                );
                return;
            }
        };

        if let Err(err) = write_atomic(path, content.as_bytes()) {
            warn!(
                "Couldn't write operator config to {}. Reason: {err}",
                path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        banlist_serializer::{BannedIpEntry, BannedPlayerEntry},
        banned_ip::BannedIpList,
        banned_player::BannedPlayerList,
        whitelist::WhitelistConfig,
        *,
    };
    use tempfile::tempdir;
    use uuid::Uuid;

    #[test]
    fn a_save_after_a_failed_load_keeps_the_unreadable_file() {
        for broken in [&b"[{\"uuid\": "[..], b"\xff\xfe"] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("whitelist.json");
            fs::write(&path, broken).unwrap();

            let config = WhitelistConfig::load_from(&path);
            assert!(config.whitelist.is_empty());
            config.save_to(&path);

            assert_eq!(fs::read(&path).unwrap(), b"[]");
            let kept: Vec<_> = fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|kept| *kept != path)
                .collect();
            assert_eq!(kept.len(), 1, "{kept:?}");
            assert!(
                kept[0]
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("whitelist_corrupted_")
            );
            assert_eq!(fs::read(&kept[0]).unwrap(), broken);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_keeps_the_unreadable_list() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("whitelist.json");
        fs::write(&path, b"[{broken").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        WhitelistConfig::load_from(&path).save_to(&path);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            fs::read_dir(dir.path())
                .unwrap()
                .any(|entry| fs::read(entry.unwrap().path()).unwrap() == b"[{broken")
        );

        // The administrator repairs the file and runs `/whitelist reload`.
        fs::write(&path, b"[]").unwrap();
        WhitelistConfig::load_from(&path).save_to(&path);
        assert_eq!(fs::read(&path).unwrap(), b"[]");
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_gets_no_default_file() {
        let dir = tempdir().unwrap();
        let (target, link) = (dir.path().join("target"), dir.path().join("whitelist.json"));
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(WhitelistConfig::load_from(&link).whitelist.is_empty());

        assert!(link.is_symlink());
        assert!(!target.exists());
    }

    fn player_ban(id: u128) -> BannedPlayerEntry {
        BannedPlayerEntry {
            uuid: Uuid::from_u128(id),
            name: format!("player{id}"),
            created: time::OffsetDateTime::UNIX_EPOCH,
            source: "Server".to_string(),
            expires: None,
            reason: "grief".to_string(),
        }
    }

    /// A list that the server wrote, broken in each of its parts: the read fails with the line,
    /// and no file changes.
    #[test]
    fn a_broken_ban_list_fails_closed() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-players.json");
        let mut list = BannedPlayerList::default();
        list.banned_players = vec![player_ban(1), player_ban(2)];
        list.save_to(&path);
        let written = fs::read_to_string(&path).unwrap();
        let second_record = written.rfind("\"reason\"").unwrap();

        let mut not_utf8 = written.clone().into_bytes();
        not_utf8[second_record + 1] = 0xFF;
        for broken in [
            format!("x{written}").into_bytes(),
            written.replacen("\"uuid\"", "\"uuid", 1).into_bytes(),
            written.replacen("},", "}", 1).into_bytes(),
            written.as_bytes()[..second_record + 3].to_vec(),
            written.trim_end().trim_end_matches(']').as_bytes().to_vec(),
            format!("{written}]").into_bytes(),
            b"{}".to_vec(),
            Vec::new(),
            not_utf8,
        ] {
            fs::write(&path, &broken).unwrap();
            let Err(error) = BannedPlayerList::read(&path) else {
                panic!("{}", String::from_utf8_lossy(&broken));
            };
            assert!(error.contains("banned-players.json"), "{error}");
            assert!(error.contains(", line "), "{error}");
            assert_eq!(fs::read(&path).unwrap(), broken);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_ban_list_that_cannot_be_read_fails_closed() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-ips.json");
        assert!(matches!(BannedIpList::read(&path), Ok(None)));

        symlink(dir.path().join("elsewhere.json"), &path).unwrap();
        assert!(BannedIpList::read(&path).is_err());

        fs::remove_file(&path).unwrap();
        fs::write(&path, "[]").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_ok() {
            return; // Root reads every file.
        }
        assert!(BannedIpList::read(&path).is_err());
    }

    #[test]
    fn one_bad_entry_keeps_the_list() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-players.json");
        let good = serde_json::to_string(&player_ban(1)).unwrap();
        // The key reads, so the ban holds.
        let keyed = format!(
            r#"{{"uuid":"{}",  "name":"b","expires":"soon","reason":7}}"#,
            Uuid::from_u128(2)
        );
        let expired = format!(
            r#"{{"uuid":"{}","expires":"2000-01-01 00:00:00+00:00"}}"#,
            Uuid::from_u128(3)
        );
        // It bans nobody: no key, but expired.
        let keyless = r#"{"uuid":"nobody","expires":"2000-01-01 00:00:00+00:00"}"#;
        fs::write(&path, format!("[{good},{keyed},{expired},{keyless}]")).unwrap();
        let banned = |list: &BannedPlayerList| -> Vec<Uuid> {
            list.banned_players.iter().map(|ban| ban.uuid).collect()
        };

        let mut list = BannedPlayerList::read(&path).unwrap().unwrap();
        assert_eq!(banned(&list), [Uuid::from_u128(1), Uuid::from_u128(2)]);
        assert_eq!(list.banned_players[1].expires, None);

        list.banned_players.push(player_ban(4));
        list.save_to(&path);
        let saved = fs::read_to_string(&path).unwrap();
        for raw in [keyed.as_str(), &expired, keyless] {
            assert!(saved.contains(raw), "{raw} is not in {saved}");
        }
        let mut list = BannedPlayerList::read(&path).unwrap().unwrap();
        assert_eq!(banned(&list), [1, 2, 4].map(Uuid::from_u128));

        // A pardon takes the bad entry with its ban.
        list.banned_players
            .retain(|ban| ban.uuid != Uuid::from_u128(2));
        list.save_to(&path);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains(&keyed), "{saved}");
        assert!(saved.contains(keyless), "{saved}");
    }

    #[test]
    fn a_bad_ip_ban_with_an_address_stays_active() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-ips.json");
        fs::write(
            &path,
            r#"[{"ip":"192.0.2.1"},{"ip":"not an address","expires":"2000-01-01 00:00:00+00:00"}]"#,
        )
        .unwrap();

        let list = BannedIpList::read(&path).unwrap().unwrap();

        assert_eq!(list.banned_ips.len(), 1);
        assert_eq!(list.banned_ips[0].ip.to_string(), "192.0.2.1");
    }

    /// The server cannot tell who such an entry bans, so it must not start without that ban.
    #[test]
    fn a_ban_without_a_readable_key_fails_closed() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-players.json");
        let mut list = BannedPlayerList::default();
        list.banned_players = vec![player_ban(1), player_ban(2)];
        list.save_to(&path);
        let written = fs::read_to_string(&path).unwrap();
        let uuid = Uuid::from_u128(2).to_string();
        let key_at = written.find(&uuid).unwrap();
        // The line of the `{` that opens the second entry.
        let line = written[..written[..key_at].rfind('{').unwrap()]
            .matches('\n')
            .count()
            + 1;
        let mut broken = written;
        broken.replace_range(key_at..=key_at, "x");

        fs::write(&path, &broken).unwrap();
        let Err(error) = BannedPlayerList::read(&path) else {
            panic!("{broken}");
        };
        assert!(error.contains("banned-players.json"), "{error}");
        assert!(error.contains(&format!("line {line}:")), "{error}");
        assert!(error.contains("`uuid`"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);

        for entry in [
            r#"{"name":"c"}"#,
            r#"{"uuid":5,"name":"c"}"#,
            r#"{"uuid":"nobody","expires":"soon"}"#,
            r#"{"uuid":"nobody","expires":"2999-01-01 00:00:00+00:00"}"#,
            "17",
            "null",
        ] {
            fs::write(&path, format!("[\n{entry}\n]")).unwrap();
            let Err(error) = BannedPlayerList::read(&path) else {
                panic!("{entry}");
            };
            assert!(error.contains("line 2:"), "{entry}: {error}");
        }

        let path = dir.path().join("banned-ips.json");
        for entry in [r#"{"ip":"not an address"}"#, r#"{"reason":"grief"}"#] {
            fs::write(&path, format!("[\n{entry}\n]")).unwrap();
            let Err(error) = BannedIpList::read(&path) else {
                panic!("{entry}");
            };
            assert!(error.contains("line 2:"), "{entry}: {error}");
            assert!(error.contains("`ip`"), "{entry}: {error}");
        }
    }

    fn vanilla_ban(id: u128, expires: &str) -> String {
        format!(
            r#"{{"uuid":"{}","name":"p{id}","created":"2024-01-01 10:00:00 +0100","source":"Server","expires":"{expires}","reason":"grief"}}"#,
            Uuid::from_u128(id)
        )
    }

    /// `SimpleDateFormat("yyyy-MM-dd HH:mm:ss Z")`.
    #[test]
    fn a_vanilla_expiry_is_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-players.json");
        fs::write(
            &path,
            format!(
                "[{},{},{}]",
                vanilla_ban(1, "2024-01-02 10:00:00 +0100"),
                vanilla_ban(2, "2999-01-01 10:00:00 +0100"),
                vanilla_ban(3, "forever")
            ),
        )
        .unwrap();

        let mut list = BannedPlayerList::read(&path).unwrap().unwrap();
        let now = time::OffsetDateTime::now_utc();
        list.banned_players
            .retain(|ban| ban.expires.is_none_or(|expires| expires >= now));
        let bans: Vec<_> = list
            .banned_players
            .iter()
            .map(|ban| (ban.uuid.as_u128(), ban.expires.is_some()))
            .collect();
        assert_eq!(bans, [(2, true), (3, false)], "(id, has an end)");
    }

    #[test]
    fn vanilla_reads_the_expiry_that_we_write() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-players.json");
        let mut list = BannedPlayerList::default();
        list.banned_players = vec![BannedPlayerEntry {
            expires: Some(time::OffsetDateTime::UNIX_EPOCH),
            ..player_ban(1)
        }];
        list.save_to(&path);
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"1970-01-01 00:00:00 +0000\""), "{saved}");
    }

    /// Ban lists that `UserBanList` and `IpBanList` of vanilla 26.4.1 wrote, in the zone
    /// Europe/Rome. No entry of them is a bad entry.
    #[test]
    fn a_ban_list_that_vanilla_wrote_reads() {
        let players: Vec<BannedPlayerEntry> =
            serde_json::from_str(include_str!("testdata/vanilla-26.4.1-banned-players.json"))
                .unwrap();
        let players: Vec<_> = players
            .iter()
            .map(|ban| {
                (
                    ban.uuid.as_u128(),
                    ban.source.as_str(),
                    ban.expires.map(time::OffsetDateTime::unix_timestamp),
                    ban.reason.as_str(),
                )
            })
            .collect();
        let default = "Banned by an operator.";
        assert_eq!(
            players,
            [
                (1, "Server", None, default),
                (2, "Server", Some(1_704_186_000), default),
                (3, "Admin", Some(32_487_811_200), "grief"),
            ]
        );
        let ips: Vec<BannedIpEntry> =
            serde_json::from_str(include_str!("testdata/vanilla-26.4.1-banned-ips.json")).unwrap();
        assert_eq!(ips.len(), 2);
    }

    /// Vanilla reads each key but the user as optional.
    #[test]
    fn a_ban_with_only_its_key_reads() {
        let player = r#"{"uuid":"00000000-0000-0000-0000-000000000001","name":"a"}"#;
        let ban: BannedPlayerEntry = serde_json::from_str(player).unwrap();
        assert_eq!(
            (ban.source.as_str(), ban.expires),
            ("(Unknown)", None),
            "{ban:?}"
        );
        let ban: BannedIpEntry = serde_json::from_str(r#"{"ip":"192.0.2.1"}"#).unwrap();
        assert_eq!(ban.reason, "Banned by an operator.");
    }

    /// Gson skips a byte order mark.
    #[test]
    fn a_byte_order_mark_is_no_damage() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-ips.json");
        fs::write(&path, "\u{feff}[]").unwrap();
        if let Err(error) = BannedIpList::read(&path) {
            panic!("{error}");
        }
    }

    /// `data` is a link to a volume that is not mounted.
    #[cfg(unix)]
    #[test]
    fn a_dangling_data_folder_fails_closed() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        std::os::unix::fs::symlink(dir.path().join("volume"), &data).unwrap();
        assert!(BannedPlayerList::read(&data.join("banned-players.json")).is_err());
    }

    /// A dual-stack listener gives an IPv4 client as an IPv4-mapped address.
    #[test]
    fn an_ip_ban_holds_for_the_mapped_form_of_the_address() {
        let ip = |text: &str| text.parse::<std::net::IpAddr>().unwrap();
        let ban = |text: &str| {
            BannedIpEntry::new(ip(text), "Server".to_string(), None, "grief".to_string())
        };
        let mut list = BannedIpList::default();
        list.banned_ips = vec![ban("192.0.2.1"), ban("::ffff:192.0.2.2")];
        assert!(list.get_entry(&ip("::ffff:192.0.2.1")).is_some());
        assert!(list.get_entry(&ip("192.0.2.2")).is_some());

        let dir = tempdir().unwrap();
        let path = dir.path().join("banned-ips.json");
        fs::write(&path, r#"[{"ip":"::ffff:192.0.2.3"}]"#).unwrap();
        let mut list = BannedIpList::read(&path).unwrap().unwrap();
        assert!(list.get_entry(&ip("192.0.2.3")).is_some());
    }
}
