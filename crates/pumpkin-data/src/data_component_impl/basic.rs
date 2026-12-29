use crate::banner_pattern::BannerPattern;
use crate::data_component_impl::component_predicate::{Coded, item_predicate};
use crate::data_component_impl::{
    DataComponentImpl, IDSet, IdOr, get_i32_hash, get_str_hash, hash_ops, int_range,
    non_negative_int, positive_int, read_bool, read_identifier, read_sound,
};
use crate::item_stack::partial::{at_most, entries, field, left_out, text};
use crate::sound::Sound;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::{TextComponent, TextContent};
use std::borrow::Cow;

/// Reports the id of a component that has no value without it. The value keeps the id for the next
/// save, and the client does not get the component.
pub(super) fn report_bad_identifier(id: &NbtTag) {
    if read_identifier(id).is_none() {
        left_out(|| format!("the id {id:?} is not an identifier"));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CustomDataImpl {
    pub data: NbtCompound,
}
impl CustomDataImpl {
    #[must_use]
    pub const fn new(data: NbtCompound) -> Self {
        Self { data }
    }
    #[must_use]
    pub fn read_data(tag: &NbtTag) -> Option<Self> {
        match tag {
            NbtTag::Compound(data) => Some(Self { data: data.clone() }),
            // `CustomData.CODEC` is `TagParser.LENIENT_CODEC`, which also reads SNBT.
            NbtTag::String(text) => match pumpkin_nbt::snbt::parse_snbt(text)? {
                NbtTag::Compound(data) => Some(Self { data }),
                _ => None,
            },
            _ => None,
        }
    }
}
impl DataComponentImpl for CustomDataImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(self.data.clone())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::nbt_compound(&self.data) as i32
    }
    default_impl!(CustomData);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct MaxStackSizeImpl {
    pub size: u8,
}
impl MaxStackSizeImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let size = int_range(data.as_numeric_int()?, 1, 99)?;
        Some(Self { size: size as u8 })
    }
}
impl DataComponentImpl for MaxStackSizeImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.size as i32)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.size as i32) as i32
    }
    default_impl!(MaxStackSize);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct MaxDamageImpl {
    pub max_damage: i32,
}
impl MaxDamageImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let max_damage = positive_int(data.as_numeric_int()?)?;
        Some(Self { max_damage })
    }
}
impl DataComponentImpl for MaxDamageImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.max_damage)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.max_damage) as i32
    }
    default_impl!(MaxDamage);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct DamageImpl {
    pub damage: i32,
}
impl DamageImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let damage = non_negative_int(data.as_numeric_int()?)?;
        Some(Self { damage })
    }
}
impl DataComponentImpl for DamageImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Int(self.damage)
    }
    fn get_hash(&self) -> i32 {
        get_i32_hash(self.damage) as i32
    }
    default_impl!(Damage);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct UnbreakableImpl;
impl UnbreakableImpl {
    pub const fn read_data(_data: &NbtTag) -> Option<Self> {
        Some(Self)
    }
}
impl DataComponentImpl for UnbreakableImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Compound(NbtCompound::new())
    }
    /// `Unit.CODEC` encodes an empty map.
    fn get_hash(&self) -> i32 {
        hash_ops::map(Vec::new()) as i32
    }
    default_impl!(Unbreakable);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CustomNameImpl {
    pub name: TextComponent,
}
impl CustomNameImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        Some(Self { name: text(data)? })
    }
}
impl DataComponentImpl for CustomNameImpl {
    fn write_data(&self) -> NbtTag {
        self.name
            .clone()
            .to_nbt_tag_for_version(&pumpkin_util::version::JavaMinecraftVersion::V_26_4)
    }
    fn get_hash(&self) -> i32 {
        hash_ops::text(&self.name) as i32
    }
    default_impl!(CustomName);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ItemNameImpl {
    /// The translation key, or the key or text of a name that has more than a key.
    pub name: Cow<'static, str>,
    /// The whole component, when the name is more than a translation key. The names of the
    /// generated item table are keys.
    pub component: Option<Box<TextComponent>>,
}
impl ItemNameImpl {
    #[must_use]
    pub const fn translatable(name: Cow<'static, str>) -> Self {
        Self {
            name,
            component: None,
        }
    }

    #[must_use]
    pub fn from_component(component: TextComponent) -> Self {
        let name = match &*component.0.content {
            TextContent::Translate { translate, .. } => translate.clone(),
            TextContent::Text { text } => text.clone(),
            _ => Cow::Borrowed(""),
        };
        let key = Self::translatable(name);
        if key.component().as_ref() == &component {
            return key;
        }
        Self {
            component: Some(Box::new(component)),
            ..key
        }
    }

    /// Vanilla `DataComponents.ITEM_NAME`.
    #[must_use]
    #[expect(deprecated, reason = "the key is not known at compile time")]
    pub fn component(&self) -> Cow<'_, TextComponent> {
        self.component.as_deref().map_or_else(
            || Cow::Owned(TextComponent::translate(self.name.clone(), [])),
            Cow::Borrowed,
        )
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        text(data).map(Self::from_component)
    }
}
impl DataComponentImpl for ItemNameImpl {
    fn write_data(&self) -> NbtTag {
        self.component()
            .to_nbt_tag_for_version(&pumpkin_util::version::JavaMinecraftVersion::V_26_4)
    }
    fn get_hash(&self) -> i32 {
        hash_ops::text(&self.component()) as i32
    }
    default_impl!(ItemName);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ItemModelImpl {
    pub id: Cow<'static, str>,
}
impl ItemModelImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        report_bad_identifier(data);
        data.extract_string().map(|id| Self {
            id: Cow::Owned(id.to_string()),
        })
    }
}
impl DataComponentImpl for ItemModelImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.id.clone().into_owned().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.id) as i32
    }
    default_impl!(ItemModel);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct LoreImpl {
    pub lines: Vec<TextComponent>,
}
impl LoreImpl {
    /// Maximum number of lore lines,
    /// same as vanilla `ItemLore.MAX_LINES`
    pub const MAX_LINES: usize = 256;

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let NbtTag::List(lines) = data else {
            return None;
        };
        let lines = at_most(lines, Self::MAX_LINES, "line");
        Some(Self {
            lines: entries(lines, "line", text),
        })
    }
}
impl DataComponentImpl for LoreImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::List(
            self.lines
                .iter()
                .map(|line| {
                    line.to_nbt_tag_for_version(
                        &pumpkin_util::version::JavaMinecraftVersion::V_26_4,
                    )
                })
                .collect(),
        )
    }
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.lines.iter().map(hash_ops::text)) as i32
    }
    default_impl!(Lore);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Rarity {
    #[default]
    Common = 0,
    Uncommon = 1,
    Rare = 2,
    Epic = 3,
}

impl Rarity {
    #[must_use]
    pub fn from_id(id: i32) -> Option<Self> {
        match id {
            0 => Some(Self::Common),
            1 => Some(Self::Uncommon),
            2 => Some(Self::Rare),
            3 => Some(Self::Epic),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_id(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "common" => Some(Self::Common),
            "uncommon" => Some(Self::Uncommon),
            "rare" => Some(Self::Rare),
            "epic" => Some(Self::Epic),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_name(self) -> &'static str {
        match self {
            Self::Common => "common",
            Self::Uncommon => "uncommon",
            Self::Rare => "rare",
            Self::Epic => "epic",
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct RarityImpl {
    pub rarity: Rarity,
}

impl RarityImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let name = data.extract_string()?;
        Some(Self {
            rarity: Rarity::from_name(name)?,
        })
    }
}

impl DataComponentImpl for RarityImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.rarity.to_name().into())
    }

    fn get_hash(&self) -> i32 {
        hash_ops::string(self.rarity.to_name()) as i32
    }

    default_impl!(Rarity);
}

#[derive(Clone, Debug, PartialEq)]
pub struct CustomModelDataImpl {
    pub floats: Vec<f32>,
    pub flags: Vec<bool>,
    pub strings: Vec<String>,
    pub colors: Vec<i32>,
}
impl CustomModelDataImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let floats = field(compound, "floats", |tag| {
            let list = tag.extract_list()?;
            Some(entries(list, "float", NbtTag::as_numeric_float))
        })
        .unwrap_or_default();
        let flags = field(compound, "flags", |tag| {
            Some(entries(tag.extract_list()?, "flag", read_bool))
        })
        .unwrap_or_default();
        let strings = field(compound, "strings", |tag| {
            Some(entries(tag.extract_list()?, "string", |text| {
                text.extract_string().map(str::to_string)
            }))
        })
        .unwrap_or_default();
        // Vanilla encodes the color list as ints, but tolerate a packed int array too.
        let colors = field(compound, "colors", |tag| match tag {
            NbtTag::IntArray(colors) => Some(colors.clone()),
            tag => Some(entries(
                tag.extract_list()?,
                "color",
                NbtTag::as_numeric_int,
            )),
        })
        .unwrap_or_default();
        Some(Self {
            floats,
            flags,
            strings,
            colors,
        })
    }
}
impl DataComponentImpl for CustomModelDataImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        compound.put_list(
            "floats",
            self.floats.iter().map(|f| NbtTag::Float(*f)).collect(),
        );
        compound.put_list(
            "flags",
            self.flags.iter().map(|b| NbtTag::Byte(*b as i8)).collect(),
        );
        compound.put_list(
            "strings",
            self.strings
                .iter()
                .map(|s| NbtTag::String(s.clone().into()))
                .collect(),
        );
        compound.put_list(
            "colors",
            self.colors.iter().map(|c| NbtTag::Int(*c)).collect(),
        );
        NbtTag::Compound(compound)
    }
    /// Each list is an optional field that vanilla omits when it is empty.
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if !self.floats.is_empty() {
            fields.put(
                "floats",
                hash_ops::list(self.floats.iter().copied().map(hash_ops::float)),
            );
        }
        if !self.flags.is_empty() {
            fields.put(
                "flags",
                hash_ops::list(self.flags.iter().copied().map(hash_ops::boolean)),
            );
        }
        if !self.strings.is_empty() {
            fields.put(
                "strings",
                hash_ops::list(self.strings.iter().map(|s| hash_ops::string(s))),
            );
        }
        if !self.colors.is_empty() {
            fields.put(
                "colors",
                hash_ops::list(self.colors.iter().copied().map(hash_ops::int)),
            );
        }
        fields.finish() as i32
    }
    default_impl!(CustomModelData);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct TooltipDisplayImpl {
    pub split_lines: bool,
    pub hide_tooltip: bool,
    pub hidden_components: Cow<'static, [crate::data_component::DataComponent]>,
}
impl Default for TooltipDisplayImpl {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl TooltipDisplayImpl {
    pub const DEFAULT: Self = Self {
        split_lines: true,
        hide_tooltip: false,
        hidden_components: Cow::Borrowed(&[]),
    };

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let compound = data.extract_compound()?;
        let split_lines = field(compound, "split_lines", read_bool).unwrap_or(true);
        let hide_tooltip = field(compound, "hide_tooltip", read_bool).unwrap_or(false);
        let hidden_components = field(compound, "hidden_components", |tag| {
            Some(entries(tag.extract_list()?, "hidden component", |id| {
                crate::data_component::DataComponent::try_from_name(id.extract_string()?)
            }))
        })
        .map_or(Cow::Borrowed(&[][..]), Cow::Owned);
        Some(Self {
            split_lines,
            hide_tooltip,
            hidden_components,
        })
    }
}
impl DataComponentImpl for TooltipDisplayImpl {
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if !self.split_lines {
            compound.put_bool("split_lines", false);
        }
        if self.hide_tooltip {
            compound.put_bool("hide_tooltip", true);
        }
        if !self.hidden_components.is_empty() {
            compound.put_list(
                "hidden_components",
                self.hidden_components
                    .iter()
                    .map(|c| NbtTag::String(c.to_name().into()))
                    .collect(),
            );
        }
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        if self.hide_tooltip {
            fields.put("hide_tooltip", hash_ops::boolean(true));
        }
        if !self.hidden_components.is_empty() {
            fields.put(
                "hidden_components",
                hash_ops::list(
                    self.hidden_components
                        .iter()
                        .map(|c| hash_ops::string(c.to_name())),
                ),
            );
        }
        fields.finish() as i32
    }
    default_impl!(TooltipDisplay);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CreativeSlotLockImpl;
impl CreativeSlotLockImpl {
    pub const fn read_data(_data: &NbtTag) -> Option<Self> {
        Some(Self)
    }
}
impl DataComponentImpl for CreativeSlotLockImpl {
    default_impl!(CreativeSlotLock);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct EnchantmentGlintOverrideImpl {
    pub glint: bool,
}
impl EnchantmentGlintOverrideImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        Some(Self {
            glint: read_bool(data)?,
        })
    }
}
impl DataComponentImpl for EnchantmentGlintOverrideImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::Byte(self.glint as i8)
    }
    fn get_hash(&self) -> i32 {
        hash_ops::boolean(self.glint) as i32
    }
    default_impl!(EnchantmentGlintOverride);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct TooltipStyleImpl {
    pub id: String,
}
impl TooltipStyleImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        report_bad_identifier(data);
        data.extract_string().map(|id| Self { id: id.to_string() })
    }
}
impl DataComponentImpl for TooltipStyleImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.id.clone().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.id) as i32
    }
    default_impl!(TooltipStyle);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct NoteBlockSoundImpl {
    pub sound: String,
}
impl NoteBlockSoundImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let sound = pumpkin_util::identifier::Identifier::parse(data.extract_string()?).ok()?;
        Some(Self {
            sound: sound.to_string(),
        })
    }
}
impl DataComponentImpl for NoteBlockSoundImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.sound.clone().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.sound) as i32
    }
    default_impl!(NoteBlockSound);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BaseColorImpl {
    pub color: String,
}
impl BaseColorImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|color| Self {
            color: color.to_string(),
        })
    }
}
impl DataComponentImpl for BaseColorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.color.clone().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(&self.color) as i32
    }
    default_impl!(BaseColor);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct InstrumentImpl {
    pub instrument: Cow<'static, str>,
}
impl InstrumentImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let instrument = match data {
            NbtTag::String(s) => s.to_string(),
            NbtTag::Compound(c) => c.get_string("instrument")?.to_string(),
            _ => return None,
        };
        Some(Self {
            instrument: Cow::Owned(instrument),
        })
    }
}
impl DataComponentImpl for InstrumentImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.instrument.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.instrument) as i32
    }
    default_impl!(Instrument);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProvidesTrimMaterialImpl {
    pub material: Cow<'static, str>,
}
impl ProvidesTrimMaterialImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|material| Self {
            material: Cow::Owned(material.to_string()),
        })
    }
}
impl DataComponentImpl for ProvidesTrimMaterialImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.material.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.material) as i32
    }
    default_impl!(ProvidesTrimMaterial);
}

#[derive(Clone, Debug, Hash, PartialEq)]
pub struct ProvidesBannerPatternsImpl {
    pub patterns: IDSet<BannerPattern>,
}
impl ProvidesBannerPatternsImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        Some(Self {
            patterns: IDSet::read(data)?,
        })
    }
}
impl DataComponentImpl for ProvidesBannerPatternsImpl {
    fn write_data(&self) -> NbtTag {
        self.patterns.saved()
    }
    fn get_hash(&self) -> i32 {
        hash_ops::holder_set(&self.patterns) as i32
    }
    default_impl!(ProvidesBannerPatterns);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ProvidesPotteryPatternImpl {
    pub pattern: Cow<'static, str>,
}
impl ProvidesPotteryPatternImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        data.extract_string().map(|pattern| Self {
            pattern: Cow::Owned(pattern.to_string()),
        })
    }
}
impl DataComponentImpl for ProvidesPotteryPatternImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.pattern.to_string().into())
    }
    fn get_hash(&self) -> i32 {
        hash_ops::id(&self.pattern) as i32
    }
    default_impl!(ProvidesPotteryPattern);
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct CushionColorImpl {
    pub color: crate::dye_color::DyeColor,
}
impl CushionColorImpl {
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
impl DataComponentImpl for CushionColorImpl {
    fn write_data(&self) -> NbtTag {
        NbtTag::String(self.color.name().into())
    }
    fn get_hash(&self) -> i32 {
        get_str_hash(self.color.name()) as i32
    }
    default_impl!(CushionColor);
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum BannerPatternHolder {
    Reference(BannerPattern),
    Inline {
        asset_id: Identifier,
        translation_key: String,
    },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct BannerPatternLayer {
    pub pattern: BannerPatternHolder,
    pub color: crate::dye_color::DyeColor,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, Default)]
pub struct BannerPatternsImpl {
    pub layers: Vec<BannerPatternLayer>,
}

impl BannerPatternsImpl {
    pub const EMPTY: Self = Self { layers: Vec::new() };

    #[must_use]
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let NbtTag::List(list) = data else {
            return None;
        };
        // IronPumpkin 26.3 saved the patterns of a banner from the creative inventory without a
        // name. Only these layers are lost, not the banner.
        let layers = entries(list, "layer", |tag| {
            let layer = tag.extract_compound()?;
            let pattern = match layer.get("pattern")? {
                NbtTag::String(id) => BannerPatternHolder::Reference(BannerPattern::from_name(id)?),
                NbtTag::Compound(value) => BannerPatternHolder::Inline {
                    asset_id: Identifier::parse(value.get_string("asset_id")?).ok()?,
                    translation_key: value.get_string("translation_key")?.to_owned(),
                },
                _ => return None,
            };
            let color = crate::dye_color::DyeColor::by_name(layer.get_string("color")?)?;
            Some(BannerPatternLayer { pattern, color })
        });
        Some(Self { layers })
    }
}

impl DataComponentImpl for BannerPatternsImpl {
    fn write_data(&self) -> NbtTag {
        let mut list = Vec::new();
        for layer in &self.layers {
            let mut compound = NbtCompound::new();
            match &layer.pattern {
                BannerPatternHolder::Reference(pattern) => {
                    compound.put_string("pattern", format!("minecraft:{}", pattern.to_name()));
                }
                BannerPatternHolder::Inline {
                    asset_id,
                    translation_key,
                } => {
                    let mut value = NbtCompound::new();
                    value.put_string("asset_id", asset_id.to_string());
                    value.put_string("translation_key", translation_key.clone());
                    compound.put_compound("pattern", value);
                }
            }
            compound.put_string("color", layer.color.name().to_string());
            list.push(NbtTag::Compound(compound));
        }
        NbtTag::List(list)
    }

    /// `BannerPattern.CODEC` encodes a registry pattern as its id, an inline one as a map.
    fn get_hash(&self) -> i32 {
        hash_ops::list(self.layers.iter().map(|layer| {
            let pattern = match &layer.pattern {
                BannerPatternHolder::Reference(pattern) => hash_ops::id(pattern.to_name()),
                BannerPatternHolder::Inline {
                    asset_id,
                    translation_key,
                } => hash_ops::MapHasher::new()
                    .put("asset_id", hash_ops::string(&asset_id.to_string()))
                    .put("translation_key", hash_ops::string(translation_key))
                    .finish(),
            };
            hash_ops::MapHasher::new()
                .put("pattern", pattern)
                .put("color", hash_ops::string(layer.color.name()))
                .finish()
        })) as i32
    }

    default_impl!(BannerPatterns);
}

#[derive(Clone, Default)]
pub struct PotDecorationsImpl {
    pub back: Option<crate::item_stack::ItemStack>,
    pub left: Option<crate::item_stack::ItemStack>,
    pub right: Option<crate::item_stack::ItemStack>,
    pub front: Option<crate::item_stack::ItemStack>,
}
#[allow(non_upper_case_globals)]
pub const PotDecorationsImpl: PotDecorationsImpl = PotDecorationsImpl::EMPTY;

impl std::fmt::Debug for PotDecorationsImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PotDecorationsImpl")
            .field("back", &self.back.as_ref().map(|s| s.item.registry_key))
            .field("left", &self.left.as_ref().map(|s| s.item.registry_key))
            .field("right", &self.right.as_ref().map(|s| s.item.registry_key))
            .field("front", &self.front.as_ref().map(|s| s.item.registry_key))
            .finish()
    }
}

impl PartialEq for PotDecorationsImpl {
    fn eq(&self, other: &Self) -> bool {
        fn side_eq(
            a: &Option<crate::item_stack::ItemStack>,
            b: &Option<crate::item_stack::ItemStack>,
        ) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(sa), Some(sb)) => {
                    sa.item_count == sb.item_count && sa.are_items_and_components_equal(sb)
                }
                _ => false,
            }
        }
        side_eq(&self.back, &other.back)
            && side_eq(&self.left, &other.left)
            && side_eq(&self.right, &other.right)
            && side_eq(&self.front, &other.front)
    }
}
impl Eq for PotDecorationsImpl {}

impl PotDecorationsImpl {
    pub const EMPTY: Self = Self {
        back: None,
        left: None,
        right: None,
        front: None,
    };

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.back.is_none() && self.left.is_none() && self.right.is_none() && self.front.is_none()
    }

    #[must_use]
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        let side = |compound: &NbtCompound, name: &str| {
            field(
                compound,
                name,
                crate::item_stack::ItemStack::read_item_stack_template,
            )
        };
        match data {
            NbtTag::Compound(compound) => Some(Self {
                back: side(compound, "back"),
                left: side(compound, "left"),
                right: side(compound, "right"),
                front: side(compound, "front"),
            }),
            // Legacy 4-element `[back, left, right, front]` list fallback.
            // IronPumpkin: `PotDecorationsComponentUnflatteningFix` reads a missing or unreadable
            // entry as a brick, so every side is present.
            NbtTag::List(list) => {
                let side = |index: usize| {
                    Some(
                        list.get(index)
                            .and_then(crate::item_stack::ItemStack::read_item_stack_template)
                            .unwrap_or_else(|| {
                                crate::item_stack::ItemStack::new(1, &crate::item::Item::BRICK)
                            }),
                    )
                };
                Some(Self {
                    back: side(0),
                    left: side(1),
                    right: side(2),
                    front: side(3),
                })
            }
            _ => None,
        }
    }
}
impl DataComponentImpl for PotDecorationsImpl {
    /// Writes `PotDecorations.CODEC`: the present sides only.
    fn write_data(&self) -> NbtTag {
        let mut compound = NbtCompound::new();
        if let Some(back) = &self.back {
            compound.put("back", back.write_item_stack_template());
        }
        if let Some(left) = &self.left {
            compound.put("left", left.write_item_stack_template());
        }
        if let Some(right) = &self.right {
            compound.put("right", right.write_item_stack_template());
        }
        if let Some(front) = &self.front {
            compound.put("front", front.write_item_stack_template());
        }
        NbtTag::Compound(compound)
    }
    fn get_hash(&self) -> i32 {
        let mut fields = hash_ops::MapHasher::new();
        for (key, side) in [
            ("back", &self.back),
            ("left", &self.left),
            ("right", &self.right),
            ("front", &self.front),
        ] {
            if let Some(side) = side {
                fields.put(key, hash_ops::item_stack_template(side));
            }
        }
        fields.finish() as i32
    }
    default_impl!(PotDecorations);
}

/// Container/beacon lock predicate (`LockCode` / `ItemPredicate` in `26.3`).
#[derive(Clone, Debug, PartialEq)]
pub struct LockImpl {
    /// The predicate as `ItemPredicate.CODEC` writes and hashes it. It is made once, because the
    /// predicate can hold an item with another lock. The form is canonical: `custom_data` is an
    /// SNBT string, so two locks that vanilla holds as equal are equal here.
    predicate: Coded,
    /// Whether `ItemPredicate.CODEC` reads the predicate.
    valid: bool,
}
impl LockImpl {
    /// A predicate that `ItemPredicate.CODEC` rejects stays as it is: it matches no item, and a
    /// container without it would open for everybody.
    #[must_use]
    pub fn new(predicate: NbtCompound) -> Self {
        let tag = NbtTag::Compound(predicate);
        match item_predicate(&tag) {
            Ok(predicate) => Self {
                predicate,
                valid: true,
            },
            Err(reason) => {
                left_out(|| format!("the lock matches no item: {reason}"));
                Self {
                    predicate: Coded::plain(tag),
                    valid: false,
                }
            }
        }
    }

    #[must_use]
    pub const fn is_valid(&self) -> bool {
        self.valid
    }

    pub fn read_data(data: &NbtTag) -> Option<Self> {
        if let Some(predicate) = data.extract_compound() {
            Some(Self::new(predicate.clone()))
        } else if let Some(legacy_key) = data.extract_string() {
            if legacy_key.is_empty() {
                return None;
            }
            let mut components = NbtCompound::new();
            components.put_string("minecraft:custom_name", legacy_key.to_string());
            let mut predicate = NbtCompound::new();
            predicate.put_compound("components", components);
            Some(Self::new(predicate))
        } else {
            None
        }
    }

    /// Vanilla `LockCode.unlocksWith(ItemStack)` -> `ItemPredicate.test(ItemInstance)`.
    #[must_use]
    pub fn unlocks_with(&self, stack: &crate::item_stack::ItemStack) -> bool {
        self.valid
            && self
                .predicate
                .saved
                .extract_compound()
                .is_some_and(|predicate| super::item_predicate::matches(predicate, stack))
    }
}
impl DataComponentImpl for LockImpl {
    fn write_data(&self) -> NbtTag {
        self.predicate.saved.clone()
    }
    /// `LockCode.CODEC` is `ItemPredicate.CODEC`.
    fn get_hash(&self) -> i32 {
        self.predicate.hash as i32
    }
    default_impl!(Lock);
}

#[derive(Clone, Debug, Hash, PartialEq)]
pub struct BreakSoundImpl {
    pub sound: IdOr<SoundEvent>,
}
impl BreakSoundImpl {
    pub fn read_data(data: &NbtTag) -> Option<Self> {
        // A sound that does not decode leaves the item with the default sound.
        let sound = read_sound(data).unwrap_or_else(|| {
            left_out(|| "leaving out an invalid sound".to_owned());
            IdOr::Id(Sound::EntityItemBreak)
        });
        Some(Self { sound })
    }
}
impl DataComponentImpl for BreakSoundImpl {
    fn write_data(&self) -> NbtTag {
        match &self.sound {
            IdOr::Id(sound) => NbtTag::String(format!("minecraft:{}", sound.to_name()).into()),
            IdOr::Value(event) => {
                let mut compound = NbtCompound::new();
                compound.put_string("sound_id", event.sound_name.clone());
                if let Some(range) = event.range {
                    compound.put_float("range", range);
                }
                NbtTag::Compound(compound)
            }
        }
    }
    fn get_hash(&self) -> i32 {
        hash_ops::sound(&self.sound) as i32
    }
    default_impl!(BreakSound);
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundEvent {
    pub sound_name: String,
    pub range: Option<f32>,
}
impl std::hash::Hash for SoundEvent {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.sound_name.hash(state);
        if let Some(val) = self.range {
            true.hash(state);
            unsafe { (*(&raw const val).cast::<u32>()).hash(state) };
        } else {
            false.hash(state);
        }
    }
}
impl SoundEvent {
    pub const fn new(sound_name: String, range: Option<f32>) -> Self {
        Self { sound_name, range }
    }
}

#[cfg(test)]
#[path = "basic_ironpumpkin_tests.rs"]
mod tests;
