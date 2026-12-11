//! Typed permission nodes (`net.neoforged.neoforge.server.permission.nodes`).
//!
//! A [`PermissionNode`] has a value type (a boolean, an integer, a string or a component), a
//! default resolver and the dynamic context keys that a check can pass. [`PermissionApi`] is the
//! `PermissionAPI` of a server: it registers the nodes, and resolves a node for an online player
//! or for the UUID of an offline player. A server has one [`PermissionApi`], as `NeoForge` has one
//! `PermissionAPI`: [`PermissionApi::of`] gives the same instance to every mod, so a node of one
//! mod resolves through the handle of another and a node of the same name and type registered twice
//! is a duplicate.
//!
//! The Pumpkin permission manager stores booleans, so it decides a boolean node: the node of the
//! permission manager is `modid:path`, the first dot of the `NeoForge` name turned into a colon. An
//! attachment of the player for that node, or a wildcard or parent grant that covers it, wins
//! over the default resolver. For an online player the check goes through [`Player::has_permission`]:
//! the permission level of the player counts and a `PlayerPermissionCheckEvent` handler can grant
//! the node. The other types, and a boolean node with no attachment, take the
//! default resolver, as the default handler of `NeoForge` does. A wildcard that denies a node does
//! not win over the resolver: the manager gives no way to tell a denial from the default.

use std::{
    any::Any,
    collections::BTreeSet,
    fmt,
    marker::PhantomData,
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
};

use pumpkin_core::entity::player::Player;
use pumpkin_util::{
    permission::{Permission, PermissionDefault, PermissionLvl, PermissionManager},
    text::TextComponent,
};
use uuid::Uuid;

/// A value type of a permission node: `bool`, `i32`, `String` and [`TextComponent`].
pub trait PermissionValue: Clone + Send + Sync + 'static {
    /// The name of the type in `PermissionTypes`.
    const TYPE_NAME: &'static str;

    /// The value that the permission manager holds for `node`, if it has one.
    #[must_use]
    fn from_manager(_manager: &PermissionManager, _player: &Uuid, _node: &str) -> Option<Self> {
        None
    }

    /// The value that the server holds for `node` for an online player, if it has one.
    #[must_use]
    fn from_player(
        _manager: &PermissionManager,
        _player: &Arc<Player>,
        _node: &str,
    ) -> Option<Self> {
        None
    }
}

impl PermissionValue for bool {
    const TYPE_NAME: &'static str = "boolean";

    fn from_manager(manager: &PermissionManager, player: &Uuid, node: &str) -> Option<Self> {
        manager.has_permission_set(player, node).or_else(|| {
            manager
                .has_permission(player, node, PermissionLvl::Zero)
                .then_some(true)
        })
    }

    /// `Player::has_permission` decides a grant: it reads the attachment, the wildcards and the
    /// permission level of the player, and fires `PlayerPermissionCheckEvent`. It reads an
    /// attachment of the node first, so a check that is not granted while the player has one is a
    /// denial: the attachment denies, or a handler denied over an attachment that grants. Both
    /// win over the default resolver. Without a server no check ran: the attachment decides.
    fn from_player(manager: &PermissionManager, player: &Arc<Player>, node: &str) -> Option<Self> {
        let attached = manager.has_permission_set(&player.gameprofile.id, node);
        let Some(server) = player.world().server.upgrade() else {
            return attached;
        };
        if player.has_permission(&server, node) {
            return Some(true);
        }
        attached.map(|_| false)
    }
}

impl PermissionValue for i32 {
    const TYPE_NAME: &'static str = "integer";
}

impl PermissionValue for String {
    const TYPE_NAME: &'static str = "string";
}

impl PermissionValue for TextComponent {
    const TYPE_NAME: &'static str = "component";
}

/// `PermissionType<T>`: the value type of a node.
#[derive(Debug)]
pub struct PermissionType<T: PermissionValue>(PhantomData<fn() -> T>);

impl<T: PermissionValue> PermissionType<T> {
    /// `typeName`.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        T::TYPE_NAME
    }
}

/// `PermissionTypes`.
pub struct PermissionTypes;

impl PermissionTypes {
    pub const BOOLEAN: PermissionType<bool> = PermissionType(PhantomData);
    pub const INTEGER: PermissionType<i32> = PermissionType(PhantomData);
    pub const STRING: PermissionType<String> = PermissionType(PhantomData);
    pub const COMPONENT: PermissionType<TextComponent> = PermissionType(PhantomData);

    /// `getTypeByName`: whether `name` is the name of a type.
    #[must_use]
    pub fn is_type_name(name: &str) -> bool {
        [
            bool::TYPE_NAME,
            i32::TYPE_NAME,
            String::TYPE_NAME,
            TextComponent::TYPE_NAME,
        ]
        .contains(&name)
    }
}

/// `PermissionDynamicContextKey<T>`: the name of a value that a check passes with it, such as the
/// dimension of a command, and how to write it as a string.
pub struct PermissionDynamicContextKey<T: Send + Sync + 'static> {
    name: &'static str,
    serializer: fn(&T) -> String,
}

impl<T: Send + Sync + 'static> PermissionDynamicContextKey<T> {
    #[must_use]
    pub const fn new(name: &'static str, serializer: fn(&T) -> String) -> Self {
        Self { name, serializer }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// `createContext`.
    #[must_use]
    pub fn create_context(&self, value: T) -> PermissionDynamicContext {
        PermissionDynamicContext {
            key: self.name,
            serialized: (self.serializer)(&value),
            value: Arc::new(value),
        }
    }
}

/// `PermissionDynamicContext<T>`: a value of a dynamic context key.
#[derive(Clone)]
pub struct PermissionDynamicContext {
    key: &'static str,
    serialized: String,
    value: Arc<dyn Any + Send + Sync>,
}

impl PermissionDynamicContext {
    /// The name of the key.
    #[must_use]
    pub const fn key_name(&self) -> &'static str {
        self.key
    }

    /// `getSerializedValue`.
    #[must_use]
    pub fn serialized_value(&self) -> &str {
        &self.serialized
    }

    /// `getValue`: the value, when `key` is the key of this context.
    #[must_use]
    pub fn value<T: Send + Sync + 'static>(
        &self,
        key: &PermissionDynamicContextKey<T>,
    ) -> Option<&T> {
        if key.name != self.key {
            return None;
        }
        self.value.downcast_ref()
    }
}

impl PartialEq for PermissionDynamicContext {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.serialized == other.serialized
    }
}

impl fmt::Debug for PermissionDynamicContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.key, self.serialized)
    }
}

/// `PermissionNode.PermissionResolver<T>`: the default value of a node for an online player (the
/// `Player`) or an offline one (`None` and the UUID), with the dynamic contexts of the check.
pub type PermissionResolver<T> =
    Arc<dyn Fn(Option<&Player>, Uuid, &[PermissionDynamicContext]) -> T + Send + Sync>;

/// `PermissionNode<T>`.
pub struct PermissionNode<T: PermissionValue> {
    name: String,
    default_resolver: PermissionResolver<T>,
    dynamics: Vec<&'static str>,
    readable_name: Option<TextComponent>,
    description: Option<TextComponent>,
}

impl<T: PermissionValue> PermissionNode<T> {
    /// A node named `mod_id.node_name`, such as `examplemod.shop.buy`.
    #[must_use]
    pub fn new(
        mod_id: &str,
        node_name: &str,
        default_resolver: impl Fn(Option<&Player>, Uuid, &[PermissionDynamicContext]) -> T
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            name: format!("{mod_id}.{node_name}"),
            default_resolver: Arc::new(default_resolver),
            dynamics: Vec::new(),
            readable_name: None,
            description: None,
        }
    }

    /// Adds a dynamic context key that a check of the node can pass.
    #[must_use]
    pub fn with_dynamic<K: Send + Sync + 'static>(
        mut self,
        key: &PermissionDynamicContextKey<K>,
    ) -> Self {
        self.dynamics.push(key.name);
        self
    }

    /// `setInformation`: a name and a description that a permission handler can show.
    #[must_use]
    pub fn set_information(
        mut self,
        readable_name: TextComponent,
        description: TextComponent,
    ) -> Self {
        self.readable_name = Some(readable_name);
        self.description = Some(description);
        self
    }

    /// `getNodeName`.
    #[must_use]
    pub fn node_name(&self) -> &str {
        &self.name
    }

    /// `getType`: the name of the value type.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        T::TYPE_NAME
    }

    /// `getDynamics`: the names of the dynamic context keys.
    #[must_use]
    pub fn dynamics(&self) -> &[&'static str] {
        &self.dynamics
    }

    /// `getReadableName`.
    #[must_use]
    pub const fn readable_name(&self) -> Option<&TextComponent> {
        self.readable_name.as_ref()
    }

    /// `getDescription`.
    #[must_use]
    pub const fn description(&self) -> Option<&TextComponent> {
        self.description.as_ref()
    }

    /// `getDefaultResolver`.
    #[must_use]
    pub fn default_resolver(&self) -> &PermissionResolver<T> {
        &self.default_resolver
    }

    /// The node in the permission manager of Pumpkin: `modid:path`.
    #[must_use]
    pub fn manager_node(&self) -> String {
        self.name.replacen('.', ":", 1)
    }
}

impl<T: PermissionValue> PartialEq for PermissionNode<T> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

/// An error of [`PermissionApi`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionError {
    /// `UnregisteredPermissionException`: the node is not registered.
    Unregistered(String),
    /// A node of this name and type is registered. A node of the same name and another type is
    /// another node, as in `NeoForge`, where `PermissionNode.equals` compares the name and the type.
    Duplicate(String),
}

impl fmt::Display for PermissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unregistered(node) => write!(f, "permission node {node} is not registered"),
            Self::Duplicate(node) => write!(f, "permission node {node} is already registered"),
        }
    }
}

impl std::error::Error for PermissionError {}

/// The `PermissionApi` of each server, by its permission manager. A process has one server, so the
/// list holds one entry. The API holds its manager weakly and `of` drops the entries of a manager
/// that is gone, so the list does not keep the managers of old servers alive.
static APIS: LazyLock<Mutex<Vec<Arc<PermissionApi>>>> = LazyLock::new(|| Mutex::new(Vec::new()));

/// `PermissionAPI`: the nodes of a server and their resolution over its permission manager.
pub struct PermissionApi {
    manager: Weak<PermissionManager>,
    /// The name and the type name of each registered node.
    nodes: Mutex<BTreeSet<(String, &'static str)>>,
}

impl PermissionApi {
    fn new(manager: &Arc<PermissionManager>) -> Self {
        Self {
            manager: Arc::downgrade(manager),
            nodes: Mutex::new(BTreeSet::new()),
        }
    }

    /// The API of the server that owns `manager`, its `permission_manager`. Every caller gets the
    /// same instance, so the mods of a server share one registry of nodes.
    #[must_use]
    pub fn of(manager: &Arc<PermissionManager>) -> Arc<Self> {
        let mut apis = APIS.lock().unwrap_or_else(PoisonError::into_inner);
        apis.retain(|api| api.manager.strong_count() > 0);
        if let Some(api) = apis
            .iter()
            .find(|api| std::ptr::eq(api.manager.as_ptr(), Arc::as_ptr(manager)))
        {
            return api.clone();
        }
        let api = Arc::new(Self::new(manager));
        apis.push(api.clone());
        api
    }

    /// Registers `node`, as a handler of `PermissionGatherEvent.Nodes` does. The permission
    /// manager gets the node with a default of no permission: the default resolver decides, not
    /// the manager.
    ///
    /// # Errors
    ///
    /// [`PermissionError::Duplicate`] when a node of this name and type is registered.
    pub fn register<T: PermissionValue>(
        &self,
        node: &PermissionNode<T>,
    ) -> Result<(), PermissionError> {
        let mut nodes = self.nodes.lock().unwrap_or_else(PoisonError::into_inner);
        if !nodes.insert((node.node_name().to_owned(), T::TYPE_NAME)) {
            return Err(PermissionError::Duplicate(node.node_name().to_owned()));
        }
        drop(nodes);
        let description = node
            .description
            .clone()
            .map_or_else(|| node.node_name().to_owned(), TextComponent::get_text);
        // A node of the manager that another plugin registered stays as it is.
        if let Some(manager) = self.manager.upgrade() {
            let _ = manager.register_permission(Permission::new(
                &node.manager_node(),
                &description,
                PermissionDefault::Deny,
            ));
        }
        Ok(())
    }

    /// `getRegisteredNodes`: the names of the nodes.
    #[must_use]
    pub fn registered_nodes(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        // The set is sorted by name, so the names of two types of one name are adjacent.
        names.dedup();
        names
    }

    /// `getPermission`: the value of `node` for an online player.
    ///
    /// # Errors
    ///
    /// [`PermissionError::Unregistered`] when `node` is not registered.
    pub fn get_permission<T: PermissionValue>(
        &self,
        player: &Arc<Player>,
        node: &PermissionNode<T>,
        context: &[PermissionDynamicContext],
    ) -> Result<T, PermissionError> {
        self.resolve(Some(player), player.gameprofile.id, node, context)
    }

    /// `getOfflinePermission`: the value of `node` for the player with `player_id`, who need not
    /// be online.
    ///
    /// # Errors
    ///
    /// [`PermissionError::Unregistered`] when `node` is not registered.
    pub fn get_offline_permission<T: PermissionValue>(
        &self,
        player_id: Uuid,
        node: &PermissionNode<T>,
        context: &[PermissionDynamicContext],
    ) -> Result<T, PermissionError> {
        self.resolve(None, player_id, node, context)
    }

    fn resolve<T: PermissionValue>(
        &self,
        player: Option<&Arc<Player>>,
        player_id: Uuid,
        node: &PermissionNode<T>,
        context: &[PermissionDynamicContext],
    ) -> Result<T, PermissionError> {
        let registered = self
            .nodes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&(node.node_name().to_owned(), T::TYPE_NAME));
        if !registered {
            return Err(PermissionError::Unregistered(node.node_name().to_owned()));
        }
        let manager_node = node.manager_node();
        let held = self.manager.upgrade().and_then(|manager| {
            player.map_or_else(
                || T::from_manager(&manager, &player_id, &manager_node),
                |player| T::from_player(&manager, player, &manager_node),
            )
        });
        Ok(held.unwrap_or_else(|| {
            (node.default_resolver)(player.map(AsRef::as_ref), player_id, context)
        }))
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "a test fails on the first missing value"
    )]

    use super::*;

    const DIMENSION: PermissionDynamicContextKey<String> =
        PermissionDynamicContextKey::new("dimension", String::clone);

    fn api() -> PermissionApi {
        PermissionApi::new(&Arc::new(PermissionManager::new()))
    }

    fn player() -> Uuid {
        Uuid::new_v4()
    }

    #[test]
    fn a_boolean_node_takes_its_default_resolver() {
        let api = api();
        let allowed = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true);
        api.register(&allowed).unwrap();
        assert_eq!(
            api.get_offline_permission(player(), &allowed, &[]),
            Ok(true)
        );
    }

    #[test]
    fn an_integer_a_string_and_a_component_node_take_their_default_resolver() {
        let api = api();
        let limit = PermissionNode::<i32>::new("examplemod", "homes.limit", |_, _, _| 3);
        let title =
            PermissionNode::<String>::new("examplemod", "chat.title", |_, _, _| "Guest".to_owned());
        let motd = PermissionNode::<TextComponent>::new("examplemod", "chat.motd", |_, _, _| {
            TextComponent::text("hello")
        });
        api.register(&limit).unwrap();
        api.register(&title).unwrap();
        api.register(&motd).unwrap();
        let id = player();
        assert_eq!(api.get_offline_permission(id, &limit, &[]), Ok(3));
        assert_eq!(
            api.get_offline_permission(id, &title, &[]),
            Ok("Guest".to_owned())
        );
        assert_eq!(
            api.get_offline_permission(id, &motd, &[]),
            Ok(TextComponent::text("hello"))
        );
        assert_eq!(limit.type_name(), "integer");
        assert_eq!(title.type_name(), "string");
        assert_eq!(motd.type_name(), "component");
    }

    #[test]
    fn the_resolver_of_a_node_reads_the_dynamic_contexts() {
        let api = api();
        let node = PermissionNode::<bool>::new("examplemod", "warp.use", |_, _, context| {
            context
                .iter()
                .find_map(|context| context.value(&DIMENSION))
                .is_some_and(|dimension| dimension == "minecraft:overworld")
        })
        .with_dynamic(&DIMENSION);
        api.register(&node).unwrap();
        let id = player();
        let overworld = DIMENSION.create_context("minecraft:overworld".to_owned());
        let nether = DIMENSION.create_context("minecraft:the_nether".to_owned());
        assert_eq!(node.dynamics(), ["dimension"]);
        assert_eq!(
            api.get_offline_permission(id, &node, &[overworld]),
            Ok(true)
        );
        assert_eq!(api.get_offline_permission(id, &node, &[nether]), Ok(false));
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(false));
    }

    #[test]
    fn a_dynamic_context_has_a_serialized_value_and_compares_by_it() {
        let a = DIMENSION.create_context("minecraft:overworld".to_owned());
        let b = DIMENSION.create_context("minecraft:overworld".to_owned());
        let other = DIMENSION.create_context("minecraft:the_end".to_owned());
        let wrong_key = PermissionDynamicContextKey::<String>::new("biome", String::clone);
        assert_eq!(a.serialized_value(), "minecraft:overworld");
        assert_eq!(a.key_name(), "dimension");
        assert_eq!(a, b);
        assert_ne!(a, other);
        assert_eq!(a.value(&wrong_key), None);
    }

    #[test]
    fn an_attachment_of_the_player_wins_over_the_default_of_a_boolean_node() {
        let manager = Arc::new(PermissionManager::new());
        let api = PermissionApi::new(&manager);
        let node = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true);
        api.register(&node).unwrap();
        let id = player();
        manager.set_permission(id, "examplemod:shop.buy", false);
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(false));
        manager.unset_permission(&id, "examplemod:shop.buy");
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(true));
    }

    #[test]
    fn a_wildcard_grant_wins_over_the_default_of_a_boolean_node() {
        let manager = Arc::new(PermissionManager::new());
        let api = PermissionApi::new(&manager);
        let node = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| false);
        api.register(&node).unwrap();
        let id = player();
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(false));
        manager.set_permission(id, "examplemod:*", true);
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(true));
    }

    #[test]
    fn an_attachment_does_not_change_an_integer_node() {
        let manager = Arc::new(PermissionManager::new());
        let api = PermissionApi::new(&manager);
        let node = PermissionNode::<i32>::new("examplemod", "homes.limit", |_, _, _| 3);
        api.register(&node).unwrap();
        let id = player();
        manager.set_permission(id, "examplemod:homes.limit", true);
        assert_eq!(api.get_offline_permission(id, &node, &[]), Ok(3));
    }

    #[test]
    fn a_node_that_is_not_registered_is_an_error() {
        let api = api();
        let node = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true);
        assert_eq!(
            api.get_offline_permission(player(), &node, &[]),
            Err(PermissionError::Unregistered(
                "examplemod.shop.buy".to_owned()
            ))
        );
        // The same name with another type is another node.
        api.register(&node).unwrap();
        let integer = PermissionNode::<i32>::new("examplemod", "shop.buy", |_, _, _| 1);
        assert!(api.get_offline_permission(player(), &integer, &[]).is_err());
    }

    #[test]
    fn a_node_registers_once_and_the_manager_gets_it() {
        let manager = Arc::new(PermissionManager::new());
        let api = PermissionApi::new(&manager);
        let node = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true)
            .set_information(
                TextComponent::text("Buy"),
                TextComponent::text("Buy in a shop"),
            );
        api.register(&node).unwrap();
        assert_eq!(
            api.register(&node),
            Err(PermissionError::Duplicate("examplemod.shop.buy".to_owned()))
        );
        assert_eq!(api.registered_nodes(), ["examplemod.shop.buy"]);
        assert!(manager.has_registered_permission("examplemod:shop.buy"));
        assert_eq!(
            manager
                .get_permission("examplemod:shop.buy")
                .unwrap()
                .description,
            "Buy in a shop"
        );
        assert_eq!(node.readable_name(), Some(&TextComponent::text("Buy")));
    }

    #[test]
    fn a_node_of_the_same_name_and_another_type_is_another_node() {
        let api = api();
        let flag = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true);
        let price = PermissionNode::<i32>::new("examplemod", "shop.buy", |_, _, _| 5);
        api.register(&flag).unwrap();
        api.register(&price).unwrap();
        assert_eq!(
            api.register(&price),
            Err(PermissionError::Duplicate("examplemod.shop.buy".to_owned()))
        );
        assert_eq!(api.registered_nodes(), ["examplemod.shop.buy"]);
        assert_eq!(api.get_offline_permission(player(), &flag, &[]), Ok(true));
        assert_eq!(api.get_offline_permission(player(), &price, &[]), Ok(5));
    }

    #[test]
    fn the_mods_of_a_server_share_one_registry_of_nodes() {
        let manager = Arc::new(PermissionManager::new());
        let mod_a = PermissionApi::of(&manager);
        let mod_b = PermissionApi::of(&manager);
        assert!(Arc::ptr_eq(&mod_a, &mod_b));
        let node = PermissionNode::<bool>::new("examplemod", "shop.buy", |_, _, _| true);
        mod_a.register(&node).unwrap();
        // A node of mod A resolves through the handle of mod B, and a second mod cannot take its name.
        assert_eq!(mod_b.get_offline_permission(player(), &node, &[]), Ok(true));
        assert_eq!(
            mod_b.register(&node),
            Err(PermissionError::Duplicate("examplemod.shop.buy".to_owned()))
        );
        // Another server has its own registry.
        let other = PermissionApi::of(&Arc::new(PermissionManager::new()));
        assert!(!Arc::ptr_eq(&mod_a, &other));
        assert!(other.registered_nodes().is_empty());
    }

    #[test]
    fn the_registry_does_not_keep_the_manager_of_a_dropped_server_alive() {
        let manager = Arc::new(PermissionManager::new());
        let weak = Arc::downgrade(&manager);
        drop(PermissionApi::of(&manager));
        drop(manager);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn the_types_have_the_names_of_neoforge() {
        assert_eq!(PermissionTypes::BOOLEAN.type_name(), "boolean");
        assert_eq!(PermissionTypes::INTEGER.type_name(), "integer");
        assert_eq!(PermissionTypes::STRING.type_name(), "string");
        assert_eq!(PermissionTypes::COMPONENT.type_name(), "component");
        assert!(PermissionTypes::is_type_name("component"));
        assert!(!PermissionTypes::is_type_name("long"));
    }
}
