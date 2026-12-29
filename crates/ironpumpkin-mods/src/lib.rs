//! Native mods compiled into the server binary.
//!
//! A mod crate implements [`NativeMod`] and registers it with [`register_mod!`]. A modpack binary
//! references each mod crate (`use hello_mod as _;`) and calls `pumpkin::run()`. Before the first
//! world loads, the server reads the metadata of every linked mod, checks the dependencies, calls
//! each [`NativeMod::init`] once in load order, fires `RegisterEvent` once per registry, and then
//! calls the lifecycle methods ([`lifecycle`]) and fires `RegisterPayloadHandlersEvent`
//! ([`network`]).
//!
//! The mods load once per process, as `NeoForge` loads them once. A process that embeds several
//! servers, one after another, loads the mods with the first server. Each server gets the
//! commands, permissions, event handlers and services that the `init` of every mod registered,
//! and the payload channels; the Synced configs load and the server lifecycle events fire for
//! each server.
//!
//! This crate is the only `IronPumpkin` dependency a mod needs. It re-exports the server types:
//!
//! | Module          | Contents                                                                  |
//! |-----------------|---------------------------------------------------------------------------|
//! | [`command`]     | command tree builders, argument types, `CommandContext`, `CommandSender`  |
//! | [`event`]       | the event types, `EventHandler`, `EventPriority`, `Payload`, `Cancellable` |
//! | [`text`]        | `TextComponent`, colours, click and hover events, `translate_cross!`      |
//! | [`permission`]  | `Permission`, `PermissionDefault`, `PermissionLvl`                        |
//! | [`identifier`]  | `Identifier`, the key of registries and resources                         |
//! | [`math`]        | `Vector3`, `BlockPos` and the other positions                             |
//! | [`world`]       | `World` and its parts                                                     |
//! | [`server`]      | `Server`                                                                  |
//! | [`entity`]      | `Player` and the other entities                                           |
//! | [`content`]     | builders for custom blocks, items, entity types, tags, `RegistryError`    |
//! | [`registry`]    | registry and tag lookups for vanilla and mod entries                      |
//! | [`mod_list`]    | `ModList`, `dist()`                                                       |
//! | [`mods_toml`]   | `ModInfo`, `ModDependency`, the `neoforge.mods.toml` reader               |
//! | [`imc`]         | inter-mod messages                                                        |
//! | [`config`]      | TOML config specs: `ConfigSpec`, `ConfigType`, `ModConfig`                |
//! | [`network`]     | payload channels, payload handlers, configuration tasks, send helpers     |
//! | [`data_components`] | mod data component types and their values on item stacks          |
//! | [`sound_events`]  | mod sound events and playing sounds near a position                       |
//! | [`mob_effects`]   | mod mob effects and the effects of living entities                        |
//! | [`entity_attributes`] | mod and `NeoForge` attributes and the attributes of living entities |
//! | [`loot`]        | global loot modifier types and `LootContext`                              |
//! | [`permissions`] | typed permission nodes, dynamic contexts and `PermissionApi`              |
//!
//! The modules are the modules of the pumpkin crates, so what those crates add appears here. The
//! crates themselves are re-exported too, for what the modules do not cover: [`pumpkin_core`],
//! [`pumpkin_util`], [`pumpkin_data`] (translation keys, registries), [`pumpkin_macros`],
//! [`pumpkin_world`] and [`tracing`] (the server log).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use pumpkin_core::{
    command::node::detached::CommandDetachedNode,
    data::datapack::mod_packs,
    entity::custom,
    plugin::{
        Context, PluginMetadata,
        network_events::{self, ModChannels},
        startup::{self, NativeModInfo},
    },
};
use pumpkin_data::dynamic::{self, EntityTypeDefinition};
use tracing::{error, info};

#[doc(hidden)]
pub use inventory;

pub use data_pack::include_data_pack;
pub use pumpkin_codecs;
pub use pumpkin_core;
pub use pumpkin_data;
pub use pumpkin_macros;
pub use pumpkin_util;
pub use pumpkin_world;
pub use tracing;

pub use pumpkin_core::{command, entity, server, world};
pub use pumpkin_util::{identifier, math, permission};

pub mod attachments;
pub mod capabilities;
pub mod config;
pub mod content;
pub mod data_components;
pub mod data_maps;
pub mod data_pack;
pub mod decoders;
pub mod entity_attributes;
pub mod imc;
pub mod lifecycle;
pub mod loot;
pub mod menus;
pub mod mob_effects;
pub mod mod_list;
pub mod mods_toml;
pub mod network;
pub mod permissions;
pub mod registration;
pub mod registry;
pub mod shapes;
pub mod sound_events;
pub mod transfer;
pub mod version;

/// The events a mod can listen to, and the traits to handle them.
pub mod event {
    pub use pumpkin_core::plugin::api::events::*;
    pub use pumpkin_core::plugin::{BoxFuture, EventHandler, ParentEventHandler};
}

/// Text components and the translation macro.
pub mod text {
    pub use crate::__translate_cross as translate_cross;
    pub use pumpkin_util::text::*;
}

// `pumpkin_macros::translate_cross!` expands to a `pumpkin_util::` path, which a mod without that
// dependency cannot resolve.
#[doc(hidden)]
#[macro_export]
macro_rules! __translate_cross {
    ($($tokens:tt)*) => {{
        use $crate::pumpkin_util;
        $crate::pumpkin_macros::translate_cross!($($tokens)*)
    }};
}

use config::ConfigType;
use content::{ContentKind, EntityFactory, RegistryError};
use event::{EventHandler, EventPriority, ParentEventHandler, Payload, registries::RegisterEvent};
use imc::{InterModEnqueue, InterModProcess};
use mod_list::ModList;
use mods_toml::ModInfo;
use permission::Permission;
use pumpkin_util::identifier::Identifier;
use server::Server;

// The Rust snippets of the porting guide are doc-tests of this crate, so an API change that breaks
// a snippet fails `cargo test --doc -p ironpumpkin-mods`.
#[cfg(doctest)]
mod porting_guide {
    #[doc = include_str!("../../../docs/porting-from-neoforge/index.md")]
    struct Index;

    #[doc = include_str!("../../../docs/porting-from-neoforge/setup-and-build.md")]
    struct SetupAndBuild;

    #[doc = include_str!("../../../docs/porting-from-neoforge/registration.md")]
    struct Registration;

    #[doc = include_str!("../../../docs/porting-from-neoforge/components-effects-attributes.md")]
    struct ComponentsEffectsAttributes;

    #[doc = include_str!("../../../docs/porting-from-neoforge/lifecycle.md")]
    struct Lifecycle;

    #[doc = include_str!("../../../docs/porting-from-neoforge/configuration.md")]
    struct Configuration;

    #[doc = include_str!("../../../docs/porting-from-neoforge/attachments.md")]
    struct Attachments;

    #[doc = include_str!("../../../docs/porting-from-neoforge/events.md")]
    struct Events;

    #[doc = include_str!("../../../docs/porting-from-neoforge/network.md")]
    struct Network;

    #[doc = include_str!("../../../docs/porting-from-neoforge/capabilities.md")]
    struct Capabilities;

    #[doc = include_str!("../../../docs/porting-from-neoforge/data-maps.md")]
    struct DataMaps;

    #[doc = include_str!("../../../docs/porting-from-neoforge/shapes.md")]
    struct Shapes;

    #[doc = include_str!("../../../docs/porting-from-neoforge/menus.md")]
    struct Menus;

    #[doc = include_str!("../../../docs/porting-from-neoforge/data-packs.md")]
    struct DataPacks;

    #[doc = include_str!("../../../docs/porting-from-neoforge/loot-modifiers.md")]
    struct LootModifiers;

    #[doc = include_str!("../../../docs/porting-from-neoforge/mixins-and-patches.md")]
    struct MixinsAndPatches;

    #[doc = include_str!("../../../docs/porting-from-neoforge/unsupported.md")]
    struct Unsupported;
}

/// A mod compiled into the server binary.
///
/// The lifecycle methods have a default that does nothing. The server calls them after the last
/// `init`, in the order of [`lifecycle`], each on its own mod. The config hooks run when a config
/// loads or reloads ([`config`]).
pub trait NativeMod: Sync {
    /// Unique id, also the namespace of the mod's commands and permissions. Without a
    /// [`NativeMod::mods_toml`], use only `a-z 0-9 _ . -`.
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn version(&self) -> &'static str;
    /// The text of the mod's `neoforge.mods.toml`, usually `include_str!` of the file. When it is
    /// present, its `[[mods]]` entry decides the mod id, namespace, version, display name,
    /// description, authors and dependencies (see [`mods_toml`]), and `id`, `display_name` and
    /// `version` are used only to pick the entry and for `${file.jarVersion}`. The mod id then
    /// follows the `NeoForge` charset ([`mods_toml::is_valid_mod_id`]). A mod without one is
    /// known by `id`, `display_name` and `version`, and has no dependencies.
    fn mods_toml(&self) -> Option<&'static str> {
        None
    }
    /// Whether a client must have this mod to join. A client that cannot have it is disconnected
    /// at the configuration handshake. Override it to return `false` for a server-only mod.
    fn client_required(&self) -> bool {
        true
    }
    /// Called once per process, before the first world loads.
    ///
    /// If a content registration fails, the server logs the first error with the mod id and
    /// stops after `init` returns, before the content phase. Do not panic or unwrap the `Result`
    /// of a content registration: the server panic hook writes a crash report and exits at once.
    fn init(&self, cx: &mut ModInit);
    /// `FMLCommonSetupEvent`: runs after the `init` of every mod, so the content of every mod is
    /// registered.
    fn common_setup(&self) {}
    /// `FMLDedicatedServerSetupEvent`: runs after the common setup of every mod.
    fn dedicated_server_setup(&self) {}
    /// `InterModEnqueueEvent`: send messages to other mods with [`InterModEnqueue::send`].
    fn inter_mod_enqueue(&self, _imc: &mut InterModEnqueue) {}
    /// `InterModProcessEvent`: read the messages sent to this mod with
    /// [`InterModProcess::get_messages`].
    fn inter_mod_process(&self, _imc: &mut InterModProcess) {}
    /// `FMLLoadCompleteEvent`: the last lifecycle step before the first world loads.
    fn load_complete(&self) {}
    /// Called when a config of this mod has loaded, like `ModConfigEvent.Loading`: a startup
    /// config inside [`ModInit::register_config`], a local config before `common_setup`, a synced
    /// config after `load_complete`. See [`config`].
    fn config_loading(&self, _config: &config::ModConfig) {}
    /// Called when a config of this mod reloads after an edit of its file, or after
    /// [`ModConfig::save`](config::ModConfig::save), like `ModConfigEvent.Reloading`.
    ///
    /// The config hooks of every mod run one at a time. A `save` of the same config from inside
    /// this method writes the file and does not call this method again.
    fn config_reloading(&self, _config: &config::ModConfig) {}
    /// Called when a synced config of this mod unloads after its server stopped, like
    /// `ModConfigEvent.Unloading`. The values are gone: [`ModConfig::get`](config::ModConfig::get)
    /// fails until the config loads for the next server. Local and startup configs never unload,
    /// as on `NeoForge`.
    fn config_unloading(&self, _config: &config::ModConfig) {}
    /// `EntityAttributeCreationEvent`: sets the default attributes of the mod's entity types.
    /// Runs after the last `RegisterEvent`. See [`registration`].
    fn entity_attribute_creation(&self, _event: &mut registration::EntityAttributeCreationEvent) {}
    /// `EntityAttributeModificationEvent`: adds attributes to entity types, vanilla ones
    /// included. Runs after the attribute creation of every mod. See [`registration`].
    fn entity_attribute_modification(
        &self,
        _event: &mut registration::EntityAttributeModificationEvent,
    ) {
    }
    /// `RegisterSpawnPlacementsEvent`: sets the spawn placement of entity types. Runs after the
    /// attribute modification of every mod. See [`registration`].
    fn register_spawn_placements(&self, _event: &mut registration::RegisterSpawnPlacementsEvent) {}
    /// `BlockEntityTypeAddBlocksEvent`: adds mod blocks to block entity types. Runs after the
    /// spawn placements of every mod, before the local configs load. See [`registration`].
    fn block_entity_type_add_blocks(
        &self,
        _event: &mut registration::BlockEntityTypeAddBlocksEvent,
    ) {
    }
    /// `ExtendPoiTypesEvent`: adds blocks to POI types. Runs after `dedicated_server_setup` of
    /// every mod and before `inter_mod_enqueue`. See [`registration`].
    fn extend_poi_types(&self, _event: &mut registration::ExtendPoiTypesEvent) {}
    /// `AddPackFindersEvent`: adds data packs to the server pack list. Runs after the mod
    /// lifecycle, when the server builds its pack list. See [`registration`].
    fn add_pack_finders(&self, _event: &mut registration::AddPackFindersEvent) {}
    /// The files of the data pack of this mod, usually [`include_data_pack!`]. They load as mod
    /// resources, below the data packs of the world. The default is no pack. See [`data_pack`].
    fn data_pack(&self) -> data_pack::PackFiles {
        &[]
    }
    /// `RegisterCapabilitiesEvent`: registers capability providers. The host calls it once per
    /// listener priority, from `EventPriority::Highest` to `Lowest`, for every mod in load order
    /// before the next priority; [`phase`](capabilities::RegisterCapabilitiesEvent::phase) tells
    /// which. Runs after `dedicated_server_setup` of every mod, before `ExtendPoiTypesEvent`. See
    /// [`capabilities`].
    fn register_capabilities(&self, _event: &mut capabilities::RegisterCapabilitiesEvent) {}
    /// `RegisterDataMapTypesEvent`: registers data map types. Runs after
    /// `RegisterCapabilitiesEvent`, before `ExtendPoiTypesEvent`. See [`data_maps`].
    fn register_data_map_types(&self, _event: &mut data_maps::RegisterDataMapTypesEvent) {}
}

#[doc(hidden)]
pub struct ModRegistration(pub &'static dyn NativeMod);

inventory::collect!(ModRegistration);

/// Registers a [`NativeMod`] value so that the server initializes it at startup.
#[macro_export]
macro_rules! register_mod {
    ($native_mod:expr) => {
        $crate::inventory::submit! {
            $crate::ModRegistration(&$native_mod)
        }
    };
}

/// A registration of [`NativeMod::init`], applied to the context of the mod on each server.
type Registration = Box<dyn Fn(&Context) + Send + Sync>;

/// What a mod registers during [`NativeMod::init`].
///
/// The server applies the registrations in the mod's name after the last `init`, and again on
/// each later server of the process, except the content registrations
/// ([`ModInit::register_block`], [`ModInit::register_item`], [`ModInit::register_entity_type`]
/// and [`ModInit::register_tag`]), which apply at once, once per process, and return a `Result`.
///
/// `ModInit` keeps the first content registration error, even if the mod ignores the `Result`.
/// After `init` returns, the server logs that error with the mod id and stops before the content
/// phase, as it does for a mod id conflict. A mod can still read the `Result` to log more detail
/// or to skip the rest of its content, but it cannot make the server start without that content.
///
/// This crate is the native API for mods. It passes `pumpkin-core` types through.
pub struct ModInit {
    id: &'static str,
    /// The registry namespace of the mod, `DeferredRegister#getNamespace`.
    namespace: String,
    /// The content that this `init` registered, in registration order. A tag is not an entry.
    entries: Vec<(ContentKind, Identifier)>,
    data_root: PathBuf,
    registrations: Vec<Registration>,
    content_error: Option<ContentRegistrationError>,
    config_dir: PathBuf,
    configs: Vec<Arc<config::ModConfig>>,
    /// The mod whose config hooks run, `None` when a test drives `init` without a server.
    owner: Option<&'static dyn NativeMod>,
}

/// The first content registration that failed in a mod's [`NativeMod::init`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentRegistrationError {
    /// The mod whose `init` made the registration.
    pub mod_id: &'static str,
    /// The registry of the content: block, item or entity type.
    pub kind: ContentKind,
    /// The name passed to the registration. A tag name starts with `#`, for example
    /// `#mymod:ores`.
    pub name: String,
    /// What the registry returned.
    pub error: RegistryError,
}

impl fmt::Display for ContentRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "native mod \"{}\" cannot register the {} \"{}\": {}",
            self.mod_id, self.kind, self.name, self.error
        )
    }
}

impl std::error::Error for ContentRegistrationError {}

impl ModInit {
    /// Creates the registration handle of the mod `id`. The server does this for each mod; the
    /// method is public for tests that drive [`NativeMod::init`] without a server. The commands,
    /// events, permissions and services a test registers are dropped.
    #[doc(hidden)]
    #[must_use]
    pub fn new(id: &'static str) -> Self {
        Self {
            id,
            namespace: id.to_owned(),
            entries: Vec::new(),
            // Must agree with `Context::get_data_folder`, which is not reachable without a server.
            data_root: Path::new("plugins").join("data"),
            registrations: Vec::new(),
            content_error: None,
            // `FMLPaths.CONFIGDIR`: the `config` folder in the working directory of the server.
            config_dir: PathBuf::from("config"),
            configs: Vec::new(),
            owner: None,
        }
    }

    /// See [`Context::register_command`].
    pub fn register_command(
        &mut self,
        node: impl Into<CommandDetachedNode>,
        permission: impl Into<String>,
    ) {
        let node = node.into();
        let permission = permission.into();
        self.registrations.push(Box::new(move |cx| {
            cx.register_command(node.clone(), permission.clone());
        }));
    }

    /// See [`Context::register_command_with_aliases`].
    pub fn register_command_with_aliases(
        &mut self,
        node: impl Into<CommandDetachedNode>,
        aliases: &[String],
        permission: impl Into<String>,
    ) {
        let node = node.into();
        let aliases = aliases.to_vec();
        let permission = permission.into();
        self.registrations.push(Box::new(move |cx| {
            cx.register_command_with_aliases(node.clone(), &aliases, permission.clone());
        }));
    }

    /// Registers a handler for the event `E`, like `IEventBus#addListener` of `NeoForge`.
    ///
    /// The dispatch calls the blocking handlers from [`EventPriority::Highest`] to
    /// [`EventPriority::Lowest`], in registration order inside one priority, and then the
    /// non-blocking handlers in the same order. A blocking handler gets the event by mutable
    /// reference, and the server acts on the fields as the last handler left them. A handler
    /// without `receive_canceled` does not run once a handler before it cancelled the event, as a
    /// `NeoForge` listener without `receiveCanceled`.
    ///
    /// Handlers are synchronous inside the async server: the future a handler returns runs to the
    /// end before the next handler. A handler that needs a world call uses
    /// `futures::executor::block_on(tokio::task::unconstrained(..))`, as
    /// [`ModInit::register_service`] does, and never holds a lock of its own state across a fire.
    pub fn register_event<E: Payload + 'static, H: EventHandler<E> + 'static>(
        &mut self,
        handler: Arc<H>,
        priority: EventPriority,
        blocking: bool,
        receive_canceled: bool,
    ) {
        self.registrations.push(Box::new(move |cx| {
            cx.register_event_with::<E, H>(
                handler.clone(),
                priority.clone(),
                blocking,
                receive_canceled,
            );
        }));
    }

    /// Registers a handler for the concrete parent event `P` and for each event that names `P` in
    /// `Payload::get_parent_names_static`, as a `NeoForge` listener on a parent class receives the
    /// subclasses. The handler gets the subclass struct as `dyn Payload` and downcasts it with
    /// `<dyn Payload>::downcast_mut`. The order and the flags are those of
    /// [`ModInit::register_event`].
    pub fn register_parent_event<P: Payload + 'static, H: ParentEventHandler + 'static>(
        &mut self,
        handler: Arc<H>,
        priority: EventPriority,
        blocking: bool,
        receive_canceled: bool,
    ) {
        self.registrations.push(Box::new(move |cx| {
            cx.register_parent_event::<P, H>(
                handler.clone(),
                priority.clone(),
                blocking,
                receive_canceled,
            );
        }));
    }

    /// See [`Context::register_permission`].
    pub fn register_permission(&mut self, permission: Permission) {
        self.registrations.push(Box::new(move |cx| {
            if let Err(err) = cx.register_permission(permission.clone()) {
                error!("[ironpumpkin] {}: {err}", cx.get_metadata().name);
            }
        }));
    }

    /// See [`Context::register_service`]. The service is registered before the first world
    /// loads, so plugins find it from their `on_load`.
    pub fn register_service<T: Payload + 'static>(
        &mut self,
        name: impl Into<String>,
        service: Arc<T>,
    ) {
        let name = name.into();
        self.registrations.push(Box::new(move |cx| {
            // The startup hook runs synchronously in `Server::new`, inside the runtime's
            // `block_on`. Blocking is safe: no plugin has loaded yet, so the services lock is
            // uncontended. `unconstrained` keeps an exhausted coop budget from spinning.
            futures::executor::block_on(tokio::task::unconstrained(
                cx.register_service(name.clone(), service.clone()),
            ));
        }));
    }

    /// Registers a custom block and its behaviour, if the [`BlockBuilder`](content::BlockBuilder)
    /// has one.
    ///
    /// Content registers at once, not when `init` returns: the server freezes the content
    /// registry after the last mod's `init` and before the first world loads. The registry
    /// allocates the id when it freezes.
    ///
    /// # Errors
    ///
    /// Returns the [`RegistryError`] of the registry: the name is invalid, uses the `minecraft`
    /// namespace or is already registered as a block, the display state is not a vanilla state, a
    /// property is invalid, a tag in the `minecraft` namespace or without one is unknown, a tag
    /// name is malformed, or the registry is frozen. A mod tag is not checked here: the freeze
    /// fails for a mod tag that no mod registers, and its error names the block but not the mod.
    pub fn register_block(&mut self, block: content::BlockBuilder) -> Result<(), RegistryError> {
        let name = block.name().to_owned();
        self.keep_content_error(ContentKind::Block, name, block.register())
    }

    /// Registers a custom item and its behaviour, if the [`ItemBuilder`](content::ItemBuilder) has
    /// one. It applies at once, like [`ModInit::register_block`].
    ///
    /// # Errors
    ///
    /// Returns the [`RegistryError`] of the registry: the name is invalid, uses the `minecraft`
    /// namespace or is already registered as an item, the display item is not a vanilla item, a tag
    /// in the `minecraft` namespace or without one is unknown, a tag name is malformed, or the
    /// registry is frozen. The block that the item places and a mod tag are not checked here: the
    /// freeze checks them, and its error names the item but not the mod.
    pub fn register_item(&mut self, item: content::ItemBuilder) -> Result<(), RegistryError> {
        let name = item.name().to_owned();
        self.keep_content_error(ContentKind::Item, name, item.register())
    }

    /// Registers a custom entity type and the factory that spawns it. Pass an
    /// [`EntityTypeBuilder`](content::EntityTypeBuilder). It applies at once, like
    /// [`ModInit::register_block`]. See [`pumpkin_core::entity::custom::register_entity_type`].
    ///
    /// # Errors
    ///
    /// Returns the [`RegistryError`] of the registry: the name is invalid, uses the `minecraft`
    /// namespace or is already registered as an entity type, the display type is not a vanilla
    /// type, a dimension is not positive and finite, a tag in the `minecraft` namespace or without
    /// one is unknown, a tag name is malformed, or the registry is frozen. A mod tag is not checked
    /// here: the freeze fails for a mod tag that no mod registers, and its error names the type
    /// but not the mod.
    pub fn register_entity_type(
        &mut self,
        definition: impl Into<EntityTypeDefinition>,
        factory: EntityFactory,
    ) -> Result<(), RegistryError> {
        let definition = definition.into();
        let name = definition.name.clone();
        self.keep_content_error(
            ContentKind::EntityType,
            name,
            custom::register_entity_type(definition, factory),
        )
    }

    /// Registers a tag of the mod, with the members that the [`TagBuilder`](content::TagBuilder)
    /// lists. It applies at once, like [`ModInit::register_block`]. A block, item or entity type
    /// joins the tag with `.tag(..)` on its builder, before or after this call.
    ///
    /// # Errors
    ///
    /// Returns the [`RegistryError`] of the registry: the name is invalid, uses the `minecraft`
    /// namespace or is already registered as a tag of this registry, a vanilla member does not
    /// exist, or the registry is frozen. A generated tag of the registry, such as `c:ores`, counts
    /// as registered. Custom members are not checked here: the freeze checks them.
    pub fn register_tag(&mut self, tag: content::TagBuilder) -> Result<(), RegistryError> {
        let definition: dynamic::TagDefinition = tag.into();
        let (kind, name) = (definition.kind, format!("#{}", definition.name));
        self.keep_content_error(kind, name, dynamic::register_tag(definition))
    }

    /// Accepts a creative mode tab and ignores it, so a port can keep its registration. The call
    /// logs one line and returns `Ok`.
    ///
    /// `NeoForge`: an entry of the `minecraft:creative_mode_tab` registry, for example from
    /// `DeferredRegister.create(Registries.CREATIVE_MODE_TAB, modid)`. A creative tab is client
    /// UI: a dedicated server never reads it, and the server sends nothing for it.
    ///
    /// # Errors
    ///
    /// None: the `Result` keeps the shape of the other registrations.
    pub fn register_creative_mode_tab(
        &mut self,
        name: impl Into<String>,
    ) -> Result<(), RegistryError> {
        info!(
            "[ironpumpkin] {}: creative mode tab \"{}\" ignored: creative tabs are client UI",
            self.id,
            name.into()
        );
        Ok(())
    }

    /// The registry namespace of the mod: the `namespace` of its `neoforge.mods.toml`, or the mod
    /// id. The registrations take names as written, so a mod puts this value in front of each
    /// name itself.
    ///
    /// The namespace is one per mod, not one per `DeferredRegister`. After `init`,
    /// [`ModList`] gives it as `ModInfo::namespace`.
    ///
    /// `NeoForge`: `DeferredRegister#getNamespace`, which the `DeferredRegister` puts in front of
    /// each name.
    #[must_use]
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The names of the content that this mod registered with [`ModInit`] in a registry, in
    /// registration order. A failed registration is not listed, and neither is a tag. Content that
    /// a handler of `RegisterEvent` registers is not listed. This method answers inside `init`;
    /// after it, [`registry::mod_entries`] gives the same list.
    ///
    /// The list is one per mod and registry, not one per `DeferredRegister`: two registers of the
    /// same registry give one merged list.
    ///
    /// `NeoForge`: `DeferredRegister#getEntries`, the holders of one `DeferredRegister`.
    #[must_use]
    pub fn entries(&self, kind: ContentKind) -> Vec<Identifier> {
        self.entries
            .iter()
            .filter(|(entry_kind, _)| *entry_kind == kind)
            .map(|(_, name)| name.clone())
            .collect()
    }

    /// The registry of this kind. `NeoForge`: `DeferredRegister#getRegistry`.
    #[must_use]
    pub const fn registry(&self, kind: ContentKind) -> registry::Registry {
        registry::Registry::of(kind)
    }

    /// The key of the registry of this kind, the kind itself. See [`registry::Registry::key`].
    ///
    /// `NeoForge`: `DeferredRegister#getRegistryKey`.
    #[must_use]
    pub const fn registry_key(&self, kind: ContentKind) -> ContentKind {
        self.registry(kind).key()
    }

    /// The name of the registry of this kind, for example `minecraft:block`.
    ///
    /// `NeoForge`: `DeferredRegister#getRegistryName`.
    #[must_use]
    pub const fn registry_name(&self, kind: ContentKind) -> Identifier {
        self.registry(kind).name()
    }

    /// Passes `result` through and keeps its error if it is the first one of this mod.
    fn keep_content_error(
        &mut self,
        kind: ContentKind,
        name: String,
        result: Result<(), RegistryError>,
    ) -> Result<(), RegistryError> {
        if result.is_ok()
            && !name.starts_with('#')
            && let Ok(entry) = Identifier::parse(&name)
        {
            self.entries.push((kind, entry));
        }
        if let Err(error) = &result {
            self.content_error
                .get_or_insert_with(|| ContentRegistrationError {
                    mod_id: self.id,
                    kind,
                    name,
                    error: error.clone(),
                });
        }
        result
    }

    /// See [`Context::get_data_folder`]: `plugins/data/<mod id>`, created on first use.
    #[must_use]
    pub fn get_data_folder(&self) -> PathBuf {
        let path = self.data_root.join(self.id);
        if !path.exists() {
            let _ = std::fs::create_dir_all(&path);
        }
        path
    }

    /// See [`Context::init_log`]. A mod linked into the server binary shares the server's
    /// tracing subscriber, so its log lines already reach the server log; the subscriber is
    /// installed only when the server has none.
    pub fn init_log(&mut self) {
        // `Context::init_log` keeps a global subscriber that is already set (`try_init`), so two
        // servers that start at the same time cannot both install one.
        self.registrations.push(Box::new(Context::init_log));
    }
}

/// A native mod with the id that the mod list knows it by.
pub(crate) struct LoadedMod<'a> {
    pub(crate) native_mod: &'static dyn NativeMod,
    pub(crate) mod_id: &'a str,
}

/// The linked mods by mod id, and the mod list in load order.
type Loaded = (HashMap<String, &'static dyn NativeMod>, ModList);

/// The native mods of `mod_list` in load order.
fn in_order<'a>(
    by_id: &HashMap<String, &'static dyn NativeMod>,
    mod_list: &'a ModList,
) -> Vec<LoadedMod<'a>> {
    mod_list
        .get_sorted_mods()
        .iter()
        .filter_map(|info| {
            by_id.get(&info.mod_id).map(|native_mod| LoadedMod {
                native_mod: *native_mod,
                mod_id: &info.mod_id,
            })
        })
        .collect()
}

/// The linked mods in load order. Fails on an invalid or duplicate id, an invalid
/// `neoforge.mods.toml`, an unmet dependency or an ordering cycle.
pub fn mods() -> Result<Vec<&'static dyn NativeMod>, String> {
    let (by_id, mod_list) = load(linked_mods())?;
    Ok(in_order(&by_id, &mod_list)
        .into_iter()
        .map(|loaded| loaded.native_mod)
        .collect())
}

fn linked_mods() -> Vec<&'static dyn NativeMod> {
    inventory::iter::<ModRegistration>
        .into_iter()
        .map(|registration| registration.0)
        .collect()
}

/// Reads the metadata of `mods`, checks the ids and the dependencies, and orders the mods and
/// the system mods ([`mod_list::sort`]).
fn load(mods: Vec<&'static dyn NativeMod>) -> Result<Loaded, String> {
    let mut infos = mod_list::system_mods();
    let system_count = infos.len();
    let mut by_id = HashMap::new();
    for native_mod in mods {
        let info = mod_info(native_mod)?;
        by_id.insert(info.mod_id.clone(), native_mod);
        infos.push(info);
    }
    let mut by_name: Vec<&ModInfo> = infos.iter().collect();
    by_name.sort_by(|a, b| a.mod_id.cmp(&b.mod_id));
    if let Some(pair) = by_name
        .windows(2)
        .find(|pair| pair[0].mod_id == pair[1].mod_id)
    {
        let kind = if infos[..system_count]
            .iter()
            .any(|system| system.mod_id == pair[0].mod_id)
        {
            "the system mod and the native mod"
        } else {
            "native mods"
        };
        return Err(format!(
            "{kind} \"{} {}\" and \"{} {}\" share the id \"{}\"",
            pair[0].display_name,
            pair[0].version,
            pair[1].display_name,
            pair[1].version,
            pair[0].mod_id
        ));
    }
    mod_list::check_dependencies(&infos)?;
    let order = mod_list::sort(&infos)?;
    let mut slots: Vec<Option<ModInfo>> = infos.into_iter().map(Some).collect();
    let sorted = order.into_iter().filter_map(|i| slots[i].take()).collect();
    Ok((by_id, ModList::new(sorted)))
}

/// The metadata of a mod: its `neoforge.mods.toml`, or its trait methods.
fn mod_info(native_mod: &dyn NativeMod) -> Result<ModInfo, String> {
    let (id, display_name, version) = (
        native_mod.id(),
        native_mod.display_name(),
        native_mod.version(),
    );
    if let Some(text) = native_mod.mods_toml() {
        return mods_toml::parse(text, id, version).map_err(|err| {
            format!(
                "native mod \"{display_name} {version}\" has an invalid neoforge.mods.toml: {err}"
            )
        });
    }
    if !is_valid_id(id) {
        return Err(format!(
            "native mod \"{display_name} {version}\" has the invalid id \"{id}\": use only a-z \
             0-9 _ . -"
        ));
    }
    Ok(ModInfo::plain(id, display_name, version))
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

/// Runs [`NativeMod::init`] of `native_mod` and returns what it registered, or the first content
/// registration error. [`init_mods`] stops the server on that error.
#[doc(hidden)]
pub fn init_mod(native_mod: &dyn NativeMod) -> Result<ModInit, ContentRegistrationError> {
    run_init(native_mod, ModInit::new(native_mod.id()))
}

fn run_init(
    native_mod: &dyn NativeMod,
    mut init: ModInit,
) -> Result<ModInit, ContentRegistrationError> {
    if let Some(info) = mod_info(native_mod)
        .ok()
        .filter(|info| info.mod_id == init.id)
    {
        init.namespace = info.namespace;
    }
    native_mod.init(&mut init);
    init.content_error.take().map_or(Ok(init), Err)
}

fn refuse_to_start(reason: &dyn fmt::Display) -> ! {
    error!("[ironpumpkin] {reason}; refusing to start");
    std::process::exit(1);
}

fn native_mod_infos(mods: &[LoadedMod], mod_list: &ModList) -> Vec<NativeModInfo> {
    mods.iter()
        .filter_map(|loaded| {
            let info = mod_list.get_mod_container_by_id(loaded.mod_id)?;
            Some(NativeModInfo {
                id: info.mod_id.clone(),
                display_name: info.display_name.clone(),
                version: info.version.to_string(),
                client_required: loaded.native_mod.client_required(),
            })
        })
        .collect()
}

/// What the mod loading leaves for each server of the process.
struct LoadedMods {
    /// The registrations of each mod's `init`, in load order.
    mods: Vec<ModRegistrations>,
    configs: Vec<Arc<config::ModConfig>>,
    channels: ModChannels,
}

struct ModRegistrations {
    metadata: PluginMetadata,
    registrations: Vec<Registration>,
}

impl LoadedMods {
    /// Applies the registrations of every mod's `init` to `server`, in load order.
    fn register(&self, server: &Arc<Server>) {
        for loaded in &self.mods {
            let cx = startup::create_context(server, loaded.metadata.clone());
            for registration in &loaded.registrations {
                registration(&cx);
            }
        }
    }
}

static LOADED: OnceLock<LoadedMods> = OnceLock::new();

/// Loads the linked mods with the first server of the process, then prepares `server` for them.
///
/// The mod loading runs once per process, as on `NeoForge`: it calls `init` of every mod in load
/// order, applies its registrations to the first server, fires `RegisterEvent` through that
/// server, runs the [`lifecycle`] with the Local configs and fires
/// `RegisterPayloadHandlersEvent`. A later server gets the same registrations and payload
/// channels. Every server then loads the Synced configs and starts the config polling, as
/// `ServerLifecycleHooks.handleServerAboutToStart` loads `SYNCED` for each server.
///
/// It stops the process if the mods conflict, a dependency is unmet, a mod fails to register its
/// content or a config cannot load. Set as the startup hook of `pumpkin-core`.
pub fn init_mods(server: &Arc<Server>) {
    let mut first = false;
    let loaded = LOADED.get_or_init(|| {
        first = true;
        load_mods(server)
    });
    if !first {
        loaded.register(server);
        // Same blocking pattern as `ModInit::register_service`: the hook runs inside `Server::new`.
        futures::executor::block_on(tokio::task::unconstrained(
            network_events::add_payload_handlers(server, &loaded.channels),
        ));
    }
    config::load(&loaded.configs, ConfigType::Synced).unwrap_or_else(|err| refuse_to_start(&err));
    config::start(server, loaded.configs.clone());
}

/// The mod loading of [`init_mods`], with the first server.
fn load_mods(server: &Arc<Server>) -> LoadedMods {
    let (by_id, mod_list) = load(linked_mods()).unwrap_or_else(|err| refuse_to_start(&err));
    mod_list.set();
    let mod_list = ModList::get();
    let mods = in_order(&by_id, mod_list);
    startup::set_native_mods(native_mod_infos(&mods, mod_list));
    let mut configs = Vec::new();
    let mut registrations = Vec::new();
    let mut entries = HashMap::new();
    for loaded in &mods {
        let Some(info) = mod_list.get_mod_container_by_id(loaded.mod_id) else {
            continue;
        };
        let mut init = ModInit::new(loaded.mod_id);
        init.owner = Some(loaded.native_mod);
        let mut init =
            run_init(loaded.native_mod, init).unwrap_or_else(|err| refuse_to_start(&err));
        configs.append(&mut init.configs);
        entries.insert(loaded.mod_id.to_owned(), std::mem::take(&mut init.entries));
        registrations.push(ModRegistrations {
            metadata: PluginMetadata {
                name: info.mod_id.clone(),
                version: info.version.to_string(),
                authors: info.authors.iter().cloned().collect(),
                description: info.description.clone(),
                dependencies: Vec::new(),
                permissions: Vec::new(),
            },
            registrations: init.registrations,
        });
    }
    registry::set_mod_entries(entries);
    let mut loaded = LoadedMods {
        mods: registrations,
        configs,
        channels: ModChannels::default(),
    };
    loaded.register(server);
    // Same blocking pattern as `ModInit::register_service`: the hook runs inside `Server::new`.
    let fire_register = |registry| {
        futures::executor::block_on(tokio::task::unconstrained(
            server
                .plugin_manager
                .fire_with(server, || RegisterEvent::new(registry)),
        ))
    };
    let register_payload_handlers = || {
        loaded.channels = futures::executor::block_on(tokio::task::unconstrained(
            network_events::register_payload_handlers(server),
        ));
    };
    let added_packs = lifecycle::run(
        &mods,
        mod_list,
        &loaded.configs,
        fire_register,
        register_payload_handlers,
    )
    .unwrap_or_else(|err| refuse_to_start(&err));
    let mut data_packs = data_pack::of_mods(&mods);
    data_packs.extend(added_packs);
    mod_packs::set_mod_data_packs(data_packs);
    config::publish_synced(&loaded.configs).unwrap_or_else(|err| refuse_to_start(&err));
    let names: Vec<String> = startup::native_mods()
        .iter()
        .map(|native_mod| {
            format!(
                "{} (client_required = {})",
                native_mod.id, native_mod.client_required
            )
        })
        .collect();
    info!(
        "[ironpumpkin] loaded {} native mod{}{}",
        names.len(),
        if names.len() == 1 { "" } else { "s" },
        if names.is_empty() {
            String::new()
        } else {
            format!(": {}", names.join(", "))
        }
    );
    loaded
}

#[cfg(test)]
mod tests {
    use std::{
        any::Any,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use crate::{
        command::argument_builder::command, event::Payload, permission::PermissionDefault,
    };

    use super::{ModInit, NativeMod, in_order, load, mods, native_mod_infos};

    static INITS: AtomicUsize = AtomicUsize::new(0);

    struct TestMod(&'static str);

    impl NativeMod for TestMod {
        fn id(&self) -> &'static str {
            self.0
        }

        fn display_name(&self) -> &'static str {
            "Test mod"
        }

        fn version(&self) -> &'static str {
            "1.0.0"
        }

        fn init(&self, cx: &mut ModInit) {
            INITS.fetch_add(1, Ordering::Relaxed);
            cx.register_permission(pumpkin_util::permission::Permission::new(
                &format!("{}:ping", self.0),
                "Test permission.",
                PermissionDefault::Allow,
            ));
        }
    }

    struct ServerOnlyMod;

    impl NativeMod for ServerOnlyMod {
        fn id(&self) -> &'static str {
            "server-only-mod"
        }

        fn display_name(&self) -> &'static str {
            "Server-only mod"
        }

        fn version(&self) -> &'static str {
            "2.0.0"
        }

        fn client_required(&self) -> bool {
            false
        }

        fn init(&self, _cx: &mut ModInit) {}
    }

    static DEFAULT: TestMod = TestMod("default-mod");
    static SERVER_ONLY: ServerOnlyMod = ServerOnlyMod;

    #[test]
    fn mods_are_client_required_unless_they_opt_out() {
        let (by_id, mod_list) = load(vec![&SERVER_ONLY, &DEFAULT]).unwrap();
        let infos: Vec<(String, bool)> = native_mod_infos(&in_order(&by_id, &mod_list), &mod_list)
            .into_iter()
            .map(|info| (info.id, info.client_required))
            .collect();
        assert_eq!(
            infos,
            [
                ("default-mod".to_owned(), true),
                ("server-only-mod".to_owned(), false)
            ]
        );
    }

    static DUPLICATE_A: TestMod = TestMod("dup-mod");
    static DUPLICATE_B: TestMod = TestMod("dup-mod");
    static INVALID: TestMod = TestMod("Bad Id");

    crate::register_mod!(TestMod("zeta-mod"));
    crate::register_mod!(TestMod("alpha-mod"));

    #[test]
    fn collects_registered_mods_in_id_order_and_runs_init() {
        let mods = mods().unwrap();
        let ids: Vec<&str> = mods.iter().map(|native_mod| native_mod.id()).collect();
        assert_eq!(ids, ["alpha-mod", "zeta-mod"]);

        let mut init = ModInit::new(mods[0].id());
        mods[0].init(&mut init);
        assert_eq!(INITS.load(Ordering::Relaxed), 1);
        assert_eq!(init.registrations.len(), 1);
    }

    #[test]
    fn rejects_duplicate_and_invalid_ids() {
        let duplicate = load(vec![&DUPLICATE_A, &DUPLICATE_B]).err().unwrap();
        assert!(
            duplicate.contains("share the id \"dup-mod\""),
            "{duplicate}"
        );
        let invalid = load(vec![&INVALID]).err().unwrap();
        assert!(invalid.contains("invalid id \"Bad Id\""), "{invalid}");
        let system = load(vec![&MINECRAFT]).err().unwrap();
        assert!(
            system.contains("the system mod and the native mod"),
            "{system}"
        );
    }

    static MINECRAFT: TestMod = TestMod("minecraft");

    /// A mod whose `neoforge.mods.toml` is authoritative over its trait methods.
    struct TomlMod(&'static str, &'static str);

    impl NativeMod for TomlMod {
        fn id(&self) -> &'static str {
            self.0
        }

        fn display_name(&self) -> &'static str {
            "Trait name"
        }

        fn version(&self) -> &'static str {
            "3.1.4"
        }

        fn mods_toml(&self) -> Option<&'static str> {
            Some(self.1)
        }

        fn init(&self, _cx: &mut ModInit) {}
    }

    static EXAMPLE: TomlMod = TomlMod(
        "example-mod",
        "license = \"MIT\"\n[[mods]]\nmodId = \"examplemod\"\nnamespace = \"example\"\n\
         version = \"${file.jarVersion}\"\ndisplayName = \"Example Mod\"\n",
    );
    static BAD_ID: TomlMod = TomlMod("bad", "license = \"MIT\"\n[[mods]]\nmodId = \"My-Mod\"\n");
    static NEEDS_GECKOLIB: TomlMod = TomlMod(
        "needy",
        "license = \"MIT\"\n[[mods]]\nmodId = \"needy\"\n[[dependencies.needy]]\nmodId = \"geckolib\"\n\
         versionRange = \"[4.0,5.0)\"\n",
    );
    static ALPHA_AFTER_ZETA: TomlMod = TomlMod(
        "alpha",
        "license = \"MIT\"\n[[mods]]\nmodId = \"alpha\"\n[[dependencies.alpha]]\nmodId = \"zeta\"\n\
         ordering = \"AFTER\"\n",
    );
    static ZETA: TestMod = TestMod("zeta");

    #[test]
    fn the_mods_toml_decides_the_metadata() {
        let (by_id, mod_list) = load(vec![&EXAMPLE, &DEFAULT]).unwrap();
        let example = mod_list.get_mod_container_by_id("examplemod").unwrap();
        assert_eq!(example.namespace, "example");
        assert_eq!(example.display_name, "Example Mod");
        assert_eq!(example.version.to_string(), "3.1.4");
        assert!(!mod_list.is_loaded("example-mod"));
        // A mod without a mods.toml is known by its trait methods.
        let default = mod_list.get_mod_container_by_id("default-mod").unwrap();
        assert_eq!(default.display_name, "Test mod");
        assert_eq!(default.namespace, "default-mod");
        let ids: Vec<&str> = in_order(&by_id, &mod_list)
            .iter()
            .map(|loaded| loaded.mod_id)
            .collect();
        assert_eq!(ids, ["default-mod", "examplemod"]);
        assert_eq!(mod_list.size(), 4);
    }

    #[test]
    fn a_bad_mods_toml_id_or_dependency_stops_the_load() {
        let bad_id = load(vec![&BAD_ID]).err().unwrap();
        assert!(bad_id.contains("invalid modId \"My-Mod\""), "{bad_id}");
        let missing = load(vec![&NEEDS_GECKOLIB]).err().unwrap();
        assert!(missing.contains("requires \"geckolib\""), "{missing}");
    }

    #[test]
    fn init_runs_in_dependency_order() {
        let (by_id, mod_list) = load(vec![&ALPHA_AFTER_ZETA, &ZETA]).unwrap();
        let ids: Vec<&str> = in_order(&by_id, &mod_list)
            .iter()
            .map(|loaded| loaded.mod_id)
            .collect();
        assert_eq!(ids, ["zeta", "alpha"]);
    }

    struct TestService;

    impl Payload for TestService {
        fn get_name_static() -> &'static str {
            "TestService"
        }

        fn get_name(&self) -> &'static str {
            Self::get_name_static()
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    #[test]
    fn records_a_command_with_aliases() {
        let mut init = ModInit::new("test-mod");
        init.register_command_with_aliases(
            command("ping", "Test command."),
            &["p".to_owned()],
            "command.ping",
        );
        assert_eq!(init.registrations.len(), 1);
    }

    #[test]
    fn records_a_service() {
        let mut init = ModInit::new("test-mod");
        init.register_service("test-mod:service", Arc::new(TestService));
        assert_eq!(init.registrations.len(), 1);
    }

    #[test]
    fn records_the_log_initialization() {
        let mut init = ModInit::new("test-mod");
        init.init_log();
        assert_eq!(init.registrations.len(), 1);
    }

    /// Collects the log lines of a test subscriber.
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Scenario "Creative tab" of `neoforge-registration`.
    #[test]
    fn a_creative_mode_tab_is_accepted_and_ignored() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || Capture(Arc::clone(&writer)))
            .finish();
        let mut init = ModInit::new("tab-mod");
        let result = tracing::subscriber::with_default(subscriber, || {
            init.register_creative_mode_tab("tab-mod:main")
        });
        assert_eq!(result, Ok(()));
        assert!(init.registrations.is_empty());
        let log = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(
            log.contains(
                "tab-mod: creative mode tab \"tab-mod:main\" ignored: creative tabs are client UI"
            ),
            "{log}"
        );
    }

    #[test]
    fn creates_the_data_folder_on_first_use() {
        let root = tempfile::tempdir().unwrap();
        let mut init = ModInit::new("test-mod");
        init.data_root = root.path().join("plugins").join("data");
        let expected = init.data_root.join("test-mod");
        assert!(!expected.exists());

        let folder = init.get_data_folder();
        assert_eq!(folder, expected);
        assert!(folder.is_dir());
        assert_eq!(init.get_data_folder(), expected);
        assert!(init.registrations.is_empty());
    }
}
