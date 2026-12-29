use crate::data_component_impl::combat::SwingAnimationImpl;
use crate::data_component_impl::{
    DataComponentImpl, get_f32_hash, get_i32_hash, get_str_hash, hash_ops, read_bool,
    read_identifier,
};
use crate::item_stack::partial::{at_most, entries, field};
use crate::map_decoration::MapDecorationType;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntProvider {
    Id(Cow<'static, str>),
    Inline(i32),
}

impl IntProvider {
    /// The hash of `ResolvableInt.CODEC`: a constant as an int, a reference as its id.
    #[must_use]
    pub fn codec_hash(&self) -> u32 {
        match self {
            Self::Id(id) => hash_ops::id(id),
            Self::Inline(value) => hash_ops::int(*value),
        }
    }
}

impl std::hash::Hash for IntProvider {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::Id(s) => {
                0u8.hash(state);
                s.hash(state);
            }
            Self::Inline(v) => {
                1u8.hash(state);
                v.hash(state);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum FloatProvider {
    Id(Cow<'static, str>),
    Inline(f32),
}

impl PartialEq for FloatProvider {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Id(a), Self::Id(b)) => a == b,
            (Self::Inline(a), Self::Inline(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

impl Eq for FloatProvider {}

impl FloatProvider {
    /// The hash of `ResolvableFloat.CODEC`: a constant as a float, a reference as its id.
    #[must_use]
    pub fn codec_hash(&self) -> u32 {
        match self {
            Self::Id(id) => hash_ops::id(id),
            Self::Inline(value) => hash_ops::float(*value),
        }
    }
}

impl std::hash::Hash for FloatProvider {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::Id(s) => {
                0u8.hash(state);
                s.hash(state);
            }
            Self::Inline(v) => {
                1u8.hash(state);
                v.to_bits().hash(state);
            }
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CookingFuelImpl {
    pub burn_time: IntProvider,
    pub speed_multiplier: FloatProvider,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompostableImpl {
    pub chance: f32,
}

impl CompostableImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let layers = data.extract_compound()?.get_string("layers")?;
        let chance = match layers.as_ref() {
            "minecraft:compostable/low" => 0.3,
            "minecraft:compostable/low_medium" => 0.5,
            "minecraft:compostable/medium" => 0.65,
            "minecraft:compostable/medium_high" => 0.85,
            "minecraft:compostable/always_add_one" => 1.0,
            _ => return None,
        };
        Some(Self { chance })
    }
}

impl CompostableImpl {
    fn layers(&self) -> Option<&'static str> {
        Some(match self.chance {
            0.3 => "minecraft:compostable/low",
            0.5 => "minecraft:compostable/low_medium",
            0.65 => "minecraft:compostable/medium",
            0.85 => "minecraft:compostable/medium_high",
            1.0 => "minecraft:compostable/always_add_one",
            _ => return None,
        })
    }
}

impl DataComponentImpl for CompostableImpl {
    fn write_data(&self) -> NbtTag {
        let Some(layers) = self.layers() else {
            return NbtTag::End;
        };
        let mut compound = NbtCompound::new();
        compound.put_string("layers", layers.to_string());
        NbtTag::Compound(compound)
    }

    fn get_hash(&self) -> i32 {
        self.layers().map_or_else(hash_ops::empty, |layers| {
            hash_ops::MapHasher::new()
                .put("layers", hash_ops::string(layers))
                .finish()
        }) as i32
    }

    default_impl!(Compostable);
}

impl std::hash::Hash for CompostableImpl {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u32(self.chance.to_bits());
    }
}

impl CookingFuelImpl {
    #[must_use]
    pub fn get_burn_ticks(&self, is_fast_cooking: bool) -> u16 {
        let base_ticks: u32 = match &self.burn_time {
            IntProvider::Inline(v) => (*v).max(0) as u32,
            IntProvider::Id(id) => {
                let name = id.strip_prefix("minecraft:").unwrap_or(id.as_ref());
                match name {
                    "cooking/time_lava_bucket" => 20000,
                    "cooking/time_coal_block" => 16000,
                    "cooking/time_dried_kelp_block" => 4001,
                    "cooking/time_blaze_rod" => 2400,
                    "cooking/time_coal" => 1600,
                    "cooking/time_boats" => 1200,
                    "cooking/time_hanging_signs" => 800,
                    "cooking/time_roots"
                    | "cooking/time_wood_blocks"
                    | "cooking/time_wood_items_small" => 300,
                    "cooking/time_wood_items_large" => 200,
                    "cooking/time_wood_slabs" => 150,
                    "cooking/time_dry_plants"
                    | "cooking/time_wood_items_extra_small"
                    | "cooking/time_wool" => 100,
                    "cooking/time_wool_carpets" => 67,
                    "cooking/time_bamboo" | "cooking/time_wool_slabs" => 50,
                    _ => 0,
                }
            }
        };

        let factor = if is_fast_cooking { 2 } else { 1 };
        (base_ticks / factor) as u16
    }

    #[must_use]
    pub fn get_speed_multiplier(&self, is_fast_cooking: bool) -> f32 {
        match &self.speed_multiplier {
            FloatProvider::Inline(v) => *v,
            FloatProvider::Id(id) => {
                let name = id.strip_prefix("minecraft:").unwrap_or(id.as_ref());
                match name {
                    "cooking/fast_speed_multiplier" => 2.0,
                    "cooking/normal_speed_multiplier" => 1.0,
                    "cooking/speed_default" => {
                        if is_fast_cooking {
                            2.0
                        } else {
                            1.0
                        }
                    }
                    _ => 1.0,
                }
            }
        }
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        match data {
            NbtTag::Compound(compound) => {
                let burn_time = if let Some(id) = compound.get_string("burn_time") {
                    IntProvider::Id(Cow::Owned(id.to_string()))
                } else if let Some(val) = compound.get("burn_time").and_then(NbtTag::as_numeric_int)
                {
                    IntProvider::Inline(val)
                } else {
                    return None;
                };

                let speed_multiplier = if let Some(id) = compound.get_string("speed_multiplier") {
                    FloatProvider::Id(Cow::Owned(id.to_string()))
                } else if let Some(val) = compound
                    .get("speed_multiplier")
                    .and_then(NbtTag::as_numeric_float)
                {
                    FloatProvider::Inline(val)
                } else {
                    FloatProvider::Id(Cow::Borrowed("minecraft:cooking/speed_default"))
                };

                Some(Self {
                    burn_time,
                    speed_multiplier,
                })
            }
            _ => None,
        }
    }
}

impl DataComponentImpl for CookingFuelImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        match &self.burn_time {
            IntProvider::Id(id) => compound.put_string("burn_time", id.to_string()),
            IntProvider::Inline(val) => compound.put_int("burn_time", *val),
        }
        match &self.speed_multiplier {
            FloatProvider::Id(id) => compound.put_string("speed_multiplier", id.to_string()),
            FloatProvider::Inline(val) => compound.put_float("speed_multiplier", *val),
        }
        NbtTag::Compound(compound)
    }

    fn get_hash(&self) -> i32 {
        hash_ops::MapHasher::new()
            .put("burn_time", self.burn_time.codec_hash())
            .put("speed_multiplier", self.speed_multiplier.codec_hash())
            .finish() as i32
    }

    default_impl!(CookingFuel);
}

/// 26.3 `minecraft:waxed` marker.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct WaxedImpl;

impl WaxedImpl {
    pub const fn read_data(_data: &NbtTag) -> Option<Self> {
        Some(Self)
    }
}

impl DataComponentImpl for WaxedImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(NbtCompound::new())
    }
    /// `Unit.CODEC` encodes an empty map.
    fn get_hash(&self) -> i32 {
        hash_ops::map(Vec::new()) as i32
    }
    default_impl!(Waxed);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct DyeImpl {
    pub color: crate::dye_color::DyeColor,
}
impl DyeImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let color = if let Some(s) = data.extract_string() {
            crate::dye_color::DyeColor::by_name(s)?
        } else if let Some(id) = data.as_numeric_int() {
            crate::dye_color::DyeColor::by_id(id as u8)?
        } else {
            return None;
        };
        Some(Self { color })
    }
}
impl DataComponentImpl for DyeImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.color.name().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(self.color.name()) as i32
    }
    default_impl!(Dye);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BlockTransformerImpl {
    pub transformer: Cow<'static, str>,
}
impl BlockTransformerImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|transformer| Self {
            transformer: Cow::Owned(transformer.to_string()),
        })
    }

    #[must_use]
    pub fn get_transformer(&self) -> Option<&'static crate::block_transformer::BlockTransformer> {
        crate::block_transformer::get_block_transformer(&self.transformer)
    }
}
impl DataComponentImpl for BlockTransformerImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.transformer.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.transformer) as i32
    }
    default_impl!(BlockTransformer);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct DispenseBehaviorImpl {
    pub behavior: Cow<'static, str>,
}
impl DispenseBehaviorImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|behavior| Self {
            behavior: Cow::Owned(behavior.to_string()),
        })
    }
}
impl DataComponentImpl for DispenseBehaviorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.behavior.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.behavior) as i32
    }
    default_impl!(DispenseBehavior);
}

/// 26.3 `minecraft:brewing_fuel` (`BrewingFuel(ResolvableInt uses, ResolvableFloat speedMultiplier)`).
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BrewingFuelImpl {
    pub uses: IntProvider,
    pub speed_multiplier: FloatProvider,
}
impl BrewingFuelImpl {
    pub const DEFAULT: Self = Self {
        uses: IntProvider::Id(Cow::Borrowed("minecraft:brewing/uses_default")),
        speed_multiplier: FloatProvider::Id(Cow::Borrowed("minecraft:brewing/speed_default")),
    };

    #[must_use]
    pub fn get_uses(&self) -> i32 {
        match &self.uses {
            IntProvider::Inline(v) => (*v).max(0),
            IntProvider::Id(id) => {
                let name = id.strip_prefix("minecraft:").unwrap_or(id.as_ref());
                match name {
                    "brewing/uses_default" => 20,
                    _ => crate::context_provider::get_context_int_provider_json(id)
                        .and_then(|s| s.trim().parse::<i32>().ok())
                        .unwrap_or(20)
                        .max(0),
                }
            }
        }
    }

    #[must_use]
    pub fn get_speed_multiplier(&self) -> f32 {
        match &self.speed_multiplier {
            FloatProvider::Inline(v) => (*v).max(0.0),
            FloatProvider::Id(id) => {
                let name = id.strip_prefix("minecraft:").unwrap_or(id.as_ref());
                match name {
                    "brewing/speed_default" => 1.0,
                    _ => crate::context_provider::get_context_float_provider_json(id)
                        .and_then(|s| s.trim().parse::<f32>().ok())
                        .unwrap_or(1.0)
                        .max(0.0),
                }
            }
        }
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        if compound.is_empty() {
            return Some(Self::DEFAULT);
        }
        let uses = if let Some(id) = compound.get_string("uses") {
            IntProvider::Id(Cow::Owned(id.to_string()))
        } else if let Some(val) = compound.get("uses").and_then(NbtTag::as_numeric_int) {
            IntProvider::Inline(val)
        } else {
            return None;
        };
        let speed_multiplier = if let Some(id) = compound.get_string("speed_multiplier") {
            FloatProvider::Id(Cow::Owned(id.to_string()))
        } else if let Some(val) = compound
            .get("speed_multiplier")
            .and_then(NbtTag::as_numeric_float)
        {
            FloatProvider::Inline(val)
        } else {
            FloatProvider::Id(Cow::Borrowed("minecraft:brewing/speed_default"))
        };
        Some(Self {
            uses,
            speed_multiplier,
        })
    }
}
impl DataComponentImpl for BrewingFuelImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        match &self.uses {
            IntProvider::Id(id) => compound.put_string("uses", id.to_string()),
            IntProvider::Inline(val) => compound.put_int("uses", *val),
        }
        match &self.speed_multiplier {
            FloatProvider::Id(id) => compound.put_string("speed_multiplier", id.to_string()),
            FloatProvider::Inline(val) => compound.put_float("speed_multiplier", *val),
        }
        NbtTag::Compound(compound)
    }

    fn get_hash(&self) -> i32 {
        hash_ops::MapHasher::new()
            .put("uses", self.uses.codec_hash())
            .put("speed_multiplier", self.speed_multiplier.codec_hash())
            .finish() as i32
    }

    default_impl!(BrewingFuel);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct DyedColorImpl {
    pub rgb: i32,
}
impl DyedColorImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.as_numeric_int().map(|rgb| Self { rgb })
    }
}
impl DataComponentImpl for DyedColorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.rgb)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.rgb) as i32
    }
    default_impl!(DyedColor);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct MapIdImpl {
    pub id: i32,
}
impl MapIdImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.as_numeric_int().map(|id| Self { id })
    }
}
impl DataComponentImpl for MapIdImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.id)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.id) as i32
    }
    default_impl!(MapId);
}

/// `MapDecorations.Entry`.
#[derive(Clone, Debug, PartialEq)]
pub struct MapDecoration {
    pub kind: &'static MapDecorationType,
    pub x: f64,
    pub z: f64,
    pub rotation: f32,
}

/// `MapDecorations`: the marks of a map by name, such as the target of a treasure map.
#[derive(Clone, Debug)]
pub struct MapDecorationsImpl {
    pub decorations: Vec<(String, MapDecoration)>,
}
/// `MapDecorations` is a map, and a save or a client gives its entries in any order.
impl PartialEq for MapDecorationsImpl {
    fn eq(&self, other: &Self) -> bool {
        let marks: HashMap<_, _> = other
            .decorations
            .iter()
            .map(|(name, mark)| (name, mark))
            .collect();
        self.decorations.len() == other.decorations.len()
            && self
                .decorations
                .iter()
                .all(|(name, mark)| marks.get(name) == Some(&mark))
    }
}
#[allow(non_upper_case_globals)]
pub const MapDecorationsImpl: MapDecorationsImpl = MapDecorationsImpl {
    decorations: Vec::new(),
};
impl MapDecorationsImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let saved = data.extract_compound()?;
        let decoration = |name: &str| {
            let decoration = field(saved, name, |tag| {
                let decoration = tag.extract_compound()?;
                let kind = decoration.get_string("type")?;
                Some(MapDecoration {
                    kind: MapDecorationType::from_name(
                        kind.strip_prefix("minecraft:").unwrap_or(kind),
                    )?,
                    x: decoration.get("x")?.as_numeric_double()?,
                    z: decoration.get("z")?.as_numeric_double()?,
                    rotation: decoration.get("rotation")?.as_numeric_float()?,
                })
            })?;
            Some((name.to_owned(), decoration))
        };
        Some(Self {
            decorations: saved
                .child_tags
                .keys()
                .filter_map(|name| decoration(name))
                .collect(),
        })
    }
}
impl DataComponentImpl for MapDecorationsImpl {
    fn write_data(&self) -> NbtTag {
        let mut saved = NbtCompound::new();
        for (name, decoration) in &self.decorations {
            let mut entry = NbtCompound::new();
            entry.put_string("type", format!("minecraft:{}", decoration.kind.name));
            entry.put("x", NbtTag::Double(decoration.x));
            entry.put("z", NbtTag::Double(decoration.z));
            entry.put("rotation", NbtTag::Float(decoration.rotation));
            saved.put_compound(name, entry);
        }
        NbtTag::Compound(saved)
    }
    fn get_hash(&self) -> i32 {
        hash_ops::codec_nbt(&self.write_data()) as i32
    }
    default_impl!(MapDecorations);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum MapPostProcessing {
    Lock = 0,
    Scale = 1,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Default)]
pub struct MapPostProcessingImpl {
    pub processing: Option<MapPostProcessing>,
}

impl MapPostProcessingImpl {
    pub const SCALE: Self = Self {
        processing: Some(MapPostProcessing::Scale),
    };
    pub const LOCK: Self = Self {
        processing: Some(MapPostProcessing::Lock),
    };

    #[must_use]
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        if let Some(val) = data.as_numeric_int() {
            let processing = match val {
                0 => Some(MapPostProcessing::Lock),
                1 => Some(MapPostProcessing::Scale),
                _ => None,
            };
            Some(Self { processing })
        } else if let Some(val) = data.extract_string() {
            let processing = match val {
                "lock" => Some(MapPostProcessing::Lock),
                "scale" => Some(MapPostProcessing::Scale),
                _ => None,
            };
            Some(Self { processing })
        } else {
            None
        }
    }
}

impl DataComponentImpl for MapPostProcessingImpl {
    fn write_data(&self) -> NbtTag {
        match self.processing {
            Some(MapPostProcessing::Lock) => NbtTag::Int(0),
            Some(MapPostProcessing::Scale) => NbtTag::Int(1),
            None => NbtTag::Int(0),
        }
    }
    default_impl!(MapPostProcessing);
}

#[derive(Clone)]
pub struct ChargedProjectilesImpl {
    pub projectiles: Vec<crate::item_stack::ItemStack>,
}
impl PartialEq for ChargedProjectilesImpl {
    fn eq(&self, other: &Self) -> bool {
        self.projectiles.len() == other.projectiles.len()
            && self
                .projectiles
                .iter()
                .zip(&other.projectiles)
                .all(|(a, b)| a.are_equal(b))
    }
}
impl std::fmt::Debug for ChargedProjectilesImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChargedProjectilesImpl")
            .field("projectiles_len", &self.projectiles.len())
            .finish()
    }
}
impl ChargedProjectilesImpl {
    /// `ChargedProjectiles.itemCopies`: the stacks that the templates create.
    #[must_use]
    pub fn item_copies(&self) -> Vec<crate::item_stack::ItemStack> {
        self.projectiles
            .iter()
            .map(|template| template.clone().create())
            .collect()
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let projectiles = entries(
            data.extract_list()?,
            "projectile",
            crate::item_stack::ItemStack::read_item_stack_template,
        );
        Some(Self { projectiles })
    }
}
impl DataComponentImpl for ChargedProjectilesImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(
            self.projectiles
                .iter()
                .filter(|stack| !stack.is_empty())
                .map(crate::item_stack::ItemStack::write_item_stack_template)
                .collect(),
        )
    }
    /// A list of `ItemStackTemplate.CODEC` values.
    fn get_hash(&self) -> i32 {
        hash_ops::list(
            self.projectiles
                .iter()
                .filter(|stack| !stack.is_empty())
                .map(hash_ops::item_stack_template),
        ) as i32
    }
    default_impl!(ChargedProjectiles);
}

#[derive(Clone)]
pub struct BundleContentsImpl {
    pub items: Vec<crate::item_stack::ItemStack>,
    pub selected_item: i32,
}
impl PartialEq for BundleContentsImpl {
    fn eq(&self, other: &Self) -> bool {
        self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(&other.items)
                .all(|(a, b)| a.are_equal(b))
    }
}
impl Eq for BundleContentsImpl {}
impl std::fmt::Debug for BundleContentsImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BundleContentsImpl")
            .field("items_len", &self.items.len())
            .field("selected_item", &self.selected_item)
            .finish()
    }
}

const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WeightFraction {
    num: u64,
    den: u64,
}

impl WeightFraction {
    const ZERO: Self = Self { num: 0, den: 1 };
    const ONE: Self = Self { num: 1, den: 1 };
    const BUNDLE_IN_BUNDLE: Self = Self { num: 1, den: 16 };

    const fn new(num: u64, den: u64) -> Option<Self> {
        if den == 0 {
            return None;
        }
        if num == 0 {
            return Some(Self::ZERO);
        }
        let g = gcd_u64(num, den);
        Some(Self {
            num: num / g,
            den: den / g,
        })
    }

    fn checked_add(self, rhs: Self) -> Option<Self> {
        let g = gcd_u64(self.den, rhs.den);
        let left = self.num.checked_mul(rhs.den / g)?;
        let right = rhs.num.checked_mul(self.den / g)?;
        let num = left.checked_add(right)?;
        let den = (self.den / g).checked_mul(rhs.den)?;
        Self::new(num, den)
    }

    fn checked_mul_count(self, count: u64) -> Option<Self> {
        let num = self.num.checked_mul(count)?;
        Self::new(num, self.den)
    }
}

impl BundleContentsImpl {
    pub const NO_SELECTED_ITEM_INDEX: i32 = -1;
    pub const EMPTY: Self = Self {
        items: Vec::new(),
        selected_item: Self::NO_SELECTED_ITEM_INDEX,
    };

    #[must_use]
    pub const fn new(items: Vec<crate::item_stack::ItemStack>) -> Self {
        Self {
            items,
            selected_item: Self::NO_SELECTED_ITEM_INDEX,
        }
    }

    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        Some(Self::new(entries(
            tag.extract_list()?,
            "item",
            crate::item_stack::ItemStack::read_item_stack_template,
        )))
    }

    #[must_use]
    pub fn can_item_be_in_bundle(stack: &crate::item_stack::ItemStack) -> bool {
        // Vanilla `Item.canFitInsideContainerItems` goes by the block's class, not by the tag.
        !stack.is_empty()
            && !crate::tag::Taggable::has_built_in_tag(
                stack.item,
                &crate::tag::Item::MINECRAFT_SHULKER_BOXES,
            )
    }

    fn single_item_weight(stack: &crate::item_stack::ItemStack) -> Option<WeightFraction> {
        if let Some(nested) = stack.get_data_component::<Self>() {
            return nested
                .content_weight()?
                .checked_add(WeightFraction::BUNDLE_IN_BUNDLE);
        }
        if let Some(bees) = stack.get_data_component::<super::BeesImpl>()
            && !bees.bees.is_empty()
        {
            return Some(WeightFraction::ONE);
        }
        WeightFraction::new(1, u64::from(stack.get_max_stack_size().max(1)))
    }

    fn content_weight(&self) -> Option<WeightFraction> {
        let mut total = WeightFraction::ZERO;
        for item in &self.items {
            let item_weight =
                Self::single_item_weight(item)?.checked_mul_count(u64::from(item.item_count))?;
            total = total.checked_add(item_weight)?;
        }
        Some(total)
    }

    #[must_use]
    pub fn max_amount_to_add(&self, stack: &crate::item_stack::ItemStack) -> u8 {
        if !Self::can_item_be_in_bundle(stack) {
            return 0;
        }
        let Some(current) = self.content_weight() else {
            return 0;
        };
        if current.num >= current.den {
            return 0;
        }
        let Some(item_weight) = Self::single_item_weight(stack) else {
            return 0;
        };
        if item_weight.num == 0 {
            return u8::MAX;
        }
        // Remaining capacity is (current.den - current.num) / current.den.
        // Dividing by item_weight.num / item_weight.den gives:
        // ((current.den - current.num) * item_weight.den) / (current.den * item_weight.num).
        let rem_num = current.den - current.num;
        let Some(numerator) = rem_num.checked_mul(item_weight.den) else {
            return 0;
        };
        let Some(denominator) = current.den.checked_mul(item_weight.num) else {
            return 0;
        };
        if denominator == 0 {
            return 0;
        }
        u8::try_from(numerator / denominator).unwrap_or(u8::MAX)
    }

    #[must_use]
    pub const fn index_is_outside_allowed_bounds(&self, index: i32) -> bool {
        index < 0 || (index as usize) >= self.items.len()
    }

    pub const fn toggle_selected_item(&mut self, index: i32) {
        self.selected_item =
            if self.selected_item != index && !self.index_is_outside_allowed_bounds(index) {
                index
            } else {
                Self::NO_SELECTED_ITEM_INDEX
            };
    }

    #[must_use]
    pub const fn get_selected_item_index(&self) -> i32 {
        if self.index_is_outside_allowed_bounds(self.selected_item) {
            Self::NO_SELECTED_ITEM_INDEX
        } else {
            self.selected_item
        }
    }

    pub fn try_insert(&mut self, stack: &mut crate::item_stack::ItemStack) -> bool {
        let count_to_add = stack.item_count.min(self.max_amount_to_add(stack));
        if count_to_add == 0 {
            return false;
        }

        if stack.get_max_stack_size() > 1
            && let Some(existing_idx) = self.items.iter().position(|item| {
                crate::item_stack::ItemStack::are_items_and_components_equal(item, stack)
            })
        {
            let existing = self.items.remove(existing_idx);
            let combined_count = existing.item_count.saturating_add(count_to_add);
            let merged = existing.copy_with_count(combined_count);
            stack.decrement(count_to_add);
            self.items.insert(0, merged);
        } else {
            let split = stack.split(count_to_add);
            self.items.insert(0, split);
        }
        true
    }

    pub fn try_extract(&mut self) -> Option<crate::item_stack::ItemStack> {
        if self.items.is_empty() {
            return None;
        }
        let remove_index = if self.index_is_outside_allowed_bounds(self.selected_item) {
            0
        } else {
            self.selected_item as usize
        };
        let removed = self.items.remove(remove_index);
        self.toggle_selected_item(Self::NO_SELECTED_ITEM_INDEX);
        // `BundleContents.Mutable.removeOne` builds the stack with `ItemStackTemplate.create`.
        Some(removed.create())
    }
}
impl DataComponentImpl for BundleContentsImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(
            self.items
                .iter()
                .filter(|stack| !stack.is_empty())
                .map(crate::item_stack::ItemStack::write_item_stack_template)
                .collect(),
        )
    }
    /// A list of `ItemStackTemplate.CODEC` values.
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.items.iter().map(hash_ops::item_stack_template)) as i32
    }
    default_impl!(BundleContents);
}

/// The dimension and block position a lodestone compass points to.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct LodestoneTarget {
    pub dimension: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct LodestoneTrackerImpl {
    pub target: Option<LodestoneTarget>,
    pub tracked: bool,
}
impl LodestoneTrackerImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let tracked = field(compound, "tracked", read_bool).unwrap_or(true);
        let target = field(compound, "target", |target| {
            let target = target.extract_compound()?;
            let dimension = read_identifier(target.get("dimension")?)?;
            let pos = target.get_int_array("pos")?;
            if pos.len() != 3 {
                return None;
            }
            Some(LodestoneTarget {
                dimension,
                x: pos[0],
                y: pos[1],
                z: pos[2],
            })
        });
        Some(Self { target, tracked })
    }
}
impl DataComponentImpl for LodestoneTrackerImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if let Some(target) = &self.target {
            let mut target_compound = NbtCompound::new();
            target_compound.put_string("dimension", target.dimension.clone());
            target_compound.put("pos", NbtTag::IntArray(vec![target.x, target.y, target.z]));
            compound.put_compound("target", target_compound);
        }
        compound.put_bool("tracked", self.tracked);
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if let Some(target) = &self.target {
            // `BlockPos.CODEC` encodes an int stream.
            fields.put(
                "target",
                hash_ops::MapHasher::new()
                    .put("dimension", hash_ops::id(&target.dimension))
                    .put("pos", hash_ops::int_array(&[target.x, target.y, target.z]))
                    .finish(),
            );
        }
        if !self.tracked {
            fields.put("tracked", hash_ops::boolean(false));
        }
        fields.finish() as i32
    }
    default_impl!(LodestoneTracker);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FireworkExplosionShape {
    SmallBall = 0,
    LargeBall = 1,
    Star = 2,
    Creeper = 3,
    Burst = 4,
}
impl FireworkExplosionShape {
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::SmallBall),
            1 => Some(Self::LargeBall),
            2 => Some(Self::Star),
            3 => Some(Self::Creeper),
            4 => Some(Self::Burst),
            _ => None,
        }
    }
    pub fn to_id(&self) -> i32 {
        *self as i32
    }
    pub fn to_name(&self) -> &str {
        match self {
            Self::SmallBall => "small_ball",
            Self::LargeBall => "large_ball",
            Self::Star => "star",
            Self::Creeper => "creeper",
            Self::Burst => "burst",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "small_ball" => Some(Self::SmallBall),
            "large_ball" => Some(Self::LargeBall),
            "star" => Some(Self::Star),
            "creeper" => Some(Self::Creeper),
            "burst" => Some(Self::Burst),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct FireworkExplosionImpl {
    pub shape: FireworkExplosionShape,
    pub colors: Vec<i32>,
    pub fade_colors: Vec<i32>,
    pub has_trail: bool,
    pub has_twinkle: bool,
}
impl FireworkExplosionImpl {
    /// The hash of `FireworkExplosion.CODEC`.
    #[must_use]
    pub fn codec_hash(&self) -> u32 {
        let mut fields = hash_ops::MapHasher::new();
        fields.put("shape", hash_ops::string(self.shape.to_name()));
        for (key, colors) in [("colors", &self.colors), ("fade_colors", &self.fade_colors)] {
            if !colors.is_empty() {
                fields.put(
                    key,
                    hash_ops::list(colors.iter().copied().map(hash_ops::int)),
                );
            }
        }
        if self.has_trail {
            fields.put("has_trail", hash_ops::boolean(true));
        }
        if self.has_twinkle {
            fields.put("has_twinkle", hash_ops::boolean(true));
        }
        fields.finish()
    }

    pub fn new(
        shape: FireworkExplosionShape,
        colors: Vec<i32>,
        fade_colors: Vec<i32>,
        has_trail: bool,
        has_twinkle: bool,
    ) -> Self {
        Self {
            shape,
            colors,
            fade_colors,
            has_trail,
            has_twinkle,
        }
    }
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let compound = tag.extract_compound()?;
        let shape = FireworkExplosionShape::from_name(compound.get_string("shape")?)?;
        // `FireworkExplosion.COLOR_LIST_CODEC` saves a list of ints and reads an array too.
        let colors = |key: &str| {
            field(compound, key, |tag| match tag {
                NbtTag::IntArray(colors) => Some(colors.clone()),
                NbtTag::ByteArray(colors) => {
                    Some(colors.iter().map(|&color| i32::from(color as i8)).collect())
                }
                tag => Some(entries(
                    tag.extract_list()?,
                    "color",
                    NbtTag::as_numeric_int,
                )),
            })
            .unwrap_or_default()
        };
        let flag = |key: &str| field(compound, key, read_bool).unwrap_or(false);
        Some(Self {
            shape,
            colors: colors("colors"),
            fade_colors: colors("fade_colors"),
            has_trail: flag("has_trail"),
            has_twinkle: flag("has_twinkle"),
        })
    }
}
impl DataComponentImpl for FireworkExplosionImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_string("shape", self.shape.to_name().to_string());
        for (key, colors) in [("colors", &self.colors), ("fade_colors", &self.fade_colors)] {
            if !colors.is_empty() {
                compound.put_list(key, colors.iter().copied().map(NbtTag::Int).collect());
            }
        }
        for (key, flag) in [
            ("has_trail", self.has_trail),
            ("has_twinkle", self.has_twinkle),
        ] {
            if flag {
                compound.put_bool(key, true);
            }
        }
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        self.codec_hash() as i32
    }
    default_impl!(FireworkExplosion);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct FireworksImpl {
    pub flight_duration: i32,
    pub explosions: Vec<FireworkExplosionImpl>,
}
impl FireworksImpl {
    /// `Fireworks.MAX_EXPLOSIONS`.
    pub const MAX_EXPLOSIONS: usize = 256;

    pub fn new(flight_duration: i32, explosions: Vec<FireworkExplosionImpl>) -> Self {
        Self {
            flight_duration,
            explosions,
        }
    }
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        let compound = tag.extract_compound()?;
        let flight_duration = field(compound, "flight_duration", NbtTag::as_numeric_int)
            .map_or(0, |duration| i32::from(duration as u8));
        let explosions = field(compound, "explosions", |tag| {
            Some(entries(
                at_most(tag.extract_list()?, Self::MAX_EXPLOSIONS, "explosion"),
                "explosion",
                FireworkExplosionImpl::read_data,
            ))
        })
        .unwrap_or_default();
        Some(Self {
            flight_duration,
            explosions,
        })
    }
}
impl DataComponentImpl for FireworksImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if self.flight_duration != 0 {
            // `ExtraCodecs.UNSIGNED_BYTE`.
            compound.put_byte("flight_duration", self.flight_duration as i8);
        }
        if !self.explosions.is_empty() {
            let explosions = self.explosions.iter().map(|e| e.write_data()).collect();
            compound.put_list("explosions", explosions);
        }
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if self.flight_duration != 0 {
            // `ExtraCodecs.UNSIGNED_BYTE` encodes a byte.
            fields.put(
                "flight_duration",
                hash_ops::byte(self.flight_duration as i8),
            );
        }
        if !self.explosions.is_empty() {
            fields.put(
                "explosions",
                hash_ops::list(
                    self.explosions
                        .iter()
                        .map(FireworkExplosionImpl::codec_hash),
                ),
            );
        }
        fields.finish() as i32
    }
    default_impl!(Fireworks);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Default)]
pub struct ProfileImpl {
    pub name: Option<String>,
    pub id: Option<[i32; 4]>,
    pub properties: Vec<ProfileProperty>,
    pub texture: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub model: Option<String>,
}
impl ProfileImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let profile = pumpkin_util::text::ProfileNbt::from_nbt(data)?.0;
        let mut properties = Vec::new();
        match profile.get("properties") {
            Some(NbtTag::List(list)) => {
                for value in list {
                    let prop = value.extract_compound()?;
                    properties.push(ProfileProperty {
                        name: prop.get_string("name")?.to_owned(),
                        value: prop.get_string("value")?.to_owned(),
                        signature: prop.get_string("signature").map(String::from),
                    });
                }
            }
            Some(NbtTag::Compound(map)) => {
                for (name, values) in &map.child_tags {
                    for value in values.extract_list()? {
                        properties.push(ProfileProperty {
                            name: name.to_string(),
                            value: value.extract_string()?.to_owned(),
                            signature: None,
                        });
                    }
                }
            }
            _ => {}
        }
        let texture = |key| {
            pumpkin_util::identifier::Identifier::parse(profile.get_string(key)?)
                .ok()
                .map(|id| id.to_string())
        };
        Some(Self {
            name: profile.get_string("name").map(String::from),
            id: profile
                .get_int_array("id")
                .and_then(|arr| arr.try_into().ok()),
            properties,
            texture: texture("texture"),
            cape: texture("cape"),
            elytra: texture("elytra"),
            model: profile.get_string("model").map(String::from),
        })
    }
}
impl DataComponentImpl for ProfileImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if let Some(name) = &self.name {
            compound.put_string("name", name.clone());
        }
        if let Some(id) = &self.id {
            compound.put("id", NbtTag::IntArray(id.to_vec()));
        }
        if !self.properties.is_empty() {
            let mut props_list = Vec::new();
            for prop in &self.properties {
                let mut prop_comp = NbtCompound::new();
                prop_comp.put_string("name", prop.name.clone());
                prop_comp.put_string("value", prop.value.clone());
                if let Some(sig) = &prop.signature {
                    prop_comp.put_string("signature", sig.clone());
                }
                props_list.push(NbtTag::Compound(prop_comp));
            }
            compound.put_list("properties", props_list);
        }
        if let Some(texture) = &self.texture {
            compound.put_string("texture", texture.clone());
        }
        if let Some(cape) = &self.cape {
            compound.put_string("cape", cape.clone());
        }
        if let Some(elytra) = &self.elytra {
            compound.put_string("elytra", elytra.clone());
        }
        if let Some(model) = &self.model {
            compound.put_string("model", model.clone());
        }
        NbtTag::Compound(compound)
    }
    /// `ResolvableProfile.CODEC` encodes with its full codec. The game profile and the partial
    /// profile have the same fields, so both hash the same way.
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if let Some(name) = &self.name {
            fields.put("name", hash_ops::string(name));
        }
        if let Some(id) = &self.id {
            // `UUIDUtil.CODEC` encodes an int stream.
            fields.put("id", hash_ops::int_array(id));
        }
        if !self.properties.is_empty() {
            fields.put(
                "properties",
                hash_ops::list(self.properties.iter().map(|property| {
                    let mut fields = hash_ops::MapHasher::new();
                    fields
                        .put("name", hash_ops::string(&property.name))
                        .put("value", hash_ops::string(&property.value));
                    if let Some(signature) = &property.signature {
                        fields.put("signature", hash_ops::string(signature));
                    }
                    fields.finish()
                })),
            );
        }
        for (key, texture) in [
            ("texture", &self.texture),
            ("cape", &self.cape),
            ("elytra", &self.elytra),
        ] {
            if let Some(texture) = texture {
                fields.put(key, hash_ops::id(texture));
            }
        }
        if let Some(model) = &self.model {
            fields.put("model", hash_ops::string(model));
        }
        fields.finish() as i32
    }
    default_impl!(Profile);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct JukeboxPlayableImpl {
    pub song: &'static str,
}
impl JukeboxPlayableImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let raw_song = data
            .extract_string()
            .or_else(|| data.extract_compound().and_then(|c| c.get_string("song")))?;
        let song = crate::jukebox_song::JukeboxSong::from_name(
            raw_song.strip_prefix("minecraft:").unwrap_or(raw_song),
        )?;
        Some(Self {
            song: song.registry_key(),
        })
    }
}
impl DataComponentImpl for JukeboxPlayableImpl {
    fn write_data(&self) -> NbtTag {
        let song = if self.song.contains(':') {
            self.song.to_string()
        } else {
            format!("minecraft:{}", self.song)
        };
        NbtTag::String(song.into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(self.song) as i32
    }
    default_impl!(JukeboxPlayable);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct RecipesImpl {
    pub recipes: Cow<'static, [Cow<'static, str>]>,
}
#[allow(non_upper_case_globals)]
pub const RecipesImpl: RecipesImpl = RecipesImpl {
    recipes: Cow::Borrowed(&[]),
};
impl RecipesImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let list = match data {
            NbtTag::List(list) => list.as_slice(),
            NbtTag::Compound(compound) => compound
                .get_list("recipes")
                .or_else(|| compound.get_list("Recipes"))?,
            _ => return None,
        };
        Some(Self {
            recipes: Cow::Owned(entries(list, "recipe", |tag| {
                read_identifier(tag).map(Cow::Owned)
            })),
        })
    }
}
impl DataComponentImpl for RecipesImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(
            self.recipes
                .iter()
                .map(|r| NbtTag::String(r.to_string().into()))
                .collect(),
        )
    }
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.recipes.iter().map(|recipe| hash_ops::id(recipe))) as i32
    }
    default_impl!(Recipes);
}

#[cfg(test)]
mod tests {
    use super::BundleContentsImpl;
    use crate::{item::Item, item_stack::ItemStack};

    #[test]
    fn profile_hash_matches_vanilla_inventory_clicks() {
        use super::{DataComponentImpl, ProfileImpl, ProfileProperty};

        // ResolvableProfile.CODEC.encodeStart(HashOps.CRC32C_INSTANCE, profile) on 26.4.1.
        let mut profile = ProfileImpl {
            name: Some("Alex".into()),
            id: Some([1, -2, 3, -4]),
            properties: vec![ProfileProperty {
                name: "textures".into(),
                value: "abc".into(),
                signature: None,
            }],
            model: Some("slim".into()),
            ..Default::default()
        };
        assert_eq!(profile.get_hash(), 155_789_033);
        profile.name = None;
        profile.id = None;
        profile.model = None;
        profile.properties[0].value = "🍎".into();
        profile.properties[0].signature = Some("sig".into());
        assert_eq!(profile.get_hash(), 1_729_437_736);
    }

    #[test]
    fn bundle_toggle_selected_item_and_extract() {
        let mut contents = BundleContentsImpl::EMPTY;
        let mut diamonds = ItemStack::new(2, &Item::DIAMOND);
        let mut emeralds = ItemStack::new(3, &Item::EMERALD);
        let mut sticks = ItemStack::new(4, &Item::STICK);

        assert!(contents.try_insert(&mut diamonds));
        assert!(contents.try_insert(&mut emeralds));
        assert!(contents.try_insert(&mut sticks));
        // Inserted via addFirst -> [STICK(4), EMERALD(3), DIAMOND(2)]
        assert_eq!(contents.items.len(), 3);
        assert_eq!(
            contents.get_selected_item_index(),
            BundleContentsImpl::NO_SELECTED_ITEM_INDEX
        );

        // Selecting index 1 (EMERALD), then toggling index 1 again resets to -1.
        contents.toggle_selected_item(1);
        assert_eq!(contents.get_selected_item_index(), 1);
        contents.toggle_selected_item(1);
        assert_eq!(
            contents.get_selected_item_index(),
            BundleContentsImpl::NO_SELECTED_ITEM_INDEX
        );

        // Out-of-bounds index resets to -1.
        contents.toggle_selected_item(2);
        assert_eq!(contents.get_selected_item_index(), 2);
        contents.toggle_selected_item(99);
        assert_eq!(
            contents.get_selected_item_index(),
            BundleContentsImpl::NO_SELECTED_ITEM_INDEX
        );

        // Extracting with selected index 1 removes EMERALD and resets selection to -1.
        contents.toggle_selected_item(1);
        let extracted = contents.try_extract().unwrap();
        assert_eq!(extracted.item.id, Item::EMERALD.id);
        assert_eq!(extracted.item_count, 3);
        assert_eq!(
            contents.get_selected_item_index(),
            BundleContentsImpl::NO_SELECTED_ITEM_INDEX
        );
        assert_eq!(contents.items.len(), 2);

        // Inserting additional diamonds merges with non-top DIAMOND stack and moves it to index 0.
        let mut more_diamonds = ItemStack::new(5, &Item::DIAMOND);
        assert!(contents.try_insert(&mut more_diamonds));
        assert_eq!(contents.items[0].item.id, Item::DIAMOND.id);
        assert_eq!(contents.items[0].item_count, 7);
    }
}
