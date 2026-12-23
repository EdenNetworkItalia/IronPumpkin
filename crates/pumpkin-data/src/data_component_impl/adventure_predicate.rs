//! `AdventureModePredicate`, the value of `can_place_on` and `can_break`: a list of
//! `BlockPredicate`s. Each field holds the value that vanilla holds in memory, so the network
//! form, the saved form and the hash are written from it and never fail:
//! - an exact component keeps its typed value, as vanilla `TypedDataComponent`, so a nested
//!   predicate is not parsed again on each level;
//! - `nbt` is a compound, printed as SNBT only in the saved form and the hash;
//! - a partial predicate keeps its side of `DataComponentPredicate.Type`: a predicate type, or
//!   an "any value" check of a component type, which the saved form cannot tell apart when a
//!   component and a predicate type share a name;
//! - a partial predicate value is checked by the codec of its type when it is made.

use std::collections::BTreeMap;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;

use crate::Block;
use crate::data_component_impl::component_predicate::{
    Coded, DATA_COMPONENT_PREDICATE_TYPES, ExactComponent, PredicateKey, Registry,
    decode_any_value, decode_partial, holder_set, predicate_key, sort_exact_components,
};
use crate::data_component_impl::{IDSet, hash_ops};
use crate::item_stack::nesting::NestingGuard;
use crate::item_stack::partial::{self, left_out};

/// The most block predicates of one adventure mode predicate, and the most property matchers of
/// one block predicate. Vanilla has no such bounds: its stream codecs use an unbounded
/// `ByteBufCodecs.list()`, capped only by the packet size. The network decoder and the saved
/// form have the same bounds, so an item that loads is not refused when a client sends it back.
pub const MAX_ADVENTURE_PREDICATES: usize = 256;
pub const MAX_STATE_PROPERTIES: usize = 64;

/// `AdventureModePredicate`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AdventureModePredicate {
    pub predicates: Vec<BlockPredicate>,
}

/// `BlockPredicate`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BlockPredicate {
    pub blocks: Option<IDSet<Block>>,
    /// The property matchers in name order; a name is matched once.
    pub state: Option<Vec<(String, ValueMatcher)>>,
    pub nbt: Option<NbtCompound>,
    /// `DataComponentExactPredicate`: the expected components, in id order.
    pub components: Vec<ExactComponent>,
    /// `DataComponentPredicate` entries, in name order.
    pub predicates: Vec<PartialPredicate>,
    /// The saved form of a predicate with a tag that no mod or data pack has now. It matches
    /// nothing, and it loads again once the tag is back. The other fields are empty.
    pub missing_tag: Option<NbtCompound>,
}

/// `StatePropertiesPredicate.ValueMatcher`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueMatcher {
    Exact(String),
    Range {
        min: Option<String>,
        max: Option<String>,
    },
}

/// One entry of `DataComponentMatchers.partial`. The value is the one that the codec of the
/// predicate type wrote back, so it is valid for every client.
#[derive(Clone, Debug, PartialEq)]
pub struct PartialPredicate {
    key: PredicateKey,
    value: Coded,
}

impl PartialPredicate {
    /// An entry with the value checked and written back by the codec of its type.
    pub fn new(key: PredicateKey, value: &NbtTag) -> Result<Self, String> {
        let value = match &key {
            PredicateKey::Type(id) => decode_partial(*id, value)?,
            PredicateKey::AnyValue(_) => decode_any_value(value)?,
        };
        Ok(Self { key, value })
    }

    #[must_use]
    pub const fn key(&self) -> &PredicateKey {
        &self.key
    }

    #[must_use]
    pub const fn value(&self) -> &NbtTag {
        &self.value.saved
    }

    /// The key in the saved form: the id of the predicate type or of the component type.
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.key {
            PredicateKey::Type(id) => DATA_COMPONENT_PREDICATE_TYPES[*id],
            PredicateKey::AnyValue(component) => component,
        }
    }

    /// The order of the entries: by name, an "any value" check before the predicate type of
    /// the same name, so the saved form keeps the predicate type.
    fn order(&self) -> (&str, bool) {
        (self.name(), matches!(self.key, PredicateKey::Type(_)))
    }
}

fn error(message: impl Into<String>) -> String {
    message.into()
}

impl AdventureModePredicate {
    /// Reads the saved form of `AdventureModePredicate.CODEC` (`ExtraCodecs.compactListCodec`):
    /// one predicate, or a list of at least one. The compound of older saves, which holds the
    /// list under `predicates`, is read too.
    pub fn read(tag: &NbtTag) -> Result<Self, String> {
        // The components of a predicate can hold another predicate, so each one is a level of the
        // item nesting limit, as in the network decoder.
        let read_one = |compound: &NbtCompound| {
            let _level =
                NestingGuard::enter().ok_or_else(|| error("Predicates nested too deep"))?;
            let (read, missing_tag) = partial::with_missing_tag(|| BlockPredicate::read(compound));
            match read {
                Err(reason) if missing_tag && !partial::is_whole() => {
                    left_out(|| {
                        format!("a block predicate matches nothing while its tag is gone: {reason}")
                    });
                    Ok(BlockPredicate {
                        missing_tag: Some(compound.clone()),
                        ..BlockPredicate::default()
                    })
                }
                read => read,
            }
        };
        let read_all = |tags: &[NbtTag]| -> Result<Self, String> {
            if tags.is_empty() {
                return Err(error("List must have contents"));
            }
            if tags.len() > MAX_ADVENTURE_PREDICATES {
                return Err(format!(
                    "{} block predicates exceed the bound of {MAX_ADVENTURE_PREDICATES}",
                    tags.len()
                ));
            }
            let mut predicates = Vec::with_capacity(tags.len());
            for tag in tags {
                let predicate = match tag {
                    NbtTag::Compound(compound) => read_one(compound),
                    _ => Err(error("A block predicate is not a compound")),
                };
                match predicate {
                    Ok(predicate) => predicates.push(predicate),
                    Err(reason) if partial::is_whole() => return Err(reason),
                    Err(reason) => left_out(|| format!("leaving out a block predicate: {reason}")),
                }
            }
            if predicates.is_empty() {
                return Err(error("No block predicate loads"));
            }
            Ok(Self { predicates })
        };
        match tag {
            NbtTag::List(tags) => read_all(tags),
            NbtTag::Compound(compound) => match compound.get("predicates") {
                Some(NbtTag::List(tags)) => read_all(tags),
                _ => Ok(Self {
                    predicates: vec![read_one(compound)?],
                }),
            },
            _ => Err(error(
                "An adventure mode predicate is a compound or a list of compounds",
            )),
        }
    }

    /// The saved form: one predicate as its compound, more as a list.
    #[must_use]
    pub fn write(&self) -> NbtTag {
        match &self.predicates[..] {
            [predicate] => NbtTag::Compound(predicate.write()),
            predicates => NbtTag::List(
                predicates
                    .iter()
                    .map(|predicate| NbtTag::Compound(predicate.write()))
                    .collect(),
            ),
        }
    }

    /// The hash of `AdventureModePredicate.CODEC`.
    #[must_use]
    pub fn hash(&self) -> u32 {
        match &self.predicates[..] {
            [predicate] => predicate.hash(),
            predicates => hash_ops::list(predicates.iter().map(BlockPredicate::hash)),
        }
    }

    /// Whether a predicate matches the block. The caller has no block state or block entity, so
    /// a predicate with property matchers or an `nbt` matches nothing instead of every state of
    /// the block. An empty `state` matches every state, and the component fields are not looked
    /// at, as in `BlockPredicate.matches(BlockInWorld)`.
    // TODO: evaluate the property matchers and the nbt.
    #[must_use]
    pub fn matches_block(&self, block: &Block) -> bool {
        self.predicates.iter().any(|predicate| {
            let has_state = predicate.state.as_ref().is_some_and(|s| !s.is_empty());
            if has_state || predicate.nbt.is_some() || predicate.missing_tag.is_some() {
                return false;
            }
            predicate
                .blocks
                .as_ref()
                .is_none_or(|blocks| blocks.contains(block))
        })
    }
}

impl BlockPredicate {
    /// Reads the saved form of `BlockPredicate.CODEC`. Unknown fields are ignored.
    pub fn read(compound: &NbtCompound) -> Result<Self, String> {
        let mut predicate = Self::default();
        if let Some(blocks) = compound.get("blocks") {
            let known;
            let blocks = match blocks {
                NbtTag::List(ids) if !partial::is_whole() => {
                    let read = |id: &NbtTag| Some(holder_set(id, Registry::Block).ok()?.saved);
                    known = NbtTag::List(partial::entries(ids, "block", read));
                    &known
                }
                blocks => blocks,
            };
            let blocks = holder_set(blocks, Registry::Block)?.saved;
            predicate.blocks = Some(IDSet::read(&blocks).ok_or_else(|| error("Unknown blocks"))?);
        }
        if let Some(state) = compound.get("state") {
            let NbtTag::Compound(state) = state else {
                return Err(error("The state of a block predicate is not a compound"));
            };
            if state.child_tags.len() > MAX_STATE_PROPERTIES {
                return Err(format!(
                    "{} state properties exceed the bound of {MAX_STATE_PROPERTIES}",
                    state.child_tags.len()
                ));
            }
            let mut matchers = Vec::with_capacity(state.child_tags.len());
            for (name, matcher) in &state.child_tags {
                matchers.push((name.to_string(), read_value_matcher(matcher)?));
            }
            matchers.sort_by(|a, b| a.0.cmp(&b.0));
            predicate.state = Some(matchers);
        }
        if let Some(nbt) = compound.get("nbt") {
            predicate.nbt = Some(read_nbt_predicate(nbt)?);
        }
        if let Some(components) = compound.get("components") {
            let NbtTag::Compound(components) = components else {
                return Err(error(
                    "The components of a block predicate are not a compound",
                ));
            };
            let mut exact = Vec::with_capacity(components.child_tags.len());
            for (name, value) in &components.child_tags {
                match ExactComponent::read(name, value) {
                    Ok(component) => exact.push(component),
                    Err(reason) if partial::is_whole() || partial::met_missing_tag() => {
                        return Err(reason);
                    }
                    Err(reason) => left_out(|| format!("leaving out a component: {reason}")),
                }
            }
            predicate.components = sort_exact_components(exact)?;
        }
        if let Some(partial) = compound.get("predicates") {
            let NbtTag::Compound(partial) = partial else {
                return Err(error(
                    "The predicates of a block predicate are not a compound",
                ));
            };
            let mut predicates = Vec::with_capacity(partial.child_tags.len());
            for (name, value) in &partial.child_tags {
                let partial = predicate_key(name)
                    .ok_or_else(|| format!("Unknown predicate type {name}"))
                    .and_then(|key| PartialPredicate::new(key, value));
                match partial {
                    Ok(partial) => predicates.push(partial),
                    Err(reason) if partial::is_whole() || partial::met_missing_tag() => {
                        return Err(reason);
                    }
                    Err(reason) => left_out(|| format!("leaving out the check {name}: {reason}")),
                }
            }
            predicate.set_predicates(predicates)?;
        }
        Ok(predicate)
    }

    /// Sets the partial predicates in name order. A predicate type twice is an error, as the
    /// map collector of vanilla throws on it. An "any value" check can repeat: vanilla makes a
    /// new key for each one that it decodes, and keeps them all.
    pub fn set_predicates(&mut self, mut predicates: Vec<PartialPredicate>) -> Result<(), String> {
        predicates.sort_by(|a, b| a.order().cmp(&b.order()));
        if predicates
            .windows(2)
            .any(|pair| pair[0].key == pair[1].key && matches!(pair[0].key, PredicateKey::Type(_)))
        {
            return Err(error("Duplicate predicate"));
        }
        self.predicates = predicates;
        Ok(())
    }

    fn write(&self) -> NbtCompound {
        if let Some(saved) = &self.missing_tag {
            return saved.clone();
        }
        let mut saved = NbtCompound::new();
        if let Some(blocks) = &self.blocks {
            saved.put("blocks", blocks.saved());
        }
        if let Some(state) = &self.state {
            let mut matchers = NbtCompound::new();
            for (name, matcher) in state {
                matchers.put(name, write_value_matcher(matcher));
            }
            saved.put_compound("state", matchers);
        }
        if let Some(nbt) = &self.nbt {
            saved.put_string("nbt", to_snbt(&NbtTag::Compound(nbt.clone())));
        }
        if !self.components.is_empty() {
            let mut components = NbtCompound::new();
            for component in &self.components {
                components.put(component.name(), component.saved());
            }
            saved.put_compound("components", components);
        }
        if !self.predicates.is_empty() {
            let mut predicates = NbtCompound::new();
            for predicate in &self.predicates {
                predicates.put(predicate.name(), predicate.value.saved.clone());
            }
            saved.put_compound("predicates", predicates);
        }
        saved
    }

    /// The hash of `BlockPredicate.CODEC`.
    fn hash(&self) -> u32 {
        if let Some(saved) = &self.missing_tag {
            return hash_ops::codec_nbt(&NbtTag::Compound(saved.clone()));
        }
        let mut fields = hash_ops::MapHasher::new();
        if let Some(blocks) = &self.blocks {
            fields.put("blocks", hash_ops::holder_set(blocks));
        }
        if let Some(state) = &self.state {
            let matchers = state.iter().map(|(name, matcher)| {
                let matcher = hash_ops::codec_nbt(&write_value_matcher(matcher));
                (hash_ops::string(name), matcher)
            });
            fields.put("state", hash_ops::map(matchers.collect()));
        }
        if let Some(nbt) = &self.nbt {
            fields.put(
                "nbt",
                hash_ops::string(&to_snbt(&NbtTag::Compound(nbt.clone()))),
            );
        }
        if !self.components.is_empty() {
            let components = self
                .components
                .iter()
                .map(|component| (hash_ops::string(component.name()), component.hash()));
            fields.put("components", hash_ops::map(components.collect()));
        }
        if !self.predicates.is_empty() {
            // Checks that share a name are one entry of the saved map: the last one.
            let predicates: BTreeMap<_, _> = self
                .predicates
                .iter()
                .map(|predicate| (predicate.name(), predicate.value.hash))
                .collect();
            let predicates = predicates
                .into_iter()
                .map(|(name, hash)| (hash_ops::string(name), hash));
            fields.put("predicates", hash_ops::map(predicates.collect()));
        }
        fields.finish()
    }
}

/// `StatePropertiesPredicate.ValueMatcher.CODEC`: a string, or a compound with the optional
/// strings `min` and `max`.
fn read_value_matcher(matcher: &NbtTag) -> Result<ValueMatcher, String> {
    match matcher {
        NbtTag::String(value) => Ok(ValueMatcher::Exact(value.to_string())),
        NbtTag::Compound(range) => {
            let bound = |name: &str| match range.get(name) {
                None => Ok(None),
                Some(NbtTag::String(value)) => Ok(Some(value.to_string())),
                Some(_) => Err(format!("The {name} of a property is not a string")),
            };
            Ok(ValueMatcher::Range {
                min: bound("min")?,
                max: bound("max")?,
            })
        }
        _ => Err(error("A property matcher is not a string or a compound")),
    }
}

fn write_value_matcher(matcher: &ValueMatcher) -> NbtTag {
    match matcher {
        ValueMatcher::Exact(value) => NbtTag::String(value.clone().into()),
        ValueMatcher::Range { min, max } => {
            let mut range = NbtCompound::new();
            for (name, bound) in [("min", min), ("max", max)] {
                if let Some(bound) = bound {
                    range.put_string(name, bound.clone());
                }
            }
            NbtTag::Compound(range)
        }
    }
}

/// `NbtPredicate.CODEC` (`TagParser.LENIENT_CODEC`): the SNBT string of a compound, read with
/// the whole grammar of `TagParser`, or a compound.
fn read_nbt_predicate(nbt: &NbtTag) -> Result<NbtCompound, String> {
    match nbt {
        NbtTag::Compound(compound) => Ok(compound.clone()),
        NbtTag::String(text) => match parse_snbt(text) {
            Some(NbtTag::Compound(compound)) => Ok(compound),
            _ => Err(format!(
                "The nbt of a block predicate is not a compound: {text}"
            )),
        },
        _ => Err(error("The nbt of a block predicate is not a string")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(saved: &str) -> Result<AdventureModePredicate, String> {
        AdventureModePredicate::read(&parse_snbt(saved).unwrap())
    }

    /// `BlockPredicate.matches(BlockInWorld)` checks `blocks`, `state` and `nbt`. The fork cannot
    /// evaluate a property matcher or an `nbt` here, so a predicate with one matches nothing.
    #[test]
    fn a_predicate_with_state_or_nbt_matches_no_block() {
        for (saved, matches) in [
            (r#"{blocks:"oak_stairs"}"#, true),
            (r#"{blocks:"stone"}"#, false),
            ("{}", true),
            (r#"{blocks:"oak_stairs",state:{}}"#, true),
            (
                r#"{blocks:"oak_stairs",components:{"minecraft:damage":1}}"#,
                true,
            ),
            (r#"{blocks:"oak_stairs",state:{half:"top"}}"#, false),
            (r#"{blocks:"oak_stairs",state:{half:{}}}"#, false),
            (r#"{blocks:"oak_stairs",nbt:"{}"}"#, false),
            (
                r#"[{blocks:"oak_stairs",state:{half:"top"}},{blocks:"oak_stairs"}]"#,
                true,
            ),
        ] {
            let predicate = read(saved).unwrap();
            assert_eq!(
                predicate.matches_block(&Block::OAK_STAIRS),
                matches,
                "{saved}"
            );
        }
    }

    #[test]
    fn a_saved_predicate_over_the_bounds_does_not_load() {
        let predicates = |count: usize| format!("[{}]", vec!["{}"; count].join(","));
        assert!(read(&predicates(MAX_ADVENTURE_PREDICATES)).is_ok());
        assert!(read(&predicates(MAX_ADVENTURE_PREDICATES + 1)).is_err());
        let properties = |count: usize| {
            let matchers: Vec<_> = (0..count).map(|i| format!("p{i}:a")).collect();
            format!("{{state:{{{}}}}}", matchers.join(","))
        };
        assert!(read(&properties(MAX_STATE_PROPERTIES)).is_ok());
        assert!(read(&properties(MAX_STATE_PROPERTIES + 1)).is_err());
    }
}
