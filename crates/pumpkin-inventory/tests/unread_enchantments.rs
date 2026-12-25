//! The enchantment of an absent mod, in the screens that change the enchantments of an item.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Enchantment, data_component_impl::EnchantmentsImpl};
use pumpkin_inventory::anvil::anvil_screen_handler::{
    get_enchantments_for_crafting, set_enchantments,
};
use pumpkin_inventory::grindstone_screen_handler::GrindstoneScreenHandler;
use pumpkin_nbt::snbt::parse_snbt;
use pumpkin_nbt::tag::NbtTag;

fn sword(enchantments: &str) -> ItemStack {
    let saved = parse_snbt(&format!(
        r#"{{id:"minecraft:iron_sword",components:{{"minecraft:enchantments":{enchantments}}}}}"#
    ));
    ItemStack::read_item_stack(saved.unwrap().extract_compound().unwrap()).unwrap()
}

fn saved_enchantments(stack: &ItemStack) -> Option<NbtTag> {
    let saved = stack.to_nbt().unwrap();
    let components = saved.get_compound("components").unwrap();
    components.get("minecraft:enchantments").cloned()
}

#[test]
fn an_anvil_keeps_the_enchantment_of_an_absent_mod() {
    let mut result = sword(r#"{"minecraft:sharpness":1,"gone:x":4}"#);
    let mut enchantments = get_enchantments_for_crafting(&result);
    enchantments.push((&Enchantment::UNBREAKING, 2));
    set_enchantments(&mut result, enchantments);
    assert_eq!(
        saved_enchantments(&result),
        parse_snbt(r#"{"minecraft:sharpness":1,"minecraft:unbreaking":2,"gone:x":4}"#)
    );
}

/// `GrindstoneMenu.removeNonCursesFrom`: nothing says that the enchantment of an absent mod is a
/// curse, so it goes as each other one.
#[test]
fn a_grindstone_removes_the_enchantment_of_an_absent_mod() {
    let clean = GrindstoneScreenHandler::compute_result(
        &sword(r#"{"minecraft:sharpness":1,"gone:x":4}"#),
        ItemStack::EMPTY,
    );
    assert_eq!(clean.item, &Item::IRON_SWORD);
    assert_eq!(saved_enchantments(&clean), None);
    // The value that loads does not change here.
    let cursed = GrindstoneScreenHandler::remove_non_curses_from(sword(
        r#"{"minecraft:vanishing_curse":1,"gone:x":4}"#,
    ));
    assert_eq!(
        saved_enchantments(&cursed),
        parse_snbt(r#"{"minecraft:vanishing_curse":1}"#)
    );
    let curses = cursed.get_data_component::<EnchantmentsImpl>().unwrap();
    assert_eq!(curses.enchantment.len(), 1);
}
