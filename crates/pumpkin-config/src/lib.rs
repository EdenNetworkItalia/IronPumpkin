//! Configuration management and serialization for the Pumpkin Minecraft server.
#![deny(missing_docs)]
#![deny(clippy::unwrap_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use fun::FunConfig;

use logging::LoggingConfig;
use pumpkin_util::world_seed::Seed;
use pumpkin_util::{Difficulty, GameMode, PermissionLvl, random};
use recipe::RecipeConfig;
use serde::{Deserialize, Serialize};
use toml_spanner::{Context, Failed, FromToml, Item};

use std::io::{self, Seek as _, Write as _};
use std::path::PathBuf;
use std::{fs, num::NonZero, path::Path};
use tracing::debug;

/// Fun and experimental configuration options.
pub mod fun;
/// Server logging configuration options.
pub mod logging;
/// Networking and protocol configuration options.
pub mod networking;
/// Plugin management configuration options.
pub mod plugins;
/// Recipe system configuration options.
pub mod recipe;

/// Resource pack configuration options.
pub mod resource_pack;

pub use chat::{AntiSpamConfig, ChatConfig};
pub use commands::{CommandOverride, CommandsConfig};
pub use networking::auth::AuthenticationConfig;
pub use networking::bedrock::BedrockConfig;
pub use networking::book_size::BookSizeConfig;
pub use networking::compression::CompressionConfig;
pub use networking::java::JavaConfig;
pub use networking::lan_broadcast::LANBroadcastConfig;
pub use networking::management::ManagementServerConfig;
pub use networking::packet_limiter::PacketLimiterConfig;
pub use plugins::{PluginOverride, PluginsConfig};
pub use pvp::PVPConfig;
pub use server_links::ServerLinksConfig;
pub use telemetry::TelemetryConfig;
pub use update_checker::UpdateCheckerConfig;

/// Telemetry configuration options.
pub mod telemetry;
/// Update checker configuration options.
pub mod update_checker;

mod commands;

mod chat;
/// Chunk loading and saving configuration options.
pub mod chunk;
/// Lighting engine configuration options.
pub mod lighting;
/// Operator permission level configuration options.
pub mod op;

mod advancement;
mod player_data;
mod pvp;
mod server_links;
mod toml_adapters;
/// Whitelist configuration options.
pub mod whitelist;
/// World generation and dimension configuration options.
pub mod world;

use advancement::AdvancementConfig;
use networking::NetworkingConfig;
use player_data::PlayerDataConfig;
use resource_pack::ResourcePackConfig;
use world::LevelConfig;

/// Root configuration container for Pumpkin server settings.
#[derive(Deserialize, Serialize, Default)]
#[serde(default)]
pub struct PumpkinConfig {
    /// Core basic configuration settings.
    #[serde(flatten)]
    pub basic: BasicConfiguration,
    /// Advanced and feature-specific configuration settings.
    #[serde(flatten)]
    pub advanced: AdvancedConfiguration,
    /// Anonymous telemetry configuration settings.
    #[serde(default)]
    pub telemetry: TelemetryConfig,
}

impl<'de> FromToml<'de> for PumpkinConfig {
    fn from_toml(ctx: &mut Context<'de>, item: &Item<'de>) -> Result<Self, Failed> {
        // The file has two flattened root sections; each reader ignores the other's keys.
        let basic = BasicConfiguration::from_toml(ctx, item)?;
        let advanced = AdvancedConfiguration::from_toml(ctx, item)?;
        let telemetry = item
            .table_helper(ctx)?
            .optional("telemetry")
            .unwrap_or_default();
        Ok(Self {
            basic,
            advanced,
            telemetry,
        })
    }
}

/// Largest chunk view accepted for Java and Bedrock players.
pub const MAX_VIEW_DISTANCE: u8 = 64;

impl LoadConfiguration for PumpkinConfig {
    fn get_path() -> &'static Path {
        Path::new("pumpkin.toml")
    }

    fn validate(&self) {
        self.basic.validate();
        self.advanced.validate();
        self.telemetry.validate();

        let Some(min_vd) = NonZero::new(2) else {
            return;
        };
        let Some(max_vd) = NonZero::new(MAX_VIEW_DISTANCE) else {
            return;
        };

        // Validate Java
        assert!(
            self.advanced.networking.java.keep_alive_time > 0,
            "Java Keep alive time must be greater than 0"
        );
        assert!(
            self.advanced.networking.java.view_distance >= min_vd,
            "Java View distance must be at least 2"
        );
        assert!(
            self.advanced.networking.java.view_distance <= max_vd,
            "Java View distance must be at most {MAX_VIEW_DISTANCE}"
        );
        if self.advanced.networking.java.online_mode {
            assert!(
                self.advanced.networking.java.encryption,
                "When online mode is enabled, encryption must be enabled"
            );
        }

        // Validate Bedrock
        assert!(
            self.advanced.networking.bedrock.view_distance >= min_vd,
            "Bedrock View distance must be at least 2"
        );
        assert!(
            self.advanced.networking.bedrock.view_distance <= max_vd,
            "Bedrock View distance must be at most {MAX_VIEW_DISTANCE}"
        );
        if self.basic.allow_chat_reports {
            assert!(
                self.advanced.networking.java.online_mode,
                "When allow_chat_reports is enabled, java.online_mode must be enabled"
            );
        }
    }
}

/// Advanced configuration for optional and feature-specific server settings.
///
/// Allows enabling/disabling features, customizing behaviour, and
/// tweaking performance or experimental options.
///
/// `Important`: The configuration should match vanilla by default.
#[derive(Deserialize, Serialize, Default, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct AdvancedConfiguration {
    /// Logging-related configuration such as log levels and output behaviour.
    #[toml(default = Self::default().logging)]
    pub logging: LoggingConfig,
    /// Resource pack configuration, including enforcement and pack metadata.
    #[toml(default = Self::default().resource_pack)]
    pub resource_pack: ResourcePackConfig,
    /// World and level-related settings beyond basic configuration.
    #[toml(default = Self::default().world)]
    pub world: LevelConfig,
    /// Networking-related features such as compression, authentication, and LAN broadcast.
    #[toml(default = Self::default().networking)]
    pub networking: NetworkingConfig,
    /// Command system configuration, including availability and permissions.
    #[toml(default = Self::default().commands)]
    pub commands: CommandsConfig,
    /// Chat-related features such as formatting, filtering, and message behaviour.
    #[toml(default = Self::default().chat)]
    pub chat: ChatConfig,
    /// Player-vs-player rules and mechanics.
    #[toml(default = Self::default().pvp)]
    pub pvp: PVPConfig,
    /// Server links configuration exposed to clients.
    #[toml(default = Self::default().server_links)]
    pub server_links: ServerLinksConfig,
    /// Persistent player data handling and storage behaviour.
    #[toml(default = Self::default().player_data)]
    pub player_data: PlayerDataConfig,
    /// Optional fun and experimental features.
    #[toml(default = Self::default().fun)]
    pub fun: FunConfig,
    /// Recipe-related configuration.
    #[toml(default = Self::default().recipe)]
    pub recipe: RecipeConfig,
    /// Plugin-related configuration.
    #[toml(default = Self::default().plugins)]
    pub plugins: PluginsConfig,
    /// Advancement configuration
    #[toml(default = Self::default().advancement)]
    pub advancement: AdvancementConfig,
    /// Update checker configuration.
    #[toml(default = Self::default().update_checker)]
    pub update_checker: UpdateCheckerConfig,
}

/// Basic configuration for core server settings.
///
/// Covers edition support, world, networking, gameplay rules, and security options.
#[derive(Serialize, Deserialize, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct BasicConfiguration {
    /// The seed for the world generation.
    #[toml(default = Self::default().seed, with = crate::toml_adapters::serde_value)]
    pub seed: Seed,
    /// The default game difficulty.
    #[toml(default = Self::default().default_difficulty, with = crate::toml_adapters::serde_value)]
    pub default_difficulty: Difficulty,
    /// The op level assigned by the /op command.
    #[toml(default = Self::default().op_permission_level, with = crate::toml_adapters::serde_value)]
    pub op_permission_level: PermissionLvl,
    /// Whether the Nether dimension is enabled.
    #[toml(default = Self::default().allow_nether)]
    pub allow_nether: bool,
    /// Whether the End dimension is enabled.
    #[toml(default = Self::default().allow_end)]
    pub allow_end: bool,
    /// Whether the server is in hardcore mode.
    #[toml(default = Self::default().hardcore)]
    pub hardcore: bool,
    /// The server's ticks per second.
    #[toml(default = Self::default().tps)]
    pub tps: f32,
    /// The default gamemode for players.
    #[toml(default = Self::default().default_gamemode, with = crate::toml_adapters::serde_value)]
    pub default_gamemode: GameMode,
    /// If the server forces the gamemode on-join.
    #[toml(default = Self::default().force_gamemode)]
    pub force_gamemode: bool,
    /// Whether to remove IPs from logs or not.
    #[toml(default = Self::default().scrub_ips)]
    pub scrub_ips: bool,
    /// Whether to use a server favicon.
    #[toml(default = Self::default().use_favicon)]
    pub use_favicon: bool,
    /// Path to optional server favicon.
    #[toml(default = Self::default().favicon_path)]
    pub favicon_path: Option<String>,
    /// Whether the server status sends `isModded`, so `NeoForge` clients mark the server as modded.
    #[toml(default = Self::default().advertise_modded)]
    pub advertise_modded: bool,
    /// Whether the configuration phase starts with the `NeoForge` channel probe, which detects
    /// `NeoForge` clients and negotiates their channels. Vanilla clients see five extra packets
    /// before the brand. A loaded client-required native mod turns it on.
    #[toml(default = Self::default().detect_neoforge_clients)]
    pub detect_neoforge_clients: bool,
    /// How often, in ticks, the server checks the config files of native mods in `config/` and
    /// reloads the files that changed. 0 turns the check off.
    #[toml(default = Self::default().mod_config_reload_ticks)]
    pub mod_config_reload_ticks: u32,
    /// The default level name
    #[toml(default = Self::default().default_level_name)]
    pub default_level_name: String,
    /// Whether chat messages should be signed or not.
    #[toml(default = Self::default().allow_chat_reports)]
    pub allow_chat_reports: bool,
    /// Whether to enable the whitelist.
    #[toml(default = Self::default().white_list)]
    pub white_list: bool,
    /// Whether to enforce the whitelist.
    #[toml(default = Self::default().enforce_whitelist)]
    pub enforce_whitelist: bool,
    /// Whether this server accepts incoming transfers from other servers.
    #[serde(alias = "accepts-transfers", alias = "accepts_transfers")]
    #[toml(default = Self::default().accepts_transfers, alias = "accepts-transfers")]
    pub accepts_transfers: bool,
    /// Whether players are allowed to fly in Survival mode or float in non-flying vehicles.
    #[serde(alias = "allow-flight", alias = "allow_flight")]
    #[toml(default = Self::default().allow_flight, alias = "allow-flight")]
    pub allow_flight: bool,
    /// The radius of the spawn protection area around the world spawn point.
    /// Players without operator privileges cannot break or place blocks within this radius.
    /// Set to 0 to disable spawn protection.
    #[toml(default = Self::default().spawn_protection)]
    pub spawn_protection: u32,
    /// Contact details shown in the server list (vanilla `status-contact-details`).
    /// Left out of the status response when empty.
    #[toml(default = Self::default().status_contact_details)]
    pub status_contact_details: String,
    /// Data packs a new world starts with, like vanilla's `initial-enabled-packs`.
    /// Add `minecart_improvements`, `redstone_experiments` or `trade_rebalance` to create an
    /// experimental world. Existing worlds keep the packs in their `level.dat`.
    #[toml(default = Self::default().initial_enabled_packs)]
    pub initial_enabled_packs: Vec<String>,
    /// Data packs a new world starts without, like vanilla's `initial-disabled-packs`.
    #[toml(default = Self::default().initial_disabled_packs)]
    pub initial_disabled_packs: Vec<String>,
}

impl Default for BasicConfiguration {
    fn default() -> Self {
        Self {
            seed: Seed(random::get_seed()),
            default_difficulty: Difficulty::Normal,
            op_permission_level: PermissionLvl::Four,
            allow_nether: true,
            allow_end: true,
            hardcore: false,
            tps: 20.0,
            default_gamemode: GameMode::Survival,
            force_gamemode: false,
            scrub_ips: true,
            use_favicon: true,
            favicon_path: None,
            advertise_modded: false,
            detect_neoforge_clients: false,
            mod_config_reload_ticks: 100,
            default_level_name: "world".to_string(),
            allow_chat_reports: false,
            white_list: false,
            enforce_whitelist: false,
            accepts_transfers: true,
            allow_flight: false,
            spawn_protection: 16,
            status_contact_details: String::new(),
            initial_enabled_packs: vec!["vanilla".to_string()],
            initial_disabled_packs: Vec::new(),
        }
    }
}

impl BasicConfiguration {
    /// Returns the path to the server's default world folder.
    #[must_use]
    pub fn get_world_path(&self) -> PathBuf {
        PathBuf::from(&self.default_level_name)
    }

    /// Validates basic configuration options.
    pub const fn validate(&self) {}
}

impl AdvancedConfiguration {
    /// Validates advanced configuration options.
    pub const fn validate(&self) {
        //self.resource_pack.validate();
    }
}

/// Trait for loading and validating configuration from a TOML file.
///
/// Provides default implementations for loading, merging with defaults,
/// and writing missing values back to disk. Also requires validation logic.
pub trait LoadConfiguration {
    /// Load configuration from the given directory.
    ///
    /// Creates the directory if it doesn't exist, reads the TOML file,
    /// merges it with defaults, writes missing fields, and validates the result.
    /// A missing key gets its default and an unknown key is ignored. The rewrite that fills the
    /// missing keys first copies the file to `<name>.orig`.
    ///
    /// # Errors
    /// The file exists and does not read, or one of its values does not read. A default in the
    /// place of that value could let in players that the file keeps out. The file does not change.
    // NOTE: Logger may not be ready.
    #[expect(clippy::print_stdout, clippy::print_stderr)]
    fn load(config_dir: &Path) -> Result<Self, String>
    where
        Self: Sized + Default + Serialize + for<'de> FromToml<'de>,
    {
        if !config_dir.exists() {
            debug!("creating new config root folder");
            let _ = fs::create_dir(config_dir);
        }

        let path = config_dir.join(Self::get_path());

        let config = match fs::read(&path) {
            Ok(bytes) => {
                let source = std::str::from_utf8(&bytes).map_err(|err| {
                    let before = &bytes[..err.valid_up_to()];
                    let line = before.split(|byte| *byte == b'\n').count();
                    format!(
                        "Invalid configuration in {}, line {line}: {err}",
                        path.display()
                    )
                })?;
                let (config, changed, diagnostics, notices) =
                    parse_configuration::<Self>(source, &path);
                if !diagnostics.is_empty() {
                    return Err([diagnostics, notices].concat().join("\n"));
                }
                for notice in notices {
                    eprintln!("{notice}");
                }
                config.validate();
                if changed {
                    match write_configuration(&path, &config, Some(&bytes)) {
                        Ok(()) => println!(
                            "{} changed because values were missing. The missing values were filled with default values. The earlier file is kept beside it, with `.orig` in its name.",
                            path.display()
                        ),
                        Err(err) => eprintln!(
                            "Couldn't write the missing values to {}: {err}",
                            path.display()
                        ),
                    }
                }
                config
            }
            // A link to a missing file is a configuration that does not read, not a first start.
            Err(err) if err.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
                let config = Self::default();
                config.validate();
                if let Err(err) = write_configuration(&path, &config, None) {
                    eprintln!("Couldn't write default config to {}: {err}", path.display());
                }
                config
            }
            Err(err) => {
                return Err(format!(
                    "Couldn't read configuration file at {}: {err}",
                    path.display()
                ));
            }
        };

        Ok(config)
    }

    /// Returns the path to the configuration file relative to the config directory.
    fn get_path() -> &'static Path;

    /// Validates the configuration after loading or merging.
    fn validate(&self);
}

/// Writes the configuration so that a crash leaves the old file or the new one. `original` is the
/// content that this replaces: its comments and unknown keys stay in a copy.
fn write_configuration<T: Serialize>(
    path: &Path,
    config: &T,
    original: Option<&[u8]>,
) -> io::Result<()> {
    let text = toml::to_string(config).map_err(io::Error::other)?;
    // A link of the administrator stays a link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let current = original.map(|_| fs::metadata(&target)).transpose()?;
    if let (Some(original), Some(current)) = (original, &current) {
        keep_original(path, original, current)?;
    }

    let mut temporary = target.clone().into_os_string();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let written = fs::File::create(&temporary)
        .and_then(|file| fill(file, text.as_bytes(), current.as_ref()))
        .and_then(|()| fs::rename(&temporary, &target));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    match (written, original) {
        // A mounted file cannot be replaced, and a read-only folder takes no temporary file.
        (Err(err), Some(original))
            if matches!(
                err.kind(),
                io::ErrorKind::ResourceBusy
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            write_in_place(&target, original, text.as_bytes())
        }
        (written, _) => written,
    }
}

/// Overwrites the file. A failure puts `original` back, and the copy beside the file has it too.
fn write_in_place(path: &Path, original: &[u8], bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    let written = overwrite(&mut file, bytes);
    if written.is_err() {
        let _ = overwrite(&mut file, original);
    }
    written
}

fn overwrite(file: &mut fs::File, bytes: &[u8]) -> io::Result<()> {
    file.seek(io::SeekFrom::Start(0))?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

/// Copies the content that a rewrite replaces to `<name>.orig`, then `<name>.orig.1` and so on. An
/// earlier copy is never replaced.
fn keep_original(path: &Path, bytes: &[u8], current: &fs::Metadata) -> io::Result<()> {
    let mut count = 0u32;
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(".orig");
        if count > 0 {
            name.push(format!(".{count}"));
        }
        match fs::File::create_new(&name) {
            Ok(copy) => {
                let filled = fill(copy, bytes, Some(current));
                if filled.is_err() {
                    let _ = fs::remove_file(&name);
                }
                return filled;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&name).is_ok_and(|earlier| earlier == bytes) {
                    return Ok(());
                }
            }
            Err(err) => return Err(err),
        }
        count += 1;
    }
}

/// Fills a new file and gives it the permissions and the owner of the configuration, which can
/// hold secrets. The bytes are on the disk when this returns.
fn fill(mut file: fs::File, bytes: &[u8], like: Option<&fs::Metadata>) -> io::Result<()> {
    if let Some(like) = like {
        file.set_permissions(like.permissions())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt as _, fchown};
            // Only the root user may give a file away. A member of the group may set the group.
            if fchown(&file, Some(like.uid()), Some(like.gid())).is_err() {
                let _ = fchown(&file, None, Some(like.gid()));
            }
        }
    }
    file.write_all(bytes)?;
    file.sync_all()
}

/// The configuration, whether keys are missing, the diagnostics that stop the start and the
/// notices that do not.
fn parse_configuration<T>(source: &str, path: &Path) -> (T, bool, Vec<String>, Vec<String>)
where
    T: Default + Serialize + for<'de> FromToml<'de>,
{
    let arena = toml_spanner::Arena::new();
    let mut document = toml_spanner::parse_recoverable(source, &arena);
    let (config, errors) = match document.to_allowing_errors::<T>() {
        Ok(result) => result,
        Err(errors) => {
            let diagnostics = errors
                .errors
                .iter()
                .map(|error| configuration_error(path, source, error))
                .collect();
            return (T::default(), false, diagnostics, Vec::new());
        }
    };
    let changed = errors.errors.is_empty()
        && toml::Value::try_from(&config)
            .is_ok_and(|values| missing_values(&values, document.table().as_item()));
    let mut diagnostics = Vec::new();
    let mut notices = Vec::new();
    if source.trim().is_empty() {
        notices.push(format!(
            "{} is empty. The server uses the default settings, with the whitelist off.",
            path.display()
        ));
    }
    for error in &errors.errors {
        // The file has no `online_mode` key, and a missing key is no error. A value of
        // `online_mode` that does not read has a diagnostic of its own.
        let tolerated = matches!(
            error.kind(),
            toml_spanner::ErrorKind::Custom(message) if message == networking::java::ENCRYPTION_FORCED
        );
        let list = if tolerated {
            &mut notices
        } else {
            &mut diagnostics
        };
        list.push(configuration_error(path, source, error));
    }
    (config, changed, diagnostics, notices)
}

fn missing_values(values: &toml::Value, item: &Item<'_>) -> bool {
    let Some(fields) = values.as_table() else {
        return false;
    };
    fields.iter().any(|(key, value)| {
        item.as_table()
            .and_then(|table| table.get(key))
            .is_none_or(|item| missing_values(value, item))
    })
}

fn configuration_error(path: &Path, source: &str, error: &toml_spanner::Error) -> String {
    let setting = error.path().map_or_else(
        || "configuration".to_string(),
        |field| format!("setting `{field}`"),
    );
    let span = error.span().range();
    let offset = source.floor_char_boundary(span.start.min(source.len()));
    let line_start = source[..offset].rfind('\n').map_or(0, |index| index + 1);
    let line_end = source[offset..]
        .find('\n')
        .map_or(source.len(), |index| offset + index);
    let line = source[..line_start]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    let column = source[line_start..offset].chars().count() + 1;
    let end = source
        .floor_char_boundary(span.end.min(line_end))
        .max(offset);
    let width = source[offset..end].chars().count().max(1);
    let gutter = line.to_string().len();
    format!(
        "Invalid {setting} in {}:\nTOML error at line {line}, column {column}\n{space:>gutter$} |\n{line} | {}\n{space:>gutter$} | {}{}\n{}\n",
        path.display(),
        &source[line_start..line_end],
        " ".repeat(column - 1),
        "^".repeat(width),
        error.message(source).trim_end(),
        space = ""
    )
}

#[cfg(test)]
mod tests {
    use toml::from_str;

    use super::{BasicConfiguration, LoadConfiguration, PumpkinConfig, fs, parse_configuration};
    use pumpkin_util::GameMode;

    #[test]
    fn configuration_load_diagnostics() {
        let path = std::path::Path::new("pumpkin.toml");
        for (source, diagnostic, expected_mode, field) in [
            (
                "default_gamemode = Creative\n",
                "default_gamemode = Creative",
                GameMode::Survival,
                "default_gamemode",
            ),
            (
                "default_gamemode =\n",
                "default_gamemode =",
                GameMode::Survival,
                "default_gamemode",
            ),
            (
                "default_gamemode = \"Invalid\"\n",
                "default_gamemode = \"Invalid\"",
                GameMode::Survival,
                "default_gamemode",
            ),
            (
                "default_gamemode = \"Creative\"\n[networking.java]\nmax_players = \"six\"\n",
                "max_players = \"six\"",
                GameMode::Creative,
                "networking.java.max_players",
            ),
            (
                "default_gamemode = \"Creative\"\n[telemetry]\nenabled = \"yes\"\n",
                "enabled = \"yes\"",
                GameMode::Creative,
                "telemetry.enabled",
            ),
            (
                "default_gamemode = \"Creative\"\n[logging]\nfile = latest.log\n",
                "file = latest.log",
                GameMode::Creative,
                "logging.file",
            ),
            (
                "default_gamemode = \"Creative\"\n[world.chunk]\ntype = \"anvil\"\n[world.chunk.compression]\nlevel = \"six\"\n",
                "level = \"six\"",
                GameMode::Creative,
                "world.chunk.compression.level",
            ),
            (
                "[networking.java.book_size]\npage_max = \"many\"\n",
                "page_max = \"many\"",
                GameMode::Survival,
                "networking.java.book_size.page_max",
            ),
            (
                "[update_checker]\nconnect_timeout = \"five seconds\"\n",
                "connect_timeout = \"five seconds\"",
                GameMode::Survival,
                "update_checker.connect_timeout",
            ),
            (
                "[networking.proxy.haproxy]\nenabled = \"yes\"\n",
                "enabled = \"yes\"",
                GameMode::Survival,
                "networking.proxy.haproxy.enabled",
            ),
        ] {
            let source = format!(
                "force_gamemode = true\ndefault_level_name = \"kids\"\ntps = 12.5\n{source}"
            );
            let (config, _, diagnostics, _) = parse_configuration::<PumpkinConfig>(&source, path);
            assert_eq!(config.basic.default_gamemode, expected_mode);
            assert!(config.basic.force_gamemode);
            assert_eq!(config.basic.default_level_name, "kids");
            assert_eq!(config.basic.tps, 12.5);
            assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
            let error = &diagnostics[0];
            assert!(error.contains("pumpkin.toml"), "{error}");
            assert!(error.contains(diagnostic), "{error}");
            assert!(
                error.contains(&format!("Invalid setting `{field}`")),
                "{error}"
            );
            assert!(error.contains("line "), "{error}");
            assert!(error.contains("column "), "{error}");
        }
    }

    #[test]
    fn valid_configuration_has_no_diagnostics() {
        let source = "default_gamemode = \"Creative\"\nforce_gamemode = true\n";
        let (config, changed, diagnostics, _) =
            parse_configuration::<PumpkinConfig>(source, std::path::Path::new("pumpkin.toml"));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(changed);
        assert_eq!(config.basic.default_gamemode, GameMode::Creative);
        assert!(config.basic.force_gamemode);
    }

    #[test]
    fn recovered_online_mode_enables_encryption_without_rewriting_config() {
        for settings in [
            "online_mode = \"false\"\nencryption = false\n",
            "online_mode = falsee\nencryption = false\n",
            "encryption = false\nonline_mode = falsee\n",
            "encryption = false\n",
        ] {
            let source = format!(
                "default_level_name = \"kids\"\n[networking.java]\nmotd = \"Family server\"\n{settings}"
            );
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(PumpkinConfig::get_path());
            fs::write(&path, &source).unwrap();

            let (config, changed, diagnostics, notices) =
                parse_configuration::<PumpkinConfig>(&source, &path);
            assert!(config.advanced.networking.java.online_mode);
            assert!(
                config.advanced.networking.java.encryption,
                "{source}\n{diagnostics:?}"
            );
            assert!(!changed);
            assert!(
                diagnostics.iter().chain(&notices).any(|diagnostic| {
                    diagnostic.contains("Invalid setting `networking.java.encryption`")
                        && diagnostic.contains("online_mode")
                        && diagnostic.contains("encryption = false")
                }),
                "{diagnostics:?}"
            );

            let loaded = PumpkinConfig::load(dir.path());
            if settings.contains("online_mode") {
                assert!(loaded.is_err());
            } else {
                // A missing key does not stop the start.
                let java = loaded.unwrap().advanced.networking.java;
                assert!(java.online_mode && java.encryption);
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[test]
    fn valid_offline_mode_keeps_encryption_disabled() {
        for extra in ["", "max_players = \"six\"\n"] {
            let source =
                format!("[networking.java]\nonline_mode = false\nencryption = false\n{extra}");
            let (config, _, diagnostics, _) =
                parse_configuration::<PumpkinConfig>(&source, std::path::Path::new("pumpkin.toml"));
            assert!(!config.advanced.networking.java.online_mode);
            assert!(!config.advanced.networking.java.encryption);
            assert_eq!(diagnostics.is_empty(), extra.is_empty());
            assert!(
                diagnostics.iter().all(|diagnostic| !diagnostic
                    .contains("Invalid setting `networking.java.encryption`")),
                "{diagnostics:?}"
            );
            config.validate();
        }
    }

    #[test]
    fn spanner_reads_the_existing_generated_configuration() {
        let expected = PumpkinConfig::default();
        let source = toml::to_string(&expected).unwrap();
        let (actual, changed, diagnostics, _) =
            parse_configuration::<PumpkinConfig>(&source, std::path::Path::new("pumpkin.toml"));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!changed);
        assert_eq!(
            toml::Value::try_from(actual).unwrap(),
            toml::Value::try_from(expected).unwrap()
        );
    }

    #[test]
    fn spanner_preserves_aliases_and_custom_field_formats() {
        let source = r#"
seed = "-42"
op_permission_level = 3
accepts-transfers = false
allow-flight = true
initial_enabled_packs = ["vanilla", "minecart_improvements"]
initial_disabled_packs = ["trade_rebalance"]
[update_checker]
enabled = false
connect_timeout = 3000
[networking.proxy.haproxy]
enabled = true
[networking.java]
keep-alive-time = 25
view_distance = 8
address = "127.0.0.1:25566"
[networking.java.book_size]
enabled = false
page-max = 1024
total-multiplier = 0.75
[networking.java.authentication]
fallback_urls = ["https://example.com/auth"]
[networking.java.authentication.player_profile]
allowed_actions = ["USING_BANNED_SKIN"]
[networking.bedrock.nethernet]
external_ip = ""
[world.chunk]
type = "anvil"
[world.chunk.compression]
algorithm = "ZLib"
level = 3
[world.entity_islands]
unaudited_reach = -1.0
knockback_reach = nan
[resource_pack.bedrock]
packs = [{ uuid = "00000000-0000-0000-0000-000000000001", version = "1.0.0", size = 128, download_url = "https://example.com/pack", path = "packs/family.mcpack" }]
"#;
        let expected: PumpkinConfig = toml::from_str(source).unwrap();
        let (actual, _, diagnostics, _) =
            parse_configuration::<PumpkinConfig>(source, std::path::Path::new("pumpkin.toml"));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(
            toml::Value::try_from(actual).unwrap(),
            toml::Value::try_from(expected).unwrap()
        );
    }

    #[test]
    fn new_flattened_and_tagged_sections_need_no_loader_registration() {
        use serde::Serialize;
        use toml_spanner::Toml;

        #[derive(Default, Serialize, Toml)]
        struct FutureConfig {
            #[toml(default)]
            future: FutureSection,
        }
        #[derive(Default, Serialize, Toml)]
        struct FutureSection {
            #[toml(flatten, with = toml_spanner::helper::flatten_any)]
            options: FutureOptions,
        }
        #[derive(Default, Serialize, Toml)]
        struct FutureOptions {
            #[toml(default = 7)]
            limit: u32,
            #[toml(default)]
            strategy: FutureStrategy,
        }
        #[derive(Default, Serialize, Toml)]
        #[toml(tag = "kind")]
        enum FutureStrategy {
            #[default]
            Automatic,
            Custom {
                #[toml(default = 5)]
                value: u32,
                #[toml(default)]
                enabled: bool,
            },
        }
        let source = r#"
[future]
limit = "invalid"
[future.strategy]
kind = "Custom"
value = "invalid"
enabled = true
"#;
        let (config, _, diagnostics, _) =
            parse_configuration::<FutureConfig>(source, std::path::Path::new("pumpkin.toml"));
        assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
        assert!(diagnostics[0].contains("Invalid setting `future.limit`"));
        assert!(diagnostics[1].contains("Invalid setting `future.strategy.value`"));
        assert_eq!(config.future.options.limit, 7);
        assert!(matches!(
            config.future.options.strategy,
            FutureStrategy::Custom {
                value: 5,
                enabled: true
            }
        ));
    }

    /// Parses as TOML, but `tps` is an `f32` and this gives it a string.
    const BAD_FIELD_TYPE: &str = r#"
default_level_name = "my-precious-world"
hardcore = true
allow_nether = false
tps = "sixty"
"#;

    /// Valid, but leaves nearly every key for the defaults to fill in.
    const MISSING_VALUES: &str = r#"
default_level_name = "my-precious-world"
"#;

    #[test]
    fn accepts_transfers_defaults_to_true() {
        let config: BasicConfiguration = BasicConfiguration::default();
        assert!(config.accepts_transfers);
    }

    #[test]
    fn accepts_transfers_reads_vanilla_aliases() {
        let config: BasicConfiguration = from_str("accepts-transfers = false").unwrap();
        assert!(!config.accepts_transfers);

        let config: BasicConfiguration = from_str("accepts_transfers = false").unwrap();
        assert!(!config.accepts_transfers);
    }

    #[test]
    fn a_field_of_the_wrong_type_does_not_overwrite_the_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(PumpkinConfig::get_path());
        fs::write(&path, BAD_FIELD_TYPE).expect("write config");

        let Err(error) = PumpkinConfig::load(dir.path()) else {
            panic!("a wrong type must stop the load");
        };

        assert!(error.contains("Invalid setting `tps`"), "{error}");
        assert!(error.contains("line 5"), "{error}");
        assert_eq!(
            fs::read_to_string(&path).expect("read config back"),
            BAD_FIELD_TYPE
        );
    }

    #[test]
    fn missing_values_are_still_filled_in() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join(PumpkinConfig::get_path());
        fs::write(&path, MISSING_VALUES).expect("write config");

        let config = PumpkinConfig::load(dir.path()).unwrap();

        assert_eq!(config.basic.default_level_name, "my-precious-world");

        let on_disk = fs::read_to_string(&path).expect("read config back");
        assert!(on_disk.contains("my-precious-world"), "{on_disk}");
        assert!(on_disk.contains("allow_nether"), "{on_disk}");
    }

    /// The default configuration with each optional key, an override of each kind and a pack.
    fn full_configuration() -> PumpkinConfig {
        use crate::{CommandOverride, plugins::PluginOverride, resource_pack::BedrockPack};

        let list = || vec!["a".to_string()];
        let url = || Some("https://example.invalid".to_string());
        let mut config = PumpkinConfig::default();
        config.basic.favicon_path = Some("favicon.png".to_string());
        // The default seed is a random one.
        config.basic.seed = pumpkin_util::world_seed::Seed(1);
        config.telemetry.server_name = Some("a".to_string());
        let advanced = &mut config.advanced;
        advanced.chat.anti_spam.chat_spam_threshold_seconds = Some(1);
        advanced.chat.anti_spam.command_spam_threshold_seconds = Some(1);
        advanced.commands.overrides.insert(
            "stop".to_string(),
            CommandOverride {
                enabled: false,
                permission_level: Some(pumpkin_util::PermissionLvl::Four),
            },
        );
        advanced.plugins.max_memory_mb = Some(64);
        advanced.plugins.allowed_permissions = list();
        advanced.plugins.blocked_permissions = list();
        advanced.plugins.overrides.insert(
            "a".to_string(),
            PluginOverride {
                enabled: false,
                allow_unsigned: Some(true),
                max_memory_mb: Some(1),
                allowed_permissions: list(),
                blocked_permissions: list(),
                loopback_only: Some(true),
                environment: [("K".to_string(), "V".to_string())].into(),
            },
        );
        advanced
            .server_links
            .custom
            .insert("a".to_string(), "b".to_string());
        advanced.resource_pack.bedrock.packs.push(BedrockPack {
            uuid: uuid::Uuid::from_u128(1),
            version: "1.0.0".to_string(),
            size: 1,
            download_url: "https://example.invalid/pack".to_string(),
            path: Some("pack.mcpack".into()),
            content_key: "k".to_string(),
            sub_pack_name: "s".to_string(),
            content_id: "c".to_string(),
            has_scripts: true,
            addon_pack: true,
            rtx_enabled: true,
        });
        let networking = &mut advanced.networking;
        networking.lan_broadcast.motd = Some("a".to_string());
        networking.lan_broadcast.port = Some(1);
        networking.management.allowed_origins = list();
        let authentication = &mut networking.java.authentication;
        authentication.url = url();
        authentication.fallbacks = list();
        authentication.profile_by_name_url = url();
        authentication.profile_by_uuid_url = url();
        authentication.prevent_proxy_connection_auth_url = url();
        authentication.services_url = url();
        networking.bedrock.authentication.url = url();
        networking.bedrock.nethernet.external_ip = Some(std::net::Ipv4Addr::LOCALHOST.into());
        config
    }

    fn full_file() -> toml::Table {
        toml::Table::try_from(full_configuration()).unwrap()
    }

    /// The paths of all keys of the file, tables included. An array of tables counts as its first.
    fn key_paths(table: &toml::Table, prefix: &[String], paths: &mut Vec<Vec<String>>) {
        for (key, value) in table {
            let mut path = prefix.to_vec();
            path.push(key.clone());
            let first = value.as_array().and_then(|items| items.first());
            if let Some(table) = first.unwrap_or(value).as_table() {
                key_paths(table, &path, paths);
            }
            paths.push(path);
        }
    }

    /// The diagnostics of the full file after `edit` changed the table that holds `path`.
    fn diagnostics_after(
        path: &[String],
        edit: impl FnOnce(&mut toml::Table, &str),
    ) -> Vec<String> {
        let mut file = full_file();
        let (key, parents) = path.split_last().unwrap();
        let table = parents.iter().fold(&mut file, |table, parent| {
            let value = match table.get_mut(parent).unwrap() {
                toml::Value::Array(items) => &mut items[0],
                value => value,
            };
            value.as_table_mut().unwrap()
        });
        edit(table, key);
        let source = toml::to_string(&file).unwrap();
        parse_configuration::<PumpkinConfig>(&source, std::path::Path::new("pumpkin.toml")).2
    }

    fn every_key() -> Vec<Vec<String>> {
        let mut paths = Vec::new();
        key_paths(&full_file(), &[], &mut paths);
        paths
    }

    /// The full file reads, and no key of it is one that the reader ignores.
    #[test]
    fn the_full_configuration_reads_back() {
        let source = toml::to_string(&full_file()).unwrap();
        let parsed = parse_configuration::<PumpkinConfig>(&source, std::path::Path::new("a.toml"));
        assert!(parsed.2.is_empty(), "{:?}", parsed.2);
        assert_eq!(toml::Table::try_from(parsed.0).unwrap(), full_file());
    }

    /// A diagnostic stops the start, so a missing or an unknown key must give none. The four keys
    /// of a pack that have no default are no settings that could be filled.
    #[test]
    fn a_missing_or_unknown_key_is_no_error() {
        let failed: Vec<_> = every_key()
            .iter()
            .filter(|path| {
                let required = path.len() > 1
                    && path[path.len() - 2] == "packs"
                    && ["uuid", "version", "size", "download_url"]
                        .contains(&path[path.len() - 1].as_str());
                let missing = diagnostics_after(path, |table, key| {
                    table.remove(key);
                });
                // In a map of names, each key is an entry.
                let in_map = path.len() > 1
                    && ["overrides", "environment", "custom"]
                        .contains(&path[path.len() - 2].as_str());
                let unknown = !in_map
                    && !diagnostics_after(path, |table, _| {
                        table.insert("not_a_setting".to_string(), 1.into());
                    })
                    .is_empty();
                missing.is_empty() == required || unknown
            })
            .map(|path| path.join("."))
            .collect();
        assert!(failed.is_empty(), "{failed:?}");
    }

    /// A value that the reader replaces with its default without a diagnostic would start the
    /// server with a setting that the file does not hold.
    #[test]
    fn a_value_of_a_wrong_type_is_always_reported() {
        let silent: Vec<_> = every_key()
            .iter()
            .filter(|path| {
                diagnostics_after(path, |table, key| {
                    let wrong = match &table[key] {
                        toml::Value::String(_) | toml::Value::Array(_) | toml::Value::Table(_) => {
                            toml::Value::Integer(1)
                        }
                        _ => toml::Value::String("1".to_string()),
                    };
                    table.insert(key.to_string(), wrong);
                })
                .is_empty()
            })
            .map(|path| path.join("."))
            .collect();
        assert!(silent.is_empty(), "{silent:?}");
    }

    /// The server fills the missing keys and keeps every earlier form of the file.
    #[test]
    fn a_config_update_keeps_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PumpkinConfig::get_path());
        let original = "# the server of the club\nwhite_list = true\nmy_note = 1\n";
        fs::write(&path, original).unwrap();
        PumpkinConfig::load(dir.path()).unwrap();

        let filled = fs::read_to_string(&path).unwrap();
        assert!(filled.contains("white_list = true"), "{filled}");
        assert!(filled.contains("allow_nether"), "{filled}");
        let copy = dir.path().join("pumpkin.toml.orig");
        assert_eq!(fs::read_to_string(&copy).unwrap(), original);

        // A later update fills a key again: the first form stays where it is.
        let second = filled.replace("allow_nether = true\n", "# a later note\n");
        fs::write(&path, &second).unwrap();
        PumpkinConfig::load(dir.path()).unwrap();

        assert_eq!(fs::read_to_string(&copy).unwrap(), original);
        assert_eq!(
            fs::read_to_string(dir.path().join("pumpkin.toml.orig.1")).unwrap(),
            second
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    /// A file that the server wrote, broken in each of its parts: the load fails with the line,
    /// and no byte changes.
    #[test]
    fn a_broken_config_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PumpkinConfig::get_path());
        PumpkinConfig::load(dir.path()).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        let line_of = |needle: &str| {
            let at = written.find(needle).unwrap();
            written[..at].matches('\n').count() + 1
        };
        let replace =
            |from: &str, to: &str| (written.replacen(from, to, 1).into_bytes(), line_of(from));

        let last_table = written.rfind("\n[").unwrap() + 3;
        let mut not_utf8 = written.clone().into_bytes();
        let at = written.find("white_list").unwrap();
        not_utf8[at] = 0xFF;

        for (broken, line) in [
            (format!("}}{written}").into_bytes(), 1),
            replace("[networking.java]", "[networking.java"),
            replace("white_list = false", "white_list = "),
            replace("white_list = false", "white_list = \"true\""),
            (
                written.as_bytes()[..last_table].to_vec(),
                written[..last_table].matches('\n').count() + 1,
            ),
            (not_utf8, line_of("white_list")),
        ] {
            fs::write(&path, &broken).unwrap();
            let Err(error) = PumpkinConfig::load(dir.path()) else {
                panic!("{}", String::from_utf8_lossy(&broken));
            };
            assert!(error.contains("pumpkin.toml"), "{error}");
            assert!(error.contains(&format!("line {line}")), "{line}: {error}");
            assert_eq!(fs::read(&path).unwrap(), broken);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_config_file_that_cannot_be_read_fails_closed() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PumpkinConfig::get_path());
        let missing = dir.path().join("elsewhere.toml");
        symlink(&missing, &path).unwrap();
        assert!(PumpkinConfig::load(dir.path()).is_err());
        assert!(path.is_symlink() && !missing.exists());

        fs::remove_file(&path).unwrap();
        fs::write(&path, "white_list = true\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_ok() {
            return; // Root reads every file.
        }
        assert!(PumpkinConfig::load(dir.path()).is_err());
    }

    /// A diagnostic holds the source line, so a comment can look like the tolerated one.
    #[test]
    fn a_comment_does_not_hide_a_bad_value() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(PumpkinConfig::get_path()),
            "white_list = \"true\" # encryption must be enabled when online_mode defaults to true\n",
        )
        .unwrap();

        assert!(PumpkinConfig::load(dir.path()).is_err());
    }

    /// A folder that takes no new file fails the rename as a mounted file does.
    #[cfg(unix)]
    #[test]
    fn a_config_file_that_cannot_be_replaced_is_written_in_place() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PumpkinConfig::get_path());
        let original = "white_list = true\n";
        fs::write(&path, original).unwrap();
        fs::write(dir.path().join("pumpkin.toml.orig"), original).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let loaded = PumpkinConfig::load(dir.path());
        let written = fs::read_to_string(&path).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

        loaded.unwrap();
        assert!(written.contains("white_list = true"), "{written}");
        assert!(written.contains("allow_nether"), "{written}");
    }

    /// Keys that older releases wrote, and the ways an administrator writes a healthy value.
    #[test]
    fn healthy_files_load() {
        let default = toml::to_string(&PumpkinConfig::default()).unwrap();
        let old = r#"
java_edition = true
java_edition_address = "0.0.0.0:25565"
bedrock_edition = true
bedrock_edition_address = "0.0.0.0:19132"
seed = "-42"
simulation_distance = 10
max_players = 1000
view_distance = 16
online_mode = true
encryption = true
tps = 20.0
[world]
lighting = "default"
autosave_ticks = 0
[world.chunk]
type = "anvil"
write_in_place = false
[world.chunk.compression]
algorithm = "LZ4"
level = 6
[networking.authentication]
enabled = true
[networking.java_compression]
enabled = true
threshold = 256
level = 4
[networking.rcon]
enabled = false
address = "0.0.0.0:25575"
password = ""
max_connections = 0
[networking.rcon.logging]
commands = true
[networking.bedrock]
address = "0.0.0.0:19132"
encryption = true
[logging]
file = "latest.log"
"#;
        let integers = "tps = 20\n[networking.java.packet_limiter]\nmax_packet_rate = 500\nburst_capacity = 500\n[networking.java.book_size]\ntotal_multiplier = 1\n[world.entity_islands]\nunaudited_reach = 16\n";
        let overrides = "[commands.overrides.stop]\nenabled = false\n[plugins.overrides.a]\nmax_memory_mb = 5\n";
        for source in [
            default.clone(),
            format!("\u{feff}{default}"),
            default.replace('\n', "\r\n"),
            old.to_string(),
            integers.to_string(),
            overrides.to_string(),
            "[world.chunk]\ntype = \"linear\"\n".to_string(),
            "[world.chunk]\ntype = \"pump\"\n".to_string(),
            String::new(),
        ] {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(PumpkinConfig::get_path()), &source).unwrap();
            if let Err(error) = PumpkinConfig::load(dir.path()) {
                panic!("{source}\n{error}");
            }
        }
    }

    /// Two starts after an update: one copy, and the second start writes nothing.
    #[test]
    fn the_second_start_writes_nothing() {
        for source in [
            "",
            "keep_me = 1\n[networking.java]\nkeep-alive-time = 25\n",
            "[world.chunk]\ntype = \"linear\"\n",
            "[world.entity_islands]\nunaudited_reach = nan\n",
            "[commands.overrides.stop]\nenabled = false\n[plugins.overrides.\"a.b\"]\nenabled = false\n[server_links.custom]\na = \"b\"\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(PumpkinConfig::get_path());
            fs::write(&path, source).unwrap();
            PumpkinConfig::load(dir.path()).unwrap();
            let first = fs::read(&path).unwrap();
            PumpkinConfig::load(dir.path()).unwrap();
            assert_eq!(fs::read(&path).unwrap(), first, "{source}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "{source}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_copy_has_the_mode_of_the_file_and_a_link_stays() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let real = tempfile::tempdir().unwrap();
        let target = real.path().join("real.toml");
        fs::write(&target, "white_list = true\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join(PumpkinConfig::get_path());
        symlink(&target, &link).unwrap();

        PumpkinConfig::load(dir.path()).unwrap();

        assert!(link.is_symlink());
        assert!(
            fs::read_to_string(&target)
                .unwrap()
                .contains("allow_nether")
        );
        for path in [&target, &dir.path().join("pumpkin.toml.orig")] {
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(fs::read_dir(real.path()).unwrap().count(), 1);
    }
}
