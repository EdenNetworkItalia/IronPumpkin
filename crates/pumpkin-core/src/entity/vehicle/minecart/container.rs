use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::generic_container_screen_handler::{create_generic_9x3, create_hopper};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_inventory::{Clearable, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use crate::entity::{Entity, EntityBase, player::Player};
use crate::world::game_event::GameEventContext;

/// The `buffer` of `ContainerEntity.isChestVehicleStillValid`.
const CHEST_VEHICLE_RANGE_BUFFER: f64 = 4.0;

pub struct MinecartInventory {
    items: RwLock<Vec<ItemStack>>,
    unread_slots: pumpkin_inventory::UnreadSlots,
    size: usize,
    loot_table: Mutex<Option<(String, i64)>>,
    drops_claimed: AtomicBool,
    /// Set under the lock of `items` when the vehicle goes to another world, or leaves its world with
    /// a player or a chunk. Its copy holds the items, so a hopper or a screen that still has this
    /// inventory gets nothing.
    left_world: AtomicBool,
    /// The entities with an open screen of a chest vehicle, each with the vehicle it opened
    /// (`MinecartChest.stopOpen`, `AbstractChestBoat.stopOpen`). A close emits `container_close`
    /// only for a registered viewer, so a cancelled open emits none. The vehicle stays here until
    /// the screen closes, so that a vehicle removed meanwhile still gives its position.
    viewers: Mutex<Vec<(i32, Arc<dyn EntityBase>)>>,
}

impl MinecartInventory {
    pub fn new(size: usize) -> Self {
        Self {
            items: RwLock::new(vec![ItemStack::EMPTY.clone(); size]),
            unread_slots: pumpkin_inventory::UnreadSlots::default(),
            size,
            loot_table: Mutex::new(None),
            drops_claimed: AtomicBool::new(false),
            left_world: AtomicBool::new(false),
            viewers: Mutex::new(Vec::new()),
        }
    }

    fn read_items(&self) -> RwLockReadGuard<'_, Vec<ItemStack>> {
        self.items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_items(&self) -> RwLockWriteGuard<'_, Vec<ItemStack>> {
        self.items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Closes the inventory for changes before the copy of a vehicle that leaves its world.
    pub fn leave_world(&self) {
        let _items = self.write_items();
        self.left_world.store(true, Ordering::Relaxed);
    }

    /// Ends [`Self::leave_world`] for a vehicle that stays.
    pub fn stay_in_world(&self) {
        let _items = self.write_items();
        self.left_world.store(false, Ordering::Relaxed);
    }

    /// The items for a change, `None` when they belong to the copy of the vehicle.
    fn items_to_change(&self) -> Option<RwLockWriteGuard<'_, Vec<ItemStack>>> {
        let items = self.write_items();
        (!self.left_world.load(Ordering::Relaxed)).then_some(items)
    }

    pub fn claim_drops(&self) -> bool {
        !self.drops_claimed.swap(true, Ordering::AcqRel)
    }

    /// Drops the contents when the vehicle is destroyed. `killer_entity` is the loot table's
    /// `ATTACKING_ENTITY`: `NeoForge` `ContainerEntity.unpackChestVehicleLootTable` sets it to the
    /// minecart, and to nothing for a boat.
    pub fn drop_on_removal(
        self: &Arc<Self>,
        entity: &crate::entity::Entity,
        reason: crate::entity::RemovalReason,
        killer_entity: Option<&dyn crate::entity::EntityBase>,
    ) {
        let world = entity.world.load();
        if !reason.should_destroy()
            || !world.level_info.load().game_rules.entity_drops
            || !self.claim_drops()
        {
            return;
        }
        self.unpack_loot(&crate::world::loot::LootContextParameters {
            world: Some(&world),
            position: Some(entity.pos.load()),
            killer_entity,
            ..Default::default()
        });
        let inventory: Arc<dyn pumpkin_inventory::Inventory> = self.clone();
        world.scatter_inventory(&entity.block_pos.load(), &inventory);
    }

    pub fn read_nbt(&self, nbt: &NbtCompound) {
        let loot_table = nbt.get_string("LootTable").map(|loot_table| {
            (
                loot_table.to_owned(),
                nbt.get_long("LootTableSeed").unwrap_or(0),
            )
        });
        let has_loot_table = loot_table.is_some();
        if let Ok(mut guard) = self.loot_table.try_lock() {
            *guard = loot_table;
        }

        // Vanilla `readChestVehicleSaveData` clears the items even when a loot table replaces them.
        if let Ok(mut items) = self.items.try_write() {
            items.fill_with(|| ItemStack::EMPTY.clone());
            self.unread_slots.set(if has_loot_table {
                pumpkin_nbt::unread::Unread::new()
            } else {
                self.read_data(nbt, &mut items)
            });
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        // A lock that is taken for a moment must not lose the content.
        let loot_table = self
            .loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some((loot_table, seed)) = loot_table {
            nbt.put_string("LootTable", loot_table);
            if seed != 0 {
                nbt.put_long("LootTableSeed", seed);
            }
        } else {
            let items = self.read_items();
            let mut list: Vec<pumpkin_nbt::tag::NbtTag> = Vec::new();
            for (slot, stack) in items.iter().enumerate() {
                if let Some(mut compound) = stack.to_nbt() {
                    compound.put_byte("Slot", slot as i8);
                    list.push(pumpkin_nbt::tag::NbtTag::Compound(compound));
                }
            }
            nbt.put("Items", pumpkin_nbt::tag::NbtTag::List(list));
            self.unread_slots.write_into(nbt, "Items");
        }
    }

    /// Vanilla `AbstractContainerMenu.getRedstoneSignalFromContainer`.
    /// Over-stacked slots can push it past 15, as in vanilla.
    pub fn redstone_signal(&self) -> i32 {
        let items = self.read_items();
        let fill: f32 = items
            .iter()
            .filter(|stack| !stack.is_empty())
            .map(|stack| f32::from(stack.item_count) / f32::from(stack.get_max_stack_size()))
            .sum();
        if fill <= 0.0 {
            return 0;
        }
        (fill / self.size as f32 * 14.0).floor() as i32 + 1
    }

    pub fn has_loot_table(&self) -> bool {
        self.loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    pub fn unpack_loot(self: &Arc<Self>, params: &crate::world::loot::LootContextParameters<'_>) {
        let loot_table = self
            .loot_table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some((loot_table, seed)) = loot_table else {
            return;
        };
        let Some(table) = crate::world::loot::get_context_loot_table(params, &loot_table) else {
            *self
                .loot_table
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((loot_table, seed));
            return;
        };

        let inventory: Arc<dyn Inventory> = self.clone();
        crate::world::loot::fill_chest_inventory_handle(&inventory, &table, seed, params);
    }

    /// `MinecartChest.stopOpen`: `container_close` at the vehicle, caused by the closing entity.
    /// The vehicle gives its position also after its removal, as `position()` does.
    fn emit_container_close(&self, closer: Option<i32>) {
        let Some(closer) = closer else {
            return;
        };
        let vehicle = {
            let mut viewers = self
                .viewers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(index) = viewers.iter().position(|(viewer, _)| *viewer == closer) else {
                return;
            };
            viewers.remove(index).1
        };
        let entity = vehicle.get_entity();
        let world = entity.world.load();
        world.emit_game_event_with_context(
            GameEvent::ContainerClose.name(),
            entity.pos.load(),
            &GameEventContext::of_entity(world.get_entity_by_id(closer).as_deref()),
        );
    }
}

impl Inventory for MinecartInventory {
    fn size(&self) -> usize {
        self.size
    }

    fn is_empty(&self) -> bool {
        self.read_items().iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.read_items()
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.items_to_change()
            .as_mut()
            .and_then(|items| items.get_mut(slot))
            .map_or_else(
                || ItemStack::EMPTY.clone(),
                |stack| std::mem::replace(stack, ItemStack::EMPTY.clone()),
            )
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        match self
            .items_to_change()
            .as_mut()
            .and_then(|items| items.get_mut(slot))
        {
            Some(stack) if !stack.is_empty() && amount > 0 => stack.split(amount),
            _ => ItemStack::EMPTY.clone(),
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if let Some(slot_stack) = self
            .items_to_change()
            .as_mut()
            .and_then(|items| items.get_mut(slot))
        {
            *slot_stack = stack;
        }
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.items_to_change()
            .as_mut()
            .and_then(|items| items.get_mut(slot))
            .is_some_and(|stack| {
                let mut changed = stack.clone();
                let keep = update(&mut changed);
                if keep {
                    *stack = changed;
                }
                keep
            })
    }

    fn on_close_by(&self, closer: Option<i32>) {
        self.emit_container_close(closer);
    }

    fn on_spectator_close(&self, closer: Option<i32>) {
        self.emit_container_close(closer);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for MinecartInventory {
    fn clear(&self) {
        self.write_items().fill_with(|| ItemStack::EMPTY.clone());
    }
}

/// Vanilla `ContainerEntity.isChestVehicleStillValid`: the vehicle exists and the bounding box is
/// within the entity interaction range plus 4 blocks of the eyes. A block container uses the
/// block interaction range instead (`Container.stillValidBlockEntity`).
fn chest_vehicle_still_valid(vehicle: &Weak<dyn EntityBase>, player: &dyn InventoryPlayer) -> bool {
    let Some(player) = player.as_any().downcast_ref::<Player>() else {
        return false;
    };
    vehicle.upgrade().is_some_and(|vehicle| {
        !vehicle.get_entity().is_removed()
            && player.can_interact_with_entity(vehicle.as_ref(), CHEST_VEHICLE_RANGE_BUFFER)
    })
}

struct MinecartScreenFactory {
    vehicle: Option<Weak<dyn EntityBase>>,
    inventory: Arc<MinecartInventory>,
    title: TextComponent,
    hopper: bool,
}

impl ScreenHandlerFactory for MinecartScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        if self.inventory.has_loot_table() && player.is_spectator() {
            return None;
        }
        let inventory: Arc<dyn Inventory> = self.inventory.clone();
        let mut handler = if self.hopper {
            create_hopper(sync_id, player_inventory, inventory, player)
        } else {
            create_generic_9x3(sync_id, player_inventory, inventory, player)
        };
        if let Some(vehicle) = self.vehicle.clone() {
            handler.get_behaviour_mut().validity_check = Some(Box::new(move |player| {
                chest_vehicle_still_valid(&vehicle, player)
            }));
        }
        Some(Arc::new(Mutex::new(handler)) as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        self.title.clone()
    }
}

pub fn open(
    entity: &Entity,
    player: &Arc<Player>,
    inventory: &Arc<MinecartInventory>,
    title: TextComponent,
    hopper: bool,
    minecart: Option<&dyn crate::entity::EntityBase>,
) -> bool {
    if !player.is_spectator() {
        let world = entity.world.load();
        inventory.unpack_loot(&crate::world::loot::LootContextParameters {
            world: Some(&world),
            position: Some(entity.pos.load()),
            this_entity: Some(player.as_ref()),
            // `ContainerEntity.unpackChestVehicleLootTable`: a container minecart is the
            // attacking entity of the roll.
            killer_entity: minecart,
            luck: player
                .living_entity
                .get_attribute_value(&pumpkin_data::attributes::Attributes::LUCK)
                as f32,
            ..Default::default()
        });
    }

    let vehicle = entity.world.load().get_entity_by_id(entity.entity_id);
    let opened = player
        .open_handled_screen(
            &MinecartScreenFactory {
                vehicle: vehicle.as_ref().map(Arc::downgrade),
                inventory: inventory.clone(),
                title: entity.custom_name.load().as_ref().clone().unwrap_or(title),
                hopper,
            },
            None,
        )
        .is_some();
    // Registered once the screen is open, so that a cancelled open closes without an event.
    if opened
        && !hopper
        && let Some(vehicle) = vehicle
    {
        inventory
            .viewers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((player.entity_id(), vehicle));
    }
    opened
}

/// Vanilla `AbstractMinecartContainer.applyNaturalSlowdown`: fuller carts roll further.
pub(super) fn slowdown(
    entity: &Entity,
    inventory: &MinecartInventory,
    velocity: Vector3<f64>,
) -> Vector3<f64> {
    let mut keep = 0.98f32;
    if !inventory.has_loot_table() {
        keep += (15 - inventory.redstone_signal()) as f32 * 0.001;
    }
    if entity.is_in_water() {
        keep *= 0.95;
    }
    let keep = f64::from(keep);
    velocity.multiply(keep, 0.0, keep)
}

#[cfg(test)]
mod tests {
    use super::MinecartInventory;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::compound::NbtCompound;

    #[test]
    fn deferred_mineshaft_loot_is_preserved_until_unpacked() {
        let inventory = std::sync::Arc::new(MinecartInventory::new(27));
        let mut source = NbtCompound::new();
        source.put_string(
            "LootTable",
            "minecraft:chests/abandoned_mineshaft".to_string(),
        );
        source.put_long("LootTableSeed", 1234);
        inventory.read_nbt(&source);

        let mut deferred = NbtCompound::new();
        inventory.write_nbt(&mut deferred);
        assert_eq!(
            deferred.get_string("LootTable"),
            Some("minecraft:chests/abandoned_mineshaft")
        );
        assert_eq!(deferred.get_long("LootTableSeed"), Some(1234));
        assert!(deferred.get_list("Items").is_none());

        inventory.unpack_loot(&crate::world::loot::LootContextParameters::default());
        assert!(!inventory.is_empty());

        let mut unpacked = NbtCompound::new();
        inventory.write_nbt(&mut unpacked);
        assert!(unpacked.get_string("LootTable").is_none());
        assert!(unpacked.get_list("Items").is_some());
    }

    #[test]
    fn slot_outside_the_inventory_is_ignored() {
        let inventory = MinecartInventory::new(5);
        inventory.set_stack(5, ItemStack::new(1, &Item::STONE));

        assert!(inventory.get_stack(5).is_empty());
        assert!(inventory.remove_stack(5).is_empty());
        assert!(inventory.remove_stack_specific(5, 1).is_empty());
        assert!(!inventory.update_stack(5, &mut |_| true));
        assert!(inventory.is_empty());
    }

    #[test]
    fn hopper_insert_tops_up_then_fills_the_next_slot() {
        let inventory = MinecartInventory::new(5);
        inventory.set_stack(0, ItemStack::new(60, &Item::STONE));

        let rest = crate::block::entities::hopper::HopperBlockEntity::add_item(
            None,
            &inventory,
            ItemStack::new(10, &Item::STONE),
            None,
        );

        assert!(rest.is_empty());
        assert_eq!(inventory.get_stack(0).item_count, 64);
        assert_eq!(inventory.get_stack(1).item_count, 6);
    }

    #[test]
    fn chest_minecart_items_round_trip_through_nbt() {
        let inventory = MinecartInventory::new(27);
        inventory.set_stack(8, ItemStack::new(3, &Item::POWERED_RAIL));

        let mut nbt = NbtCompound::new();
        inventory.write_nbt(&mut nbt);

        let restored = MinecartInventory::new(27);
        restored.read_nbt(&nbt);
        let stack = restored.get_stack(8);
        assert_eq!(stack.get_item().id, Item::POWERED_RAIL.id);
        assert_eq!(stack.item_count, 3);
    }
}
