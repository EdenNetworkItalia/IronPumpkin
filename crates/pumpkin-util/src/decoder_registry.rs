//! Registries of decoders: a name and a function that decodes the JSON of a data pack element into
//! a behaviour of a mod.
//!
//! An entry has no numeric id and no registry sync row, so no connection gets data of it.

use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};

use serde_json::Value;

use crate::identifier::Identifier;

/// Decodes the JSON object of an element into its behaviour. An error is the reason the element
/// does not load.
pub type Decoder<T> = Box<dyn Fn(&Value) -> Result<Box<T>, String> + Send + Sync>;

/// Why a decoder registration failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecoderRegistryError {
    /// An entry with this name exists.
    Duplicate(String),
    /// The registration phase ended: the registries are frozen.
    RegistrationClosed,
    /// The name is not a valid resource location.
    InvalidId(String),
    /// The name has no namespace or the `minecraft` namespace.
    ReservedNamespace(String),
}

impl fmt::Display for DecoderRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(id) => write!(f, "the type \"{id}\" is registered twice"),
            Self::RegistrationClosed => f.write_str("the decoder registries are frozen"),
            Self::InvalidId(id) => write!(f, "invalid type id \"{id}\""),
            Self::ReservedNamespace(id) => {
                write!(f, "the type \"{id}\" must use its own namespace")
            }
        }
    }
}

impl std::error::Error for DecoderRegistryError {}

/// The decoders of one registry, by name.
pub struct DecoderRegistry<T: ?Sized> {
    registry_name: &'static str,
    decoders: RwLock<HashMap<String, Arc<Decoder<T>>>>,
    closed: AtomicBool,
}

impl<T: ?Sized> DecoderRegistry<T> {
    /// An empty registry. `registry_name` is the name of the registry, as `loot_condition_type`.
    #[must_use]
    pub fn new(registry_name: &'static str) -> Self {
        Self {
            registry_name,
            decoders: RwLock::new(HashMap::new()),
            closed: AtomicBool::new(false),
        }
    }

    /// The name of the registry.
    #[must_use]
    pub const fn registry_name(&self) -> &'static str {
        self.registry_name
    }

    /// Adds an entry of the host, in any namespace.
    #[must_use]
    pub fn with_built_in(mut self, name: &str, decoder: Decoder<T>) -> Self {
        self.decoders
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name.to_owned(), Arc::new(decoder));
        self
    }

    /// Registers the entry `name`, `namespace:path`, with its decoder.
    ///
    /// # Errors
    ///
    /// [`DecoderRegistryError::InvalidId`] for a name that is not a resource location,
    /// [`DecoderRegistryError::ReservedNamespace`] for a name without a namespace or in
    /// `minecraft`, [`DecoderRegistryError::Duplicate`] for an existing name and
    /// [`DecoderRegistryError::RegistrationClosed`] after [`close`](Self::close).
    pub fn register(&self, name: &str, decoder: Decoder<T>) -> Result<(), DecoderRegistryError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(DecoderRegistryError::RegistrationClosed);
        }
        // As the content registries of `pumpkin_data::dynamic` do.
        match name.split_once(':') {
            Some((namespace, _)) if !namespace.is_empty() && namespace != "minecraft" => {}
            _ => return Err(DecoderRegistryError::ReservedNamespace(name.to_owned())),
        }
        let id = normalize(name).ok_or_else(|| DecoderRegistryError::InvalidId(name.to_owned()))?;
        let mut decoders = self
            .decoders
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if self.closed.load(Ordering::Acquire) {
            return Err(DecoderRegistryError::RegistrationClosed);
        }
        if decoders.contains_key(&id) {
            return Err(DecoderRegistryError::Duplicate(id));
        }
        decoders.insert(id, Arc::new(decoder));
        Ok(())
    }

    /// Ends the registration phase. Later registrations fail.
    pub fn close(&self) {
        let _guard = self
            .decoders
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        self.closed.store(true, Ordering::Release);
    }

    /// Whether `name` has a decoder. A name without a namespace is in `minecraft`.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.decoder(name).is_some()
    }

    /// The registered names, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .decoders
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        names.sort_unstable();
        names
    }

    /// Runs the decoder of `name` on `json`. `None` is an unknown name. No lock of the registry is
    /// held while the decoder runs, and a panic of the decoder reaches the caller.
    #[must_use]
    pub fn decode(&self, name: &str, json: &Value) -> Option<Result<Box<T>, String>> {
        self.decoder(name).map(|decoder| decoder(json))
    }

    fn decoder(&self, name: &str) -> Option<Arc<Decoder<T>>> {
        let id = normalize(name)?;
        self.decoders
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
    }
}

fn normalize(name: &str) -> Option<String> {
    let id = Identifier::parse(name).ok()?;
    Some(id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn number() -> Decoder<i64> {
        Box::new(|json| {
            json.get("value")
                .and_then(Value::as_i64)
                .map(Box::new)
                .ok_or_else(|| "no value".to_owned())
        })
    }

    #[test]
    fn a_registered_decoder_decodes() {
        let registry = DecoderRegistry::<i64>::new("loot_condition_type");
        assert_eq!(registry.register("test:number", number()), Ok(()));
        assert!(registry.contains("test:number"));
        assert_eq!(
            registry.decode("test:number", &json!({"value": 3})),
            Some(Ok(Box::new(3)))
        );
        assert_eq!(
            registry.decode("test:number", &json!({})),
            Some(Err("no value".to_owned()))
        );
        assert_eq!(registry.decode("test:other", &json!({})), None);
    }

    #[test]
    fn a_built_in_entry_takes_any_namespace() {
        let registry = DecoderRegistry::new("test").with_built_in("minecraft:number", number());
        assert!(registry.contains("number"));
        assert_eq!(registry.names(), ["minecraft:number"]);
    }

    #[test]
    fn a_bad_name_fails() {
        let registry = DecoderRegistry::<i64>::new("loot_function_type");
        for name in ["minecraft:scale", "scale", ":scale"] {
            assert_eq!(
                registry.register(name, number()),
                Err(DecoderRegistryError::ReservedNamespace(name.to_owned()))
            );
        }
        assert_eq!(
            registry.register("test:Bad Id", number()),
            Err(DecoderRegistryError::InvalidId("test:Bad Id".to_owned()))
        );
        assert_eq!(registry.register("test:scale", number()), Ok(()));
        assert_eq!(
            registry.register("test:scale", number()),
            Err(DecoderRegistryError::Duplicate("test:scale".to_owned()))
        );
        assert_eq!(registry.names(), ["test:scale"]);
    }

    #[test]
    fn a_closed_registry_takes_no_entry_and_still_decodes() {
        let registry = DecoderRegistry::<i64>::new("trigger_type");
        assert_eq!(registry.register("test:number", number()), Ok(()));
        registry.close();
        assert_eq!(
            registry.register("test:late", number()),
            Err(DecoderRegistryError::RegistrationClosed)
        );
        assert!(registry.decode("test:number", &json!({})).is_some());
    }

    #[test]
    fn a_decoder_runs_without_a_lock() {
        static REGISTRY: std::sync::LazyLock<DecoderRegistry<i64>> =
            std::sync::LazyLock::new(|| DecoderRegistry::new("test"));
        let registered = REGISTRY.register(
            "test:nested",
            Box::new(|_| {
                REGISTRY
                    .register("test:inner", number())
                    .map_err(|error| error.to_string())?;
                Ok(Box::new(1))
            }),
        );
        assert_eq!(registered, Ok(()));
        assert_eq!(
            REGISTRY.decode("test:nested", &json!({})),
            Some(Ok(Box::new(1)))
        );
        assert!(REGISTRY.contains("test:inner"));
    }
}
