use crate::data_component_impl::client_data::{client_data, keep_bee};
use crate::data_component_impl::{CustomDataImpl, DataComponentImpl, hash_ops};
use crate::dynamic::namespaced_name;
use crate::item_stack::is_for_client;
use crate::item_stack::partial::{entries, field, left_out};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

#[derive(Clone, Debug, PartialEq)]
pub struct BlockEntityDataImpl {
    pub nbt: NbtCompound,
}
impl BlockEntityDataImpl {
    /// The registry id of the block entity type.
    #[must_use]
    pub fn block_entity_type(&self) -> Option<usize> {
        let id = self.nbt.get_string("id")?;
        let id = id.strip_prefix("minecraft:").unwrap_or(id);
        crate::block_properties::BLOCK_ENTITY_TYPES
            .iter()
            .position(|&name| name == id)
    }

    /// `TypedEntityData.codec`: a value needs a known type, and its id has the namespace.
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let mut data = Self {
            nbt: CustomDataImpl::read_data(tag)?.data,
        };
        let name = crate::block_properties::BLOCK_ENTITY_TYPES[data.block_entity_type()?];
        data.nbt
            .put_string("id", namespaced_name(name).into_owned());
        Some(data)
    }
}
impl BlockEntityDataImpl {
    /// The data that a client gets, with its `id`.
    #[must_use]
    pub fn client_nbt(&self) -> NbtCompound {
        client_data(&self.nbt)
    }
}
impl DataComponentImpl for BlockEntityDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(if is_for_client() {
            self.client_nbt()
        } else {
            self.nbt.clone()
        })
    }
    /// `TypedEntityData.codec` encodes the tag with its `id` as `CustomData`.
    fn get_hash(&self) -> i32 {
        hash_ops::nbt_compound(&self.client_nbt()) as i32
    }
    default_impl!(BlockEntityData);
}

/// Entity NBT carried by an item, e.g. a spawn egg (`TypedEntityData<EntityType<?>>`).
#[derive(Clone, Debug)]
pub struct EntityDataImpl {
    pub entity_type: Option<&'static crate::entity_type::EntityType>,
    pub nbt: Option<NbtCompound>,
}
impl PartialEq for EntityDataImpl {
    fn eq(&self, other: &Self) -> bool {
        if self.get_entity_type().map(|e| e.id) != other.get_entity_type().map(|e| e.id) {
            return false;
        }
        let strip_id = |opt: &Option<NbtCompound>| -> NbtCompound {
            let mut c = opt.clone().unwrap_or_default();
            c.child_tags.remove("id");
            c
        };
        strip_id(&self.nbt) == strip_id(&other.nbt)
    }
}
impl EntityDataImpl {
    #[must_use]
    pub fn get_entity_type(&self) -> Option<&'static crate::entity_type::EntityType> {
        self.entity_type.or_else(|| {
            let id = self.nbt.as_ref()?.get_string("id")?;
            crate::entity_type::EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id))
        })
    }

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let mut nbt = CustomDataImpl::read_data(tag)?.data;
        let id = nbt.get_string("id")?;
        let entity_type =
            crate::entity_type::EntityType::from_name(id.strip_prefix("minecraft:").unwrap_or(id))?;
        nbt.child_tags.remove("id");
        Some(Self {
            entity_type: Some(entity_type),
            nbt: (!nbt.is_empty()).then_some(nbt),
        })
    }
}
impl EntityDataImpl {
    /// The entity type that a client has: the display type of a placeholder.
    fn client_type(&self) -> Option<&'static crate::entity_type::EntityType> {
        let entity_type = self.get_entity_type()?;
        if !entity_type.is_placeholder() {
            return Some(entity_type);
        }
        let ids = crate::dynamic::ContentIds::Display;
        crate::entity_type::EntityType::from_raw(entity_type.to_java_network_id(ids))
    }

    /// The data that a client gets, without its `id`. The data of a placeholder type belongs to a
    /// mod that is absent.
    #[must_use]
    pub fn client_nbt(&self) -> NbtCompound {
        let entity_type = self.get_entity_type();
        let is_placeholder = entity_type.is_some_and(|entity| entity.is_placeholder());
        let nbt = self.nbt.as_ref().filter(|_| !is_placeholder);
        let mut nbt = nbt.map(client_data).unwrap_or_default();
        if entity_type.is_some() {
            nbt.child_tags.remove("id");
        }
        nbt
    }
}
impl DataComponentImpl for EntityDataImpl {
    fn write_data(&self) -> NbtTag {
        let (entity_type, mut out) = if is_for_client() {
            (self.client_type(), self.client_nbt())
        } else {
            let nbt = self.nbt.clone().unwrap_or_default();
            (self.get_entity_type(), nbt)
        };
        if let Some(et) = entity_type {
            out.put_string(
                "id",
                crate::dynamic::namespaced_name(et.resource_name).into_owned(),
            );
            NbtTag::Compound(out)
        } else if out.is_empty() {
            NbtTag::End
        } else {
            NbtTag::Compound(out)
        }
    }
    /// `TypedEntityData.codec` encodes the tag with its `id` as `CustomData`.
    fn get_hash(&self) -> i32 {
        let id = self
            .client_type()
            .map(|entity| crate::dynamic::namespaced_name(entity.resource_name));
        let nbt = self.client_nbt();
        let mut entries: Vec<(u32, u32)> = nbt
            .child_tags
            .iter()
            .map(|(key, value)| (hash_ops::string(key), hash_ops::nbt(value)))
            .collect();
        match id {
            Some(id) => entries.push((hash_ops::string("id"), hash_ops::string(&id))),
            None if entries.is_empty() => return hash_ops::empty() as i32,
            None => {}
        }
        hash_ops::map(entries) as i32
    }
    default_impl!(EntityData);
}

#[derive(Clone, Debug, Default)]
pub struct BucketEntityDataImpl {
    pub nbt: Option<NbtCompound>,
}
/// `CustomData.equals` compares the tags, and `CustomData.EMPTY` is an empty tag, so no tag and
/// an empty tag are equal.
impl PartialEq for BucketEntityDataImpl {
    fn eq(&self, other: &Self) -> bool {
        match (&self.nbt, &other.nbt) {
            (Some(a), Some(b)) => a == b,
            (Some(tag), None) | (None, Some(tag)) => tag.is_empty(),
            (None, None) => true,
        }
    }
}
#[allow(non_upper_case_globals)]
pub const BucketEntityDataImpl: BucketEntityDataImpl = BucketEntityDataImpl { nbt: None };
impl BucketEntityDataImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        if let NbtTag::Compound(c) = data {
            Some(Self {
                nbt: Some(c.clone()),
            })
        } else {
            Some(Self { nbt: None })
        }
    }
}
impl BucketEntityDataImpl {
    /// The data that a client gets.
    #[must_use]
    pub fn client_nbt(&self) -> NbtCompound {
        self.nbt.as_ref().map(client_data).unwrap_or_default()
    }
}
impl DataComponentImpl for BucketEntityDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(if is_for_client() {
            self.client_nbt()
        } else {
            self.nbt.clone().unwrap_or_default()
        })
    }
    fn get_hash(&self) -> i32 {
        hash_ops::nbt_compound(&self.client_nbt()) as i32
    }
    default_impl!(BucketEntityData);
}

#[derive(Clone)]
pub struct ContainerImpl {
    pub items: Vec<(u8, crate::item_stack::ItemStack)>,
}
/// `ItemContainerContents.equals` compares the lists of templates, which `fromSlots` builds from
/// the filled slots: the same slots hold equal stacks.
impl PartialEq for ContainerImpl {
    fn eq(&self, other: &Self) -> bool {
        let (ours, theirs) = (self.filled_slots(), other.filled_slots());
        ours.len() == theirs.len()
            && ours
                .iter()
                .zip(&theirs)
                .all(|((slot, stack), (other_slot, other_stack))| {
                    slot == other_slot && stack.are_equal(other_stack)
                })
    }
}
impl Eq for ContainerImpl {}
impl std::fmt::Debug for ContainerImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ContainerImpl")
    }
}
impl ContainerImpl {
    pub const MAX_SIZE: usize = 256;

    /// Returns slots through the last item, keeping the last entry for each index.
    #[must_use]
    pub fn slots(&self) -> Vec<Option<&crate::item_stack::ItemStack>> {
        let Some(max) = self.items.iter().map(|(slot, _)| *slot).max() else {
            return Vec::new();
        };
        let mut slots = vec![None; usize::from(max) + 1];
        for (slot, item) in &self.items {
            slots[usize::from(*slot)] = Some(item).filter(|item| !item.is_empty());
        }
        slots
    }

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let list = tag.extract_list()?;
        // Vanilla keeps the item and drops the entries past the limit.
        let kept = &list[..list.len().min(Self::MAX_SIZE)];
        if kept.len() < list.len() {
            left_out(|| format!("leaving out the slots after {}", Self::MAX_SIZE));
        }
        let items = entries(kept, "slot", |entry| {
            let entry = entry.extract_compound()?;
            let slot = u8::try_from(entry.get_numeric_int("slot")?).ok()?;
            let item = entry.get("item")?;
            Some((
                slot,
                crate::item_stack::ItemStack::read_item_stack_template(item)?,
            ))
        });
        Some(Self { items })
    }

    /// `ItemContainerContents.fromSlots`: a later entry for a slot replaces an earlier one.
    /// Returns the filled slots in index order, which the client gets and hashes.
    #[must_use]
    pub fn filled_slots(&self) -> Vec<(u8, &crate::item_stack::ItemStack)> {
        self.slots()
            .into_iter()
            .enumerate()
            .filter_map(|(slot, stack)| {
                Some((
                    u8::try_from(slot).ok()?,
                    stack.filter(|stack| !stack.is_empty())?,
                ))
            })
            .collect()
    }
}
impl DataComponentImpl for ContainerImpl {
    fn write_data(&self) -> NbtTag {
        let mut list = Vec::new();
        for (slot, stack) in &self.items {
            if stack.is_empty() {
                continue;
            }
            let mut entry = NbtCompound::new();
            entry.put_int("slot", *slot as i32);
            entry.put("item", stack.write_item_stack_template());
            list.push(NbtTag::Compound(entry));
        }
        NbtTag::List(list)
    }
    /// `ItemContainerContents.asSlots`: the non-empty slots in index order.
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.filled_slots().into_iter().map(|(slot, stack)| {
            hash_ops::MapHasher::new()
                .put("slot", hash_ops::int(i32::from(slot)))
                .put("item", hash_ops::item_stack_template(stack))
                .finish()
        })) as i32
    }
    default_impl!(Container);
}

use std::borrow::Cow;

#[derive(Clone, Debug)]
pub struct BlockStateImpl {
    pub properties: Cow<'static, [(Cow<'static, str>, Cow<'static, str>)]>,
}
impl PartialEq for BlockStateImpl {
    fn eq(&self, other: &Self) -> bool {
        let mut self_props = self.properties.to_vec();
        self_props.sort_by(|a, b| a.0.cmp(&b.0));
        let mut other_props = other.properties.to_vec();
        other_props.sort_by(|a, b| a.0.cmp(&b.0));
        self_props == other_props
    }
}
impl Eq for BlockStateImpl {}
impl std::hash::Hash for BlockStateImpl {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let mut props = self.properties.to_vec();
        props.sort_by(|a, b| a.0.cmp(&b.0));
        for (k, v) in props {
            k.hash(state);
            v.hash(state);
        }
    }
}
impl BlockStateImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let property = |name: &str| {
            let value = field(compound, name, |tag| {
                tag.extract_string().map(str::to_string)
            })?;
            Some((Cow::Owned(name.to_string()), Cow::Owned(value)))
        };
        Some(Self {
            properties: compound
                .child_tags
                .keys()
                .filter_map(|name| property(name))
                .collect(),
        })
    }
}
impl DataComponentImpl for BlockStateImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        for (k, v) in self.properties.iter() {
            compound.put_string(k.as_ref(), v.to_string());
        }
        NbtTag::Compound(compound)
    }
    /// A map from the property name to its value.
    fn get_hash(&self) -> i32 {
        hash_ops::map(
            self.properties
                .iter()
                .map(|(name, value)| (hash_ops::string(name), hash_ops::string(value)))
                .collect(),
        ) as i32
    }
    default_impl!(BlockState);
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct BeesImpl {
    pub bees: Vec<NbtTag>,
}
#[allow(non_upper_case_globals)]
pub const BeesImpl: BeesImpl = BeesImpl { bees: Vec::new() };
impl BeesImpl {
    pub const MIN_OCCUPATION_TICKS_NECTAR: i32 = 2400;
    pub const MIN_OCCUPATION_TICKS_NECTARLESS: i32 = 600;

    #[must_use]
    pub fn bee_occupant(mut data: NbtCompound, ticks_in_hive: i32) -> NbtTag {
        let minimum = if data.get_bool("HasNectar").unwrap_or(false) {
            Self::MIN_OCCUPATION_TICKS_NECTAR
        } else {
            Self::MIN_OCCUPATION_TICKS_NECTARLESS
        };
        data.put_string("id", "minecraft:bee".to_string());
        let mut occupant = NbtCompound::new();
        occupant.put_compound("entity_data", data);
        occupant.put_int("ticks_in_hive", ticks_in_hive);
        occupant.put_int("min_ticks_in_hive", minimum);
        NbtTag::Compound(occupant)
    }

    /// `BeehiveBlockEntity.Occupant.LIST_CODEC`. An occupant that does not load stays as it is
    /// saved, so that it also gets into the hive that the item places.
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let read = |(index, entry): (usize, &NbtTag)| {
            Self::occupant(entry).unwrap_or_else(|| {
                left_out(|| format!("bee {index} stays as it is saved"));
                entry.clone()
            })
        };
        let bees = data.extract_list()?.iter().enumerate().map(read).collect();
        Some(Self { bees })
    }

    /// `BeehiveBlockEntity.Occupant.CODEC`: a known entity type and two ints.
    fn occupant(entry: &NbtTag) -> Option<NbtTag> {
        let entry = entry.extract_compound()?;
        let mut occupant = NbtCompound::new();
        let entity = EntityDataImpl::read_data(entry.get("entity_data")?)?;
        occupant.put("entity_data", entity.write_data());
        for name in ["ticks_in_hive", "min_ticks_in_hive"] {
            occupant.put_int(name, entry.get_numeric_int(name)?);
        }
        Some(NbtTag::Compound(occupant))
    }

    /// The occupants that a client gets: those that load and whose entity type is not absent.
    #[must_use]
    pub fn client_bees(&self) -> Vec<NbtTag> {
        let mut bees = self.bees.clone();
        bees.retain_mut(keep_bee);
        bees
    }
}
impl DataComponentImpl for BeesImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(if is_for_client() {
            self.client_bees()
        } else {
            self.bees.clone()
        })
    }
    /// Each occupant has the `CustomData` form of its entity and two ints.
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.client_bees().iter().map(hash_ops::nbt)) as i32
    }
    default_impl!(Bees);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ContainerLootImpl {
    pub loot_table: String,
    pub seed: i64,
}
impl ContainerLootImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        super::basic::report_bad_identifier(compound.get("loot_table")?);
        let loot_table = compound.get_string("loot_table")?.to_string();
        let seed = compound.get_numeric_long("seed").unwrap_or(0);
        Some(Self { loot_table, seed })
    }
}
impl DataComponentImpl for ContainerLootImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_string("loot_table", self.loot_table.clone());
        compound.put_long("seed", self.seed);
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        fields.put(
            "loot_table",
            hash_ops::string(&crate::dynamic::namespaced_name(&self.loot_table)),
        );
        if self.seed != 0 {
            fields.put("seed", hash_ops::long(self.seed));
        }
        fields.finish() as i32
    }
    default_impl!(ContainerLoot);
}

#[derive(Clone)]
pub struct SulfurCubeContentImpl {
    pub item: crate::item_stack::ItemStack,
}
impl PartialEq for SulfurCubeContentImpl {
    fn eq(&self, other: &Self) -> bool {
        self.item.are_equal(&other.item)
    }
}
impl Eq for SulfurCubeContentImpl {}
impl std::fmt::Debug for SulfurCubeContentImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SulfurCubeContentImpl")
    }
}
impl SulfurCubeContentImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let item = crate::item_stack::ItemStack::read_item_stack_template(data)?;
        Some(Self { item })
    }
}
impl DataComponentImpl for SulfurCubeContentImpl {
    fn write_data(&self) -> NbtTag {
        // Unsaveable item: empty compound, read back as no component.
        NbtTag::Compound(self.item.to_nbt().unwrap_or_default())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::item_stack_template(&self.item) as i32
    }
    default_impl!(SulfurCubeContent);
}

// Score and NBT sources are resolved by the server once it has the sign position.
// The shared TextComponent codec only represents their resolved display text.
fn has_data_source(tag: &NbtTag) -> bool {
    if let NbtTag::List(parts) = tag {
        return parts.iter().any(has_data_source);
    }
    let Some(data) = tag.extract_compound() else {
        return false;
    };
    data.get_compound("score").is_some_and(|score| {
        score.get_string("name").is_some() && score.get_string("objective").is_some()
    }) || (data.get_string("nbt").is_some()
        && ["block", "entity", "storage"]
            .iter()
            .any(|key| data.get_string(key).is_some())
        && !(data.get_bool("interpret") == Some(true) && data.get_bool("plain") == Some(true)))
        || (data.get_string("selector").is_some()
            && data
                .get("separator")
                .is_some_and(|tag| !matches!(tag, NbtTag::String(_))))
        || ["extra", "with"]
            .iter()
            .any(|key| data.get(key).is_some_and(has_data_source))
        || data
            .get_compound("hover_event")
            .and_then(|hover| hover.get("value"))
            .is_some_and(has_data_source)
}

/// Sign lines use component JSON internally, with an empty string for default lines.
#[must_use]
pub fn read_sign_line(tag: &NbtTag) -> Option<Cow<'static, str>> {
    use pumpkin_util::text::{MAX_TEXT_NBT_DEPTH, TextComponent};
    // As other text of an item: a line past the text bounds is empty, not a reason to lose the item.
    if tag.nesting_depth() > MAX_TEXT_NBT_DEPTH {
        return Some(Cow::Borrowed(""));
    }
    if has_data_source(tag) {
        return Some(Cow::Owned(
            pumpkin_util::text::nbt_tag_to_json(tag).to_string(),
        ));
    }
    let component = TextComponent::try_from_nbt(tag)?;
    Some(if component == TextComponent::empty() {
        Cow::Borrowed("")
    } else {
        Cow::Owned(component.to_json_for_version(&crate::packet::CURRENT_MC_VERSION))
    })
}

#[must_use]
pub fn write_sign_line(line: &str) -> NbtTag {
    use pumpkin_util::text::TextComponent;
    if let Ok(component) = serde_json::from_str::<TextComponent>(line) {
        component.to_nbt_tag_for_version(&crate::packet::CURRENT_MC_VERSION)
    } else if let Ok(value) = serde_json::from_str(line)
        && let tag = pumpkin_util::text::hover::json_to_nbt(&value)
        && has_data_source(&tag)
    {
        tag
    } else {
        NbtTag::String(line.into())
    }
}

/// The hash of `SignText.CODEC`, which writes each line with `ComponentSerialization.CODEC`.
fn sign_text_hash(
    messages: &[Cow<'static, str>; 4],
    filtered_messages: Option<&[Cow<'static, str>; 4]>,
    color: crate::dye_color::DyeColor,
    has_glowing_text: bool,
) -> u32 {
    let line = |line: &Cow<'static, str>| {
        serde_json::from_str::<pumpkin_util::text::TextComponent>(line).map_or_else(
            |_| hash_ops::codec_nbt(&write_sign_line(line)),
            |component| hash_ops::text(&component),
        )
    };
    let lines = |lines: &[Cow<'static, str>; 4]| hash_ops::list(lines.iter().map(line));
    let mut fields = hash_ops::MapHasher::new();
    fields.put("messages", lines(messages));
    if let Some(filtered) = filtered_messages.filter(|filtered| *filtered != messages) {
        fields.put("filtered_messages", lines(filtered));
    }
    fields
        .put("color", hash_ops::string(color.name()))
        .put("has_glowing_text", hash_ops::boolean(has_glowing_text))
        .finish()
}

fn read_sign_messages(list: &[NbtTag]) -> Option<[Cow<'static, str>; 4]> {
    let [a, b, c, d] = list else {
        return None;
    };
    // `read_sign_line` reads such a line as empty, so the component keeps its saved form.
    if list
        .iter()
        .any(|line| line.nesting_depth() > pumpkin_util::text::MAX_TEXT_NBT_DEPTH)
    {
        left_out(|| "a sign line past the text bounds".to_owned());
    }
    let line = |tag: &NbtTag| {
        let Some(sent) = crate::item_stack::partial::text_for_client(tag) else {
            return read_sign_line(tag);
        };
        left_out(|| "leaving out a part of a sign line".to_owned());
        read_sign_line(&sent)
    };
    Some([line(a)?, line(b)?, line(c)?, line(d)?])
}

fn write_sign_text(
    messages: &[Cow<'static, str>; 4],
    filtered_messages: Option<&[Cow<'static, str>; 4]>,
    color: crate::dye_color::DyeColor,
    has_glowing_text: bool,
) -> NbtTag {
    let mut compound = NbtCompound::new();
    compound.put_list(
        "messages",
        messages.iter().map(|m| write_sign_line(m)).collect(),
    );
    // `SignText.CODEC` omits the filtered messages when they equal the messages.
    if let Some(filtered) = filtered_messages.filter(|filtered| *filtered != messages) {
        compound.put_list(
            "filtered_messages",
            filtered.iter().map(|m| write_sign_line(m)).collect(),
        );
    }
    compound.put_string("color", color.name().to_string());
    compound.put_bool("has_glowing_text", has_glowing_text);
    NbtTag::Compound(compound)
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct SignTextFrontImpl {
    pub messages: [Cow<'static, str>; 4],
    pub filtered_messages: Option<[Cow<'static, str>; 4]>,
    pub color: crate::dye_color::DyeColor,
    pub has_glowing_text: bool,
}
impl Default for SignTextFrontImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl SignTextFrontImpl {
    pub const DEFAULT: Self = Self {
        messages: [
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
        ],
        filtered_messages: None,
        color: crate::dye_color::DyeColor::Black,
        has_glowing_text: false,
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let messages = read_sign_messages(compound.get_list("messages")?)?;
        let filtered_messages = field(compound, "filtered_messages", |tag| {
            read_sign_messages(tag.extract_list()?)
        })
        .filter(|lines| *lines != messages);
        let color = match compound.get("color") {
            Some(tag) => crate::dye_color::DyeColor::by_name(tag.extract_string()?)?,
            None => crate::dye_color::DyeColor::Black,
        };
        let has_glowing_text = match compound.get("has_glowing_text") {
            Some(_) => compound.get_numeric_byte("has_glowing_text")? != 0,
            None => false,
        };
        Some(Self {
            messages,
            filtered_messages,
            color,
            has_glowing_text,
        })
    }
}
impl DataComponentImpl for SignTextFrontImpl {
    fn write_data(&self) -> NbtTag {
        write_sign_text(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    /// `SignText.CODEC` always writes the color and the glow flag.
    fn get_hash(&self) -> i32 {
        sign_text_hash(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        ) as i32
    }
    default_impl!(SignTextFront);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct SignTextBackImpl {
    pub messages: [Cow<'static, str>; 4],
    pub filtered_messages: Option<[Cow<'static, str>; 4]>,
    pub color: crate::dye_color::DyeColor,
    pub has_glowing_text: bool,
}
impl Default for SignTextBackImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl SignTextBackImpl {
    pub const DEFAULT: Self = Self {
        messages: [
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
            Cow::Borrowed(""),
        ],
        filtered_messages: None,
        color: crate::dye_color::DyeColor::Black,
        has_glowing_text: false,
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let front = SignTextFrontImpl::read_data(data)?;
        Some(Self {
            messages: front.messages,
            filtered_messages: front.filtered_messages,
            color: front.color,
            has_glowing_text: front.has_glowing_text,
        })
    }
}
impl DataComponentImpl for SignTextBackImpl {
    fn write_data(&self) -> NbtTag {
        write_sign_text(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        )
    }
    /// `SignText.CODEC` always writes the color and the glow flag.
    fn get_hash(&self) -> i32 {
        sign_text_hash(
            &self.messages,
            self.filtered_messages.as_ref(),
            self.color,
            self.has_glowing_text,
        ) as i32
    }
    default_impl!(SignTextBack);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::Item;

    #[test]
    fn container_accepts_both_item_template_forms() -> Result<(), &'static str> {
        let mut short = NbtCompound::new();
        short.put_int("slot", 2);
        short.put_string("item", "minecraft:emerald".to_string());
        let mut stack = NbtCompound::new();
        stack.put_string("id", "minecraft:diamond".to_string());
        stack.put_int("count", 6);
        let mut full = NbtCompound::new();
        full.put_int("slot", 0);
        full.put_compound("item", stack);

        let contents = ContainerImpl::read_data(&NbtTag::List(vec![
            NbtTag::Compound(short),
            NbtTag::Compound(full),
        ]))
        .ok_or("missing container")?;
        let slots = contents.slots();
        let [Some(first), None, Some(last)] = slots.as_slice() else {
            return Err("lost a template or its slot");
        };
        assert_eq!((first.item, first.item_count), (&Item::DIAMOND, 6));
        assert_eq!((last.item, last.item_count), (&Item::EMERALD, 1));
        Ok(())
    }

    #[test]
    fn container_ignores_entries_past_the_limit() -> Result<(), &'static str> {
        let entries = (0..=ContainerImpl::MAX_SIZE)
            .map(|index| {
                let mut entry = NbtCompound::new();
                entry.put_int("slot", 0);
                let item = if index < ContainerImpl::MAX_SIZE {
                    "minecraft:diamond"
                } else {
                    "minecraft:emerald"
                };
                entry.put_string("item", item.to_string());
                NbtTag::Compound(entry)
            })
            .collect();

        let contents = ContainerImpl::read_data(&NbtTag::List(entries)).ok_or("lost container")?;
        let slots = contents.slots();
        let [Some(stack)] = slots.as_slice() else {
            return Err("expected one slot");
        };
        assert_eq!(stack.item, &Item::DIAMOND);
        Ok(())
    }
}
