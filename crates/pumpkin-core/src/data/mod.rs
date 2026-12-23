use std::{env, fs, io::ErrorKind, path::Path, sync::RwLock};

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
    #[must_use]
    pub fn load() -> Self {
        Self {
            banned_ip_list: RwLock::new(banned_ip::BannedIpList::load()),
            banned_player_list: RwLock::new(banned_player::BannedPlayerList::load()),
            operator_config: RwLock::new(op::OperatorConfig::load()),
            user_cache: RwLock::new(usercache::UserCache::load()),
            whitelist_config: RwLock::new(whitelist::WhitelistConfig::load()),
        }
    }
}

pub trait LoadJSONConfiguration {
    #[must_use]
    fn load() -> Self
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        let exe_dir = env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let data_dir = exe_dir.join(DATA_FOLDER);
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
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
    {
        let exe_dir = env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let data_dir = exe_dir.join(DATA_FOLDER);
        if !data_dir.exists() {
            debug!("creating new data root folder");
            let _ = fs::create_dir(&data_dir);
        }
        self.save_to(&data_dir.join(Self::get_path()));
    }

    fn save_to(&self, path: &Path)
    where
        Self: Sized + Default + Serialize + for<'de> Deserialize<'de>,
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
    use super::{whitelist::WhitelistConfig, *};
    use tempfile::tempdir;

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
}
