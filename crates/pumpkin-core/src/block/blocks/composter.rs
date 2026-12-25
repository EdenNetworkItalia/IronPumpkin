use std::{
    any::Any,
    cell::RefCell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    block::{
        BlockBehaviour, GetComparatorOutputArgs, NormalUseArgs, OnScheduledTickArgs,
        PathComputationType, PlacedArgs, UseWithItemArgs, registry::BlockActionResult,
    },
    entity::{Entity, EntityBase, item::ItemEntity},
    world::{World, game_event::GameEventContext},
};
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId,
    block_properties::ComposterLikeProperties,
    data_component_impl::CompostableImpl,
    entity::EntityType,
    game_event::GameEvent,
    item::Item,
    item_stack::ItemStack,
    sound::{Sound, SoundCategory},
    world::WorldEvent,
};
use pumpkin_inventory::{Clearable, Inventory, screen_handler::InventoryPlayer};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::{tick::TickPriority, world::BlockFlags};
use rand::RngExt;

#[pumpkin_block("minecraft:composter")]
pub struct ComposterBlock;

impl BlockBehaviour for ComposterBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        if ComposterLikeProperties::from_state_id(args.state_id).level == 7 {
            args.world
                .schedule_block_tick(args.block, *args.position, 20, TickPriority::Normal);
        }
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let props = ComposterLikeProperties::from_state_id(state_id);
        if props.level == 8 {
            let player: &dyn EntityBase = args.player.as_ref();
            Self::extract_produce(Some(player), state_id, args.world, args.position);
            return BlockActionResult::Success;
        }

        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let level = ComposterLikeProperties::from_state_id(state_id).level;

        let item_stack = &mut *args.item_stack;
        if item_stack.get_data_component::<CompostableImpl>().is_some() && level < 8 {
            if level < 7 {
                let before = item_stack.clone();
                let player: &dyn EntityBase = args.player.as_ref();
                let new_state_id = Self::insert_item(
                    Some(player),
                    state_id,
                    args.world,
                    item_stack,
                    args.position,
                );
                if item_stack.item_count == before.item_count {
                    return BlockActionResult::Consume;
                }
                if args.player.has_infinite_materials() {
                    *item_stack = before.clone();
                }
                args.world.sync_world_event(
                    WorldEvent::ComposterFill,
                    *args.position,
                    i32::from(new_state_id != state_id),
                );
                args.player.increment_stat(
                    pumpkin_data::statistic::StatisticCategory::Used,
                    i32::from(before.item.id),
                    1,
                );
            }
            return BlockActionResult::Success;
        }

        BlockActionResult::PassToDefaultBlockAction
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let props = ComposterLikeProperties::from_state_id(state_id);
        let level = props.level;
        if level == 7 {
            self.update_level_composter(args.world, args.position, state_id, args.block, level + 1);
            args.world.play_sound_fine(
                Sound::BlockComposterReady,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
                1.0,
                1.0,
            );
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let props = ComposterLikeProperties::from_state_id(args.state.id);
        Some(props.level)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

impl ComposterBlock {
    pub fn insert_item(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        stack: &mut ItemStack,
        pos: &BlockPos,
    ) -> BlockStateId {
        let level = ComposterLikeProperties::from_state_id(state_id).level;
        let Some(chance) = stack
            .get_data_component::<CompostableImpl>()
            .map(|compostable| compostable.chance)
        else {
            return state_id;
        };
        if level >= 7 {
            return state_id;
        }

        let level = level + u8::from(level == 0 || rand::rng().random_bool(f64::from(chance)));
        let changed = Self::change_level(source, world, pos, state_id, level, || true);
        if changed.is_some() {
            stack.decrement(1);
        }
        changed.unwrap_or(state_id)
    }

    /// Changes the level of a composter that still has the state `state_id`, and moves its item
    /// with `move_item` in the same step: the level stays when that returns `false`. `None` when
    /// nothing changed.
    fn change_level(
        source: Option<&dyn EntityBase>,
        world: &Arc<World>,
        location: &BlockPos,
        state_id: BlockStateId,
        level: u8,
        move_item: impl Fn() -> bool,
    ) -> Option<BlockStateId> {
        let block = Block::from_state_id(state_id);
        let mut props = ComposterLikeProperties::from_state_id(state_id);
        let old_level = props.level;
        props.level = level;
        let new_state_id = props.to_state_id(block);
        if world
            .set_block_state_if(location, new_state_id, BlockFlags::NOTIFY_ALL, |id| {
                id == state_id && move_item()
            })
            .is_none()
        {
            if let Some(player) = source.and_then(|source| source.get_player()) {
                player.sync_refused_use(world, *location);
            }
            return None;
        }
        if level == old_level {
            return Some(new_state_id);
        }
        world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            location.to_centered_f64(),
            &GameEventContext::of_entity_state(source, new_state_id),
        );
        if level == 7 {
            world.schedule_block_tick(block, *location, 20, TickPriority::Normal);
        }
        Some(new_state_id)
    }

    pub fn extract_produce(
        source: Option<&dyn EntityBase>,
        state_id: BlockStateId,
        world: &Arc<World>,
        location: &BlockPos,
    ) -> BlockStateId {
        let Some(empty_state_id) =
            Self::change_level(source, world, location, state_id, 0, || true)
        else {
            return state_id;
        };
        let item_position = {
            let mut rng = rand::rng();
            location.to_centered_f64().add_raw(
                rng.random_range(-0.35..=0.35),
                rng.random_range(-0.35..=0.35) + 0.51,
                rng.random_range(-0.35..=0.35),
            )
        };

        let item_entity = ItemEntity::new(
            Entity::new(world.clone(), item_position, &EntityType::ITEM),
            ItemStack::new(1, &Item::BONE_MEAL),
        );

        world.spawn_entity(Arc::new(item_entity));
        world.play_sound_fine(
            Sound::BlockComposterEmpty,
            SoundCategory::Blocks,
            &location.to_centered_f64(),
            1.0,
            1.0,
        );
        empty_state_id
    }

    pub fn update_level_composter(
        &self,
        world: &Arc<World>,
        location: &BlockPos,
        state_id: BlockStateId,
        block: &Block,
        level: u8,
    ) {
        // Vanilla `ComposterBlock.tick` changes the state and emits no game event.
        let mut props = ComposterLikeProperties::from_state_id(state_id);
        props.level = level;
        world.set_block_state(location, props.to_state_id(block), BlockFlags::NOTIFY_ALL);
    }

    #[must_use]
    pub fn get_container(
        state_id: BlockStateId,
        world: &Arc<World>,
        pos: &BlockPos,
    ) -> Arc<dyn Inventory> {
        let level = ComposterLikeProperties::from_state_id(state_id).level;
        if level == 8 {
            Arc::new(ComposterOutputContainer {
                state_id,
                world: world.clone(),
                pos: *pos,
                stack: Mutex::new(ItemStack::new(1, &Item::BONE_MEAL)),
                changed: AtomicBool::new(false),
            })
        } else if level < 7 {
            Arc::new(ComposterInputContainer {
                state_id,
                world: world.clone(),
                pos: *pos,
                stack: Mutex::new(ItemStack::EMPTY.clone()),
                changed: AtomicBool::new(false),
            })
        } else {
            Arc::new(ComposterEmptyContainer)
        }
    }
}

struct ComposterEmptyContainer;

impl Clearable for ComposterEmptyContainer {
    fn clear(&self) {}
}

impl Inventory for ComposterEmptyContainer {
    fn size(&self) -> usize {
        0
    }

    fn is_empty(&self) -> bool {
        true
    }

    fn get_stack(&self, _slot: usize) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn remove_stack(&self, _slot: usize) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn remove_stack_specific(&self, _slot: usize, _amount: u8) -> ItemStack {
        ItemStack::EMPTY.clone()
    }

    fn set_stack(&self, _slot: usize, _stack: ItemStack) {}

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, _direction: BlockDirection) -> &'static [usize] {
        &[]
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        false
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct ComposterInputContainer {
    state_id: BlockStateId,
    world: Arc<World>,
    pos: BlockPos,
    stack: Mutex<ItemStack>,
    changed: AtomicBool,
}

impl Clearable for ComposterInputContainer {
    fn clear(&self) {
        *self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
    }
}

impl Inventory for ComposterInputContainer {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        if slot != 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut guard = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut *guard, ItemStack::EMPTY.clone())
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut guard = self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            guard.split(amount)
        }
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if slot == 0 {
            *self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, direction: BlockDirection) -> &'static [usize] {
        if direction == BlockDirection::Up {
            &[0]
        } else {
            &[]
        }
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        stack: &ItemStack,
        direction: Option<BlockDirection>,
    ) -> bool {
        !self.changed.load(Ordering::Relaxed)
            && direction == Some(BlockDirection::Up)
            && stack.get_data_component::<CompostableImpl>().is_some()
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        false
    }

    fn mark_dirty(&self) {
        let mut contents = {
            let mut guard = self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_empty() {
                return;
            }
            std::mem::replace(&mut *guard, ItemStack::EMPTY.clone())
        };
        if contents.get_data_component::<CompostableImpl>().is_some() {
            self.changed.store(true, Ordering::Relaxed);
            let new_state_id = ComposterBlock::insert_item(
                None,
                self.state_id,
                &self.world,
                &mut contents,
                &self.pos,
            );
            // The composter changed since the hopper chose it: the item stays in the world.
            if !contents.is_empty() {
                self.world.drop_stack(&self.pos.up(), contents);
                return;
            }
            self.world.sync_world_event(
                WorldEvent::ComposterFill,
                self.pos,
                i32::from(new_state_id != self.state_id),
            );
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct ComposterOutputContainer {
    state_id: BlockStateId,
    world: Arc<World>,
    pos: BlockPos,
    stack: Mutex<ItemStack>,
    changed: AtomicBool,
}

impl Clearable for ComposterOutputContainer {
    fn clear(&self) {
        *self
            .stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = ItemStack::EMPTY.clone();
    }
}

impl Inventory for ComposterOutputContainer {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        self.stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        if slot == 0 {
            self.stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        if slot != 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut removed = ItemStack::EMPTY.clone();
        self.update_stack(slot, &mut |stack| {
            removed = std::mem::replace(stack, ItemStack::EMPTY.clone());
            true
        });
        removed
    }

    /// The bone meal leaves in the same step that empties the composter: of two takers one gets it.
    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot != 0 {
            return false;
        }
        let update = RefCell::new(update);
        let run = || {
            let mut stack = self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (update.borrow_mut())(&mut stack)
        };
        if self.changed.load(Ordering::Relaxed) {
            return run();
        }
        let taken =
            ComposterBlock::change_level(None, &self.world, &self.pos, self.state_id, 0, run)
                .is_some();
        if taken {
            self.changed.store(true, Ordering::Relaxed);
        }
        taken
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        if slot != 0 || amount == 0 {
            return ItemStack::EMPTY.clone();
        }
        let mut removed = ItemStack::EMPTY.clone();
        self.update_stack(slot, &mut |stack| {
            if stack.is_empty() {
                return false;
            }
            removed = stack.split(amount);
            true
        });
        removed
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if slot == 0 {
            *self
                .stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
            self.mark_dirty();
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        1
    }

    fn is_sided(&self) -> bool {
        true
    }

    fn get_slots_for_face(&self, direction: BlockDirection) -> &'static [usize] {
        if direction == BlockDirection::Down {
            &[0]
        } else {
            &[]
        }
    }

    fn can_place_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        false
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        stack: &ItemStack,
        direction: BlockDirection,
    ) -> bool {
        !self.changed.load(Ordering::Relaxed)
            && direction == BlockDirection::Down
            && stack.item.id == Item::BONE_MEAL.id
    }

    fn mark_dirty(&self) {
        if !self.changed.swap(true, Ordering::Relaxed) {
            ComposterBlock::change_level(None, &self.world, &self.pos, self.state_id, 0, || true);
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
