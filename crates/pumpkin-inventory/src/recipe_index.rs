//! The loaded recipes in the order of the vanilla `RecipeManager`.
//!
//! The index holds the generated recipes and the data pack recipes in one list. The furnaces, the
//! campfire, the stonecutter and the recipe sync packet read it, so the server and the client see
//! the same recipes in the same order.

use std::collections::BTreeMap;
use std::mem::discriminant;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::DataComponentImpl;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion_brewing::BREWING_RECIPES;
use pumpkin_data::recipes::{
    CookingRecipe, CookingRecipeKind, CookingRecipeType, RECIPES_COOKING,
    RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM, RECIPES_STONECUTTING, RecipeIngredientTypes,
    RecipeResultStruct,
};
use pumpkin_protocol::EncodingKey;
use pumpkin_protocol::codec::recipe::{
    DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedCraftingRecipe,
    OwnedRecipeIngredient, OwnedRecipeResult, PropertySetSync, StonecutterSync,
};
use pumpkin_protocol::codec::recipe_book::RecipeBook;
use pumpkin_protocol::java::client::play::CUpdateRecipes;
use pumpkin_protocol::ser::WritingError;

type Components = &'static [(DataComponent, &'static dyn DataComponentImpl)];

/// The item stack that a recipe produces.
#[derive(Clone)]
pub struct RecipeOutput {
    pub item_id: String,
    pub count: u8,
    pub components: Components,
    /// The stack of a data pack result with components, read once from its NBT form.
    template: Option<ItemStack>,
}

impl RecipeOutput {
    fn generated(result: &RecipeResultStruct) -> Self {
        Self {
            item_id: result.id.to_string(),
            count: result.count,
            components: result.components,
            template: None,
        }
    }

    /// The output of a data pack or plugin recipe result.
    #[must_use]
    pub fn owned(result: &OwnedRecipeResult) -> Self {
        let template = result.components.as_ref().map(|_| result.to_stack());
        Self {
            item_id: result.item_id.clone(),
            count: result.count,
            components: &[],
            template,
        }
    }

    #[must_use]
    pub fn item(&self) -> Option<&'static Item> {
        Item::from_registry_key(&self.item_id)
    }

    /// The result stack, or an empty stack when the item does not exist.
    #[must_use]
    pub fn assemble(&self) -> ItemStack {
        if let Some(template) = &self.template {
            return template.clone();
        }
        let Some(item) = self.item() else {
            return ItemStack::EMPTY.clone();
        };
        let mut stack = ItemStack::new(self.count, item);
        for (component, value) in self.components {
            stack.set_data_component_dyn(*component, value.clone_dyn());
        }
        stack
    }

    /// Vanilla `TransmuteRecipe.createWithOriginalComponents`: the result item with the
    /// components of `base`, and the components of the result over them
    /// (`ItemStackTemplate.apply`).
    #[must_use]
    pub fn apply_to(&self, base: &ItemStack) -> ItemStack {
        let Some(item) = self.item() else {
            return ItemStack::EMPTY.clone();
        };
        let mut stack = base.transmute_copy(item, self.count);
        for (component, value) in self.assemble().patch {
            match value {
                Some(value) => stack.set_data_component_dyn(component, value),
                None => stack.remove_data_component(component),
            }
        }
        stack
    }
}

/// A furnace, blast furnace, smoker or campfire recipe.
#[derive(Clone)]
pub struct CookingEntry {
    pub recipe_id: String,
    pub kind: CookingRecipeKind,
    pub ingredient: OwnedRecipeIngredient,
    pub cooking_time: i32,
    pub experience: f32,
    pub result: RecipeOutput,
}

/// A stonecutter recipe.
#[derive(Clone)]
pub struct StonecutterEntry {
    pub recipe_id: String,
    pub ingredient: OwnedRecipeIngredient,
    pub result: RecipeOutput,
    /// The custom items of the ingredient.
    custom_items: Vec<&'static Item>,
    /// Whether the ingredient holds a vanilla item.
    has_vanilla_item: bool,
}

impl StonecutterEntry {
    fn new(recipe_id: String, ingredient: OwnedRecipeIngredient, result: RecipeOutput) -> Self {
        let (custom_items, vanilla_items): (Vec<&'static Item>, Vec<&'static Item>) = ingredient
            .items()
            .into_iter()
            .partition(|item| item.id >= Item::COUNT);
        Self {
            recipe_id,
            ingredient,
            result,
            custom_items,
            has_vanilla_item: !vanilla_items.is_empty(),
        }
    }

    /// Whether a client in mode `ids` gets the recipe: its ingredient holds an item that the
    /// client knows by its own id. A `Display` client gets the vanilla items of the ingredient
    /// only, because it sees a custom item as its display item.
    #[must_use]
    pub fn syncs_to(&self, ids: ContentIds) -> bool {
        self.has_vanilla_item
            || self
                .custom_items
                .iter()
                .any(|item| item.to_java_network_id(ids) >= Item::COUNT)
    }
}

/// A vanilla `RecipePropertySet`: the items of the listed ingredients.
pub struct PropertySet {
    /// The `minecraft:recipe_property_set` key, for example `minecraft:furnace_input`.
    pub key: &'static str,
    pub ingredients: Vec<OwnedRecipeIngredient>,
}

pub const SMITHING_BASE: &str = "minecraft:smithing_base";
pub const SMITHING_TEMPLATE: &str = "minecraft:smithing_template";
pub const SMITHING_ADDITION: &str = "minecraft:smithing_addition";
pub const FURNACE_INPUT: &str = "minecraft:furnace_input";
pub const BLAST_FURNACE_INPUT: &str = "minecraft:blast_furnace_input";
pub const SMOKER_INPUT: &str = "minecraft:smoker_input";
pub const CAMPFIRE_INPUT: &str = "minecraft:campfire_input";
pub const BREWING_INPUT: &str = "minecraft:brewing_input";
pub const BREWING_REAGENT: &str = "minecraft:brewing_reagent";

enum Entry {
    Cooking(CookingEntry),
    Stonecutter(StonecutterEntry),
    /// A smithing recipe. A transform recipe can leave out the template and the addition.
    Smithing {
        recipe_id: String,
        template: Option<OwnedRecipeIngredient>,
        base: OwnedRecipeIngredient,
        addition: Option<OwnedRecipeIngredient>,
    },
    Brewing {
        input: OwnedRecipeIngredient,
        reagent: OwnedRecipeIngredient,
    },
    /// A recipe that no index list holds. It still replaces a generated recipe with its id.
    Other,
}

/// The loaded recipes that the furnaces, the campfire, the stonecutter and the recipe sync use.
pub struct RecipeIndex {
    cooking: Vec<CookingEntry>,
    stonecutter: Vec<StonecutterEntry>,
    property_sets: Vec<PropertySet>,
    /// The data pack and plugin recipes the index was built from.
    dynamic: Vec<DynamicRecipe>,
    /// The ids of the stonecutter and smithing recipes, which have no recipe book entry.
    unbooked_ids: Vec<String>,
    book: RecipeBook,
    /// The indices of the stonecutter recipes that a `Display` and a `Real` client get.
    display_stonecutter: Vec<usize>,
    real_stonecutter: Vec<usize>,
    /// The encoded `ClientboundUpdateRecipesPacket` body of each encoding, built at the first
    /// join of a client with that encoding.
    update_recipes: Mutex<Vec<(EncodingKey, Arc<[u8]>)>>,
}

/// The vanilla recipe registry sorts the recipe files by `Identifier.compareTo`: the path first,
/// then the namespace. The path of the file includes the `.json` suffix.
fn sort_key(recipe_id: &str) -> (String, String) {
    let (namespace, path) = recipe_id
        .split_once(':')
        .unwrap_or(("minecraft", recipe_id));
    (format!("{path}.json"), namespace.to_string())
}

fn owned_ingredient(ingredient: &RecipeIngredientTypes) -> OwnedRecipeIngredient {
    match ingredient {
        RecipeIngredientTypes::Simple(id) => OwnedRecipeIngredient::Simple((*id).to_string()),
        RecipeIngredientTypes::Tagged(tag) => {
            OwnedRecipeIngredient::Tagged(tag.strip_prefix('#').unwrap_or(tag).to_string())
        }
        RecipeIngredientTypes::OneOf(ids) => {
            OwnedRecipeIngredient::OneOf(ids.iter().map(|id| (*id).to_string()).collect())
        }
    }
}

fn simple_ingredient(item: &Item) -> OwnedRecipeIngredient {
    OwnedRecipeIngredient::Simple(format!("minecraft:{}", item.registry_key))
}

const fn generated_cooking(recipe: &CookingRecipeType) -> (&CookingRecipe, CookingRecipeKind) {
    match recipe {
        CookingRecipeType::Blasting(r) => (r, CookingRecipeKind::Blasting),
        CookingRecipeType::Smelting(r) => (r, CookingRecipeKind::Smelting),
        CookingRecipeType::Smoking(r) => (r, CookingRecipeKind::Smoking),
        CookingRecipeType::CampfireCooking(r) => (r, CookingRecipeKind::CampfireCooking),
    }
}

const fn owned_cooking(
    recipe: &OwnedCookingRecipeType,
) -> (&OwnedCookingRecipe, CookingRecipeKind) {
    match recipe {
        OwnedCookingRecipeType::Blasting(r) => (r, CookingRecipeKind::Blasting),
        OwnedCookingRecipeType::Smelting(r) => (r, CookingRecipeKind::Smelting),
        OwnedCookingRecipeType::Smoking(r) => (r, CookingRecipeKind::Smoking),
        OwnedCookingRecipeType::CampfireCooking(r) => (r, CookingRecipeKind::CampfireCooking),
    }
}

fn dynamic_entry(recipe: &DynamicRecipe) -> Entry {
    match recipe {
        DynamicRecipe::Cooking(cooking) => {
            let (r, kind) = owned_cooking(cooking);
            Entry::Cooking(CookingEntry {
                recipe_id: r.recipe_id.clone(),
                kind,
                ingredient: r.ingredient.clone(),
                cooking_time: r.cooking_time,
                experience: r.experience,
                result: RecipeOutput::owned(&r.result),
            })
        }
        DynamicRecipe::Stonecutting(r) => Entry::Stonecutter(StonecutterEntry::new(
            r.recipe_id.clone(),
            r.ingredient.clone(),
            RecipeOutput::owned(&r.result),
        )),
        DynamicRecipe::SmithingTransform(r) => Entry::Smithing {
            recipe_id: r.recipe_id.clone(),
            template: r.template.clone(),
            base: r.base.clone(),
            addition: r.addition.clone(),
        },
        DynamicRecipe::SmithingTrim(r) => Entry::Smithing {
            recipe_id: r.recipe_id.clone(),
            template: Some(r.template.clone()),
            base: r.base.clone(),
            addition: Some(r.addition.clone()),
        },
        DynamicRecipe::Brewing(r) => Entry::Brewing {
            input: r.input_item.clone(),
            reagent: r.reagent.clone(),
        },
        DynamicRecipe::Crafting(_)
        | DynamicRecipe::SpecialCrafting(_)
        | DynamicRecipe::Ignored { .. } => Entry::Other,
    }
}

/// The generated recipes that the index holds, keyed in vanilla order.
fn generated_entries() -> BTreeMap<(String, String), Entry> {
    let mut recipes = BTreeMap::new();
    for recipe in RECIPES_COOKING {
        let (r, kind) = generated_cooking(recipe);
        recipes.insert(
            sort_key(r.recipe_id),
            Entry::Cooking(CookingEntry {
                recipe_id: r.recipe_id.to_string(),
                kind,
                ingredient: owned_ingredient(&r.ingredient),
                cooking_time: r.cookingtime,
                experience: r.experience,
                result: RecipeOutput::generated(&r.result),
            }),
        );
    }
    for r in RECIPES_STONECUTTING {
        recipes.insert(
            sort_key(r.recipe_id),
            Entry::Stonecutter(StonecutterEntry::new(
                r.recipe_id.to_string(),
                owned_ingredient(&r.ingredient),
                RecipeOutput::generated(&r.result),
            )),
        );
    }
    for r in RECIPES_SMITHING_TRANSFORM {
        recipes.insert(
            sort_key(r.recipe_id),
            Entry::Smithing {
                recipe_id: r.recipe_id.to_string(),
                template: Some(owned_ingredient(&r.template)),
                base: owned_ingredient(&r.base),
                addition: Some(owned_ingredient(&r.addition)),
            },
        );
    }
    for r in RECIPES_SMITHING_TRIM {
        recipes.insert(
            sort_key(r.recipe_id),
            Entry::Smithing {
                recipe_id: r.recipe_id.to_string(),
                template: Some(owned_ingredient(&r.template)),
                base: owned_ingredient(&r.base),
                addition: Some(owned_ingredient(&r.addition)),
            },
        );
    }
    recipes
}

impl RecipeIndex {
    /// Builds the index from the generated recipes and `dynamic`. A dynamic recipe replaces the
    /// generated recipe with the same id, and a later dynamic recipe replaces an earlier one, as a
    /// higher data pack replaces a lower one.
    #[must_use]
    pub fn build(dynamic: &[DynamicRecipe]) -> Self {
        let mut recipes = generated_entries();
        for recipe in dynamic {
            if let Some(id) = recipe.recipe_id() {
                recipes.insert(sort_key(id), dynamic_entry(recipe));
            }
        }

        let mut index = Self {
            dynamic: dynamic.to_vec(),
            unbooked_ids: Vec::new(),
            book: RecipeBook::new(dynamic),
            display_stonecutter: Vec::new(),
            real_stonecutter: Vec::new(),
            update_recipes: Mutex::new(Vec::new()),
            cooking: Vec::new(),
            stonecutter: Vec::new(),
            property_sets: [
                SMITHING_BASE,
                SMITHING_TEMPLATE,
                SMITHING_ADDITION,
                FURNACE_INPUT,
                BLAST_FURNACE_INPUT,
                SMOKER_INPUT,
                CAMPFIRE_INPUT,
                BREWING_INPUT,
                BREWING_REAGENT,
            ]
            .into_iter()
            .map(|key| PropertySet {
                key,
                ingredients: Vec::new(),
            })
            .collect(),
        };
        // The generated brewing recipes have no id, so a data pack recipe cannot replace one.
        for r in &BREWING_RECIPES {
            index.add_to_set(BREWING_INPUT, simple_ingredient(r.from_item()));
            index.add_to_set(BREWING_REAGENT, simple_ingredient(r.reagent()));
        }
        for entry in recipes.into_values() {
            match entry {
                Entry::Cooking(cooking) => {
                    let key = match cooking.kind {
                        CookingRecipeKind::Smelting => FURNACE_INPUT,
                        CookingRecipeKind::Blasting => BLAST_FURNACE_INPUT,
                        CookingRecipeKind::Smoking => SMOKER_INPUT,
                        CookingRecipeKind::CampfireCooking => CAMPFIRE_INPUT,
                    };
                    index.add_to_set(key, cooking.ingredient.clone());
                    index.cooking.push(cooking);
                }
                Entry::Stonecutter(stonecutter) => {
                    index.unbooked_ids.push(stonecutter.recipe_id.clone());
                    index.stonecutter.push(stonecutter);
                }
                Entry::Smithing {
                    recipe_id,
                    template,
                    base,
                    addition,
                } => {
                    index.unbooked_ids.push(recipe_id);
                    if let Some(template) = template {
                        index.add_to_set(SMITHING_TEMPLATE, template);
                    }
                    index.add_to_set(SMITHING_BASE, base);
                    if let Some(addition) = addition {
                        index.add_to_set(SMITHING_ADDITION, addition);
                    }
                }
                Entry::Brewing { input, reagent } => {
                    index.add_to_set(BREWING_INPUT, input);
                    index.add_to_set(BREWING_REAGENT, reagent);
                }
                Entry::Other => {}
            }
        }
        for (i, recipe) in index.stonecutter.iter().enumerate() {
            if recipe.syncs_to(ContentIds::Display) {
                index.display_stonecutter.push(i);
            }
            if recipe.syncs_to(ContentIds::Real) {
                index.real_stonecutter.push(i);
            }
        }
        index
    }

    /// The data pack and plugin recipes, with the placeholders of the ignored recipes.
    #[must_use]
    pub fn dynamic_recipes(&self) -> &[DynamicRecipe] {
        &self.dynamic
    }

    /// The ids of the stonecutter and smithing recipes. A player learns them, but they have no
    /// recipe book entry.
    #[must_use]
    pub fn unbooked_recipe_ids(&self) -> &[String] {
        &self.unbooked_ids
    }

    /// The recipe book layout of [`Self::dynamic_recipes`].
    #[must_use]
    pub const fn book(&self) -> &RecipeBook {
        &self.book
    }

    /// The body of vanilla `ClientboundUpdateRecipesPacket` for `encoding`: the property sets
    /// and the stonecutter recipes. The index builds it once per encoding.
    pub fn update_recipes_body(&self, encoding: EncodingKey) -> Result<Arc<[u8]>, WritingError> {
        let mut cache = self
            .update_recipes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((_, body)) = cache.iter().find(|(key, _)| *key == encoding) {
            return Ok(body.clone());
        }
        let property_sets: Vec<PropertySetSync<'_>> = self
            .property_sets
            .iter()
            .map(|set| PropertySetSync {
                key: set.key,
                ingredients: &set.ingredients,
            })
            .collect();
        let stonecutter: Vec<StonecutterSync<'_>> = self
            .stonecutter_recipes(encoding.content_ids())
            .map(|recipe| StonecutterSync {
                ingredient: &recipe.ingredient,
                result: recipe.result.assemble(),
            })
            .collect();
        let body: Arc<[u8]> =
            CUpdateRecipes::encode(&property_sets, &stonecutter, encoding)?.into();
        cache.push((encoding, body.clone()));
        Ok(body)
    }

    fn add_to_set(&mut self, key: &'static str, ingredient: OwnedRecipeIngredient) {
        if let Some(set) = self.property_sets.iter_mut().find(|set| set.key == key)
            && !set.ingredients.contains(&ingredient)
        {
            set.ingredients.push(ingredient);
        }
    }

    /// The first cooking recipe of `kind` that takes `item`, as vanilla `RecipeManager.getRecipeFor`.
    #[must_use]
    pub fn cooking_recipe(&self, item: &Item, kind: &CookingRecipeKind) -> Option<&CookingEntry> {
        self.cooking
            .iter()
            .find(|r| discriminant(&r.kind) == discriminant(kind) && r.ingredient.match_item(item))
    }

    /// Vanilla `RecipeManager.getRecipeFor` with a recipe hint: the recipe with the id `hint` if
    /// it is of `kind` and takes `item`, else [`Self::cooking_recipe`].
    #[must_use]
    pub fn cooking_recipe_with_hint(
        &self,
        item: &Item,
        kind: &CookingRecipeKind,
        hint: Option<&str>,
    ) -> Option<&CookingEntry> {
        hint.and_then(|hint| self.cooking.iter().find(|r| r.recipe_id == hint))
            .filter(|r| {
                discriminant(&r.kind) == discriminant(kind) && r.ingredient.match_item(item)
            })
            .or_else(|| self.cooking_recipe(item, kind))
    }

    /// The experience of the cooking recipe with `recipe_id`.
    #[must_use]
    pub fn cooking_experience(&self, recipe_id: &str) -> Option<f32> {
        self.cooking
            .iter()
            .find(|r| r.recipe_id == recipe_id)
            .map(|r| r.experience)
    }

    #[must_use]
    pub fn cooking_recipes(&self) -> &[CookingEntry] {
        &self.cooking
    }

    /// The stonecutter recipes that a client in mode `ids` gets, in vanilla order.
    pub fn stonecutter_recipes(&self, ids: ContentIds) -> impl Iterator<Item = &StonecutterEntry> {
        let indices = match ids {
            ContentIds::Display => &self.display_stonecutter,
            ContentIds::Real => &self.real_stonecutter,
        };
        indices.iter().map(|&i| &self.stonecutter[i])
    }

    /// The stonecutter recipes that take `item` for a client in mode `ids`, as vanilla
    /// `SingleInputSet.selectByInput` on the list of that client: the order of its buttons. A
    /// `Display` client sees a custom item as its display item and selects by that item, so
    /// the server does too.
    pub fn stonecutter_recipes_for<'a>(
        &'a self,
        item: &'a Item,
        ids: ContentIds,
    ) -> impl Iterator<Item = &'a StonecutterEntry> + 'a {
        let seen: &Item = match ids {
            ContentIds::Display => Item::from_id(item.to_java_network_id(ids)).unwrap_or(item),
            ContentIds::Real => item,
        };
        self.stonecutter_recipes(ids)
            .filter(move |r| r.ingredient.match_item(seen))
    }

    #[must_use]
    pub fn property_sets(&self) -> &[PropertySet] {
        &self.property_sets
    }

    #[must_use]
    pub fn property_set(&self, key: &str) -> Option<&PropertySet> {
        self.property_sets.iter().find(|set| set.key == key)
    }
}

impl PropertySet {
    /// Vanilla `RecipePropertySet.test`.
    #[must_use]
    pub fn test(&self, item: &Item) -> bool {
        self.ingredients.iter().any(|i| i.match_item(item))
    }
}

/// Why vanilla does not load or keep a recipe.
#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    /// A codec rejects the recipe, with the vanilla message.
    Parse(String),
    /// `RecipeManager.finalizeRecipeLoading` ignores the recipe: an ingredient holds no item.
    Unplaceable,
}

/// Vanilla `Item.CODEC` (`Item.java:118`, `Registry.java:43`).
fn item_error(id: &str) -> Option<LoadError> {
    match Item::from_registry_key(id) {
        None => Some(LoadError::Parse(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: {id}"
        ))),
        Some(item) if item.id == Item::AIR.id => Some(LoadError::Parse(
            "Item must not be minecraft:air".to_string(),
        )),
        Some(_) => None,
    }
}

/// Why vanilla rejects `ingredient`: the codecs reject an unknown item or tag and air
/// (`HolderSetCodec.java:76`), and `RecipeManager.finalizeRecipeLoading` ignores an ingredient
/// without items.
fn ingredient_error(ingredient: &OwnedRecipeIngredient) -> Option<LoadError> {
    match ingredient {
        OwnedRecipeIngredient::Simple(id) => item_error(id),
        OwnedRecipeIngredient::OneOf(ids) if ids.is_empty() => Some(LoadError::Unplaceable),
        OwnedRecipeIngredient::OneOf(ids) => ids.iter().find_map(|id| item_error(id)),
        OwnedRecipeIngredient::Tagged(tag) => {
            let known = pumpkin_data::dynamic::tag_ids(pumpkin_data::tag::RegistryKey::Item, tag)
                .is_some()
                || pumpkin_data::dynamic::data_pack_item_tag(tag).is_some();
            if !known {
                Some(LoadError::Parse(format!(
                    "Missing tag: '{}' in 'minecraft:item'",
                    pumpkin_data::dynamic::namespaced_name(tag)
                )))
            } else if ingredient.items().is_empty() {
                Some(LoadError::Unplaceable)
            } else {
                None
            }
        }
    }
}

/// The result item of `recipe`, if it has one.
fn result_item(recipe: &DynamicRecipe) -> Option<&str> {
    Some(match recipe {
        DynamicRecipe::Crafting(
            OwnedCraftingRecipe::Shaped { result, .. }
            | OwnedCraftingRecipe::Shapeless { result, .. },
        ) => &result.item_id,
        DynamicRecipe::Cooking(cooking) => &owned_cooking(cooking).0.result.item_id,
        DynamicRecipe::Stonecutting(r) => &r.result.item_id,
        DynamicRecipe::SmithingTransform(r) => &r.result.item_id,
        DynamicRecipe::Brewing(r) => &r.output_item,
        DynamicRecipe::SmithingTrim(_)
        | DynamicRecipe::SpecialCrafting(_)
        | DynamicRecipe::Ignored { .. } => return None,
    })
}

/// The ingredients of `recipe` that must hold an item.
fn ingredients(recipe: &DynamicRecipe) -> Vec<&OwnedRecipeIngredient> {
    match recipe {
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shaped { key, .. }) => {
            key.iter().map(|(_, ingredient)| ingredient).collect()
        }
        DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless { ingredients, .. }) => {
            ingredients.iter().collect()
        }
        DynamicRecipe::Cooking(cooking) => vec![&owned_cooking(cooking).0.ingredient],
        DynamicRecipe::Brewing(r) => vec![&r.input_item, &r.reagent],
        DynamicRecipe::Stonecutting(r) => vec![&r.ingredient],
        DynamicRecipe::SmithingTransform(r) => {
            [Some(&r.base), r.template.as_ref(), r.addition.as_ref()]
                .into_iter()
                .flatten()
                .collect()
        }
        DynamicRecipe::SmithingTrim(r) => vec![&r.template, &r.base, &r.addition],
        DynamicRecipe::SpecialCrafting(_) | DynamicRecipe::Ignored { .. } => Vec::new(),
    }
}

/// Why vanilla does not load or keep `recipe`, or `None` when it keeps it. A result item must
/// exist (`ItemStackTemplate.CODEC`), and each ingredient must hold an item.
#[must_use]
pub fn load_error(recipe: &DynamicRecipe) -> Option<LoadError> {
    if let Some(error) = result_item(recipe).and_then(item_error) {
        return Some(error);
    }
    if let DynamicRecipe::Crafting(OwnedCraftingRecipe::Shapeless { ingredients, .. }) = recipe
        && ingredients.is_empty()
    {
        return Some(LoadError::Unplaceable);
    }
    ingredients(recipe).into_iter().find_map(ingredient_error)
}

/// Whether a client can place `recipe`, as [`load_error`] decides.
#[must_use]
pub fn is_placeable(recipe: &DynamicRecipe) -> bool {
    load_error(recipe).is_none()
}

static INDEX: LazyLock<RwLock<Arc<RecipeIndex>>> =
    LazyLock::new(|| RwLock::new(Arc::new(RecipeIndex::build(&[]))));

/// The current recipe index. Before the first [`install`], it holds the generated recipes only.
#[must_use]
pub fn current() -> Arc<RecipeIndex> {
    INDEX.read().unwrap_or_else(PoisonError::into_inner).clone()
}

/// Rebuilds the index from the generated recipes and `dynamic`.
pub fn install(dynamic: &[DynamicRecipe]) {
    let index = Arc::new(RecipeIndex::build(dynamic));
    *INDEX.write().unwrap_or_else(PoisonError::into_inner) = index;
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::codec::recipe::OwnedStonecutterRecipe;

    fn smelting(id: &str, ingredient: &str, result: &str) -> DynamicRecipe {
        DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(OwnedCookingRecipe {
            recipe_id: id.to_string(),
            category: pumpkin_data::recipes::RecipeCategoryTypes::Misc,
            group: None,
            ingredient: OwnedRecipeIngredient::Simple(ingredient.to_string()),
            cooking_time: 50,
            experience: 3.0,
            result: OwnedRecipeResult {
                item_id: result.to_string(),
                count: 1,
                components: None,
            },
        }))
    }

    fn stonecutting(ingredient: OwnedRecipeIngredient) -> DynamicRecipe {
        DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
            recipe_id: "test:cut".to_string(),
            group: None,
            ingredient,
            result: OwnedRecipeResult {
                item_id: "minecraft:stone".to_string(),
                count: 1,
                components: None,
            },
        })
    }

    #[test]
    fn a_recipe_with_an_ingredient_without_items_is_not_placeable() {
        let simple = |id: &str| OwnedRecipeIngredient::Simple(id.to_string());
        assert!(is_placeable(&stonecutting(simple("minecraft:stone"))));
        assert!(is_placeable(&stonecutting(OwnedRecipeIngredient::Tagged(
            "minecraft:planks".to_string()
        ))));
        for ingredient in [
            simple("test:missing"),
            simple("minecraft:air"),
            OwnedRecipeIngredient::Tagged("test:missing".to_string()),
            OwnedRecipeIngredient::OneOf(Vec::new()),
            OwnedRecipeIngredient::OneOf(vec![
                "minecraft:stone".to_string(),
                "test:missing".to_string(),
            ]),
        ] {
            assert!(
                !is_placeable(&stonecutting(ingredient.clone())),
                "{ingredient:?}"
            );
        }
    }

    #[test]
    fn sort_key_compares_path_before_namespace() {
        assert!(sort_key("zzz:a") < sort_key("aaa:b"));
        assert!(sort_key("aaa:a") < sort_key("zzz:a"));
        // `-` sorts before `.`, so the `.json` suffix changes the order of these two.
        assert!(sort_key("minecraft:a-b") < sort_key("minecraft:a"));
    }

    #[test]
    fn generated_recipes_only() {
        let index = RecipeIndex::build(&[]);
        let recipe = index
            .cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
            .expect("vanilla smelts raw iron");
        assert_eq!(recipe.result.item_id, "minecraft:iron_ingot");
        assert!(
            index
                .property_set(FURNACE_INPUT)
                .is_some_and(|s| s.test(&Item::RAW_IRON))
        );
        assert!(
            index
                .property_set(BREWING_REAGENT)
                .is_some_and(|s| s.test(&Item::NETHER_WART))
        );
        assert!(
            index
                .property_set(SMITHING_ADDITION)
                .is_some_and(|s| s.test(&Item::NETHERITE_INGOT))
        );
        assert!(
            index
                .stonecutter_recipes_for(&Item::STONE, ContentIds::Display)
                .count()
                > 5
        );
    }

    #[test]
    fn data_pack_recipe_replaces_the_generated_recipe_with_its_id() {
        let id = "minecraft:iron_ingot_from_smelting_raw_iron";
        let index = RecipeIndex::build(&[smelting(id, "minecraft:raw_iron", "minecraft:diamond")]);
        let recipe = index
            .cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
            .expect("the override smelts raw iron");
        assert_eq!(recipe.result.item_id, "minecraft:diamond");
        assert_eq!(index.cooking_experience(id), Some(3.0));
        let count = index
            .cooking_recipes()
            .iter()
            .filter(|r| r.recipe_id == id)
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn first_recipe_in_vanilla_order_wins() {
        // The path compares first: `z:a` sorts before the vanilla raw iron recipe, `a:zzz` after.
        let early = smelting("z:a", "minecraft:raw_iron", "minecraft:diamond");
        let late = smelting("a:zzz", "minecraft:raw_iron", "minecraft:emerald");
        let index = RecipeIndex::build(&[late, early]);
        let recipe = index
            .cooking_recipe(&Item::RAW_IRON, &CookingRecipeKind::Smelting)
            .expect("a recipe smelts raw iron");
        assert_eq!(recipe.recipe_id, "z:a");
    }

    #[test]
    fn a_data_pack_result_keeps_its_components() {
        let mut components = NbtCompound::new();
        components.put_int("minecraft:max_stack_size", 7);
        let output = RecipeOutput::owned(&OwnedRecipeResult {
            item_id: "minecraft:diamond".to_string(),
            count: 2,
            components: Some(components),
        });
        let stack = output.assemble();
        assert_eq!(stack.item.id, Item::DIAMOND.id);
        assert_eq!(stack.item_count, 2);
        assert_eq!(stack.get_max_stack_size(), 7);
    }

    #[test]
    fn a_hint_keeps_the_last_recipe_while_it_matches() {
        let early = smelting("z:a", "minecraft:raw_iron", "minecraft:diamond");
        let late = smelting("a:zzz", "minecraft:raw_iron", "minecraft:emerald");
        let index = RecipeIndex::build(&[late, early]);
        let kind = CookingRecipeKind::Smelting;
        let hinted = |hint| {
            index
                .cooking_recipe_with_hint(&Item::RAW_IRON, &kind, hint)
                .map(|r| r.recipe_id.as_str())
        };
        assert_eq!(hinted(None), Some("z:a"));
        assert_eq!(hinted(Some("a:zzz")), Some("a:zzz"));
        // A hint of another kind or input falls back to the first recipe.
        assert_eq!(
            hinted(Some("minecraft:iron_ingot_from_blasting_raw_iron")),
            Some("z:a")
        );
        assert_eq!(hinted(Some("test:missing")), Some("z:a"));
    }

    #[test]
    fn a_data_pack_cooking_recipe_adds_to_its_property_set() {
        let mut recipe = smelting("test:dirt", "minecraft:dirt", "minecraft:diamond");
        if let DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(r)) = recipe {
            recipe = DynamicRecipe::Cooking(OwnedCookingRecipeType::Smoking(r));
        }
        let index = RecipeIndex::build(&[recipe]);
        assert!(
            index
                .property_set(SMOKER_INPUT)
                .is_some_and(|s| s.test(&Item::DIRT))
        );
        assert!(
            !index
                .property_set(FURNACE_INPUT)
                .is_some_and(|s| s.test(&Item::DIRT))
        );
        assert!(
            index
                .cooking_recipe(&Item::DIRT, &CookingRecipeKind::Smoking)
                .is_some()
        );
        assert!(
            index
                .cooking_recipe(&Item::DIRT, &CookingRecipeKind::Smelting)
                .is_none()
        );
    }

    #[test]
    fn data_pack_stonecutter_recipe_sorts_among_generated_recipes() {
        let recipe = DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
            recipe_id: "test:stone_bricks_from_stone_stonecutting".to_string(),
            group: None,
            ingredient: OwnedRecipeIngredient::Simple("minecraft:stone".to_string()),
            result: OwnedRecipeResult {
                item_id: "minecraft:diamond".to_string(),
                count: 1,
                components: None,
            },
        });
        let index = RecipeIndex::build(&[recipe]);
        let ids: Vec<&str> = index
            .stonecutter_recipes_for(&Item::STONE, ContentIds::Display)
            .map(|r| r.recipe_id.as_str())
            .collect();
        let at = ids
            .iter()
            .position(|id| *id == "test:stone_bricks_from_stone_stonecutting")
            .expect("the data pack recipe is in the list");
        // The paths are equal, so the namespace decides.
        assert_eq!(
            ids[at - 1],
            "minecraft:stone_bricks_from_stone_stonecutting"
        );
    }
}
