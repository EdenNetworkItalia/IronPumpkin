use std::any::Any;
use std::sync::Arc;

use crate::inventory::Inventory;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::item_stack::ItemStack;

use crate::player::player_inventory::PlayerInventory;
use crate::screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour};
use crate::slot::{ArmorSlot, NormalSlot};

pub type MountValidityCheck = Box<dyn Fn(&dyn InventoryPlayer) -> bool + Send + Sync>;

pub struct MountScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    pub validity_check: Option<MountValidityCheck>,
    /// The slot Bedrock shows as its single mount equipment slot.
    pub bedrock_equip_slot: Option<usize>,
    pub mount_inventory: Arc<dyn Inventory>,
    pub saddle_inventory: Arc<dyn Inventory>,
    pub armor_inventory: Arc<dyn Inventory>,
    pub inventory_columns: usize,
}

impl MountScreenHandler {
    pub const SLOT_SADDLE: usize = 0;
    pub const SLOT_BODY_ARMOR: usize = 1;
    pub const SLOT_INVENTORY_START: usize = 2;
    pub const INVENTORY_ROWS: usize = 3;

    #[must_use]
    pub const fn get_inventory_size(inventory_columns: usize) -> usize {
        inventory_columns * Self::INVENTORY_ROWS
    }

    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        mount_inventory: Arc<dyn Inventory>,
        saddle_inventory: Arc<dyn Inventory>,
        armor_inventory: Arc<dyn Inventory>,
        inventory_columns: usize,
    ) -> Self {
        let mut handler = Self {
            behaviour: ScreenHandlerBehaviour::new(sync_id, None),
            validity_check: None,
            bedrock_equip_slot: None,
            mount_inventory,
            saddle_inventory: saddle_inventory.clone(),
            armor_inventory: armor_inventory.clone(),
            inventory_columns,
        };

        handler.add_slot(Arc::new(ArmorSlot::new(
            saddle_inventory,
            0,
            EquipmentSlot::SADDLE,
        )));
        handler.add_slot(Arc::new(ArmorSlot::new(
            armor_inventory,
            0,
            EquipmentSlot::BODY,
        )));

        let mount_size = handler.mount_inventory.size();
        for i in 0..mount_size {
            handler.add_slot(Arc::new(NormalSlot::new(
                handler.mount_inventory.clone(),
                i,
            )));
        }

        let pi: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&pi);

        handler
    }
}

impl ScreenHandler for MountScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn can_use(&self, player: &dyn InventoryPlayer) -> bool {
        self.validity_check
            .as_ref()
            .is_none_or(|check| check(player))
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let mount_container_size = self.mount_inventory.size() as i32;
        let slots = &self.get_behaviour().slots;
        let Some(slot) = slots.get(slot_index as usize) else {
            return ItemStack::EMPTY.clone();
        };
        let stack = slot.get_stack();
        if stack.is_empty() {
            return stack;
        }
        let inventory_start = 2 + mount_container_size;
        let hotbar_start = inventory_start + 27;
        let end = slots.len() as i32;
        if slot_index < inventory_start {
            return self.move_items(player, slot_index, inventory_start, end, true);
        }
        let takes = |index: usize| slots[index].can_insert(&stack) && !slots[index].has_stack();
        if let Some(index) = [1, 0].into_iter().find(|&index| takes(index)) {
            let index = index as i32;
            return self.move_items(player, slot_index, index, index + 1, false);
        }
        let moved = self.move_items(player, slot_index, 2, inventory_start, false);
        if !moved.is_empty() {
            return moved;
        }
        let (start, end) = if slot_index < hotbar_start {
            (hotbar_start, hotbar_start + 9)
        } else {
            (inventory_start, hotbar_start)
        };
        self.move_items(player, slot_index, start, end, false);
        // Vanilla ends the shift click after a move inside the player inventory.
        ItemStack::EMPTY.clone()
    }
}

pub struct NautilusInventoryScreenHandler {
    pub mount_handler: MountScreenHandler,
}

impl NautilusInventoryScreenHandler {
    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        nautilus_inventory: Arc<dyn Inventory>,
        saddle_inventory: Arc<dyn Inventory>,
        armor_inventory: Arc<dyn Inventory>,
        inventory_columns: usize,
    ) -> Self {
        Self {
            mount_handler: MountScreenHandler::new(
                sync_id,
                player_inventory,
                nautilus_inventory,
                saddle_inventory,
                armor_inventory,
                inventory_columns,
            ),
        }
    }
}

impl ScreenHandler for NautilusInventoryScreenHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        self.mount_handler.get_behaviour()
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        self.mount_handler.get_behaviour_mut()
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.mount_handler.on_closed(player);
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        self.mount_handler.quick_move(player, slot_index)
    }
}
