//! Player inventory screen handler.
//!
//! This module handles the player's inventory screen (opened with E key).
//! It includes:
//! - The 2x2 crafting grid (inventory crafting)
//! - Armor slots (head, chest, legs, feet)
//! - Main inventory (27 slots)
//! - Hotbar (9 slots)
//! - Offhand slot
//!
//! # Slot Layout
//!
//! The player screen handler uses the following slot indices:
//! - 0: Crafting result
//! - 1-4: Crafting grid (2x2)
//! - 5-8: Armor slots (head, chest, legs, feet)
//! - 9-35: Main inventory
//! - 36-44: Hotbar
//! - 45: Offhand

use super::player_inventory::PlayerInventory;
use crate::crafting::crafting_inventory::CraftingInventory;
use crate::crafting::crafting_screen_handler::CraftingScreenHandler;
use crate::crafting::recipes::{RecipeFinderScreenHandler, RecipeInputInventory};
use crate::inventory::Inventory;
use crate::screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour};
use crate::slot::{ArmorSlot, NormalSlot, Slot};
use pumpkin_data::data_component_impl::{EquipmentSlot, EquipmentType, EquippableImpl};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use std::any::Any;
use std::sync::{Arc, atomic::Ordering};

/// Screen handler for the player's inventory.
///
/// Manages the player's inventory UI including crafting, armor, and
/// the main inventory. This is the default screen shown when pressing E.
pub struct PlayerScreenHandler {
    /// Core screen handler behavior (slots, sync ID, listeners).
    behaviour: ScreenHandlerBehaviour,
    /// The 2x2 crafting grid inventory.
    crafting_inventory: Arc<dyn RecipeInputInventory>,
}

impl RecipeFinderScreenHandler for PlayerScreenHandler {}

impl CraftingScreenHandler<CraftingInventory> for PlayerScreenHandler {}

// TODO: Fully implement this
impl PlayerScreenHandler {
    /// Equipment slot order for armor display.
    const EQUIPMENT_SLOT_ORDER: [EquipmentSlot; 4] = [
        EquipmentSlot::HEAD,
        EquipmentSlot::CHEST,
        EquipmentSlot::LEGS,
        EquipmentSlot::FEET,
    ];

    /// Checks if a slot index is in the hotbar.
    ///
    /// Hotbar slots are 36-44 in the protocol (0-indexed 36-44).
    #[must_use]
    pub fn is_in_hotbar(slot: u8) -> bool {
        (36..=45).contains(&slot)
    }

    /// Gets a slot by its index.
    pub fn get_slot(&self, slot: usize) -> Arc<dyn Slot> {
        self.behaviour.slots[slot].clone()
    }

    /// Creates a new player screen handler.
    ///
    /// # Arguments
    /// - `player_inventory` - The player's inventory
    /// - `window_type` - The window type (usually None for player inventory)
    /// - `sync_id` - The synchronization ID
    pub fn new(
        player_inventory: &Arc<PlayerInventory>,
        window_type: Option<WindowType>,
        sync_id: u8,
        provider: Option<Arc<dyn crate::crafting::recipe_provider::RecipeProvider>>,
    ) -> Self {
        let crafting_inventory: Arc<dyn RecipeInputInventory> =
            Arc::new(CraftingInventory::new(2, 2));

        let mut player_screen_handler = Self {
            behaviour: ScreenHandlerBehaviour::new(sync_id, window_type),
            crafting_inventory: crafting_inventory.clone(),
        };

        player_screen_handler.add_recipe_slots(crafting_inventory, provider);

        // Add armor slots (head, chest, legs, feet)
        for i in 0..4 {
            player_screen_handler.add_slot(Arc::new(ArmorSlot::new(
                player_inventory.clone(),
                39 - i,
                Self::EQUIPMENT_SLOT_ORDER[i].clone(),
            )));
        }

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();

        // Add main inventory and hotbar
        player_screen_handler.add_player_slots(&player_inventory);

        // Offhand slot (index 40 in player inventory, 45 in screen handler)
        // TODO: onEquipStack callback for offhand
        player_screen_handler.add_slot(Arc::new(NormalSlot::new(player_inventory.clone(), 40)));

        player_screen_handler
    }
}

impl ScreenHandler for PlayerScreenHandler {
    fn can_take_item_for_pick_all(&self, _carried: &ItemStack, slot_index: usize) -> bool {
        slot_index != 0
    }
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn on_closed(&mut self, _player: &dyn InventoryPlayer) -> Vec<ItemStack> {
        let items = self.take_close_items(
            self.crafting_inventory.as_ref(),
            self.crafting_inventory.size(),
        );
        // The empty grid clears the result.
        self.behaviour.slots[0].set_stack(ItemStack::EMPTY.clone());
        // The player keeps this screen, and has it open again now.
        self.behaviour.drag_slots.clear();
        self.behaviour.closed.store(false, Ordering::Relaxed);
        items
    }

    /// Performs quick move (shift-click) for the given slot.
    ///
    /// The quick move logic depends on the source slot:
    /// - Crafting result (0) -> Player inventory (from end)
    /// - Crafting grid (1-4) -> Player inventory (from start)
    /// - Armor slots (5-8) -> Player inventory, unequips
    /// - Armor items -> Armor slots if empty
    /// - Offhand items -> Offhand slot if empty
    /// - Main inventory (9-35) -> Hotbar
    /// - Hotbar (36-44) -> Main inventory
    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let slot = self.get_behaviour().slots[slot_index as usize].clone();
        let stack = slot.get_stack();
        if stack.is_empty() || !slot.can_take_items(player) {
            return ItemStack::EMPTY.clone();
        }
        if slot_index == 0 {
            return self.move_result(player, slot_index, 9, 45, true);
        }

        let equipment_slot = stack
            .get_data_component::<EquippableImpl>()
            .map_or(&EquipmentSlot::MAIN_HAND, |equippable| equippable.slot);
        let armor_index = (slot_index > 8
            && equipment_slot.slot_type() == EquipmentType::HumanoidArmor)
            .then(|| 8 - equipment_slot.get_entity_slot_id())
            .filter(|&index| {
                let armor = self.get_slot(index as usize);
                !armor.has_stack() && armor.can_insert(&stack)
            });
        if let Some(index) = armor_index {
            let moved = self.move_items(player, slot_index, index, index + 1, false);
            if !moved.is_empty() {
                let equipped = self.get_slot(index as usize).get_cloned_stack();
                player.enqueue_equipment_change(equipment_slot, &equipped);
            }
            return moved;
        }
        if matches!(equipment_slot, EquipmentSlot::OffHand(_))
            && (9..45).contains(&slot_index)
            && !self.get_slot(45).has_stack()
        {
            let moved = self.move_items(player, slot_index, 45, 46, false);
            if !moved.is_empty() {
                player.enqueue_equipment_change(&EquipmentSlot::OFF_HAND, &moved);
            }
            return moved;
        }
        let (start, end) = match slot_index {
            9..36 => (36, 45),
            36..45 => (9, 36),
            _ => (9, 45),
        };
        let moved = self.move_items(player, slot_index, start, end, false);
        if !moved.is_empty() {
            match slot_index {
                5..9 => player.enqueue_equipment_change(equipment_slot, ItemStack::EMPTY),
                45 => {
                    // The rest stays in the offhand.
                    player.enqueue_equipment_change(&EquipmentSlot::OFF_HAND, &slot.get_stack());
                }
                _ => {}
            }
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_equipment::EntityEquipment;
    use pumpkin_data::Enchantment;
    use pumpkin_data::data_component_impl::{EnchantmentsImpl, IDSet, IdOr};
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::item::Item;
    use pumpkin_data::sound::Sound;
    use pumpkin_data::statistic::StatisticCategory;
    use pumpkin_protocol::java::client::play::{
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetPlayerInventory, CSetSelectedSlot,
    };
    use pumpkin_protocol::java::server::play::SlotActionType;
    use std::borrow::Cow;
    use std::sync::Mutex;

    struct TestPlayer {
        inventory: Arc<PlayerInventory>,
        creative: bool,
    }

    impl InventoryPlayer for TestPlayer {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn drop_item(&self, _item: ItemStack, _retain_ownership: bool) {}
        fn get_inventory(&self) -> Arc<PlayerInventory> {
            self.inventory.clone()
        }
        fn has_infinite_materials(&self) -> bool {
            self.creative
        }
        fn is_creative(&self) -> bool {
            self.creative
        }
        fn experience_level(&self) -> i32 {
            0
        }
        fn add_experience_levels(&self, _levels: i32) {}
        fn enchantment_seed(&self) -> i32 {
            0
        }
        fn set_enchantment_seed(&self, _seed: i32) {}
        fn enqueue_inventory_packet(&self, _: &CSetContainerContent, _: Option<WindowType>) {}
        fn enqueue_slot_packet(&self, _: &CSetContainerSlot, _: Option<WindowType>, _: usize) {}
        fn enqueue_cursor_packet(&self, _: &CSetCursorItem) {}
        fn enqueue_property_packet(&self, _: &CSetContainerProperty, _: Option<WindowType>) {}
        fn enqueue_slot_set_packet(&self, _: &CSetPlayerInventory) {}
        fn enqueue_set_held_item_packet(&self, _: &CSetSelectedSlot) {}
        fn enqueue_equipment_change(&self, _: &EquipmentSlot, _: &ItemStack) {}
        fn award_experience(&self, _amount: i32) {}
        fn increment_stat(&self, _: StatisticCategory, _: i32, _: i32) {}
        fn play_block_sound(&self, _: Sound, _: f32) {}
    }

    fn make_handler(creative: bool) -> (PlayerScreenHandler, TestPlayer) {
        let inv = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(crate::build_equipment_slots()),
        ));
        let handler = PlayerScreenHandler::new(&inv, None, 0, None);
        let player = TestPlayer {
            inventory: inv,
            creative,
        };
        (handler, player)
    }

    #[test]
    fn binding_curse_blocks_non_creative_unequip_and_ctrl_q_hang() {
        let (mut handler, survival_player) = make_handler(false);
        let mut cursed_helmet = ItemStack::new(1, &Item::DIAMOND_HELMET);
        let binding = Enchantment::from_name("minecraft:binding_curse").unwrap();
        cursed_helmet.set_data_component(EnchantmentsImpl {
            enchantment: Cow::Owned(vec![(binding, 1)]),
        });
        handler.get_slot(5).set_stack(cursed_helmet);

        // Pickup, QuickMove, and Throw (Ctrl+Q) must all leave the cursed helmet in slot 5
        handler.on_slot_click(5, 0, SlotActionType::Pickup, &survival_player);
        assert_eq!(
            handler.get_slot(5).get_stack().item.id,
            Item::DIAMOND_HELMET.id
        );

        handler.on_slot_click(5, 0, SlotActionType::QuickMove, &survival_player);
        assert_eq!(
            handler.get_slot(5).get_stack().item.id,
            Item::DIAMOND_HELMET.id
        );

        handler.on_slot_click(5, 1, SlotActionType::Throw, &survival_player);
        assert_eq!(
            handler.get_slot(5).get_stack().item.id,
            Item::DIAMOND_HELMET.id
        );

        // Creative player CAN unequip it
        let creative_player = TestPlayer {
            inventory: survival_player.inventory,
            creative: true,
        };
        handler.on_slot_click(5, 0, SlotActionType::QuickMove, &creative_player);
        assert!(handler.get_slot(5).get_stack().is_empty());
    }

    #[test]
    fn allowed_entities_blocks_non_player_equippables_and_drag_clamps_max_stack() {
        let (mut handler, player) = make_handler(false);
        let mut wolf_helmet = ItemStack::new(1, &Item::STICK);
        wolf_helmet.set_data_component(EquippableImpl {
            slot: &EquipmentSlot::HEAD,
            equip_sound: Some(IdOr::Id(Sound::ItemArmorEquipGeneric)),
            asset_id: None,
            camera_overlay: None,
            allowed_entities: Some(IDSet::IDs(Cow::Borrowed(&[&EntityType::WOLF]))),
            dispensable: true,
            swappable: true,
            damage_on_hurt: true,
            equip_on_interact: false,
            can_be_sheared: false,
            shearing_sound: Some(IdOr::Id(Sound::ItemShearsSnip)),
        });
        handler.get_slot(9).set_stack(wolf_helmet);
        handler.on_slot_click(9, 0, SlotActionType::QuickMove, &player);
        assert!(handler.get_slot(5).get_stack().is_empty());

        handler
            .get_slot(10)
            .set_stack(ItemStack::new(1, &Item::DIAMOND_HELMET));
        handler.on_slot_click(10, 0, SlotActionType::QuickMove, &player);
        assert_eq!(
            handler.get_slot(5).get_stack().item.id,
            Item::DIAMOND_HELMET.id
        );

        // Left-dragging 20 ender pearls (max_stack_size = 16) across 1 empty slot vs 2 empty slots:
        // Put 20 pearls on cursor (cheated test stack) and drag across slots 10 and 11 (10 each <= 16),
        // then put 2 unstackable swords on cursor and drag across slots 12 and 13 -> 1 each!
        *handler
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            ItemStack::new(4, &Item::DIAMOND_SWORD);
        handler.on_slot_click(-999, 0, SlotActionType::QuickCraft, &player); // start left drag
        handler.on_slot_click(12, 1, SlotActionType::QuickCraft, &player);
        handler.on_slot_click(13, 1, SlotActionType::QuickCraft, &player);
        handler.on_slot_click(-999, 2, SlotActionType::QuickCraft, &player); // end left drag
        assert_eq!(handler.get_slot(12).get_stack().item_count, 1);
        assert_eq!(handler.get_slot(13).get_stack().item_count, 1);
    }
}
