//! Mod config: a TOML config spec with the semantics of `NeoForge`'s `ModConfigSpec` and
//! `FancyModLoader`'s `ConfigTracker`.
//!
//! A mod builds a [`ConfigSpec`] with a [`ConfigSpecBuilder`] and registers it in its
//! [`NativeMod::init`](crate::NativeMod::init) with [`ModInit::register_config`]. The file is
//! `config/<modid>-<type>.toml`, next to the server, like the `NeoForge` file, so the client-side
//! and server-side files stay parallel.
//!
//! ```no_run
//! use ironpumpkin_mods::{ModInit, config::{ConfigSpec, ConfigType}};
//!
//! fn init(cx: &mut ModInit) {
//!     let mut builder = ConfigSpec::builder();
//!     builder.comment("General settings").push("general");
//!     builder.comment("Whether the mod is on").define("enabled", true);
//!     builder.define_in_range("damage", 10i64, 0, 100);
//!     builder.pop();
//!     let Ok(spec) = builder.build() else { return };
//!     if let Ok(config) = cx.register_config(ConfigType::Synced, spec) {
//!         // A synced config loads after `load_complete`: keep `config` and read it later.
//!         let _ = config;
//!     }
//! }
//! ```
//!
//! # Load, correction and reload
//!
//! The host reads the file and checks every value against its spec, as `ConfigTracker.loadConfig`
//! and `ModConfigSpec.correct` do: a missing value gets its default, a number out of its range is
//! clamped to the nearest bound (`ModConfigSpec.Range.correct`), and any other value that fails
//! its kind, allowed values or validator gets its default. A list keeps the elements that pass and
//! falls back to its default when none pass. Keys that the spec does not define are removed. A
//! file that is not valid TOML is recreated with the defaults. When the corrected file differs
//! from the file on disk, the host backs the old file up as `<name>-1.toml.bak` (five backups are
//! kept, like `ConfigTracker.backUpConfig`) and rewrites it with the comments of the spec.
//!
//! While the server runs, the host checks the files every `mod_config_reload_ticks` ticks
//! (`pumpkin.toml`, 100 by default, 0 turns it off) and reloads a file that changed. This replaces
//! the file watcher of `FancyModLoader` (`ConfigWatcher`). A reload calls
//! [`NativeMod::config_reloading`](crate::NativeMod::config_reloading). The host reads at most
//! 1 MiB of a file: a larger file fails to load.
//!
//! # When each type loads
//!
//! The order is that of `NeoForge` 26.3 on a dedicated server:
//!
//! 1. [`ConfigType::Startup`] loads in [`ModInit::register_config`], like
//!    `ConfigTracker.registerConfig`, so `init` reads it before it registers content.
//! 2. [`ConfigType::Local`] loads after the last `init` and before `common_setup`, as
//!    `CommonModLoader.begin` loads `LOCAL` after the registries and before
//!    `FMLCommonSetupEvent`. `common_setup` reads it.
//! 3. [`ConfigType::Synced`] loads after `load_complete` and before each server starts, as
//!    `ServerLifecycleHooks.handleServerAboutToStart` loads `SYNCED` for each server. The parity
//!    harness trace (`tools/parity-probe/captures/neoforge-26.4.1.5-beta/probe-trace.jsonl`)
//!    shows `FMLLoadCompleteEvent`, then `ModConfigEvent.Loading` of the synced config, then
//!    `ServerAboutToStartEvent`.
//!
//! [`NativeMod::config_loading`](crate::NativeMod::config_loading) runs for every config when it
//! loads: for a startup config, before `register_config` returns.
//!
//! # Unload
//!
//! When a server has stopped, the host unloads the [`ConfigType::Synced`] configs and calls
//! [`NativeMod::config_unloading`](crate::NativeMod::config_unloading) for each one, after
//! `ServerStoppedEvent`, as `ServerLifecycleHooks.handleServerStopped` does. [`ModConfig::get`]
//! then fails with [`ConfigError::NotLoaded`] until the next server loads the config. Startup and
//! local configs stay loaded.
//!
//! # Hooks
//!
//! The config hooks run one at a time, under one lock for every mod (`FancyModLoader` takes one
//! lock per mod), so a poll reload and a [`ModConfig::save`] on another thread never overlap. A
//! `save` from inside a hook of the same config writes the file and does not call the hook
//! again, so a reloading hook that saves does not recurse.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
    fs,
    io::{self, Read as _},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicU32, Ordering},
    },
    time::SystemTime,
};

use pumpkin_core::plugin::{
    BoxFuture, EventHandler,
    api::events::{
        EventPriority,
        server::{
            server_lifecycle::{ServerStoppedEvent, ServerStoppingEvent},
            server_tick_end::ServerTickEndEvent,
        },
    },
    startup::{self, SyncedConfigSource},
};
use toml::{Table, Value};
use tracing::{error, info, warn};

use crate::{ModInit, NativeMod, server::Server};

/// The type of a mod config: where it lives, when it loads and whether clients get it.
///
/// `FancyModLoader` also has `CLIENT`, which a dedicated server never loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigType {
    /// Loaded on each side and never synced, like `ModConfig.Type.LOCAL`. Loaded before
    /// `common_setup`.
    Local,
    /// Sent to every `NeoForge` client during configuration as `neoforge:config_file`, like
    /// `ModConfig.Type.SYNCED`. Loaded after `load_complete`.
    Synced,
    /// Loaded at registration, before the mod registers content, like `ModConfig.Type.STARTUP`.
    /// Never synced: a value that changes content must agree with the client by other means.
    Startup,
}

impl ConfigType {
    /// The suffix of the default file name, like `ModConfig.Type.extension`.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Synced => "synced",
            Self::Startup => "startup",
        }
    }
}

impl fmt::Display for ConfigType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.extension())
    }
}

/// Why a config operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// No value of the spec has this path.
    UnknownPath(String),
    /// The value fails its kind, range, allowed values or validator, or the caller asked for a
    /// different type.
    InvalidValue { path: String, reason: String },
    /// The spec is malformed: a path is empty or defined twice, a comment or flag dangles, a
    /// default fails its own validator, or a flag does not fit the config type.
    InvalidSpec(String),
    /// Another config already uses this file.
    Duplicate(String),
    /// The config has not loaded yet: a local config loads after the last `init`, a synced
    /// config after `load_complete`.
    NotLoaded(String),
    /// The file cannot be read or written.
    Io { path: PathBuf, reason: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPath(path) => write!(f, "the config has no value \"{path}\""),
            Self::InvalidValue { path, reason } => {
                write!(f, "invalid value for \"{path}\": {reason}")
            }
            Self::InvalidSpec(reason) => write!(f, "invalid config spec: {reason}"),
            Self::Duplicate(file) => write!(f, "the config file \"{file}\" is registered twice"),
            Self::NotLoaded(file) => write!(f, "the config file \"{file}\" has not loaded yet"),
            Self::Io { path, reason } => write!(f, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for ConfigError {}

/// A Rust type that a config value holds: `bool`, `i32`, `i64`, `f64`, `String`, a [`ConfigEnum`]
/// or a `Vec` of those.
///
/// An `f64` value also accepts an integer in the file. An integer value does not accept a float:
/// the float is replaced with the default.
pub trait TomlValue: Sized {
    #[doc(hidden)]
    fn from_toml(value: &Value) -> Option<Self>;
    #[doc(hidden)]
    fn into_toml(self) -> Value;
}

impl TomlValue for bool {
    /// Also accepts the strings `"true"` and `"false"` in any case, like the validator of
    /// `ModConfigSpec.Builder.define(String, boolean)`.
    fn from_toml(value: &Value) -> Option<Self> {
        match value {
            Value::Boolean(value) => Some(*value),
            Value::String(text) if text.eq_ignore_ascii_case("true") => Some(true),
            Value::String(text) if text.eq_ignore_ascii_case("false") => Some(false),
            _ => None,
        }
    }

    fn into_toml(self) -> Value {
        Value::Boolean(self)
    }
}

impl TomlValue for i64 {
    fn from_toml(value: &Value) -> Option<Self> {
        value.as_integer()
    }

    fn into_toml(self) -> Value {
        Value::Integer(self)
    }
}

impl TomlValue for i32 {
    fn from_toml(value: &Value) -> Option<Self> {
        value
            .as_integer()
            .and_then(|value| Self::try_from(value).ok())
    }

    fn into_toml(self) -> Value {
        Value::Integer(self.into())
    }
}

impl TomlValue for f64 {
    fn from_toml(value: &Value) -> Option<Self> {
        match value {
            Value::Float(value) => Some(*value),
            Value::Integer(value) => Some(*value as Self),
            _ => None,
        }
    }

    fn into_toml(self) -> Value {
        Value::Float(self)
    }
}

impl TomlValue for String {
    fn from_toml(value: &Value) -> Option<Self> {
        value.as_str().map(ToOwned::to_owned)
    }

    fn into_toml(self) -> Value {
        Value::String(self)
    }
}

impl<T: TomlValue> TomlValue for Vec<T> {
    fn from_toml(value: &Value) -> Option<Self> {
        value.as_array()?.iter().map(T::from_toml).collect()
    }

    fn into_toml(self) -> Value {
        Value::Array(self.into_iter().map(TomlValue::into_toml).collect())
    }
}

/// A Rust enum that a config value holds by variant name, like an `EnumValue` of `NeoForge`.
/// The file accepts a name in any case (`EnumGetMethod.NAME_IGNORECASE`).
pub trait ConfigEnum: Copy + PartialEq + Send + Sync + 'static {
    /// Every variant, in the order of the "Allowed Values" comment.
    const VARIANTS: &'static [Self];
    /// The name of the variant in the file.
    fn name(self) -> &'static str;
}

impl<E: ConfigEnum> TomlValue for E {
    fn from_toml(value: &Value) -> Option<Self> {
        let name = value.as_str()?;
        E::VARIANTS
            .iter()
            .copied()
            .find(|variant| variant.name().eq_ignore_ascii_case(name))
    }

    fn into_toml(self) -> Value {
        Value::String(self.name().to_owned())
    }
}

/// A number type with a range: `i32`, `i64` or `f64`.
pub trait RangeBound: TomlValue + Copy + PartialOrd + Send + Sync + 'static {
    /// The `Range:` comment line, like `ModConfigSpec.Range.toString`.
    #[doc(hidden)]
    fn range_comment(min: Self, max: Self) -> String {
        format!("{} ~ {}", min.into_toml(), max.into_toml())
    }
}

impl RangeBound for i64 {}
impl RangeBound for f64 {}

impl RangeBound for i32 {
    fn range_comment(min: Self, max: Self) -> String {
        if max == Self::MAX {
            format!("> {min}")
        } else if min == Self::MIN {
            format!("< {max}")
        } else {
            format!("{min} ~ {max}")
        }
    }
}

/// When a changed value takes effect, like `ModConfigSpec.RestartType`. Set it with
/// [`ConfigSpecBuilder::world_restart`] or [`ConfigSpecBuilder::game_restart`] and read it with
/// [`ValueSpec::restart_type`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartType {
    /// A changed value applies at once.
    None,
    /// A changed value applies after the server stops.
    World,
    /// A changed value applies after the process restarts. A synced config cannot have one.
    Game,
}

/// `Range.correct` compares `doubleValue()`, so a number that the type cannot hold, such as a
/// TOML integer above `i32::MAX`, still clamps to the nearest bound. A value that is not a number,
/// or a number inside the range, has no clamp.
fn clamp_raw<T: RangeBound>(value: &Value, range: Range<T>) -> Option<Value> {
    let number = |value: &Value| match value {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(n) => Some(*n),
        _ => None,
    };
    let n = number(value)?;
    if n < number(&range.min.into_toml())? {
        Some(range.min.into_toml())
    } else if n > number(&range.max.into_toml())? {
        Some(range.max.into_toml())
    } else {
        None
    }
}

/// A range of numbers, like `ModConfigSpec.Range`. [`ConfigSpecBuilder::define_in_range`] uses it.
#[derive(Debug, Clone, Copy)]
pub struct Range<T> {
    min: T,
    max: T,
}

impl<T: RangeBound> Range<T> {
    /// `Range.of`. Returns `None` when `min` is greater than `max`, where `Range` throws.
    #[must_use]
    pub fn new(min: T, max: T) -> Option<Self> {
        (min <= max).then_some(Self { min, max })
    }

    /// `getMin`.
    #[must_use]
    pub const fn min(&self) -> T {
        self.min
    }

    /// `getMax`.
    #[must_use]
    pub const fn max(&self) -> T {
        self.max
    }

    /// `test`: whether `value` is in the range, bounds included.
    #[must_use]
    pub fn test(&self, value: T) -> bool {
        self.min <= value && value <= self.max
    }

    /// `correct`: `value` clamped to the nearest bound.
    #[must_use]
    pub fn correct(&self, value: T) -> T {
        if value < self.min {
            self.min
        } else if value > self.max {
            self.max
        } else {
            value
        }
    }
}

impl<T: RangeBound> fmt::Display for Range<T> {
    /// The text of the `Range:` comment line (`1 ~ 5`, `> 1`, `< 5`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&T::range_comment(self.min, self.max))
    }
}

type Test = Box<dyn Fn(&Value) -> bool + Send + Sync>;
type Correct = Box<dyn Fn(&Value) -> Value + Send + Sync>;

/// One value of a spec, like `ModConfigSpec.ValueSpec`. Get it with [`ConfigSpec::value_spec`].
///
/// `getRange` and `getClazz` have no counterpart: the kind and the range of a value are inside
/// [`Self::test`] and [`Self::correct`].
pub struct ValueSpec {
    path: Vec<String>,
    key: String,
    comment: Vec<String>,
    translation: Option<String>,
    restart: RestartType,
    default: Value,
    test: Test,
    /// Called for a present value that fails `test`.
    correct: Correct,
}

impl ValueSpec {
    /// The path of the value, sections and key joined with `.`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.key
    }

    /// `getComment`: the comment lines joined with a line break, or `None` without a comment.
    #[must_use]
    pub fn comment(&self) -> Option<String> {
        (!self.comment.is_empty()).then(|| self.comment.join("\n"))
    }

    /// `getTranslationKey`.
    #[must_use]
    pub fn translation_key(&self) -> Option<&str> {
        self.translation.as_deref()
    }

    /// `restartType`.
    #[must_use]
    pub const fn restart_type(&self) -> RestartType {
        self.restart
    }

    /// `getDefault`.
    #[must_use]
    pub const fn default_value(&self) -> &Value {
        &self.default
    }

    /// `test`: whether `value` passes the kind, range, allowed values and validator.
    #[must_use]
    pub fn test(&self, value: &Value) -> bool {
        (self.test)(value)
    }

    /// `correct`: the value that replaces `value` when [`Self::test`] fails.
    #[must_use]
    pub fn correct(&self, value: &Value) -> Value {
        (self.correct)(value)
    }
}

/// A section of a spec, or the root.
#[derive(Default)]
struct Section {
    comment: Vec<String>,
    translation: Option<String>,
    entries: Vec<(String, Entry)>,
}

enum Entry {
    Value(usize),
    Section(Section),
}

impl Section {
    fn entry(&self, key: &str) -> Option<&Entry> {
        self.entries
            .iter()
            .find_map(|(name, entry)| (name == key).then_some(entry))
    }

    fn entry_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries
            .iter_mut()
            .find_map(|(name, entry)| (name == key).then_some(entry))
    }

    /// The section at `path`, created if missing, or `None` when a value holds a segment.
    fn section_mut(&mut self, path: &[String]) -> Option<&mut Self> {
        let Some((first, rest)) = path.split_first() else {
            return Some(self);
        };
        if self.entry(first).is_none() {
            self.entries
                .push((first.clone(), Entry::Section(Self::default())));
        }
        match self.entry_mut(first) {
            Some(Entry::Section(section)) => section.section_mut(rest),
            _ => None,
        }
    }
}

/// A built config spec, like `ModConfigSpec`. Register it with [`ModInit::register_config`].
pub struct ConfigSpec {
    values: Vec<ValueSpec>,
    root: Section,
}

impl ConfigSpec {
    #[must_use]
    pub fn builder() -> ConfigSpecBuilder {
        ConfigSpecBuilder::default()
    }

    /// `ModConfigSpec.Builder.configure`: runs `define` on a new builder and builds the spec. The
    /// result of `define` comes back with the spec.
    ///
    /// # Errors
    ///
    /// The error of [`ConfigSpecBuilder::build`].
    pub fn configure<T>(
        define: impl FnOnce(&mut ConfigSpecBuilder) -> T,
    ) -> Result<(T, Self), ConfigError> {
        let mut builder = Self::builder();
        let result = define(&mut builder);
        builder.build().map(|spec| (result, spec))
    }

    /// The [`ValueSpec`] at `path`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownPath`].
    pub fn value_spec(&self, path: &str) -> Result<&ValueSpec, ConfigError> {
        self.index(path).map(|index| &self.values[index])
    }

    fn index(&self, path: &str) -> Result<usize, ConfigError> {
        self.values
            .iter()
            .position(|value| value.key == path)
            .ok_or_else(|| ConfigError::UnknownPath(path.to_owned()))
    }

    fn defaults(&self) -> Vec<Value> {
        self.values
            .iter()
            .map(|value| value.default.clone())
            .collect()
    }

    /// The values of `table`, corrected like `ModConfigSpec.correct`.
    fn correct(&self, table: &Table) -> Vec<Value> {
        self.values
            .iter()
            .map(|spec| match lookup(table, &spec.path) {
                Some(value) if (spec.test)(value) => value.clone(),
                Some(value) => {
                    let corrected = (spec.correct)(value);
                    warn!(
                        "[ironpumpkin] the config value {} was corrected from {value} to {corrected}",
                        spec.key
                    );
                    corrected
                }
                None => spec.default.clone(),
            })
            .collect()
    }

    /// The file text of `values`, with the comments of the spec, in the layout of
    /// `NightConfig`'s `TomlWriter`: comment lines start with `#`, a section indents its body by
    /// one tab.
    fn write(&self, values: &[Value]) -> String {
        let mut out = String::new();
        write_section(&mut out, &self.root, &mut Vec::new(), &self.values, values);
        out
    }
}

fn lookup<'a>(table: &'a Table, path: &[String]) -> Option<&'a Value> {
    let (last, sections) = path.split_last()?;
    let mut table = table;
    for section in sections {
        table = table.get(section)?.as_table()?;
    }
    table.get(last)
}

fn write_comment(out: &mut String, indent: &str, comment: &[String]) {
    for line in comment {
        out.push_str(indent);
        out.push('#');
        out.push_str(line);
        out.push('\n');
    }
}

fn key(name: &str) -> String {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        name.to_owned()
    } else {
        Value::String(name.to_owned()).to_string()
    }
}

fn write_section(
    out: &mut String,
    section: &Section,
    path: &mut Vec<String>,
    specs: &[ValueSpec],
    values: &[Value],
) {
    let indent = "\t".repeat(path.len());
    for (name, entry) in &section.entries {
        if let Entry::Value(index) = entry {
            write_comment(out, &indent, &specs[*index].comment);
            let _ = writeln!(out, "{indent}{} = {}", key(name), values[*index]);
        }
    }
    for (name, entry) in &section.entries {
        if let Entry::Section(child) = entry {
            if !out.is_empty() {
                out.push('\n');
            }
            path.push(key(name));
            write_comment(out, &indent, &child.comment);
            let _ = writeln!(out, "{indent}[{}]", path.join("."));
            write_section(out, child, path, specs, values);
            path.pop();
        }
    }
}

/// The pending comment and flags of the next value or section, like `BuilderContext`.
#[derive(Default)]
struct Pending {
    comment: Vec<String>,
    translation: Option<String>,
    restart: Option<RestartType>,
}

/// Builds a [`ConfigSpec`], like `ModConfigSpec.Builder`.
///
/// `comment`, `translation`, `world_restart` and `game_restart` apply to the next value, and a
/// comment or translation before `push` applies to the section. A path splits on `.`, and the
/// sections of the current `push` prefix it. The first error is kept and returned by `build`.
#[derive(Default)]
pub struct ConfigSpecBuilder {
    values: Vec<ValueSpec>,
    root: Section,
    current: Vec<String>,
    pending: Pending,
    error: Option<ConfigError>,
}

fn split(path: &str) -> Vec<String> {
    path.split('.').map(ToOwned::to_owned).collect()
}

impl ConfigSpecBuilder {
    /// Adds a comment for the next value or section. Each line of the comment is written as
    /// `#<line>`.
    pub fn comment(&mut self, comment: impl Into<String>) -> &mut Self {
        let comment = comment.into();
        self.pending
            .comment
            .extend(comment.split('\n').map(|line| line.replace('\r', "")));
        self
    }

    /// Sets the translation key of the next value or section, for config screens.
    pub fn translation(&mut self, key: impl Into<String>) -> &mut Self {
        self.pending.translation = Some(key.into());
        self
    }

    /// The next value keeps the value it loaded with until its server stops, like
    /// `RestartType.WORLD`. The next server of the process reads the value of the file when it
    /// first gets it.
    pub const fn world_restart(&mut self) -> &mut Self {
        self.pending.restart = Some(RestartType::World);
        self
    }

    /// The next value keeps the value it loaded with until the server restarts. Not allowed in
    /// a synced config.
    pub const fn game_restart(&mut self) -> &mut Self {
        self.pending.restart = Some(RestartType::Game);
        self
    }

    /// Opens the section `path` (split on `.`) inside the current one.
    pub fn push(&mut self, path: &str) -> &mut Self {
        let path = split(path);
        if path.iter().any(String::is_empty) {
            self.fail(format!(
                "the section \"{}\" has an empty key",
                path.join(".")
            ));
            return self;
        }
        self.current.extend(path);
        let pending = std::mem::take(&mut self.pending);
        if pending.restart.is_some() {
            self.fail(format!(
                "a restart flag is set before the section \"{}\"",
                self.current.join(".")
            ));
        }
        let current = self.current.clone();
        match self.root.section_mut(&current) {
            Some(section) => {
                if !pending.comment.is_empty() {
                    section.comment = pending.comment;
                }
                if pending.translation.is_some() {
                    section.translation = pending.translation;
                }
            }
            None => self.fail(format!(
                "the section \"{}\" is also a value",
                current.join(".")
            )),
        }
        self
    }

    /// Closes the innermost section.
    pub fn pop(&mut self) -> &mut Self {
        if self.current.pop().is_none() {
            self.fail("pop without an open section".to_owned());
        }
        self
    }

    /// Defines a value of type `T` with its default. A value of another type is replaced with
    /// the default.
    pub fn define<T: TomlValue + 'static>(&mut self, path: &str, default: T) -> &mut Self {
        self.define_validated(path, default, |_: &T| true)
    }

    /// Defines a value that must also pass `validator`.
    pub fn define_validated<T: TomlValue + 'static>(
        &mut self,
        path: &str,
        default: T,
        validator: impl Fn(&T) -> bool + Send + Sync + 'static,
    ) -> &mut Self {
        let default = default.into_toml();
        let correct_to = default.clone();
        self.add(
            path,
            default,
            Box::new(move |value| T::from_toml(value).is_some_and(|value| validator(&value))),
            Box::new(move |_| correct_to.clone()),
        )
    }

    /// Defines a number in `min..=max`, with the comment lines `Default:` and `Range:` after
    /// the comment of the value. A number out of range is clamped to the nearest bound.
    pub fn define_in_range<T: RangeBound>(
        &mut self,
        path: &str,
        default: T,
        min: T,
        max: T,
    ) -> &mut Self {
        let Some(range) = Range::new(min, max) else {
            self.fail(format!("the range of \"{path}\" has min > max"));
            return self;
        };
        self.comment(format!(" Default: {}", default.into_toml()));
        self.comment(format!(" Range: {range}"));
        let fallback = default.into_toml();
        self.add(
            path,
            default.into_toml(),
            Box::new(move |value| T::from_toml(value).is_some_and(|v| range.test(v))),
            Box::new(move |value| {
                T::from_toml(value).map_or_else(
                    || clamp_raw(value, range).unwrap_or_else(|| fallback.clone()),
                    |v| range.correct(v).into_toml(),
                )
            }),
        )
    }

    /// `defineInList`: defines a value that must be one of `acceptable`. A value that is not in
    /// the list is replaced with the default, which must be in the list.
    pub fn define_in_list<T: TomlValue + PartialEq + Send + Sync + 'static>(
        &mut self,
        path: &str,
        default: T,
        acceptable: impl IntoIterator<Item = T>,
    ) -> &mut Self {
        let acceptable: Vec<T> = acceptable.into_iter().collect();
        self.define_validated(path, default, move |value| acceptable.contains(value))
    }

    /// Defines an enum value, with the comment line `Allowed Values:` after the comment of the
    /// value.
    pub fn define_enum<E: ConfigEnum>(&mut self, path: &str, default: E) -> &mut Self {
        let names: Vec<&str> = E::VARIANTS.iter().map(|variant| variant.name()).collect();
        self.comment(format!("Allowed Values: {}", names.join(", ")));
        self.define(path, default)
    }

    /// Defines a list whose elements must pass `element`. Elements that fail are removed, and a
    /// list with no element left, or a value that is not a list, gets the default. An empty list
    /// in the file is kept.
    pub fn define_list<T: TomlValue + 'static>(
        &mut self,
        path: &str,
        default: Vec<T>,
        element: impl Fn(&T) -> bool + Send + Sync + 'static,
    ) -> &mut Self {
        let element =
            Arc::new(move |value: &Value| T::from_toml(value).is_some_and(|v| element(&v)));
        let test_element = element.clone();
        let default = default.into_toml();
        let fallback = default.clone();
        self.add(
            path,
            default,
            Box::new(move |value| {
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(|item| test_element(item)))
            }),
            Box::new(move |value| {
                let kept: Vec<Value> = value
                    .as_array()
                    .map(|items| items.iter().filter(|item| element(item)).cloned().collect())
                    .unwrap_or_default();
                if kept.is_empty() {
                    fallback.clone()
                } else {
                    Value::Array(kept)
                }
            }),
        )
    }

    /// `defineListAllowEmpty`. The correction of a file is the one of [`Self::define_list`]: a
    /// list from the file that is empty stays empty, a missing key gets the default, and a list
    /// with no valid element left gets the default. The `NeoForge` size range, which the two
    /// methods set differently, only limits the edits of the config screen.
    pub fn define_list_allow_empty<T: TomlValue + 'static>(
        &mut self,
        path: &str,
        default: Vec<T>,
        element: impl Fn(&T) -> bool + Send + Sync + 'static,
    ) -> &mut Self {
        self.define_list(path, default, element)
    }

    fn fail(&mut self, reason: String) {
        self.error.get_or_insert(ConfigError::InvalidSpec(reason));
    }

    fn add(&mut self, path: &str, default: Value, test: Test, correct: Correct) -> &mut Self {
        let pending = std::mem::take(&mut self.pending);
        let mut full = self.current.clone();
        full.extend(split(path));
        let key = full.join(".");
        if full.iter().any(String::is_empty) {
            self.fail(format!("the value \"{key}\" has an empty key"));
            return self;
        }
        if !test(&default) {
            self.fail(format!(
                "the validator of \"{key}\" does not accept its own default {default}"
            ));
            return self;
        }
        let index = self.values.len();
        let (name, sections) = full.split_last().map_or_else(
            || (String::new(), &[][..]),
            |(name, sections)| (name.clone(), sections),
        );
        match self.root.section_mut(sections) {
            Some(section) if section.entry(&name).is_none() => {
                section.entries.push((name, Entry::Value(index)));
            }
            _ => {
                self.fail(format!("the path \"{key}\" is defined twice"));
                return self;
            }
        }
        self.values.push(ValueSpec {
            path: full,
            key,
            comment: pending.comment,
            translation: pending.translation,
            restart: pending.restart.unwrap_or(RestartType::None),
            default,
            test,
            correct,
        });
        self
    }

    /// Builds the spec.
    ///
    /// # Errors
    ///
    /// [`ConfigError::InvalidSpec`] for the first malformed definition, or a comment, translation
    /// or restart flag that no value or section took.
    pub fn build(&mut self) -> Result<ConfigSpec, ConfigError> {
        let pending = std::mem::take(&mut self.pending);
        if !pending.comment.is_empty() || pending.translation.is_some() || pending.restart.is_some()
        {
            self.fail(
                "a comment, translation or restart flag is set after the last value".to_owned(),
            );
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        Ok(ConfigSpec {
            values: std::mem::take(&mut self.values),
            root: std::mem::take(&mut self.root),
        })
    }
}

impl ConfigSpec {
    /// The translation key of the value or section at `path`, for config screens.
    #[must_use]
    pub fn translation(&self, path: &str) -> Option<&str> {
        if let Ok(index) = self.index(path) {
            return self.values[index].translation.as_deref();
        }
        let mut section = &self.root;
        for key in path.split('.') {
            match section.entry(key)? {
                Entry::Section(child) => section = child,
                Entry::Value(_) => return None,
            }
        }
        section.translation.as_deref()
    }
}

/// The size and modification time of a file, to see an edit without reading the file.
type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// The largest config file the host reads, in bytes.
const MAX_FILE_SIZE: usize = 1 << 20;

#[derive(Default)]
struct State {
    /// `None` until the config loads.
    values: Option<Vec<Value>>,
    /// What `get` returns for a value with a restart flag: the value it loaded with, or `None`
    /// for a World value whose server stopped until the next `get`.
    pinned: Vec<Option<Value>>,
    /// The file as the host last read or wrote it, which is also the synced body.
    text: String,
}

/// A registered config of a mod with its loaded values, like `ModConfig` and its
/// `ModConfigSpec.ConfigValue`s.
pub struct ModConfig {
    mod_id: &'static str,
    config_type: ConfigType,
    file_name: String,
    path: PathBuf,
    spec: ConfigSpec,
    /// Held only to read or swap the values, never across file I/O: the `SyncConfig` task reads
    /// the text from a Tokio worker.
    state: RwLock<State>,
    /// Serialises the reads and writes of the file. It holds the stamp taken before the host last
    /// read or wrote the file, so an edit during that I/O shows at the next poll.
    disk: Mutex<Stamp>,
    owner: Option<&'static dyn NativeMod>,
}

impl fmt::Debug for ModConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModConfig")
            .field("mod_id", &self.mod_id)
            .field("config_type", &self.config_type)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl ModConfig {
    #[must_use]
    pub const fn mod_id(&self) -> &'static str {
        self.mod_id
    }

    #[must_use]
    pub const fn config_type(&self) -> ConfigType {
        self.config_type
    }

    /// The file name inside the `config/` folder, also the name a client gets for a synced
    /// config.
    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// The path of the file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn spec(&self) -> &ConfigSpec {
        &self.spec
    }

    fn read_state(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_state(&self) -> RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_disk(&self) -> MutexGuard<'_, Stamp> {
        self.disk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn convert<T: TomlValue>(&self, index: usize, value: &Value) -> Result<T, ConfigError> {
        T::from_toml(value).ok_or_else(|| ConfigError::InvalidValue {
            path: self.spec.values[index].key.clone(),
            reason: format!("{value} is not of the requested type"),
        })
    }

    /// The current value at `path` (sections and key joined with `.`). A value with a restart
    /// flag keeps the value it loaded with, like the cached `get` of `NeoForge`: a
    /// [`world_restart`](ConfigSpecBuilder::world_restart) value until its server stops, a
    /// [`game_restart`](ConfigSpecBuilder::game_restart) value until the process exits.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownPath`], [`ConfigError::NotLoaded`], or
    /// [`ConfigError::InvalidValue`] when `T` is not the type of the value.
    pub fn get<T: TomlValue>(&self, path: &str) -> Result<T, ConfigError> {
        let index = self.spec.index(path)?;
        let state = self.read_state();
        let values = state
            .values
            .as_ref()
            .ok_or_else(|| ConfigError::NotLoaded(self.file_name.clone()))?;
        if state.pinned[index].is_some() || self.spec.values[index].restart == RestartType::None {
            return self.convert(
                index,
                state.pinned[index].as_ref().unwrap_or(&values[index]),
            );
        }
        drop(state);
        // A World value after its server stopped: the first `get` caches it again, as
        // `ConfigValue.get` fills the cache that `resetCaches(WORLD)` cleared.
        let mut state = self.write_state();
        let State { values, pinned, .. } = &mut *state;
        let values = values
            .as_ref()
            .ok_or_else(|| ConfigError::NotLoaded(self.file_name.clone()))?;
        let value = pinned[index].get_or_insert_with(|| values[index].clone());
        self.convert(index, value)
    }

    /// Clears the cached World values, as `NeoForgeMod.serverStopping` calls
    /// `resetCaches(RestartType.WORLD)` on every config.
    fn reset_world(&self) {
        let mut state = self.write_state();
        for (spec, pinned) in self.spec.values.iter().zip(&mut state.pinned) {
            if spec.restart == RestartType::World {
                *pinned = None;
            }
        }
    }

    /// Drops the values, as `ConfigTracker.unloadConfig` does: `get` fails with
    /// [`ConfigError::NotLoaded`] until the config loads again.
    fn unload(&self) {
        let mut state = self.write_state();
        state.values = None;
        state.pinned.clear();
        state.text.clear();
    }

    /// The default value at `path`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownPath`], or [`ConfigError::InvalidValue`] when `T` is not the type of
    /// the value.
    pub fn get_default<T: TomlValue>(&self, path: &str) -> Result<T, ConfigError> {
        let index = self.spec.index(path)?;
        self.convert(index, &self.spec.values[index].default)
    }

    /// Changes the value at `path` in memory. [`Self::save`] writes it to the file. A value with
    /// a restart flag changes in the file, and `get` returns it after the restart.
    ///
    /// # Errors
    ///
    /// [`ConfigError::UnknownPath`], [`ConfigError::NotLoaded`], or
    /// [`ConfigError::InvalidValue`] when the value fails its kind, range, allowed values or
    /// validator.
    pub fn set<T: TomlValue>(&self, path: &str, value: T) -> Result<(), ConfigError> {
        let index = self.spec.index(path)?;
        let spec = &self.spec.values[index];
        let value = value.into_toml();
        if !(spec.test)(&value) {
            return Err(ConfigError::InvalidValue {
                path: spec.key.clone(),
                reason: format!("{value} fails the spec of the value"),
            });
        }
        let mut state = self.write_state();
        let values = state
            .values
            .as_mut()
            .ok_or_else(|| ConfigError::NotLoaded(self.file_name.clone()))?;
        values[index] = value;
        Ok(())
    }

    /// Writes the values to the file with the comments of the spec, then calls
    /// [`NativeMod::config_reloading`] of the mod, like `ModConfigSpec.save`.
    ///
    /// A `save` from inside a hook of this same config writes the file but does not call the hook
    /// again, so a reloading hook that saves does not recurse (see the [module](crate::config)).
    ///
    /// # Errors
    ///
    /// [`ConfigError::NotLoaded`] or [`ConfigError::Io`].
    pub fn save(&self) -> Result<(), ConfigError> {
        let mut disk = self.lock_disk();
        let text = {
            let state = self.read_state();
            let values = state
                .values
                .as_ref()
                .ok_or_else(|| ConfigError::NotLoaded(self.file_name.clone()))?;
            self.spec.write(values)
        };
        let before = stamp(&self.path);
        // A file that the host did not read or write may have no copy.
        if let Some(bytes) = self.read_file()?
            && bytes != self.read_state().text.as_bytes()
        {
            self.back_up().map_err(|error| self.io_error(&error))?;
        }
        self.write_file(&text)?;
        *disk = before;
        self.write_state().text = text;
        drop(disk);
        self.fire(|owner, config| owner.config_reloading(config));
        Ok(())
    }

    fn io_error(&self, error: &io::Error) -> ConfigError {
        ConfigError::Io {
            path: self.path.clone(),
            reason: error.to_string(),
        }
    }

    /// Writes `text` through a temporary file, like `WritingMode.REPLACE_ATOMIC`.
    fn write_file(&self, text: &str) -> Result<(), ConfigError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| self.io_error(&error))?;
        }
        let mut temporary = self.path.clone().into_os_string();
        temporary.push(".tmp");
        fs::write(&temporary, text)
            .and_then(|()| fs::rename(&temporary, &self.path))
            .map_err(|error| self.io_error(&error))
    }

    /// The bytes of the file, or `None` when it does not exist.
    fn read_file(&self) -> Result<Option<Vec<u8>>, ConfigError> {
        let file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(self.io_error(&error)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_FILE_SIZE as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| self.io_error(&error))?;
        if bytes.len() > MAX_FILE_SIZE {
            return Err(ConfigError::Io {
                path: self.path.clone(),
                reason: format!("the file is larger than {MAX_FILE_SIZE} bytes"),
            });
        }
        Ok(Some(bytes))
    }

    /// Copies the file to `<stem>-1.<ext>.bak` and shifts older backups up to five, like
    /// `ConfigTracker.backUpConfig`. The new copy is complete under a temporary name before the
    /// older ones move, and the oldest one goes last, so a failure loses no copy.
    fn back_up(&self) -> io::Result<()> {
        const BACKUPS: u32 = 5;
        let (Some(parent), Some(stem)) = (self.path.parent(), self.path.file_stem()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let stem = stem.to_string_lossy();
        let extension = self.path.extension().map_or_else(String::new, |extension| {
            extension.to_string_lossy().into_owned()
        });
        let backup = |n: u32| parent.join(format!("{stem}-{n}.{extension}.bak"));
        let mut temporary = backup(1).into_os_string();
        temporary.push(".tmp");
        // A copy that a crash left.
        let _ = fs::remove_file(&temporary);
        // Not `fs::copy`: the sync needs a write handle on Windows.
        let copied = fs::File::open(&self.path).and_then(|mut from| {
            let mut to = fs::File::create(&temporary)?;
            to.set_permissions(from.metadata()?.permissions())?;
            io::copy(&mut from, &mut to)?;
            to.sync_all()
        });
        if let Err(error) = copied {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        // Only up to the first free number: a shift that stops half way costs the next try no copy.
        let free = (1..=BACKUPS)
            .find(|n| !backup(*n).exists())
            .unwrap_or(BACKUPS + 1);
        for n in (1..free).rev() {
            fs::rename(backup(n), backup(n + 1))?;
        }
        fs::rename(&temporary, backup(1))?;
        let _ = fs::remove_file(backup(BACKUPS + 1));
        Ok(())
    }

    /// The corrected values of the file bytes and the text the file must hold, like
    /// `ConfigTracker.loadConfig`. A missing file, or one that is not UTF-8 TOML, gets the
    /// defaults.
    fn corrected(&self, on_disk: Option<&[u8]>) -> (Vec<Value>, String) {
        let parsed = on_disk.map(|bytes| {
            str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.parse::<Table>().ok())
        });
        let values = match parsed {
            Some(Some(table)) => self.spec.correct(&table),
            Some(None) => {
                warn!(
                    "[ironpumpkin] the config file {} is not valid TOML; recreating it",
                    self.path.display()
                );
                self.spec.defaults()
            }
            None => self.spec.defaults(),
        };
        let text = self.spec.write(&values);
        (values, text)
    }

    /// Writes `text` when the file does not hold it, after a backup of the old file. Without the
    /// backup, the file stays as it is.
    fn rewrite(&self, on_disk: Option<&[u8]>, text: &str) -> Result<(), ConfigError> {
        match on_disk {
            Some(bytes) if bytes == text.as_bytes() => Ok(()),
            Some(_) => {
                if let Err(error) = self.back_up() {
                    error!(
                        "[ironpumpkin] cannot back up the config file {}: {error}; it stays as \
                         it is, and the corrected values apply in memory only",
                        self.path.display()
                    );
                    return Ok(());
                }
                warn!(
                    "[ironpumpkin] the config file {} is not correct; correcting it",
                    self.path.display()
                );
                self.write_file(text)
            }
            None => self.write_file(text),
        }
    }

    fn apply(&self, values: Vec<Value>, text: String) {
        let mut state = self.write_state();
        if state.values.is_none() {
            state.pinned = self
                .spec
                .values
                .iter()
                .zip(&values)
                .map(|(spec, value)| (spec.restart != RestartType::None).then(|| value.clone()))
                .collect();
        }
        state.values = Some(values);
        state.text = text;
    }

    /// Reads the file, corrects it and rewrites it when it differs, like
    /// `ConfigTracker.loadConfig`.
    fn load(&self) -> Result<(), ConfigError> {
        let mut disk = self.lock_disk();
        let before = stamp(&self.path);
        let on_disk = self.read_file()?;
        let (values, text) = self.corrected(on_disk.as_deref());
        self.rewrite(on_disk.as_deref(), &text)?;
        *disk = before;
        // Swap the values under the disk lock, so a `save` never writes values older than the file.
        self.apply(values, text);
        drop(disk);
        Ok(())
    }

    /// Reloads the file if it changed on disk since the host last read or wrote it. Returns
    /// whether it reloaded.
    ///
    /// When the host cannot rewrite a corrected file, as on a read-only mount, the corrected
    /// values apply and the host tries again only after the next edit of the file.
    fn reload_if_changed(&self) -> Result<bool, ConfigError> {
        let mut disk = self.lock_disk();
        let before = stamp(&self.path);
        if *disk == before || self.read_state().values.is_none() {
            return Ok(false);
        }
        *disk = before;
        let on_disk = self.read_file()?;
        let unchanged = {
            let state = self.read_state();
            on_disk.as_deref() == Some(state.text.as_bytes())
        };
        if unchanged {
            return Ok(false);
        }
        info!(
            "[ironpumpkin] the config file {} changed; reloading it",
            self.path.display()
        );
        let (values, text) = self.corrected(on_disk.as_deref());
        if let Err(error) = self.rewrite(on_disk.as_deref(), &text) {
            error!(
                "[ironpumpkin] cannot correct the config file: {error}; the corrected values \
                 apply until the file changes again"
            );
        }
        self.apply(values, text);
        drop(disk);
        Ok(true)
    }

    /// Calls `hook` on the mod that registered this config. The hooks of every config run one at
    /// a time; a hook of this config that runs on this thread already makes this a no-op.
    fn fire(&self, hook: impl FnOnce(&dyn NativeMod, &Self)) {
        let Some(owner) = self.owner else {
            return;
        };
        let address = std::ptr::from_ref(self).addr();
        let (nested, outermost) =
            FIRING.with_borrow(|firing| (firing.contains(&address), firing.is_empty()));
        if nested {
            return;
        }
        // A hook that saves another config already holds the lock on this thread.
        let _serial = outermost.then(|| HOOKS.lock().unwrap_or_else(PoisonError::into_inner));
        FIRING.with_borrow_mut(|firing| firing.push(address));
        let _firing = Firing;
        hook(owner, self);
    }
}

/// Serialises the config hooks of every mod, like the lock of `ModConfig` in `FancyModLoader`:
/// a poll reload and a `save` on another thread never run a hook at the same time.
static HOOKS: Mutex<()> = Mutex::new(());

thread_local! {
    /// The configs, by address, whose hook runs on this thread.
    static FIRING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Removes the innermost entry of [`FIRING`] when the hook returns or panics.
struct Firing;

impl Drop for Firing {
    fn drop(&mut self) {
        FIRING.with_borrow_mut(|firing| {
            firing.pop();
        });
    }
}

impl SyncedConfigSource for ModConfig {
    fn file_name(&self) -> &str {
        &self.file_name
    }

    fn contents(&self) -> Box<[u8]> {
        self.read_state().text.as_bytes().into()
    }
}

/// The files of every registered config, so that two configs never share one.
static FILES: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Every registered config, in registration order.
static REGISTERED: Mutex<Vec<Arc<ModConfig>>> = Mutex::new(Vec::new());

fn registered() -> MutexGuard<'static, Vec<Arc<ModConfig>>> {
    REGISTERED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The configs of every mod, like FML `ModConfigs`, which reads the `ConfigTracker`.
pub struct ModConfigs;

impl ModConfigs {
    /// `getModConfigs`: the configs that `mod_id` registered, in registration order.
    #[must_use]
    pub fn get_mod_configs(mod_id: &str) -> Vec<Arc<ModConfig>> {
        registered()
            .iter()
            .filter(|config| config.mod_id == mod_id)
            .cloned()
            .collect()
    }

    /// `getConfigFileNames`: the file names of the configs of `mod_id` with `config_type`.
    #[must_use]
    pub fn get_config_file_names(mod_id: &str, config_type: ConfigType) -> Vec<String> {
        registered()
            .iter()
            .filter(|config| config.mod_id == mod_id && config.config_type == config_type)
            .map(|config| config.file_name.clone())
            .collect()
    }

    /// `getConfigSet`: the configs of every mod with `config_type`.
    #[must_use]
    pub fn get_config_set(config_type: ConfigType) -> Vec<Arc<ModConfig>> {
        registered()
            .iter()
            .filter(|config| config.config_type == config_type)
            .cloned()
            .collect()
    }

    /// `getFileMap`: every config by its file name.
    #[must_use]
    pub fn get_file_map() -> BTreeMap<String, Arc<ModConfig>> {
        registered()
            .iter()
            .map(|config| (config.file_name.clone(), config.clone()))
            .collect()
    }
}

fn files() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn check_file_name(file_name: &str) -> Result<(), ConfigError> {
    let relative = Path::new(file_name)
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    if file_name.is_empty() || !relative {
        return Err(ConfigError::InvalidSpec(format!(
            "the config file name \"{file_name}\" is not a relative path inside config/"
        )));
    }
    Ok(())
}

impl ModInit {
    /// Registers a config of this mod with the file `config/<modid>-<type>.toml`, like
    /// `ModContainer.registerConfig`. See the [module](crate::config) for when it loads.
    ///
    /// Keep the returned handle to read the values later.
    ///
    /// # Errors
    ///
    /// [`ConfigError::Duplicate`] when another config uses the file, [`ConfigError::InvalidSpec`]
    /// when a value with `game_restart` is in a synced config, and for a startup config the
    /// [`ConfigError::Io`] of its load.
    pub fn register_config(
        &mut self,
        config_type: ConfigType,
        spec: ConfigSpec,
    ) -> Result<Arc<ModConfig>, ConfigError> {
        let file_name = format!("{}-{}.toml", self.id, config_type.extension());
        self.register_config_with_file_name(config_type, spec, file_name)
    }

    /// Registers a config with a file name of its own, which may name a folder inside
    /// `config/` (`examplemod/server.toml`). For a synced config, the client applies only a file
    /// name that its own copy of the mod registers.
    ///
    /// # Errors
    ///
    /// See [`Self::register_config`], and [`ConfigError::InvalidSpec`] when the file name is not a
    /// relative path.
    pub fn register_config_with_file_name(
        &mut self,
        config_type: ConfigType,
        spec: ConfigSpec,
        file_name: impl Into<String>,
    ) -> Result<Arc<ModConfig>, ConfigError> {
        let file_name = file_name.into();
        check_file_name(&file_name)?;
        if config_type == ConfigType::Synced
            && let Some(value) = spec
                .values
                .iter()
                .find(|value| value.restart == RestartType::Game)
        {
            return Err(ConfigError::InvalidSpec(format!(
                "the value \"{}\" needs a game restart, which a synced config cannot have",
                value.key
            )));
        }
        let path = self.config_dir.join(&file_name);
        if !files().insert(path.clone()) {
            return Err(ConfigError::Duplicate(file_name));
        }
        let config = Arc::new(ModConfig {
            mod_id: self.id,
            config_type,
            file_name,
            path,
            spec,
            state: RwLock::new(State::default()),
            disk: Mutex::new(None),
            owner: self.owner,
        });
        if config_type == ConfigType::Startup {
            if let Err(error) = config.load() {
                files().remove(&config.path);
                return Err(error);
            }
            // `ConfigTracker.registerConfig` loads a startup config and posts its loading event
            // before it returns.
            config.fire(|owner, config| owner.config_loading(config));
        }
        registered().push(config.clone());
        self.configs.push(config.clone());
        Ok(config)
    }
}

/// Polls the config files every `interval` server ticks, in place of `ConfigWatcher`.
struct Poller {
    configs: Vec<Arc<ModConfig>>,
    interval: u32,
    ticks: AtomicU32,
}

impl Poller {
    /// The poller of `configs`, or `None` when the polling is off (`interval` 0) or there is no
    /// config.
    fn new(configs: Vec<Arc<ModConfig>>, interval: u32) -> Option<Self> {
        (interval > 0 && !configs.is_empty()).then(|| Self {
            configs,
            interval,
            ticks: AtomicU32::new(0),
        })
    }

    fn tick(&self) {
        let ticks = self.ticks.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if !ticks.is_multiple_of(self.interval) {
            return;
        }
        for config in &self.configs {
            match config.reload_if_changed() {
                Ok(true) => config.fire(|owner, config| owner.config_reloading(config)),
                Ok(false) => {}
                Err(error) => error!("[ironpumpkin] cannot reload a config: {error}"),
            }
        }
    }
}

impl EventHandler<ServerTickEndEvent> for Poller {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        self.tick();
        Box::pin(async {})
    }
}

/// Loads the configs of `config_type` in registration order and calls the loading hook of each.
pub(crate) fn load(configs: &[Arc<ModConfig>], config_type: ConfigType) -> Result<(), String> {
    for config in configs
        .iter()
        .filter(|config| config.config_type == config_type)
    {
        config.load().map_err(|error| {
            format!(
                "native mod \"{}\" cannot load its config: {error}",
                config.mod_id
            )
        })?;
        config.fire(|owner, config| owner.config_loading(config));
    }
    Ok(())
}

/// Publishes the synced configs to the `SyncConfig` configuration task, once per process.
pub(crate) fn publish_synced(configs: &[Arc<ModConfig>]) -> Result<(), String> {
    startup::set_synced_configs(
        configs
            .iter()
            .filter(|config| config.config_type == ConfigType::Synced)
            .map(|config| config.clone() as Arc<dyn SyncedConfigSource>)
            .collect(),
    )
}

/// Clears the cached World values of every config when its server stops.
struct WorldReset(Vec<Arc<ModConfig>>);

impl EventHandler<ServerStoppingEvent> for WorldReset {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut ServerStoppingEvent,
    ) -> BoxFuture<'a, ()> {
        for config in &self.0 {
            config.reset_world();
        }
        Box::pin(async {})
    }
}

/// Unloads the synced configs after the server stopped and calls the unloading hook of each, like
/// `ServerLifecycleHooks.handleServerStopped`, which calls `ConfigTracker.unloadConfigs(SYNCED)`
/// after `ServerStoppedEvent`. The local and startup configs stay loaded: `NeoForge` never
/// unloads them.
struct Unloader(Vec<Arc<ModConfig>>);

fn unload_synced(configs: &[Arc<ModConfig>]) {
    for config in configs
        .iter()
        .filter(|config| config.config_type == ConfigType::Synced)
        // `ConfigTracker.unloadConfig` skips a config that never loaded.
        .filter(|config| config.read_state().values.is_some())
    {
        config.unload();
        config.fire(|owner, config| owner.config_unloading(config));
    }
}

impl EventHandler<ServerStoppedEvent> for Unloader {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a ServerStoppedEvent,
    ) -> BoxFuture<'a, ()> {
        unload_synced(&self.0);
        Box::pin(async {})
    }
}

/// Starts the polling of every config on the ticks of `server` and clears the cached World
/// values when `server` stops. Runs for each server, after [`load`] of the synced configs.
pub(crate) fn start(server: &Arc<Server>, configs: Vec<Arc<ModConfig>>) {
    if configs.is_empty() {
        return;
    }
    server.plugin_manager.register::<ServerStoppingEvent, _>(
        Arc::new(WorldReset(configs.clone())),
        EventPriority::Normal,
        true,
    );
    server.plugin_manager.register::<ServerStoppedEvent, _>(
        Arc::new(Unloader(configs.clone())),
        EventPriority::Lowest,
        false,
    );
    if let Some(poller) = Poller::new(configs, server.basic_config.mod_config_reload_ticks) {
        server.plugin_manager.register::<ServerTickEndEvent, _>(
            Arc::new(poller),
            EventPriority::Normal,
            false,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use toml::{Table, Value};

    use super::{
        ConfigEnum, ConfigError, ConfigSpec, ConfigType, MAX_FILE_SIZE, ModConfig, ModConfigs,
        Poller, Range, RestartType, SyncedConfigSource, load, unload_synced,
    };
    use crate::{ModInit, NativeMod};

    fn init_in(dir: &Path, id: &'static str) -> ModInit {
        let mut init = ModInit::new(id);
        init.config_dir = dir.join("config");
        init
    }

    /// `[general]` with `enabled` (true) and `damage` (10 in 0..=100).
    fn general_spec() -> ConfigSpec {
        let mut builder = ConfigSpec::builder();
        builder.comment(" General settings").push("general");
        builder
            .comment(" Whether the mod is on")
            .define("enabled", true);
        builder.define_in_range("damage", 10i64, 0, 100);
        builder.pop();
        builder.build().unwrap()
    }

    fn table(config: &ModConfig) -> Table {
        fs::read_to_string(config.path())
            .unwrap()
            .parse::<Table>()
            .unwrap()
    }

    #[test]
    fn the_default_file_is_modid_type_toml_in_the_config_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "examplemod");
        let synced = init
            .register_config(ConfigType::Synced, general_spec())
            .unwrap();
        assert_eq!(synced.file_name(), "examplemod-synced.toml");
        assert_eq!(
            synced.path(),
            dir.path().join("config").join("examplemod-synced.toml")
        );
        // A synced config loads after the last `init`, so the folder does not exist yet.
        assert!(!dir.path().join("config").exists());
        assert_eq!(
            synced.get::<bool>("general.enabled"),
            Err(ConfigError::NotLoaded("examplemod-synced.toml".to_owned()))
        );

        // A startup config loads at registration and creates the folder and the file.
        let startup = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        assert_eq!(
            startup.path(),
            dir.path().join("config").join("examplemod-startup.toml")
        );
        let text = fs::read_to_string(startup.path()).unwrap();
        assert_eq!(
            text,
            "# General settings\n[general]\n\t# Whether the mod is on\n\tenabled = true\n\
             \t# Default: 10\n\t# Range: 0 ~ 100\n\tdamage = 10\n"
        );
        assert_eq!(init.configs.len(), 2);
    }

    #[test]
    fn a_second_config_with_the_same_file_is_a_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "dupmod");
        init.register_config(ConfigType::Local, general_spec())
            .unwrap();
        let error = init
            .register_config(ConfigType::Local, general_spec())
            .unwrap_err();
        assert_eq!(
            error,
            ConfigError::Duplicate("dupmod-local.toml".to_owned())
        );
        let error = init
            .register_config_with_file_name(ConfigType::Synced, general_spec(), "../escape.toml")
            .unwrap_err();
        assert!(matches!(error, ConfigError::InvalidSpec(_)), "{error}");
    }

    #[test]
    fn an_out_of_range_value_is_clamped_and_the_file_rewritten() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "rangemod");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        let path = config_dir.join("rangemod-startup.toml");
        fs::write(
            &path,
            "[general]\ndamage = 500\nenabled = \"yes\"\nstale = 1\n",
        )
        .unwrap();

        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        // `ModConfigSpec.Range.correct` clamps a number to the nearest bound; a value of the
        // wrong type gets its default; an unknown key is removed.
        assert_eq!(config.get::<i64>("general.damage"), Ok(100));
        assert_eq!(config.get::<bool>("general.enabled"), Ok(true));
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\t# Range: 0 ~ 100\n\tdamage = 100\n"),
            "{text}"
        );
        assert!(!text.contains("stale"), "{text}");
        let backup = fs::read_to_string(config_dir.join("rangemod-startup-1.toml.bak")).unwrap();
        assert!(backup.contains("damage = 500"));
    }

    #[test]
    fn a_file_that_is_not_toml_is_recreated_with_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "brokenmod");
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(config_dir.join("brokenmod-startup.toml"), "[general\n").unwrap();
        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        assert_eq!(config.get::<i64>("general.damage"), Ok(10));
        assert!(config_dir.join("brokenmod-startup-1.toml.bak").exists());
    }

    #[test]
    fn a_path_defined_twice_is_an_invalid_spec() {
        let mut builder = ConfigSpec::builder();
        builder.push("general").define("damage", 1i64).pop();
        builder.define("general.damage", 2i64);
        assert!(
            matches!(builder.build(), Err(ConfigError::InvalidSpec(reason)) if reason.contains("general.damage"))
        );

        let mut builder = ConfigSpec::builder();
        builder.define("general", true).push("general");
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));

        let mut builder = ConfigSpec::builder();
        builder.define("general..damage", 1i64);
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));

        let mut builder = ConfigSpec::builder();
        builder.define_validated("odd", 2i64, |value| value % 2 == 1);
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));

        let mut builder = ConfigSpec::builder();
        builder.define("a", 1i64).comment("dangling");
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));

        let mut builder = ConfigSpec::builder();
        builder.pop();
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));
    }

    #[test]
    fn set_and_save_write_the_key_under_its_section() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "savemod");
        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        config.set("general.enabled", false).unwrap();
        config.save().unwrap();
        let table = table(&config);
        assert_eq!(table["general"]["enabled"], Value::Boolean(false));
        let text = fs::read_to_string(config.path()).unwrap();
        assert!(text.contains("[general]\n\t# Whether the mod is on\n\tenabled = false\n"));
        assert_eq!(config.get::<bool>("general.enabled"), Ok(false));

        assert_eq!(
            config.set("general.missing", 1i64),
            Err(ConfigError::UnknownPath("general.missing".to_owned()))
        );
        assert!(matches!(
            config.set("general.damage", 101i64),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert!(matches!(
            config.get::<String>("general.damage"),
            Err(ConfigError::InvalidValue { .. })
        ));
        assert_eq!(config.get_default::<i64>("general.damage"), Ok(10));
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Fast,
        Safe,
    }

    impl ConfigEnum for Mode {
        const VARIANTS: &'static [Self] = &[Self::Fast, Self::Safe];

        fn name(self) -> &'static str {
            match self {
                Self::Fast => "FAST",
                Self::Safe => "SAFE",
            }
        }
    }

    #[test]
    fn enums_lists_and_restart_values_follow_the_spec() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("kindmod-startup.toml"),
            "mode = \"safe\"\nnames = [\"a\", 3, \"\"]\nratio = 2\nseed = 7\n",
        )
        .unwrap();
        let mut builder = ConfigSpec::builder();
        builder.define_enum("mode", Mode::Fast);
        builder.define_list("names", vec!["x".to_owned()], |name: &String| {
            !name.is_empty()
        });
        builder.define_in_range("ratio", 0.5, 0.0, 4.0);
        builder.translation("kindmod.config.seed").world_restart();
        builder.define("seed", 1i64);
        let spec = builder.build().unwrap();
        assert_eq!(spec.translation("seed"), Some("kindmod.config.seed"));

        let mut init = init_in(dir.path(), "kindmod");
        let config = init.register_config(ConfigType::Startup, spec).unwrap();
        // `NAME_IGNORECASE`: any case is accepted and kept.
        assert_eq!(config.get::<Mode>("mode"), Ok(Mode::Safe));
        assert_eq!(config.get::<Vec<String>>("names"), Ok(vec!["a".to_owned()]));
        assert_eq!(config.get::<f64>("ratio"), Ok(2.0));
        let text = fs::read_to_string(config.path()).unwrap();
        assert!(
            text.contains("#Allowed Values: FAST, SAFE\nmode = \"safe\"\n"),
            "{text}"
        );
        assert!(text.contains("# Range: 0.0 ~ 4.0\nratio = 2\n"), "{text}");

        // A value with a restart flag keeps the value it loaded with.
        config.set("seed", 9i64).unwrap();
        assert_eq!(config.get::<i64>("seed"), Ok(7));
        // When its server stops, a World value takes the current value at the next `get`.
        config.reset_world();
        assert_eq!(config.get::<i64>("seed"), Ok(9));
        config.set("seed", 11i64).unwrap();
        assert_eq!(config.get::<i64>("seed"), Ok(9));
    }

    #[test]
    fn a_synced_config_cannot_need_a_game_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = ConfigSpec::builder();
        builder.game_restart().define("seed", 1i64);
        let mut init = init_in(dir.path(), "restartmod");
        let error = init
            .register_config(ConfigType::Synced, builder.build().unwrap())
            .unwrap_err();
        assert!(matches!(error, ConfigError::InvalidSpec(_)), "{error}");
    }

    static LOADINGS: AtomicUsize = AtomicUsize::new(0);
    static RELOADINGS: AtomicUsize = AtomicUsize::new(0);

    struct HookMod;

    impl NativeMod for HookMod {
        fn id(&self) -> &'static str {
            "hookmod"
        }

        fn display_name(&self) -> &'static str {
            "Hook mod"
        }

        fn version(&self) -> &'static str {
            "1.0.0"
        }

        fn init(&self, _cx: &mut ModInit) {}

        fn config_loading(&self, config: &ModConfig) {
            assert_eq!(config.get::<i64>("general.damage"), Ok(10));
            LOADINGS.fetch_add(1, Ordering::Relaxed);
        }

        fn config_reloading(&self, config: &ModConfig) {
            assert_eq!(config.get::<i64>("general.damage"), Ok(7));
            RELOADINGS.fetch_add(1, Ordering::Relaxed);
        }
    }

    static HOOK_MOD: HookMod = HookMod;

    #[test]
    fn an_edit_reloads_within_the_interval_and_changes_the_synced_body() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "hookmod");
        init.owner = Some(&HOOK_MOD);
        let config = init
            .register_config(ConfigType::Synced, general_spec())
            .unwrap();
        load(&init.configs, ConfigType::Local).unwrap();
        assert_eq!(LOADINGS.load(Ordering::Relaxed), 0);
        load(&init.configs, ConfigType::Synced).unwrap();
        assert_eq!(LOADINGS.load(Ordering::Relaxed), 1);
        let file = fs::read(config.path()).unwrap();
        assert_eq!(*config.contents(), *file);

        let edited = String::from_utf8(file)
            .unwrap()
            .replace("damage = 10", "damage = 7");
        fs::write(config.path(), &edited).unwrap();
        let poller = Poller::new(init.configs.clone(), 3).unwrap();
        poller.tick();
        poller.tick();
        assert_eq!(config.get::<i64>("general.damage"), Ok(10));
        assert_eq!(RELOADINGS.load(Ordering::Relaxed), 0);
        poller.tick();
        assert_eq!(config.get::<i64>("general.damage"), Ok(7));
        assert_eq!(RELOADINGS.load(Ordering::Relaxed), 1);
        assert_eq!(*config.contents(), *edited.as_bytes());
        assert_eq!(
            SyncedConfigSource::file_name(&*config),
            "hookmod-synced.toml"
        );

        // No change on disk: no reload.
        for _ in 0..3 {
            poller.tick();
        }
        assert_eq!(RELOADINGS.load(Ordering::Relaxed), 1);
        assert!(Arc::ptr_eq(&poller.configs[0], &config));
    }

    #[test]
    fn no_poller_without_an_interval_or_a_config() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "pollmod");
        init.register_config(ConfigType::Synced, general_spec())
            .unwrap();
        // `mod_config_reload_ticks = 0` turns the polling off: no tick handler is registered.
        assert!(Poller::new(init.configs.clone(), 0).is_none());
        assert!(Poller::new(Vec::new(), 100).is_none());
        assert!(Poller::new(init.configs.clone(), 100).is_some());
    }

    static SAVES: AtomicUsize = AtomicUsize::new(0);

    /// Saves its config again from the reloading hook.
    struct SaveMod;

    impl NativeMod for SaveMod {
        fn id(&self) -> &'static str {
            "savehookmod"
        }

        fn display_name(&self) -> &'static str {
            "Save hook mod"
        }

        fn version(&self) -> &'static str {
            "1.0.0"
        }

        fn init(&self, _cx: &mut ModInit) {}

        fn config_reloading(&self, config: &ModConfig) {
            SAVES.fetch_add(1, Ordering::Relaxed);
            config.save().unwrap();
        }
    }

    static SAVE_MOD: SaveMod = SaveMod;

    #[test]
    fn save_calls_the_reloading_hook_once_even_when_the_hook_saves() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "savehookmod");
        init.owner = Some(&SAVE_MOD);
        let config = init
            .register_config(ConfigType::Local, general_spec())
            .unwrap();
        load(&init.configs, ConfigType::Local).unwrap();
        config.set("general.damage", 20i64).unwrap();
        config.save().unwrap();
        assert_eq!(SAVES.load(Ordering::Relaxed), 1);
        config.save().unwrap();
        assert_eq!(SAVES.load(Ordering::Relaxed), 2);
        assert_eq!(table(&config)["general"]["damage"], Value::Integer(20));
    }

    #[test]
    fn a_comment_with_line_breaks_writes_one_comment_line_each() {
        let dir = tempfile::tempdir().unwrap();
        let mut builder = ConfigSpec::builder();
        builder
            .comment(" first\r\n second\nthird")
            .define("value", 1i64);
        let mut init = init_in(dir.path(), "commentmod");
        let config = init
            .register_config(ConfigType::Startup, builder.build().unwrap())
            .unwrap();
        let text = fs::read_to_string(config.path()).unwrap();
        assert_eq!(text, "# first\n# second\n#third\nvalue = 1\n");
        assert_eq!(table(&config)["value"], Value::Integer(1));
    }

    /// Registers a startup config with the text `file` in `<mod_id>-startup.toml`.
    fn startup_config(
        dir: &Path,
        mod_id: &'static str,
        file: Option<&str>,
        spec: ConfigSpec,
    ) -> Arc<ModConfig> {
        if let Some(file) = file {
            fs::create_dir_all(dir.join("config")).unwrap();
            fs::write(
                dir.join("config").join(format!("{mod_id}-startup.toml")),
                file,
            )
            .unwrap();
        }
        init_in(dir, mod_id)
            .register_config(ConfigType::Startup, spec)
            .unwrap()
    }

    #[test]
    fn define_in_list_keeps_a_listed_value_and_corrects_any_other() {
        let spec = || {
            let mut builder = ConfigSpec::builder();
            builder.define_in_list(
                "mode",
                "easy".to_owned(),
                ["easy".to_owned(), "hard".to_owned()],
            );
            builder.build().unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let listed = startup_config(dir.path(), "inlistone", Some("mode = \"hard\"\n"), spec());
        assert_eq!(listed.get::<String>("mode"), Ok("hard".to_owned()));
        let dir = tempfile::tempdir().unwrap();
        let other = startup_config(dir.path(), "inlisttwo", Some("mode = \"insane\"\n"), spec());
        assert_eq!(other.get::<String>("mode"), Ok("easy".to_owned()));
        assert_eq!(table(&other)["mode"].as_str(), Some("easy"));
        let dir = tempfile::tempdir().unwrap();
        let missing = startup_config(dir.path(), "inlistthree", None, spec());
        assert_eq!(missing.get::<String>("mode"), Ok("easy".to_owned()));
        // A default outside the list is a malformed spec.
        let mut builder = ConfigSpec::builder();
        builder.define_in_list("mode", "other".to_owned(), ["easy".to_owned()]);
        assert!(matches!(builder.build(), Err(ConfigError::InvalidSpec(_))));
    }

    #[test]
    fn define_list_allow_empty_keeps_an_empty_list_and_defaults_a_missing_key() {
        let spec = || {
            let mut builder = ConfigSpec::builder();
            builder.define_list_allow_empty("names", vec!["a".to_owned()], |name: &String| {
                !name.is_empty()
            });
            builder.build().unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let empty = startup_config(dir.path(), "emptyone", Some("names = []\n"), spec());
        assert_eq!(empty.get::<Vec<String>>("names"), Ok(Vec::new()));
        assert_eq!(table(&empty)["names"].as_array().unwrap().len(), 0);
        let dir = tempfile::tempdir().unwrap();
        let missing = startup_config(dir.path(), "emptytwo", None, spec());
        assert_eq!(
            missing.get::<Vec<String>>("names"),
            Ok(vec!["a".to_owned()])
        );
        // An element that fails is removed; a list with no valid element left gets the default.
        let dir = tempfile::tempdir().unwrap();
        let mixed = startup_config(
            dir.path(),
            "emptythree",
            Some("names = [\"b\", \"\"]\n"),
            spec(),
        );
        assert_eq!(mixed.get::<Vec<String>>("names"), Ok(vec!["b".to_owned()]));
        let dir = tempfile::tempdir().unwrap();
        let invalid = startup_config(dir.path(), "emptyfour", Some("names = [\"\"]\n"), spec());
        assert_eq!(
            invalid.get::<Vec<String>>("names"),
            Ok(vec!["a".to_owned()])
        );
    }

    #[test]
    fn configure_returns_the_builder_result_and_the_spec() {
        let (handle, spec) = ConfigSpec::configure(|builder| {
            builder.define("enabled", true);
            "enabled"
        })
        .unwrap();
        assert_eq!(handle, "enabled");
        assert!(spec.value_spec("enabled").is_ok());
        let failed = ConfigSpec::configure(|builder| {
            builder.define("a", 1i64).define("a", 2i64);
        });
        assert!(matches!(failed, Err(ConfigError::InvalidSpec(_))));
    }

    #[test]
    fn an_i32_value_is_read_and_corrected_into_its_range() {
        let spec = || {
            let mut builder = ConfigSpec::builder();
            builder.define_in_range("count", 5i32, 1, 10);
            builder.build().unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let high = startup_config(dir.path(), "inti32one", Some("count = 99\n"), spec());
        assert_eq!(high.get::<i32>("count"), Ok(10));
        let dir = tempfile::tempdir().unwrap();
        let low = startup_config(dir.path(), "inti32two", Some("count = -4\n"), spec());
        assert_eq!(low.get::<i32>("count"), Ok(1));
        let dir = tempfile::tempdir().unwrap();
        let inside = startup_config(dir.path(), "inti32three", Some("count = 7\n"), spec());
        assert_eq!(inside.get::<i32>("count"), Ok(7));
        let dir = tempfile::tempdir().unwrap();
        // A value that does not fit in an `i32` clamps to the bound, as `Range.correct` does.
        let wide = startup_config(
            dir.path(),
            "inti32four",
            Some("count = 5000000000\n"),
            spec(),
        );
        assert_eq!(wide.get::<i32>("count"), Ok(10));
        let dir = tempfile::tempdir().unwrap();
        let narrow = startup_config(
            dir.path(),
            "inti32five",
            Some("count = -5000000000\n"),
            spec(),
        );
        assert_eq!(narrow.get::<i32>("count"), Ok(1));
        let dir = tempfile::tempdir().unwrap();
        let text = startup_config(dir.path(), "inti32six", Some("count = \"x\"\n"), spec());
        assert_eq!(text.get::<i32>("count"), Ok(5));
    }

    #[test]
    fn a_range_tests_corrects_and_prints_its_bounds() {
        let range = Range::new(1i32, 5).unwrap();
        assert_eq!((range.min(), range.max()), (1, 5));
        assert!(range.test(1) && range.test(5) && !range.test(6) && !range.test(0));
        assert_eq!(
            (range.correct(-3), range.correct(3), range.correct(9)),
            (1, 3, 5)
        );
        assert_eq!(range.to_string(), "1 ~ 5");
        assert_eq!(Range::new(1i32, i32::MAX).unwrap().to_string(), "> 1");
        assert_eq!(Range::new(i32::MIN, 5i32).unwrap().to_string(), "< 5");
        assert_eq!(Range::new(0.5f64, 1.5).unwrap().to_string(), "0.5 ~ 1.5");
        assert!(Range::new(5i64, 1).is_none());
    }

    #[test]
    fn a_value_spec_gives_its_comment_default_restart_and_checks() {
        let mut builder = ConfigSpec::builder();
        builder
            .comment("Line one\nLine two")
            .translation("mod.damage")
            .world_restart()
            .define_in_range("damage", 10i64, 0, 100);
        builder.define("plain", true);
        let spec = builder.build().unwrap();
        let damage = spec.value_spec("damage").unwrap();
        assert_eq!(damage.path(), "damage");
        assert_eq!(damage.translation_key(), Some("mod.damage"));
        assert_eq!(damage.restart_type(), RestartType::World);
        assert_eq!(damage.default_value().as_integer(), Some(10));
        assert!(damage.comment().unwrap().contains("Line two"));
        assert!(damage.test(&Value::Integer(50)));
        assert!(!damage.test(&Value::Integer(500)));
        assert_eq!(damage.correct(&Value::Integer(500)).as_integer(), Some(100));
        let plain = spec.value_spec("plain").unwrap();
        assert_eq!(plain.restart_type(), RestartType::None);
        assert_eq!(plain.comment(), None);
        assert!(matches!(
            spec.value_spec("none"),
            Err(ConfigError::UnknownPath(_))
        ));
    }

    #[test]
    fn mod_configs_lists_the_configs_of_a_mod_by_type_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "lookupmod");
        let local = init
            .register_config(ConfigType::Local, general_spec())
            .unwrap();
        let synced = init
            .register_config(ConfigType::Synced, general_spec())
            .unwrap();
        let other = init_in(dir.path(), "lookupother")
            .register_config(ConfigType::Local, general_spec())
            .unwrap();
        let of_mod = ModConfigs::get_mod_configs("lookupmod");
        assert_eq!(of_mod.len(), 2);
        assert!(Arc::ptr_eq(&of_mod[0], &local) && Arc::ptr_eq(&of_mod[1], &synced));
        assert!(ModConfigs::get_mod_configs("lookupnone").is_empty());
        assert_eq!(
            ModConfigs::get_config_file_names("lookupmod", ConfigType::Synced),
            ["lookupmod-synced.toml"]
        );
        assert!(ModConfigs::get_config_file_names("lookupmod", ConfigType::Startup).is_empty());
        assert!(
            ModConfigs::get_config_set(ConfigType::Local)
                .iter()
                .any(|config| Arc::ptr_eq(config, &other))
        );
        let files = ModConfigs::get_file_map();
        assert!(Arc::ptr_eq(&files["lookupmod-local.toml"], &local));
        assert!(Arc::ptr_eq(&files["lookupother-local.toml"], &other));
    }

    static UNLOADINGS: AtomicUsize = AtomicUsize::new(0);

    struct UnloadMod;

    impl NativeMod for UnloadMod {
        fn id(&self) -> &'static str {
            "unloadmod"
        }

        fn display_name(&self) -> &'static str {
            "Unload mod"
        }

        fn version(&self) -> &'static str {
            "1.0.0"
        }

        fn init(&self, _cx: &mut ModInit) {}

        fn config_unloading(&self, config: &ModConfig) {
            assert_eq!(config.config_type(), ConfigType::Synced);
            assert_eq!(
                config.get::<i64>("general.damage"),
                Err(ConfigError::NotLoaded("unloadmod-synced.toml".to_owned()))
            );
            UNLOADINGS.fetch_add(1, Ordering::Relaxed);
        }
    }

    static UNLOAD_MOD: UnloadMod = UnloadMod;

    #[test]
    fn a_stopped_server_unloads_the_synced_configs_and_calls_the_hook_for_each() {
        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "unloadmod");
        init.owner = Some(&UNLOAD_MOD);
        let local = init
            .register_config(ConfigType::Local, general_spec())
            .unwrap();
        let synced = init
            .register_config(ConfigType::Synced, general_spec())
            .unwrap();
        load(&init.configs, ConfigType::Local).unwrap();
        // A synced config that never loaded does not unload and calls no hook.
        unload_synced(&init.configs);
        assert_eq!(UNLOADINGS.load(Ordering::Relaxed), 0);
        load(&init.configs, ConfigType::Synced).unwrap();
        assert_eq!(synced.get::<i64>("general.damage"), Ok(10));

        unload_synced(&init.configs);
        assert_eq!(UNLOADINGS.load(Ordering::Relaxed), 1);
        assert!(matches!(
            synced.get::<i64>("general.damage"),
            Err(ConfigError::NotLoaded(_))
        ));
        // NeoForge never unloads a local config.
        assert_eq!(local.get::<i64>("general.damage"), Ok(10));

        // The next server loads the synced config again.
        load(&init.configs, ConfigType::Synced).unwrap();
        assert_eq!(synced.get::<i64>("general.damage"), Ok(10));
    }

    #[test]
    fn a_boolean_accepts_the_strings_true_and_false() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("boolmod-startup.toml"),
            "[general]\nenabled = \"FALSE\"\n",
        )
        .unwrap();
        let mut init = init_in(dir.path(), "boolmod");
        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        assert_eq!(config.get::<bool>("general.enabled"), Ok(false));
        assert!(config.set("general.enabled", "maybe".to_owned()).is_err());
    }

    #[test]
    fn a_failed_startup_load_releases_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the config folder should be makes the load fail.
        fs::write(dir.path().join("config"), "").unwrap();
        let mut init = init_in(dir.path(), "retrymod");
        let error = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap_err();
        assert!(matches!(error, ConfigError::Io { .. }), "{error}");
        fs::remove_file(dir.path().join("config")).unwrap();
        assert!(
            init.register_config(ConfigType::Startup, general_spec())
                .is_ok()
        );
    }

    #[test]
    fn a_file_larger_than_the_limit_does_not_load() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        let mut text = "# padding\n".repeat(MAX_FILE_SIZE / 10 + 1);
        text.push_str("value = 2\n");
        fs::write(config_dir.join("bigmod-startup.toml"), text).unwrap();
        let mut builder = ConfigSpec::builder();
        builder.define("value", 1i64);
        let mut init = init_in(dir.path(), "bigmod");
        let error = init
            .register_config(ConfigType::Startup, builder.build().unwrap())
            .unwrap_err();
        assert!(matches!(error, ConfigError::Io { .. }), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_rewritten_is_read_once_per_edit() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let mut init = init_in(dir.path(), "readonlymod");
        let config = init
            .register_config(ConfigType::Local, general_spec())
            .unwrap();
        load(&init.configs, ConfigType::Local).unwrap();
        let config_dir = dir.path().join("config");
        let edited = fs::read_to_string(config.path())
            .unwrap()
            .replace("damage = 10", "damage = 500");
        fs::write(config.path(), edited).unwrap();
        // The folder is read-only, so the corrected file cannot replace the edited one.
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let writable = fs::write(config_dir.join("probe"), "").is_ok();
        let first = config.reload_if_changed();
        let second = config.reload_if_changed();
        fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o755)).unwrap();
        if writable {
            // A root user writes through the permissions: nothing to check.
            return;
        }
        assert_eq!(first, Ok(true));
        assert_eq!(config.get::<i64>("general.damage"), Ok(100));
        // No new edit: the host neither reads the file again nor retries the write.
        assert_eq!(second, Ok(false));
    }

    /// Without a copy of the old file, the host does not write over it: not at the load and not at
    /// a `save`. The values apply in memory.
    #[test]
    fn a_config_that_cannot_be_backed_up_is_not_written_over() {
        const BROKEN: &str = "[general\n";
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        let path = config_dir.join("nocopymod-startup.toml");
        fs::write(&path, BROKEN).unwrap();
        let backup = |n: u32| config_dir.join(format!("nocopymod-startup-{n}.toml.bak"));
        for n in 1..=5 {
            fs::write(backup(n), n.to_string()).unwrap();
        }
        // A folder has the temporary name of the copy.
        let temporary = config_dir.join("nocopymod-startup-1.toml.bak.tmp");
        fs::create_dir(&temporary).unwrap();

        let mut init = init_in(dir.path(), "nocopymod");
        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        assert_eq!(config.get::<i64>("general.damage"), Ok(10));
        assert_eq!(fs::read_to_string(&path).unwrap(), BROKEN);
        assert!(matches!(config.save(), Err(ConfigError::Io { .. })));
        assert_eq!(fs::read_to_string(&path).unwrap(), BROKEN);
        for n in 1..=5 {
            assert_eq!(fs::read_to_string(backup(n)).unwrap(), n.to_string());
        }

        // With a copy, the file is written and only the oldest backup goes.
        fs::remove_dir(&temporary).unwrap();
        config.save().unwrap();
        assert_eq!(table(&config)["general"]["damage"].as_integer(), Some(10));
        assert_eq!(fs::read_to_string(backup(1)).unwrap(), BROKEN);
        for n in 2..=5 {
            assert_eq!(fs::read_to_string(backup(n)).unwrap(), (n - 1).to_string());
        }
        assert!(!backup(6).exists());
    }

    /// An older backup that cannot move stops the rewrite too.
    #[test]
    fn a_config_whose_backups_cannot_shift_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        let backup = |n: u32| config_dir.join(format!("stuckmod-startup-{n}.toml.bak"));
        for n in [5, 6] {
            fs::create_dir_all(backup(n).join("content")).unwrap();
        }
        for n in 1..5 {
            fs::write(backup(n), n.to_string()).unwrap();
        }
        let path = config_dir.join("stuckmod-startup.toml");
        fs::write(&path, "[general\n").unwrap();
        let mut init = init_in(dir.path(), "stuckmod");
        let config = init
            .register_config(ConfigType::Startup, general_spec())
            .unwrap();
        assert_eq!(config.get::<i64>("general.damage"), Ok(10));
        assert_eq!(fs::read_to_string(&path).unwrap(), "[general\n");
        for n in 1..5 {
            assert_eq!(fs::read_to_string(backup(n)).unwrap(), n.to_string());
        }

        // A free number takes the shift, so the older backups do not move.
        fs::remove_file(backup(2)).unwrap();
        config.save().unwrap();
        assert_eq!(fs::read_to_string(backup(1)).unwrap(), "[general\n");
        for (n, old) in [(2, 1), (3, 3), (4, 4)] {
            assert_eq!(fs::read_to_string(backup(n)).unwrap(), old.to_string());
        }
        assert!(backup(5).is_dir());
    }

    static STARTUP_FLAG: AtomicUsize = AtomicUsize::new(0);

    struct StartupMod;

    impl NativeMod for StartupMod {
        fn id(&self) -> &'static str {
            "startupmod"
        }

        fn display_name(&self) -> &'static str {
            "Startup mod"
        }

        fn version(&self) -> &'static str {
            "1.0.0"
        }

        fn init(&self, cx: &mut ModInit) {
            let mut builder = ConfigSpec::builder();
            builder.define("extra_block", false);
            let config = cx
                .register_config(ConfigType::Startup, builder.build().unwrap())
                .unwrap();
            if config.get::<bool>("extra_block").unwrap() {
                STARTUP_FLAG.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[test]
    fn init_reads_a_startup_config_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join("startupmod-startup.toml"),
            "extra_block = true\n",
        )
        .unwrap();
        let mut init = init_in(dir.path(), "startupmod");
        StartupMod.init(&mut init);
        assert_eq!(STARTUP_FLAG.load(Ordering::Relaxed), 1);
    }
}
