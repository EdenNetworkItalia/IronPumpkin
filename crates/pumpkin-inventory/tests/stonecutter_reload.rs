//! A reload while a stonecutter menu is open keeps the list of the menu, as vanilla
//! `StonecutterMenu` does: the list changes only when the input item changes. The recipe index
//! is process-wide, so this file is its own test binary.
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_inventory::inventory::Inventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::recipe_index;
use pumpkin_inventory::stonecutter_screen_handler::StonecutterScreenHandler;
use pumpkin_protocol::codec::recipe::{
    DynamicRecipe, OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
};

/// Keeps the tests of this file off the recipe index of each other.
fn lock_index() -> MutexGuard<'static, ()> {
    static INDEX: Mutex<()> = Mutex::new(());
    INDEX.lock().unwrap_or_else(PoisonError::into_inner)
}

fn from_dirt(name: &str, output: &str) -> DynamicRecipe {
    DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
        recipe_id: format!("test:{name}"),
        group: None,
        ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".to_string()),
        result: OwnedRecipeResult {
            item_id: format!("minecraft:{output}"),
            count: 1,
            components: None,
        },
    })
}

fn handler_with_dirt() -> StonecutterScreenHandler {
    let player_inventory = Arc::new(PlayerInventory::new(
        Arc::new(Mutex::new(EntityEquipment::new())),
        Arc::new(rustc_hash::FxHashMap::default()),
    ));
    let handler = StonecutterScreenHandler::new(1, &player_inventory, ContentIds::Real);
    handler
        .input_inventory
        .set_stack(0, ItemStack::new(1, &Item::DIRT));
    handler
}

#[test]
fn a_reload_keeps_the_list_until_the_input_item_changes() {
    let _index = lock_index();
    recipe_index::install(&[from_dirt("dirt_to_diamond", "diamond")]);
    let handler = handler_with_dirt();
    handler.update_output();

    recipe_index::install(&[]);
    handler.set_selected_recipe(Some(0));
    assert_eq!(
        handler.output_inventory.get_stack(0).item.id,
        Item::DIAMOND.id
    );

    handler
        .input_inventory
        .set_stack(0, ItemStack::new(1, &Item::STONE));
    handler.set_selected_recipe(Some(0));
    let result = handler.output_inventory.get_stack(0);
    assert!(!result.is_empty());
    assert_ne!(result.item.id, Item::DIAMOND.id);
}

#[test]
fn a_reload_keeps_the_choices_for_the_input() {
    let _index = lock_index();
    // The index sorts the choices by recipe id.
    let recipes =
        [("a", "stone"), ("b", "bricks"), ("c", "glass")].map(|(id, output)| from_dirt(id, output));
    recipe_index::install(&recipes);
    let handler = handler_with_dirt();
    handler.update_output();

    recipe_index::install(&recipes[1..]);
    handler.set_selected_recipe(Some(1));

    assert_eq!(
        handler.output_inventory.get_stack(0).item.id,
        Item::BRICKS.id
    );
}

#[test]
fn any_of_many_choices_can_be_selected() {
    let _index = lock_index();
    let recipes: Vec<_> = (0..300)
        .map(|i| from_dirt(&format!("{i:03}"), if i < 255 { "stone" } else { "bricks" }))
        .collect();
    recipe_index::install(&recipes);
    let handler = handler_with_dirt();

    for index in [255, 256, 299] {
        handler.set_selected_recipe(Some(index));
        let output = handler.output_inventory.get_stack(0);
        assert_eq!(output.item.id, Item::BRICKS.id, "choice {index}");
    }
    handler.set_selected_recipe(None);
    assert!(handler.output_inventory.get_stack(0).is_empty());
}
