use crate::{block_entity::store_in_jukebox, guest};
use pumpkin_core::entity::player::Player;
use pumpkin_data::item_stack::ItemStack as Stack;
use pumpkin_inventory::{
    Clearable, Inventory as Storage, player::player_inventory::PlayerInventory as Slots,
};
use pumpkin_macros::api;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CSetContainerSlot, CSetCursorItem, CSetPlayerInventory},
};
use ref_cast::RefCast;
use std::sync::Arc;
use tokio::sync::Mutex;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;
#[api(import = "common")]
pub type Hand = crate::event_types::Hand;

#[derive(Clone)]
pub enum InventoryProvider {
    Generic(Arc<dyn Storage>),
    /// The inventory of a jukebox: its changes fire game events, which wait in the deferred queue.
    Jukebox(Arc<dyn Storage>),
    PlayerMain(Arc<Player>),
    PlayerEnderChest(Arc<Player>),
}

/// Common inventory resource used across GUIs, player inventories, and containers.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Inventory(pub InventoryProvider);

impl<'a> From<&'a InventoryProvider> for &'a Inventory {
    fn from(provider: &'a InventoryProvider) -> Self {
        Inventory::ref_cast(provider)
    }
}

fn snapshot(stack: Stack) -> Option<ItemStack> {
    (!stack.is_empty()).then(|| Arc::new(Mutex::new(stack)))
}

pub(crate) fn remove_stack(inventory: &dyn Storage, slot: usize) -> Option<ItemStack> {
    let stack = snapshot(inventory.remove_stack(slot))?;
    // Shelves follow vanilla removeItemNoUpdate and leave this to the caller.
    inventory.mark_dirty();
    Some(stack)
}

/// Copies a stack inside a blocking call.
fn copy_stack(item: ItemStack) -> Stack {
    Arc::try_unwrap(item).map_or_else(|item| item.blocking_lock().clone(), Mutex::into_inner)
}

fn copy_optional(item: Option<ItemStack>) -> Stack {
    item.map_or_else(|| Stack::EMPTY.clone(), copy_stack)
}

/// Empties the 36 main slots of `player`, without the sync of the open container.
fn clear_main_slots(player: &Player) {
    for slot in 0..Slots::MAIN_SIZE {
        player.inventory().set_stack(slot, Stack::EMPTY.clone());
        player.try_send_slot_set_packet(&CSetPlayerInventory::new(
            (slot as i32).into(),
            &ItemStackSerializer::from(Stack::EMPTY.clone()),
        ));
    }
}

/// Puts `stack` into the inventory of `player`: the selected slot, the off hand and the storage
/// slots merge first, then empty storage slots take the rest. Returns what did not fit.
fn give_to_player(player: &Player, mut stack: Stack) -> Stack {
    let inv = player.inventory();
    let max_per_slot = stack
        .get_max_stack_size()
        .min(inv.get_max_count_per_stack());
    let merges = max_per_slot > 1 && stack.get_damage() == 0;
    let mut fill = |slot: usize, wants_empty: bool| {
        let mut shown = None;
        inv.update_stack(slot, &mut |held| {
            let changed = pour(&mut stack, held, max_per_slot, wants_empty);
            if changed {
                shown = Some(held.clone());
            }
            changed
        });
        if let Some(shown) = shown {
            player.sync_hand_slot(slot, shown);
        }
    };
    if merges {
        let selected = inv.get_selected_slot() as usize;
        for slot in [selected, Slots::OFF_HAND_SLOT]
            .into_iter()
            .chain(0..Slots::MAIN_SIZE)
        {
            fill(slot, false);
        }
    }
    for slot in 0..Slots::MAIN_SIZE {
        fill(slot, true);
    }
    stack
}

/// Moves items from `from` into `held`, the stack of a slot, up to `max_per_slot`. It fills an
/// empty slot if `wants_empty`, else it merges into equal items. Returns whether it moved any.
fn pour(from: &mut Stack, held: &mut Stack, max_per_slot: u8, wants_empty: bool) -> bool {
    if from.is_empty() || held.is_empty() != wants_empty {
        return false;
    }
    if wants_empty {
        let transfer = from.item_count.min(max_per_slot);
        if transfer == 0 {
            return false;
        }
        *held = from.split(transfer);
        return true;
    }
    let transfer = from
        .item_count
        .min(max_per_slot.saturating_sub(held.item_count));
    if transfer == 0 || !held.are_items_and_components_equal(from) {
        return false;
    }
    held.increment(transfer);
    from.decrement(transfer);
    true
}

async fn unpack(item: Option<ItemStack>) -> Stack {
    match item {
        Some(item) => item.lock().await.clone(),
        None => Stack::EMPTY.clone(),
    }
}

fn item_id_matches(registry_key: &str, item_id: &str) -> bool {
    let normalized = item_id.strip_prefix("minecraft:").unwrap_or(item_id);
    registry_key == normalized || registry_key.strip_prefix("minecraft:") == Some(normalized)
}

impl Inventory {
    fn size(&self) -> usize {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => inv.size(),
            InventoryProvider::PlayerMain(_) => 36,
            InventoryProvider::PlayerEnderChest(_) => 27,
        }
    }

    fn get_slot(&self, slot: usize) -> Stack {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => {
                inv.get_stack(slot)
            }
            InventoryProvider::PlayerMain(player) => {
                if slot < 36 {
                    player.inventory().get_stack(slot)
                } else {
                    Stack::EMPTY.clone()
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot < 27 {
                    player.ender_chest_inventory().get_stack(slot)
                } else {
                    Stack::EMPTY.clone()
                }
            }
        }
    }

    fn set_slot(&self, slot: usize, stack: Stack) {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => {
                inv.set_stack(slot, stack);
            }
            InventoryProvider::PlayerMain(player) => {
                if slot < 36 {
                    player.inventory().set_stack(slot, stack.clone());
                    player.sync_hand_slot(slot, stack);
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot < 27 {
                    player.ender_chest_inventory().set_stack(slot, stack);
                }
            }
        }
    }

    /// Runs `update` on the stack that the slot holds, in one step: a click, a hopper or another
    /// plugin can change the slot at the same time.
    fn update_slot(&self, slot: usize, update: &mut dyn FnMut(&mut Stack) -> bool) {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => {
                if inv.update_stack(slot, update) {
                    inv.mark_dirty();
                }
            }
            InventoryProvider::PlayerMain(player) => {
                if slot >= Slots::MAIN_SIZE {
                    return;
                }
                let mut shown = None;
                player.inventory().update_stack(slot, &mut |held| {
                    let changed = update(held);
                    if changed {
                        shown = Some(held.clone());
                    }
                    changed
                });
                if let Some(shown) = shown {
                    player.sync_hand_slot(slot, shown);
                }
            }
            InventoryProvider::PlayerEnderChest(player) => {
                player.ender_chest_inventory().update_stack(slot, update);
            }
        }
    }

    /// Sets a slot for an import that returns nothing.
    fn put(&self, slot: usize, stack: Stack) {
        if let InventoryProvider::Jukebox(inv) = &self.0 {
            store_in_jukebox(inv, stack);
        } else {
            self.set_slot(slot, stack);
        }
    }

    fn insert(&self, mut stack: Stack) -> Option<Stack> {
        if stack.is_empty() {
            return None;
        }
        let max_per_slot = stack.get_max_stack_size().min(self.get_max_stack_size());
        let merges = max_per_slot > 1 && stack.get_damage() == 0;
        for wants_empty in [false, true] {
            if !wants_empty && !merges {
                continue;
            }
            for slot in 0..self.size() {
                if stack.is_empty() {
                    return None;
                }
                self.update_slot(slot, &mut |held| {
                    pour(&mut stack, held, max_per_slot, wants_empty)
                });
            }
        }
        (!stack.is_empty()).then_some(stack)
    }

    /// Removes up to `amount` items for which `matches` holds from `slots`. Returns what is left
    /// of `amount`.
    fn remove(
        &self,
        slots: impl Iterator<Item = usize>,
        mut amount: u32,
        matches: impl Fn(&Stack) -> bool,
    ) -> u32 {
        for slot in slots {
            if amount == 0 {
                break;
            }
            self.update_slot(slot, &mut |held| {
                if held.is_empty() || !matches(held) {
                    return false;
                }
                let take = u32::from(held.item_count).min(amount);
                amount -= take;
                held.decrement(take as u8);
                if held.is_empty() {
                    *held = Stack::EMPTY.clone();
                }
                true
            });
        }
        amount
    }

    /// Removes up to the count of `target`, last slot first. Returns what is left of it.
    fn remove_target(&self, mut target: Stack) -> Option<Stack> {
        if target.is_empty() {
            return None;
        }
        let count = u32::from(target.item_count);
        let left = self.remove((0..self.size()).rev(), count, |held| {
            held.are_items_and_components_equal(&target)
        });
        target.decrement((count - left) as u8);
        (!target.is_empty()).then_some(target)
    }
}

#[api(resource, mapped)]
impl Inventory {
    /// Returns the number of slots in this inventory.
    #[must_use]
    pub fn get_size(&self) -> u32 {
        self.size() as u32
    }

    /// Returns true if all slots in this inventory are empty. A packed container rolls its loot
    /// table here and in each function that reads or changes its slots, and no Wasm handler gets
    /// that roll.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => inv.is_empty(),
            InventoryProvider::PlayerMain(player) => {
                let inv = player.inventory();
                (0..36).all(|slot| inv.get_stack(slot).is_empty())
            }
            InventoryProvider::PlayerEnderChest(player) => {
                let ec = player.ender_chest_inventory();
                (0..27).all(|slot| ec.get_stack(slot).is_empty())
            }
        }
    }

    /// Returns the item in the specified slot index, or none if empty.
    #[must_use]
    pub fn get_item(&self, slot: u32) -> Option<ItemStack> {
        snapshot(self.get_slot(slot as usize))
    }

    /// Sets the item in the specified slot index at once. For the inventory of a jukebox, the
    /// events follow after the guest call returns, as for `set-stack` of its container.
    #[api(blocking)]
    pub fn set_item(&self, slot: u32, item: Option<ItemStack>) {
        self.put(slot as usize, copy_optional(item));
    }

    /// Removes and returns the item in the specified slot index, in one step: no hopper and no
    /// player takes it too. Outside an event handler or a command, take an item with this
    /// function: an item from `get-item` can be old when the plugin writes it back.
    #[api(blocking)]
    #[must_use]
    pub fn remove_item(&self, slot: u32) -> Option<ItemStack> {
        let slot = slot as usize;
        let old_stack = match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => {
                return remove_stack(inv.as_ref(), slot);
            }
            InventoryProvider::PlayerMain(player) => {
                if slot >= Slots::MAIN_SIZE {
                    return None;
                }
                let removed = player.inventory().remove_stack(slot);
                player.sync_hand_slot(slot, Stack::EMPTY.clone());
                removed
            }
            InventoryProvider::PlayerEnderChest(player) => {
                if slot >= 27 {
                    return None;
                }
                player.ender_chest_inventory().remove_stack(slot)
            }
        };
        snapshot(old_stack)
    }

    /// Clears all items from this inventory at once. For the inventory of a jukebox, the events
    /// follow as for `set-item`.
    #[api(blocking)]
    pub fn clear(&self) {
        match &self.0 {
            InventoryProvider::Generic(inv) => {
                inv.clear();
                inv.mark_dirty();
            }
            InventoryProvider::Jukebox(inv) => {
                store_in_jukebox(inv, Stack::EMPTY.clone());
            }
            InventoryProvider::PlayerMain(player) => {
                clear_main_slots(player);
                player.sync_inventory_to_client();
            }
            InventoryProvider::PlayerEnderChest(player) => {
                player.ender_chest_inventory().clear();
            }
        }
    }

    /// Returns all items in this inventory as a list of slots.
    #[must_use]
    pub fn get_all_items(&self) -> Vec<Option<ItemStack>> {
        let size = self.size();
        let mut items = Vec::with_capacity(size);
        for slot in 0..size {
            items.push(snapshot(self.get_slot(slot)));
        }
        items
    }

    /// Sets all items in this inventory from a list.
    #[api(blocking)]
    pub fn set_all_items(&self, items: Vec<Option<ItemStack>>) {
        for (slot, item) in items.into_iter().take(self.size()).enumerate() {
            self.put(slot, copy_optional(item));
        }
    }

    /// Returns all storage items in this inventory (excluding armor/offhand for player inventories).
    #[must_use]
    pub fn get_storage_contents(&self) -> Vec<Option<ItemStack>> {
        self.get_all_items()
    }

    /// Sets the storage items in this inventory from a list.
    #[api(blocking)]
    pub fn set_storage_contents(&self, items: Vec<Option<ItemStack>>) {
        self.set_all_items(items);
    }

    /// Counts the total number of items with the given ID in this inventory.
    #[must_use]
    pub fn count_item(&self, item_id: &str) -> u32 {
        let mut total = 0u32;
        let is_matching =
            |key: &str| key == item_id || key.strip_prefix("minecraft:") == Some(item_id);
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && is_matching(s.item.registry_key) {
                total += u32::from(s.item_count);
            }
        }
        total
    }

    /// Checks if the inventory contains at least one item with the given ID.
    #[must_use]
    pub fn contains_item(&self, item_id: &str) -> bool {
        self.count_item(item_id) > 0
    }

    /// Returns the maximum stack size allowed by this inventory.
    #[must_use]
    pub fn get_max_stack_size(&self) -> u8 {
        match &self.0 {
            InventoryProvider::Generic(inv) | InventoryProvider::Jukebox(inv) => {
                inv.get_max_count_per_stack()
            }
            InventoryProvider::PlayerMain(player) => player.inventory().get_max_count_per_stack(),
            InventoryProvider::PlayerEnderChest(player) => {
                player.ender_chest_inventory().get_max_count_per_stack()
            }
        }
    }

    /// Inserts an item stack into the inventory, merging into existing partial matching stacks
    /// first and then filling empty slots. Returns any leftover item stack that could not fit.
    #[api(blocking)]
    #[must_use]
    pub fn add_item(&self, item: ItemStack) -> Option<ItemStack> {
        self.insert(copy_stack(item)).and_then(snapshot)
    }

    /// Inserts multiple item stacks into the inventory and returns any leftover stacks that could not fit.
    #[api(blocking)]
    #[must_use]
    pub fn add_items(&self, items: Vec<ItemStack>) -> Vec<ItemStack> {
        items
            .into_iter()
            .filter_map(|item| self.add_item(item))
            .collect()
    }

    /// Removes matching items from this inventory up to the stack count of the given item stack.
    /// Returns any leftover item stack that could not be removed (or none if all were removed).
    #[api(blocking)]
    #[must_use]
    pub fn remove_item_stack(&self, item: ItemStack) -> Option<ItemStack> {
        self.remove_target(copy_stack(item)).and_then(snapshot)
    }

    /// Removes matching items from this inventory for multiple item stacks.
    /// Returns any leftover item stacks that could not be removed.
    #[api(blocking)]
    #[must_use]
    pub fn remove_item_stacks(&self, items: Vec<ItemStack>) -> Vec<ItemStack> {
        items
            .into_iter()
            .filter_map(|item| self.remove_item_stack(item))
            .collect()
    }

    /// Removes up to `item.get-count()` items matching the given item stack (including components)
    /// across all slots. Returns the number of items that could not be removed (0 if all were removed).
    #[api(blocking)]
    #[must_use]
    pub fn remove_matching(&self, item: ItemStack) -> u32 {
        let target = copy_stack(item);
        self.remove(0..self.size(), u32::from(target.item_count), |held| {
            held.are_items_and_components_equal(&target)
        })
    }

    /// Removes up to `amount` items matching the given item ID across all slots.
    /// Returns the number of items that could not be removed (0 if all were removed).
    #[api(blocking)]
    #[must_use]
    pub fn remove_by_id(&self, item_id: &str, amount: u32) -> u32 {
        self.remove(0..self.size(), amount, |held| {
            item_id_matches(held.item.registry_key, item_id)
        })
    }

    /// Removes all items matching the given item ID from this inventory and returns the total count removed.
    #[api(blocking)]
    #[must_use]
    pub fn remove_all_by_id(&self, item_id: &str) -> u32 {
        u32::MAX
            - self.remove(0..self.size(), u32::MAX, |held| {
                item_id_matches(held.item.registry_key, item_id)
            })
    }

    /// Returns the index of the first empty slot in this inventory, if any.
    #[must_use]
    pub fn first_empty(&self) -> Option<u32> {
        for slot in 0..self.size() {
            if self.get_slot(slot).is_empty() {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the index of the first slot containing an item with the given ID, if any.
    #[must_use]
    pub fn first_by_id(&self, item_id: &str) -> Option<u32> {
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && item_id_matches(s.item.registry_key, item_id) {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the index of the first slot containing an item matching the given item stack
    /// (and optionally having at least the same stack count).
    pub async fn first_matching(&self, item: ItemStack, check_amount: bool) -> Option<u32> {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return None;
        }
        for slot in 0..self.size() {
            let existing = self.get_slot(slot);
            if !existing.is_empty()
                && existing.are_items_and_components_equal(&target)
                && (!check_amount || existing.item_count >= target.item_count)
            {
                return Some(slot as u32);
            }
        }
        None
    }

    /// Returns the indices of all slots containing an item with the given ID.
    #[must_use]
    pub fn all_slots_by_id(&self, item_id: &str) -> Vec<u32> {
        let mut slots = Vec::new();
        for slot in 0..self.size() {
            let s = self.get_slot(slot);
            if !s.is_empty() && item_id_matches(s.item.registry_key, item_id) {
                slots.push(slot as u32);
            }
        }
        slots
    }

    /// Checks if the inventory contains at least `amount` items matching the given item stack (including components).
    pub async fn contains_at_least(&self, item: ItemStack, amount: u32) -> bool {
        amount == 0 || self.count_matching(item).await >= amount
    }

    /// Counts the total number of items matching the given item stack (including components) in this inventory.
    pub async fn count_matching(&self, item: ItemStack) -> u32 {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return 0;
        }
        let mut total = 0u32;
        for slot in 0..self.size() {
            let existing = self.get_slot(slot);
            if !existing.is_empty() && existing.are_items_and_components_equal(&target) {
                total += u32::from(existing.item_count);
            }
        }
        total
    }

    /// Checks if the entire given item stack can fit into this inventory.
    pub async fn has_space_for(&self, item: ItemStack) -> bool {
        let target = item.lock().await.clone();
        if target.is_empty() {
            return true;
        }
        let size = self.size();
        let max_per_slot = target.get_max_stack_size().min(self.get_max_stack_size());
        let mut remaining = u32::from(target.item_count);

        for slot in 0..size {
            if remaining == 0 {
                return true;
            }
            let existing = self.get_slot(slot);
            if existing.is_empty() {
                remaining = remaining.saturating_sub(u32::from(max_per_slot));
            } else if max_per_slot > 1
                && target.get_damage() == 0
                && existing.item_count < max_per_slot
                && existing.are_items_and_components_equal(&target)
            {
                remaining = remaining.saturating_sub(u32::from(max_per_slot - existing.item_count));
            }
        }

        remaining == 0
    }
}

/// Specialized player inventory handle providing access to main inventory, armor, offhand, and hotbar.
#[repr(transparent)]
#[derive(RefCast)]
pub struct PlayerInventory(pub Arc<Player>);

impl<'a> From<&'a Arc<Player>> for &'a PlayerInventory {
    fn from(player: &'a Arc<Player>) -> Self {
        PlayerInventory::ref_cast(player)
    }
}

// Inventory indices and client container slots run in opposite directions for armor.
const BOOTS: (usize, i16) = (36, 8);
const LEGGINGS: (usize, i16) = (37, 7);
const CHESTPLATE: (usize, i16) = (38, 6);
const HELMET: (usize, i16) = (39, 5);
const OFF_HAND: (usize, i16) = (40, 45);

impl PlayerInventory {
    fn update_cursor_stack(&self, stack: &Stack) {
        let screen_handler_arc = self
            .0
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let mut handler = screen_handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *handler
            .get_behaviour_mut()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = stack.clone();
    }

    async fn set_equipment(&self, (index, slot): (usize, i16), item: Option<ItemStack>) {
        let stack = unpack(item).await;
        self.0.inventory().set_slot(index, stack.clone());
        let stack_serializer = ItemStackSerializer::from(stack);
        let packet = CSetContainerSlot::new(0, 0, slot, &stack_serializer);
        self.0.send_client_packet(&packet).await;
    }
}

#[api(resource, mapped)]
impl PlayerInventory {
    /// Returns the generic 36-slot inventory handle (hotbar + main storage).
    #[must_use]
    pub fn as_inventory(&self) -> Inventory {
        Inventory(InventoryProvider::PlayerMain(self.0.clone()))
    }

    /// Gives an item stack to the player using vanilla insertion priority (selected hotbar slot,
    /// offhand if matching, then main inventory), syncing updated slots to the client.
    /// If `drop-leftover` is true, any leftover items that do not fit are dropped into the world
    /// at the player's position and `none` is returned; otherwise the leftover stack is returned.
    #[api(blocking)]
    #[must_use]
    pub fn give_item(&self, item: ItemStack, drop_leftover: bool) -> Option<ItemStack> {
        let stack = copy_stack(item);
        if stack.is_empty() {
            return None;
        }
        let leftover = give_to_player(&self.0, stack);
        if drop_leftover && !leftover.is_empty() {
            self.0.drop_item(leftover);
            return None;
        }
        snapshot(leftover)
    }

    /// Returns the item currently held on the player's screen cursor, if any.
    #[must_use]
    pub fn get_cursor_item(&self) -> Option<ItemStack> {
        let screen_handler_arc = self
            .0
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let handler = screen_handler_arc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cursor = handler
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        drop(handler);
        snapshot(cursor)
    }

    /// Sets the item held on the player's screen cursor and syncs it to the client.
    pub async fn set_cursor_item(&self, item: Option<ItemStack>) {
        let stack = unpack(item).await;
        self.update_cursor_stack(&stack);
        let serializer = ItemStackSerializer::from(stack);
        let packet = CSetCursorItem::new(&serializer);
        self.0.send_client_packet(&packet).await;
    }

    /// Synchronizes the full player inventory and open container slots to the client.
    pub fn sync(&self) {
        self.0.sync_inventory_to_client();
    }

    /// Returns the 36 main storage slots of the player inventory.
    #[must_use]
    pub fn get_storage_contents(&self) -> Vec<Option<ItemStack>> {
        let inv = self.0.inventory();
        let mut items = Vec::with_capacity(36);
        for slot in 0..36 {
            items.push(snapshot(inv.get_stack(slot)));
        }
        items
    }

    /// Sets the 36 main storage slots of the player inventory.
    #[api(blocking)]
    pub fn set_storage_contents(&self, items: Vec<Option<ItemStack>>) {
        for (slot, item) in items.into_iter().take(36).enumerate() {
            let stack = copy_optional(item);
            self.0.inventory().set_stack(slot, stack.clone());
            self.0.sync_hand_slot(slot, stack);
        }
    }

    /// Returns the armor contents as a list: [boots, leggings, chestplate, helmet].
    #[must_use]
    pub fn get_armor_contents(&self) -> Vec<Option<ItemStack>> {
        let inv = self.0.inventory();
        [BOOTS.0, LEGGINGS.0, CHESTPLATE.0, HELMET.0]
            .into_iter()
            .map(|slot| snapshot(inv.get_stack(slot)))
            .collect()
    }

    /// Sets the armor contents from a list: [boots, leggings, chestplate, helmet].
    pub async fn set_armor_contents(&self, items: Vec<Option<ItemStack>>) {
        let mut iter = items.into_iter();
        let boots = iter.next().flatten();
        let leggings = iter.next().flatten();
        let chestplate = iter.next().flatten();
        let helmet = iter.next().flatten();
        self.set_boots(boots).await;
        self.set_leggings(leggings).await;
        self.set_chestplate(chestplate).await;
        self.set_helmet(helmet).await;
    }

    /// Returns the item currently held in the specified hand.
    #[must_use]
    pub fn get_item_in_hand(&self, hand: Hand) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_stack_in_hand(hand))
    }

    /// Sets the item in the specified hand.
    #[api(blocking)]
    pub fn set_item_in_hand(&self, hand: Hand, item: Option<ItemStack>) {
        let stack = copy_optional(item);
        let slot = match hand {
            Hand::Right => self.0.inventory().get_selected_slot() as usize,
            Hand::Left => Slots::OFF_HAND_SLOT,
        };
        self.0.inventory().set_stack(slot, stack.clone());
        self.0.sync_hand_slot(slot, stack);
    }

    /// Returns the item currently held in the player's main hand.
    #[must_use]
    pub fn get_main_hand(&self) -> Option<ItemStack> {
        self.get_item_in_hand(Hand::Right)
    }

    /// Sets the item currently held in the player's main hand.
    #[api(blocking)]
    pub fn set_main_hand(&self, item: Option<ItemStack>) {
        self.set_item_in_hand(Hand::Right, item);
    }

    /// Returns the currently selected hotbar slot index (0-8).
    #[must_use]
    pub fn get_selected_slot(&self) -> u8 {
        self.0.inventory().get_selected_slot()
    }

    /// Sets the currently selected hotbar slot index (0-8).
    pub fn set_selected_slot(&self, slot: u8) {
        if slot < 9 {
            self.0.inventory().set_selected_slot(slot);
        }
    }

    /// Armor slot accessors
    #[must_use]
    pub fn get_helmet(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(HELMET.0))
    }

    pub async fn set_helmet(&self, item: Option<ItemStack>) {
        self.set_equipment(HELMET, item).await;
    }

    #[must_use]
    pub fn get_chestplate(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(CHESTPLATE.0))
    }

    pub async fn set_chestplate(&self, item: Option<ItemStack>) {
        self.set_equipment(CHESTPLATE, item).await;
    }

    #[must_use]
    pub fn get_leggings(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(LEGGINGS.0))
    }

    pub async fn set_leggings(&self, item: Option<ItemStack>) {
        self.set_equipment(LEGGINGS, item).await;
    }

    #[must_use]
    pub fn get_boots(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(BOOTS.0))
    }

    pub async fn set_boots(&self, item: Option<ItemStack>) {
        self.set_equipment(BOOTS, item).await;
    }

    #[must_use]
    pub fn get_off_hand(&self) -> Option<ItemStack> {
        snapshot(self.0.inventory().get_slot(OFF_HAND.0))
    }

    pub async fn set_off_hand(&self, item: Option<ItemStack>) {
        self.set_equipment(OFF_HAND, item).await;
    }

    /// Clears all armor slots.
    pub async fn clear_armor(&self) {
        self.set_helmet(None).await;
        self.set_chestplate(None).await;
        self.set_leggings(None).await;
        self.set_boots(None).await;
    }

    /// Clears the 36 main inventory slots.
    #[api(blocking)]
    pub fn clear_main(&self) {
        self.as_inventory().clear();
    }

    /// Clears all slots (main inventory, armor, offhand).
    pub async fn clear_all(&self) {
        clear_main_slots(&self.0);
        self.clear_armor().await;
        self.set_off_hand(None).await;
        // The sync reads item stacks through the item hooks, which fire events.
        let player = Arc::clone(&self.0);
        guest::defer("player-inventory clear-all", move || {
            player.sync_inventory_to_client();
        });
    }
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod tests;
