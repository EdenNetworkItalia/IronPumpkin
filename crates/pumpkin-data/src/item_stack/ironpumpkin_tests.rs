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
