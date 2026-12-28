use super::BlockEntity;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_data::block_properties::CampfireLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::recipes::CookingRecipeKind;
use pumpkin_inventory::{Closed, UnreadSlots, inventory::read_slot_list, recipe_index};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::io::Dirtiable;
use rand::{RngExt, rng};
use std::sync::{Arc, Mutex};

pub struct CampfireBlockEntity {
    pub position: BlockPos,
    pub items: [Arc<Mutex<ItemStack>>; Self::SLOT_COUNT],
    closed: Closed,
    pub cooking_times: [Mutex<i32>; Self::SLOT_COUNT],
    pub cooking_total_times: [Mutex<i32>; Self::SLOT_COUNT],
    /// The recipe hint of vanilla `CampfireBlock` `quickCheck`, one per block entity.
    pub last_recipe: Mutex<Option<String>>,
    pub unread_slots: UnreadSlots,
}

impl BlockEntity for CampfireBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized,
    {
        let mut entity = Self::new(position);

        if let Some(list) = nbt.get_list("Items") {
            let unread = read_slot_list(list, |slot, stack| {
                let target = entity.items.get_mut(usize::from(slot));
                target
                    .map(|target| *target = Arc::new(Mutex::new(stack)))
                    .is_some()
            });
            entity.unread_slots.set(unread);
        }

        if let Some(arr) = nbt.get_int_array("CookingTimes") {
            for (slot, &value) in arr.iter().enumerate().take(Self::SLOT_COUNT) {
                entity.cooking_times[slot] = Mutex::new(value);
            }
        }
        if let Some(arr) = nbt.get_int_array("CookingTotalTimes") {
            for (slot, &value) in arr.iter().enumerate().take(Self::SLOT_COUNT) {
                entity.cooking_total_times[slot] = Mutex::new(value);
            }
        }

        entity
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_cooking_nbt(nbt);
    }

    fn bedrock_block_actor_data(
        &self,
        _state_id: pumpkin_data::BlockStateId,
    ) -> Option<NbtCompound> {
        let items: [ItemStack; Self::SLOT_COUNT] = std::array::from_fn(|i| {
            self.items[i]
                .lock()
                .map_or_else(|_| ItemStack::EMPTY.clone(), |g| g.clone())
        });
        Some(build_campfire_actor(self.position, &items))
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let block = world.get_block(&self.position);
        if block != &Block::CAMPFIRE && block != &Block::SOUL_CAMPFIRE {
            return;
        }

        let state_id = world.get_block_state(&self.position).id;
        let properties = CampfireLikeProperties::from_state_id(state_id);

        if !properties.lit {
            if self.cool_down() {
                self.mark_chunk_dirty(world);
            }
            return;
        }

        let mut changed = false;
        let mut completed = false;
        let recipes = recipe_index::current();

        for slot in 0..Self::SLOT_COUNT {
            let stack = self.items[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if stack.is_empty() {
                continue;
            }

            // Vanilla `CampfireBlockEntity.cookTick` cooks the slot without a recipe too and
            // drops the raw item, for example after a reload removed its recipe.
            let recipe = self.find_recipe(&recipes, stack.item);

            let Some(total) = self.slot_total_time(world, slot, &stack, recipe) else {
                continue;
            };

            let finished = {
                let mut progress = self.cooking_times[slot]
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *progress += 1;
                changed = true;
                *progress >= total
            };

            if !finished {
                continue;
            }

            let mut result =
                recipe.map_or_else(|| stack.clone(), |recipe| recipe.result.assemble());
            if result.is_empty() {
                continue;
            }
            if let Some(server) = world.server.upgrade() {
                let mut event = crate::plugin::api::events::block::block_cook::BlockCookEvent::new(
                    self.position,
                    world.clone(),
                    stack.clone(),
                    result.clone(),
                );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    continue;
                }
                result = event.result;
            }
            // The raw item leaves its slot before the cooked one appears. A handler can have
            // broken the campfire, which drops the raw item.
            let mut item = self.items[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !item.are_equal(&stack) {
                continue;
            }
            *item = ItemStack::EMPTY.clone();
            drop(item);
            Self::spawn_cooked_item(world, self.position, result);

            *self.cooking_times[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
            *self.cooking_total_times[slot]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = 0;
            world.block_change_event(None, &self.position, state_id.to_state());
            completed = true;
        }

        if completed {
            if let Some(block_entity) = world.get_block_entity(&self.position) {
                world.update_block_entity(&block_entity);
            }
        } else if changed {
            self.mark_chunk_dirty(world);
        }
    }

    /// Vanilla `CampfireBlockEntity.getUpdateTag`: the items only.
    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        self.write_items_nbt(&mut nbt);
        Some(nbt)
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(container) =
            stack.get_data_component::<pumpkin_data::data_component_impl::ContainerImpl>()
        {
            for (slot, item) in &container.items {
                if let Some(cell) = self.items.get(*slot as usize) {
                    *cell
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = item.clone().create();
                } else {
                    self.unread_slots.keep(*slot, item);
                }
            }
            super::keep_unread_items(stack, &self.unread_slots);
        }
    }

    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        let items: [ItemStack; Self::SLOT_COUNT] = std::array::from_fn(|i| {
            self.items[i]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        super::collect_container_items_from_slice(&items, stack);
    }

    fn close(self: Arc<Self>) {
        self.closed.close();
    }

    fn move_content(self: Arc<Self>, to: &Arc<dyn BlockEntity>) {
        let Some(to) = to.as_any().downcast_ref::<Self>() else {
            return;
        };
        for (from, to) in self.items.iter().zip(&to.items) {
            let stack = std::mem::replace(
                &mut *from
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                ItemStack::EMPTY.clone(),
            );
            *to.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = stack;
        }
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, _position: &BlockPos) {
        for item in &self.items {
            let stack = std::mem::replace(
                &mut *item
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                ItemStack::EMPTY.clone(),
            );
            if !stack.is_empty() {
                world.scatter_stack(
                    f64::from(self.position.0.x),
                    f64::from(self.position.0.y),
                    f64::from(self.position.0.z),
                    stack,
                );
            }
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl CampfireBlockEntity {
    pub const ID: &'static str = "minecraft:campfire";
    pub const SLOT_COUNT: usize = 4;

    /// Vanilla `quickCheck.getRecipeFor` (`CampfireBlockEntity.java:69`): the last recipe while
    /// it still takes `item`, else the first recipe. The found recipe becomes the last recipe.
    fn find_recipe<'a>(
        &self,
        recipes: &'a recipe_index::RecipeIndex,
        item: &pumpkin_data::item::Item,
    ) -> Option<&'a recipe_index::CookingEntry> {
        let mut last = self
            .last_recipe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let recipe = recipes.cooking_recipe_with_hint(
            item,
            &CookingRecipeKind::CampfireCooking,
            last.as_deref(),
        );
        if let Some(recipe) = recipe
            && last.as_deref() != Some(recipe.recipe_id.as_str())
        {
            *last = Some(recipe.recipe_id.clone());
        }
        recipe
    }

    /// The total cooking time of `slot`: the stored time, or the recipe time through
    /// `CampfireStartEvent` when the slot starts. `None` when a handler cancels the start.
    fn slot_total_time(
        &self,
        world: &Arc<World>,
        slot: usize,
        stack: &ItemStack,
        recipe: Option<&recipe_index::CookingEntry>,
    ) -> Option<i32> {
        let stored = *self.cooking_total_times[slot]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(recipe) = recipe.filter(|_| stored <= 0) else {
            return Some(stored);
        };
        let mut total = recipe.cooking_time;
        // Fired with no campfire lock held: a handler can read the campfire.
        if let Some(server) = world.server.upgrade() {
            let mut event =
                crate::plugin::api::events::block::campfire_start::CampfireStartEvent::new(
                    self.position,
                    world.clone(),
                    stack.clone(),
                    slot as u8,
                    total,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return None;
            }
            total = event.cooking_time;
        }
        let mut slot_total = self.cooking_total_times[slot]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A handler that sets the slot time itself ran after the event got its time, so the
        // value of the handler wins.
        if *slot_total == stored {
            *slot_total = total;
        } else {
            total = *slot_total;
        }
        Some(total)
    }

    /// Whether it left its block. Call this under the lock of a slot.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.is_closed()
    }

    #[must_use]
    pub fn new(position: BlockPos) -> Self {
        Self {
            position,
            closed: Closed::default(),
            items: std::array::from_fn(|_| Arc::new(Mutex::new(ItemStack::EMPTY.clone()))),
            cooking_times: std::array::from_fn(|_| Mutex::new(0)),
            cooking_total_times: std::array::from_fn(|_| Mutex::new(0)),
            last_recipe: Mutex::new(None),
            unread_slots: UnreadSlots::default(),
        }
    }

    fn write_cooking_nbt(&self, nbt: &mut NbtCompound) {
        self.write_items_nbt(nbt);

        let cooking_times = self
            .cooking_times
            .iter()
            .map(|time| {
                *time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        nbt.put("CookingTimes", NbtTag::IntArray(cooking_times));

        let cooking_total_times = self
            .cooking_total_times
            .iter()
            .map(|time| {
                *time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
            })
            .collect();
        nbt.put("CookingTotalTimes", NbtTag::IntArray(cooking_total_times));
    }

    fn write_items_nbt(&self, nbt: &mut NbtCompound) {
        let mut items = Vec::new();
        for (slot, item) in self.items.iter().enumerate() {
            let stack = item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(mut item_nbt) = stack.to_nbt() {
                item_nbt.put_byte("Slot", slot as i8);
                items.push(NbtTag::Compound(item_nbt));
            }
        }
        nbt.put_list("Items", items);
        self.unread_slots.write_into(nbt, "Items");
    }

    fn cool_down(&self) -> bool {
        let mut changed = false;
        for progress in &self.cooking_times {
            let mut progress = progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cooled = (*progress - 2).max(0);
            if cooled != *progress {
                *progress = cooled;
                changed = true;
            }
        }
        changed
    }

    fn mark_chunk_dirty(&self, world: &Arc<World>) {
        let chunk_position = self.position.chunk_position();
        let _ = world.level.read_chunk_sync(&chunk_position, |chunk| {
            chunk.mark_dirty(true);
        });
    }

    fn spawn_cooked_item(world: &Arc<World>, position: BlockPos, stack: ItemStack) {
        let spawn_position = Vector3::new(
            f64::from(position.0.x) + 0.5 + rng().random_range(-0.35..0.35),
            f64::from(position.0.y) + 1.01,
            f64::from(position.0.z) + 0.5 + rng().random_range(-0.35..0.35),
        );
        let entity = Entity::new(world.clone(), spawn_position, &EntityType::ITEM);
        world.spawn_entity(Arc::new(ItemEntity::new(entity, stack)));
    }
}

/// Builds the Bedrock block-actor NBT for campfires.
#[must_use]
pub fn build_campfire_actor(position: BlockPos, items: &[ItemStack; 4]) -> NbtCompound {
    let mut builder = super::bedrock::BedrockBlockActorBuilder::new("Campfire", position);
    for (i, item) in items.iter().enumerate() {
        if !item.is_empty() {
            let mut item_comp = NbtCompound::new();
            item_comp.put_string(
                "Name",
                super::bedrock::bedrock_item_name(item.item.registry_key),
            );
            item_comp.put_byte("Count", item.item_count as i8);
            item_comp.put_short("Damage", 0);
            item_comp.put_byte("Slot", i as i8);
            let key = match i {
                0 => "Item1",
                1 => "Item2",
                2 => "Item3",
                _ => "Item4",
            };
            builder = builder.put_compound(key, item_comp);
        }
    }
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;

    #[test]
    fn campfire_actor_builder() {
        let pos = BlockPos::new(5, 65, 5);
        let beef = ItemStack::new(1, &Item::BEEF);
        let pork = ItemStack::new(1, &Item::PORKCHOP);
        let items = [
            beef,
            ItemStack::EMPTY.clone(),
            pork,
            ItemStack::EMPTY.clone(),
        ];
        let nbt = build_campfire_actor(pos, &items);

        assert_eq!(nbt.get_string("id"), Some("Campfire"));
        let item1 = nbt.get_compound("Item1").expect("Item1 missing");
        assert_eq!(item1.get_string("Name"), Some("minecraft:beef"));
        assert_eq!(item1.get_byte("Count"), Some(1));
        assert_eq!(item1.get_byte("Slot"), Some(0));

        assert!(nbt.get_compound("Item2").is_none());

        let item3 = nbt.get_compound("Item3").expect("Item3 missing");
        assert_eq!(item3.get_string("Name"), Some("minecraft:porkchop"));
        assert_eq!(item3.get_byte("Count"), Some(1));
        assert_eq!(item3.get_byte("Slot"), Some(2));
    }

    #[test]
    fn update_tag_holds_only_the_items() {
        let campfire = CampfireBlockEntity::new(BlockPos::new(0, 64, 0));
        *campfire.items[1].lock().unwrap() = ItemStack::new(1, &Item::BEEF);
        let tag = campfire.chunk_data_nbt().unwrap();
        assert_eq!(tag.get_list("Items").map(<[_]>::len), Some(1));
        assert!(tag.get("CookingTimes").is_none());
        assert!(tag.get("CookingTotalTimes").is_none());

        let mut saved = NbtCompound::new();
        campfire.write_nbt(&mut saved);
        assert!(saved.get("CookingTimes").is_some());
    }
}
