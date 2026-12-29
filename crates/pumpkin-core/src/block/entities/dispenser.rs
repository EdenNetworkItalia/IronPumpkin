use crate::block::entities::BlockEntity;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::{Clearable, Closed, Inventory};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use rand::{RngExt, rng};
use std::any::Any;
use std::array::from_fn;
use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct DispenserBlockEntity {
    pub position: BlockPos,
    pub items: RwLock<[ItemStack; Self::INVENTORY_SIZE]>,
    pub closed: Closed,
    pub dirty: AtomicBool,
    pub comparator_dirty: AtomicBool,
    pub metadata: super::ContainerMetadata,
}

impl BlockEntity for DispenserBlockEntity {
    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.metadata.loot.write_nbt(nbt, &self.items, true);
        self.metadata.write_nbt(nbt);
    }

    fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut dispenser = Self {
            position,
            closed: pumpkin_inventory::Closed::default(),
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            metadata: super::ContainerMetadata::from_nbt(nbt),
        };

        let unread = pumpkin_inventory::sync_read_items_from_nbt(
            nbt,
            dispenser
                .items
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        dispenser.metadata.unread_slots.set(unread);

        dispenser
    }

    fn set_world(&self, world: std::sync::Weak<crate::world::World>) {
        self.metadata.loot.set_world(world);
    }

    fn container_loot(&self) -> Option<&super::ContainerLoot> {
        Some(&self.metadata.loot)
    }

    fn unpack_loot(&self, access: super::LootAccess<'_>) {
        self.metadata
            .loot
            .unpack(self, &self.items, access, || self.mark_dirty());
    }

    fn move_content(self: Arc<Self>, to: &Arc<dyn BlockEntity>) {
        if let Some(to) = to.as_any().downcast_ref::<Self>() {
            self.metadata
                .loot
                .move_to(&self.items, &to.metadata.loot, &to.items);
            self.mark_dirty();
            to.mark_dirty();
        }
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        self.metadata.apply_item_components(stack);
        self.metadata.loot.apply_item_components(stack);
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::apply_container_items_to_slice(stack, &mut *items, &self.metadata.unread_slots);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_name_only(stack);
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.metadata.collect_item_components(stack);
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        super::collect_container_items_from_slice(&*items, stack);
        self.metadata.loot.collect_item_components(stack);
    }

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.metadata.get_lock()
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.metadata.get_custom_name()
    }

    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        Some(self)
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    fn clear_dirty(&self) {
        self.dirty.store(false, Ordering::Relaxed);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        Some(crate::block::entities::bedrock::build_container_actor(
            "Dispenser",
            self.position,
            None,
        ))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl DispenserBlockEntity {
    pub const INVENTORY_SIZE: usize = 9;
    pub const ID: &'static str = "minecraft:dispenser";

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            closed: pumpkin_inventory::Closed::default(),
            items: RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
            dirty: AtomicBool::new(false),
            comparator_dirty: AtomicBool::new(false),
            metadata: super::ContainerMetadata::default(),
        }
    }

    pub fn get_random_slot(&self) -> Option<(usize, ItemStack)> {
        self.unpack_loot(super::LootAccess::Slot);
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut non_empty = Vec::new();
        for (i, stack) in items.iter().enumerate() {
            if !stack.is_empty() {
                non_empty.push((i, stack.clone()));
            }
        }
        if non_empty.is_empty() {
            None
        } else {
            let selected = rng().random_range(0..non_empty.len());
            Some(non_empty[selected].clone())
        }
    }
}

impl Inventory for DispenserBlockEntity {
    fn size(&self) -> usize {
        Self::INVENTORY_SIZE
    }

    fn is_empty(&self) -> bool {
        self.unpack_loot(super::LootAccess::Slot);
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.iter().all(ItemStack::is_empty)
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.unpack_loot(super::LootAccess::Slot);
        let items = self
            .items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items[slot].clone()
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.unpack_loot(super::LootAccess::Slot);
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = std::mem::replace(&mut items[slot], ItemStack::EMPTY.clone());
        self.mark_dirty();
        removed
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.unpack_loot(super::LootAccess::Slot);
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let res = if !items[slot].is_empty() && amount > 0 {
            items[slot].split(amount)
        } else {
            ItemStack::EMPTY.clone()
        };
        self.mark_dirty();
        res
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.unpack_loot(super::LootAccess::Slot);
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items[slot] = stack;
        self.mark_dirty();
    }

    fn closed(&self) -> Option<&pumpkin_inventory::Closed> {
        Some(&self.closed)
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.unpack_loot(super::LootAccess::Slot);
        self.closed.update(&self.items, slot, update)
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.comparator_dirty.store(true, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Clearable for DispenserBlockEntity {
    fn clear(&self) {
        let mut items = self
            .items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        items.fill_with(|| ItemStack::EMPTY.clone());
        self.mark_dirty();
    }
}
