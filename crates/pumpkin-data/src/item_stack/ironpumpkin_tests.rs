use super::*;
use crate::data_component::DataComponent;
use crate::data_component_impl::{
    CustomDataImpl, CustomNameImpl, DataComponentImpl, EnchantmentsImpl, ItemNameImpl, LoreImpl,
    MapDecorationsImpl, UnbreakableImpl,
};
use pumpkin_nbt::Nbt;
use pumpkin_nbt::deserializer::NbtReadHelperJava;
use std::io::Cursor;

#[test]
fn read_item_stack_applies_the_26_3_component_removals() {
    use pumpkin_nbt::compound::NbtCompound;

    let mut swing = NbtCompound::new();
    swing.put_string("type", "stab".to_string());
    swing.put_int("duration", 9);
    let mut components = NbtCompound::new();
    components.put_int("minecraft:map_color", 46_402);
    components.put_compound("minecraft:swing_animation", swing);
    components.put_int("minecraft:map_id", 3);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:filled_map".to_string());
    nbt.put_int("count", 1);
    nbt.put_compound("components", components);

    let stack = ItemStack::read_item_stack(&nbt).expect("the stack survives the old keys");
    let ids: Vec<DataComponent> = stack.patch.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&DataComponent::MapId));
    assert!(ids.contains(&DataComponent::AttackAnimation));
    assert!(ids.contains(&DataComponent::InteractAnimation));

    let written = stack.to_nbt().unwrap();
    let written = written.get_compound("components").unwrap();
    assert!(written.get("minecraft:map_color").is_none());
    assert!(written.get("minecraft:swing_animation").is_none());
    for key in ["minecraft:attack_animation", "minecraft:interact_animation"] {
        let animation = written.get_compound(key).unwrap();
        assert_eq!(animation.get_string("type"), Some("stab"), "{key}");
        assert_eq!(animation.get_int("duration"), Some(9), "{key}");
    }

    // The removal keys: `!map_color` is dropped, `!swing_animation` removes both halves.
    let mut components = NbtCompound::new();
    components.put_compound("!minecraft:map_color", NbtCompound::new());
    components.put_compound("!minecraft:swing_animation", NbtCompound::new());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:filled_map".to_string());
    nbt.put_int("count", 1);
    nbt.put_compound("components", components);
    let stack = ItemStack::read_item_stack(&nbt).expect("the stack survives the old keys");
    assert_eq!(
        stack
            .patch
            .iter()
            .map(|(id, value)| (*id, value.is_none()))
            .collect::<Vec<_>>(),
        [
            (DataComponent::AttackAnimation, true),
            (DataComponent::InteractAnimation, true)
        ]
    );
}

fn patch_ids(stack: &ItemStack) -> Vec<(DataComponent, bool)> {
    stack
        .patch
        .iter()
        .map(|(id, value)| (*id, value.is_some()))
        .collect()
}

/// `PatchedDataComponentMap.applyPatch` (through `fromPatch`): a value equal to the default of the
/// item and a removal of a component that the item lacks leave no patch entry.
#[test]
fn a_patch_is_cleaned_against_the_default_components_of_the_item() {
    use crate::data_component_impl::{DamageImpl, MaxDamageImpl, MaxStackSizeImpl};

    let patch = vec![
        (
            DataComponent::MaxStackSize,
            Some(MaxStackSizeImpl { size: 1 }.to_dyn()),
        ),
        (
            DataComponent::Damage,
            Some(DamageImpl { damage: 5 }.to_dyn()),
        ),
        (DataComponent::CustomName, None),
        (DataComponent::MaxDamage, None),
        (
            DataComponent::MaxDamage,
            Some(MaxDamageImpl { max_damage: 1561 }.to_dyn()),
        ),
        (DataComponent::Rarity, None),
        (DataComponent::MaxDamage, None),
    ];
    // The diamond sword has `max_stack_size` 1, `damage` 0, `max_damage` 1561 and `rarity`, and
    // no `custom_name`. A later `max_damage` entry replaces an earlier one, like a map entry.
    let stack = ItemStack::new_with_component(1, &Item::DIAMOND_SWORD, patch);
    assert_eq!(
        patch_ids(&stack),
        [
            (DataComponent::Damage, true),
            (DataComponent::Rarity, false),
            (DataComponent::MaxDamage, false)
        ]
    );
}

/// The default of `max_stack_size` depends on the item, so the same value is dropped for one item
/// and kept for another.
#[test]
fn the_default_of_a_component_depends_on_the_item() {
    use crate::data_component_impl::MaxStackSizeImpl;

    let sized = |item: &'static Item, size: u8| {
        ItemStack::new_with_component(
            1,
            item,
            vec![(
                DataComponent::MaxStackSize,
                Some(MaxStackSizeImpl { size }.to_dyn()),
            )],
        )
    };
    assert!(sized(&Item::DIAMOND_SWORD, 1).patch.is_empty());
    assert_eq!(patch_ids(&sized(&Item::DIAMOND_SWORD, 64)).len(), 1);
    assert!(sized(&Item::DIAMOND, 64).patch.is_empty());
    assert_eq!(patch_ids(&sized(&Item::DIAMOND, 1)).len(), 1);
}

/// `PatchedDataComponentMap.set` drops a value equal to the default, and `remove` records a
/// removal only for a component that the item has.
#[test]
fn set_and_remove_keep_the_patch_clean() {
    use crate::data_component_impl::MaxStackSizeImpl;
    use pumpkin_util::text::TextComponent;

    let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
    stack.set_data_component(MaxStackSizeImpl { size: 16 });
    assert_eq!(patch_ids(&stack), [(DataComponent::MaxStackSize, true)]);
    stack.set_data_component(MaxStackSizeImpl { size: 1 });
    assert!(stack.patch.is_empty());

    // A removal of a component the item lacks adds nothing, and drops a value that was set.
    stack.remove_data_component(DataComponent::CustomName);
    assert!(stack.patch.is_empty());
    stack.set_data_component(CustomNameImpl {
        name: TextComponent::text("blade"),
    });
    assert_eq!(patch_ids(&stack), [(DataComponent::CustomName, true)]);
    stack.remove_data_component(DataComponent::CustomName);
    assert!(stack.patch.is_empty());

    // A removal of a default component stays, whether or not a value replaced it before.
    stack.remove_data_component(DataComponent::MaxDamage);
    stack.remove_data_component(DataComponent::MaxDamage);
    assert_eq!(patch_ids(&stack), [(DataComponent::MaxDamage, false)]);
    stack.set_data_component(MaxStackSizeImpl { size: 16 });
    stack.remove_data_component(DataComponent::MaxStackSize);
    assert_eq!(
        patch_ids(&stack),
        [
            (DataComponent::MaxDamage, false),
            (DataComponent::MaxStackSize, false)
        ]
    );
}

/// Two stacks that differ only by an entry that vanilla drops are equal (`ItemStack.matches`).
#[test]
fn stacks_with_and_without_a_redundant_entry_are_equal() {
    use crate::data_component_impl::MaxStackSizeImpl;

    let plain = ItemStack::new(1, &Item::DIAMOND_SWORD);
    let redundant = ItemStack::new_with_component(
        1,
        &Item::DIAMOND_SWORD,
        vec![
            (
                DataComponent::MaxStackSize,
                Some(MaxStackSizeImpl { size: 1 }.to_dyn()),
            ),
            (DataComponent::CustomName, None),
        ],
    );
    assert!(plain.are_equal(&redundant));
}

/// `ItemStack.CODEC` builds the stack with `fromPatch` as well, so a saved default value and a
/// saved removal of a missing component do not reach the patch.
#[test]
fn read_item_stack_cleans_the_saved_patch() {
    use pumpkin_nbt::compound::NbtCompound;

    let mut components = NbtCompound::new();
    components.put_int("minecraft:max_stack_size", 1);
    components.put_int("minecraft:damage", 7);
    components.put_compound("!minecraft:custom_name", NbtCompound::new());
    components.put_compound("!minecraft:max_damage", NbtCompound::new());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:diamond_sword".to_string());
    nbt.put_int("count", 1);
    nbt.put_compound("components", components);

    let stack = ItemStack::read_item_stack(&nbt).expect("the stack loads");
    let mut ids = patch_ids(&stack);
    ids.sort_by_key(|(id, _)| id.to_id());
    let mut expected = vec![
        (DataComponent::Damage, true),
        (DataComponent::MaxDamage, false),
    ];
    expected.sort_by_key(|(id, _)| id.to_id());
    assert_eq!(ids, expected);
}

/// The saved form of an iron sword template. The sword has `max_stack_size` 1 by default and no
/// `unbreakable`, so vanilla cleans both entries when it builds a stack and keeps both in a
/// template.
fn redundant_iron_sword() -> pumpkin_nbt::compound::NbtCompound {
    use pumpkin_nbt::compound::NbtCompound;

    let mut components = NbtCompound::new();
    components.put_int("minecraft:max_stack_size", 1);
    components.put_compound("!minecraft:unbreakable", NbtCompound::new());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:iron_sword".to_string());
    nbt.put_int("count", 2);
    nbt.put_compound("components", components);
    nbt
}

/// `ItemStackTemplate.MAP_CODEC` holds the `DataComponentPatch` as decoded, and only
/// `ItemStackTemplate.create` builds a stack with `fromPatch`.
#[test]
fn a_template_keeps_its_patch_as_read() {
    let nbt = redundant_iron_sword();
    let template = ItemStack::read_item_stack_template(&NbtTag::Compound(nbt.clone())).unwrap();
    // The entries of a compound have no fixed order.
    let mut kept = patch_ids(&template);
    kept.sort_by_key(|(id, _)| id.to_id());
    let mut expected = vec![
        (DataComponent::MaxStackSize, true),
        (DataComponent::Unbreakable, false),
    ];
    expected.sort_by_key(|(id, _)| id.to_id());
    assert_eq!(kept, expected);
    // The saved form of the template is the one that was read.
    let saved = template.write_item_stack_template();
    assert_eq!(
        saved.extract_compound().unwrap().get_compound("components"),
        nbt.get_compound("components")
    );

    // A stack is cleaned: the same compound read as a stack has an empty patch.
    assert!(ItemStack::read_item_stack(&nbt).unwrap().patch.is_empty());
}

/// Each component that holds templates keeps their patches: `BundleContents`,
/// `ItemContainerContents`, `ChargedProjectiles`, `PotDecorations`, `UseRemainder` and
/// `SulfurCubeContent`.
#[test]
fn components_with_templates_keep_the_patch_of_each_template() {
    use crate::data_component_impl::{
        BundleContentsImpl, ChargedProjectilesImpl, ContainerImpl, PotDecorationsImpl,
        SulfurCubeContentImpl, UseRemainderImpl,
    };
    use pumpkin_nbt::compound::NbtCompound;

    let template = redundant_iron_sword();
    let entries = |stack: &ItemStack| stack.patch.len();

    let bundle =
        BundleContentsImpl::read_data(&NbtTag::List(vec![NbtTag::Compound(template.clone())]))
            .unwrap();
    assert_eq!(entries(&bundle.items[0]), 2);

    let mut slot = NbtCompound::new();
    slot.put_int("slot", 3);
    slot.put_compound("item", template.clone());
    let container = ContainerImpl::read_data(&NbtTag::List(vec![NbtTag::Compound(slot)])).unwrap();
    assert_eq!(entries(&container.items[0].1), 2);

    let charged =
        ChargedProjectilesImpl::read_data(&NbtTag::List(vec![NbtTag::Compound(template.clone())]))
            .unwrap();
    charged.with_stacks(|stacks| assert_eq!(entries(&stacks[0]), 2));

    let mut sides = NbtCompound::new();
    sides.put_compound("back", template.clone());
    let pot = PotDecorationsImpl::read_data(&NbtTag::Compound(sides)).unwrap();
    assert_eq!(entries(pot.back.as_ref().unwrap()), 2);

    let remainder = UseRemainderImpl::read_data(&NbtTag::Compound(template.clone())).unwrap();
    assert_eq!(entries(remainder.remainder.as_ref().unwrap()), 2);

    let cube = SulfurCubeContentImpl::read_data(&NbtTag::Compound(template)).unwrap();
    assert_eq!(entries(&cube.item), 2);
}

/// `ItemStackTemplate.create` builds the stack with `fromPatch`: a stack taken out of a bundle
/// or made from a use remainder has a clean patch, while the template keeps its patch.
#[test]
fn a_stack_created_from_a_template_is_cleaned() {
    use crate::data_component_impl::{BundleContentsImpl, UseRemainderImpl};

    let template = ItemStack::read_item_stack_raw(&redundant_iron_sword()).unwrap();
    assert_eq!(template.patch.len(), 2);
    assert!(template.clone().create().patch.is_empty());

    let mut bundle = BundleContentsImpl::new(vec![template.clone()]);
    assert_eq!(bundle.items[0].patch.len(), 2);
    assert!(bundle.try_extract().unwrap().patch.is_empty());

    let remainder = UseRemainderImpl {
        remainder: Some(template),
    };
    let made = remainder.convert_into_remainder(ItemStack::EMPTY.clone(), 1, false, |_| {});
    assert!(made.patch.is_empty());
    assert_eq!(made.item, &Item::IRON_SWORD);
}

fn shulker_box_with(items: Vec<(u8, ItemStack)>) -> ItemStack {
    use crate::data_component_impl::ContainerImpl;

    let mut stack = ItemStack::new(1, &Item::SHULKER_BOX);
    stack.patch.push((
        DataComponent::Container,
        Some(ContainerImpl { items }.to_dyn()),
    ));
    stack
}

/// `ItemContainerContents.equals` compares the lists of templates: the same slots hold equal
/// stacks. A stack with a container equals its clone, and the order of the entries, a repeated
/// slot and an empty stack do not matter, as `fromSlots` builds the list.
#[test]
fn a_stack_with_a_container_equals_its_clone() {
    let stone = || ItemStack::new(5, &Item::STONE);
    let full = shulker_box_with(vec![(0, stone()), (4, ItemStack::new(2, &Item::DIAMOND))]);
    assert!(full.are_equal(&full.clone()));

    let reordered = shulker_box_with(vec![
        (4, ItemStack::new(2, &Item::DIAMOND)),
        (0, ItemStack::new(1, &Item::DIRT)),
        (0, stone()),
        (7, ItemStack::EMPTY.clone()),
    ]);
    assert!(full.are_equal(&reordered));

    for other in [
        shulker_box_with(vec![(0, stone())]),
        shulker_box_with(vec![(1, stone()), (4, ItemStack::new(2, &Item::DIAMOND))]),
        shulker_box_with(vec![(0, stone()), (4, ItemStack::new(3, &Item::DIAMOND))]),
        shulker_box_with(vec![(0, stone()), (4, ItemStack::new(2, &Item::EMERALD))]),
    ] {
        assert!(!full.are_equal(&other));
    }
}

/// The shulker box has an empty `container` by default, so the cleanup drops an empty one.
#[test]
fn an_empty_container_is_the_default_of_a_shulker_box() {
    use crate::data_component_impl::ContainerImpl;

    let empty = shulker_box_with(vec![(3, ItemStack::EMPTY.clone())]);
    let stack = ItemStack::new_with_component(1, &Item::SHULKER_BOX, empty.patch);
    assert!(stack.patch.is_empty());
    let mut stack = ItemStack::new(1, &Item::SHULKER_BOX);
    stack.set_data_component(ContainerImpl { items: Vec::new() });
    assert!(stack.patch.is_empty());
}

/// `CustomData.EMPTY` is the default of `bucket_entity_data`, and `CustomData.equals` compares
/// the tags, so an empty compound is the default and a filled one is not.
#[test]
fn an_empty_bucket_entity_data_is_the_default_of_a_bucket() {
    use crate::data_component_impl::BucketEntityDataImpl;
    use pumpkin_nbt::compound::NbtCompound;

    let read = |tag: NbtTag| BucketEntityDataImpl::read_data(&tag).unwrap().to_dyn();
    let stack = ItemStack::new_with_component(
        1,
        &Item::PUFFERFISH_BUCKET,
        vec![(
            DataComponent::BucketEntityData,
            Some(read(NbtTag::Compound(NbtCompound::new()))),
        )],
    );
    assert!(stack.patch.is_empty());

    let mut filled = NbtCompound::new();
    filled.put_int("Age", 1);
    let stack = ItemStack::new_with_component(
        1,
        &Item::PUFFERFISH_BUCKET,
        vec![(
            DataComponent::BucketEntityData,
            Some(read(NbtTag::Compound(filled))),
        )],
    );
    assert_eq!(patch_ids(&stack), [(DataComponent::BucketEntityData, true)]);
}

/// `PatchedDataComponentMap` never keeps a value equal to the default. A bundle that a player
/// empties in place goes back to the default `bundle_contents`, so its patch is empty.
#[test]
fn a_component_edited_in_place_back_to_the_default_leaves_no_entry() {
    use crate::data_component_impl::{BundleContentsImpl, EnchantmentsImpl};

    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    // The edit clones the default into the patch, and nothing changes.
    drop(bundle.get_data_component_mut::<BundleContentsImpl>());
    assert!(bundle.patch.is_empty());

    let item = ItemStack::new(1, &Item::DIAMOND);
    assert!(
        bundle
            .get_data_component_mut::<BundleContentsImpl>()
            .is_some()
    );
    bundle.set_data_component(BundleContentsImpl::new(vec![item]));
    assert_eq!(patch_ids(&bundle), [(DataComponent::BundleContents, true)]);
    let mut contents = bundle
        .get_data_component_mut::<BundleContentsImpl>()
        .unwrap();
    assert!(contents.try_extract().is_some());
    drop(contents);
    assert!(bundle.patch.is_empty());

    let mut arrows = ItemStack::new(32, &Item::ARROW);
    arrows.enchant(&Enchantment::POWER, 1);
    assert_eq!(patch_ids(&arrows), [(DataComponent::Enchantments, true)]);
    arrows
        .get_data_component_mut::<EnchantmentsImpl>()
        .unwrap()
        .enchantment
        .to_mut()
        .clear();
    assert!(arrows.patch.is_empty());
}

/// Every setter that takes a value goes through the clean `set`: a value equal to the default
/// leaves no entry, also when the value is boxed or comes from `set_lore`.
#[test]
fn setters_with_a_default_value_leave_no_entry() {
    use crate::data_component_impl::EnchantmentsImpl;

    let mut arrows = ItemStack::new(32, &Item::ARROW);
    arrows.enchant(&Enchantment::POWER, 1);
    arrows.set_data_component_dyn(
        DataComponent::Enchantments,
        EnchantmentsImpl {
            enchantment: Cow::Owned(Vec::new()),
        }
        .to_dyn(),
    );
    assert!(arrows.patch.is_empty());

    // The iron sword has an empty `lore` by default.
    let mut sword = ItemStack::new(1, &Item::IRON_SWORD);
    sword.set_lore(Vec::new());
    assert!(sword.patch.is_empty());
}
