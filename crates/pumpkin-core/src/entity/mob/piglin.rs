use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::{EquipmentSlot, KineticWeaponImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState, tracked_data};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use crate::entity::attributes::{Modifier, ModifierOperation};
use crate::entity::item::ItemEntity;
use crate::entity::living::prevents_armor_change;
use crate::entity::player::Player;
use crate::entity::{
    Entity, EntityBase,
    ai::brain::{Brain, memory::PackedMemories},
    mob::{
        Mob, MobEntity, MobMetadata,
        abstract_piglin::{self, AbstractPiglinData},
        crossbow_attack_mob::CrossbowAttackMob,
        equipment as mob_equipment,
        equipment::RegionalDifficulty,
        piglin_ai::PiglinAi,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
};
use crate::world::World;

const SPEED_MODIFIER_BABY_ID: &str = "minecraft:baby";
const SPEED_MODIFIER_BABY: f64 = 0.2;
const BABY_CONVERT_PROBABILITY: f32 = 0.2;

pub struct PiglinEntity {
    pub mob_entity: MobEntity,
    pub abstract_piglin: AbstractPiglinData,
    pub is_baby: AtomicBool,
    pub cannot_hunt: AtomicBool,
    pub is_charging_crossbow: AtomicBool,
    pub is_dancing: AtomicBool,
    pub inventory: Mutex<[ItemStack; Self::INVENTORY_SIZE]>,
    pub previous_activity: AtomicCell<Activity>,
}

impl PiglinEntity {
    pub const CONVERSION_TIME: i32 = abstract_piglin::CONVERSION_TIME;
    pub const INVENTORY_SIZE: usize = 8;
    pub const INVENTORY_SLOT_OFFSET: usize = 300;
    pub const XP_REWARD: u32 = 5;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        mob_entity.brain_attack_target_filter = Some(|_| true);
        abstract_piglin::init_abstract_piglin(&mob_entity);

        Arc::new(Self {
            mob_entity,
            abstract_piglin: AbstractPiglinData::default(),
            is_baby: AtomicBool::new(false),
            cannot_hunt: AtomicBool::new(false),
            is_charging_crossbow: AtomicBool::new(false),
            is_dancing: AtomicBool::new(false),
            inventory: Mutex::new(std::array::from_fn(|_| ItemStack::EMPTY.clone())),
            previous_activity: AtomicCell::new(Activity::Idle),
        })
    }

    #[must_use]
    pub fn is_immune_to_zombification(&self) -> bool {
        self.abstract_piglin.is_immune_to_zombification()
    }

    pub fn set_immune_to_zombification(&self, immune: bool) {
        self.abstract_piglin.set_immune_to_zombification(
            &self.mob_entity,
            tracked_data::piglin::DATA_IMMUNE_TO_ZOMBIFICATION,
            immune,
        );
    }

    #[must_use]
    pub fn time_in_overworld(&self) -> i32 {
        self.abstract_piglin.time_in_overworld()
    }

    pub fn set_time_in_overworld(&self, time: i32) {
        self.abstract_piglin.set_time_in_overworld(time);
    }

    #[must_use]
    pub fn is_converting(&self, world: &World) -> bool {
        self.abstract_piglin.is_converting(&self.mob_entity, world)
    }

    #[must_use]
    pub fn is_baby(&self) -> bool {
        self.is_baby.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_adult(&self) -> bool {
        !self.is_baby()
    }

    pub fn set_baby(&self, baby: bool) {
        self.mob_entity
            .set_baby_flag(&self.is_baby, tracked_data::piglin::DATA_BABY_ID, baby);
        self.mob_entity
            .living_entity
            .update_attribute(&Attributes::MOVEMENT_SPEED, |speed| {
                speed.remove_modifier(SPEED_MODIFIER_BABY_ID);
                if baby {
                    speed.add_or_replace_modifier(Modifier {
                        id: SPEED_MODIFIER_BABY_ID.to_string(),
                        amount: SPEED_MODIFIER_BABY,
                        operation: ModifierOperation::MultiplyBase,
                    });
                }
            });
    }

    #[must_use]
    pub fn is_charging_crossbow(&self) -> bool {
        self.is_charging_crossbow.load(Ordering::Relaxed)
    }

    pub fn set_charging_crossbow(&self, is_charging: bool) {
        self.is_charging_crossbow
            .store(is_charging, Ordering::Relaxed);
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked_data::piglin::DATA_IS_CHARGING_CROSSBOW, is_charging);
    }

    #[must_use]
    pub fn is_dancing(&self) -> bool {
        self.is_dancing.load(Ordering::Relaxed)
    }

    pub fn set_dancing(&self, is_dancing: bool) {
        self.is_dancing.store(is_dancing, Ordering::Relaxed);
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked_data::piglin::DATA_IS_DANCING, is_dancing);
    }

    #[must_use]
    pub fn can_hunt(&self) -> bool {
        !self.cannot_hunt.load(Ordering::Relaxed)
    }

    pub fn set_cannot_hunt(&self, cannot_hunt: bool) {
        self.cannot_hunt.store(cannot_hunt, Ordering::Relaxed);
    }

    #[must_use]
    pub fn main_hand_item(&self) -> ItemStack {
        self.mob_entity.living_entity.held_item(self)
    }

    #[must_use]
    pub fn off_hand_item(&self) -> ItemStack {
        self.mob_entity.living_entity.off_hand_item(self)
    }

    #[must_use]
    pub fn is_holding_crossbow(&self) -> bool {
        self.main_hand_item().item.id == Item::CROSSBOW.id
            || self.off_hand_item().item.id == Item::CROSSBOW.id
    }

    pub fn hold_in_main_hand(&self, item: ItemStack) {
        self.mob_entity
            .set_item_slot_and_drop_when_killed(&EquipmentSlot::MAIN_HAND, item);
        self.mob_entity
            .persistence_required
            .store(true, Ordering::Relaxed);
    }

    pub fn hold_in_off_hand(&self, item: ItemStack) {
        let keep_loaded = !PiglinAi::is_barter_currency(&item);
        self.mob_entity
            .set_item_slot_and_drop_when_killed(&EquipmentSlot::OFF_HAND, item);
        if keep_loaded {
            self.mob_entity
                .persistence_required
                .store(true, Ordering::Relaxed);
        }
    }

    #[must_use]
    pub fn can_add_to_inventory(&self, item: &ItemStack) -> bool {
        if item.is_empty() {
            return false;
        }
        let inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.iter().any(|slot| {
            slot.is_empty()
                || (slot.are_items_and_components_equal(item)
                    && slot.item_count < slot.get_max_stack_size())
        })
    }

    pub fn add_to_inventory(&self, item: ItemStack) -> ItemStack {
        if item.is_empty() {
            return ItemStack::EMPTY.clone();
        }
        let mut inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut remaining = item;

        // First merge into occupied stacks with matching item & components (vanilla SimpleContainer.addItem).
        for slot in inv.iter_mut() {
            if slot.is_empty() || !slot.are_items_and_components_equal(&remaining) {
                continue;
            }
            let space = slot.get_max_stack_size().saturating_sub(slot.item_count);
            if space == 0 {
                continue;
            }
            let moved = remaining.item_count.min(space);
            slot.increment(moved);
            remaining.decrement(moved);
            if remaining.is_empty() {
                return ItemStack::EMPTY.clone();
            }
        }

        // Then place any remainder into the first empty slot.
        for slot in inv.iter_mut() {
            if slot.is_empty() {
                let to_place = remaining.split(remaining.get_max_stack_size());
                *slot = to_place;
                if remaining.is_empty() {
                    return ItemStack::EMPTY.clone();
                }
            }
        }

        remaining
    }

    #[must_use]
    pub fn remove_all_inventory_items(&self) -> Vec<ItemStack> {
        let mut inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut removed = Vec::new();
        for slot in inv.iter_mut() {
            if !slot.is_empty() {
                removed.push(std::mem::replace(slot, ItemStack::EMPTY.clone()));
            }
        }
        removed
    }

    /// Reads an inventory slot by external slot ID (`300..308`, matching vanilla `InventoryCarrier`).
    #[must_use]
    pub fn get_slot(&self, slot: usize) -> Option<ItemStack> {
        let index = slot.checked_sub(Self::INVENTORY_SLOT_OFFSET)?;
        let inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.get(index).cloned()
    }

    /// Writes an inventory slot by external slot ID (`300..308`, matching vanilla `InventoryCarrier`).
    pub fn set_slot(&self, slot: usize, mut stack: ItemStack) -> bool {
        let Some(index) = slot.checked_sub(Self::INVENTORY_SLOT_OFFSET) else {
            return false;
        };
        if !stack.is_empty() {
            stack.item_count = stack.item_count.min(stack.get_max_stack_size());
        }
        let mut inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inv.get_mut(index).is_some_and(|target| {
            *target = stack;
            true
        })
    }

    #[must_use]
    pub fn can_replace_current_item_for(&self, new_item: &ItemStack) -> bool {
        let slot = mob_equipment::get_equipment_slot_for_item(new_item);
        let current = self
            .mob_entity
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&slot);
        Mob::can_replace_current_item(self, new_item, &current, &slot)
    }

    pub fn spawn_inventory_drops(&self) {
        let items = self.remove_all_inventory_items();
        let entity = &self.mob_entity.living_entity.entity;
<<<<<<< HEAD
        let world = entity.world.load();
        let pos = entity.pos.load();
        let eye_pos = entity.get_eye_pos();
        let search_box = entity.bounding_box.load().expand(
            PiglinAi::ITEM_SCAN_RANGE,
            PiglinAi::ITEM_SCAN_RANGE_Y,
            PiglinAi::ITEM_SCAN_RANGE,
        );
        let max_distance_sq = PiglinAi::ITEM_SCAN_RANGE * PiglinAi::ITEM_SCAN_RANGE;

        let nearest = if self.mob_entity.can_pick_up_loot()
            && crate::plugin::entity_events::can_entity_grief(&world, entity)
        {
            let mut candidates: Vec<(f64, Arc<dyn EntityBase>)> = world
                .entities
                .load()
                .iter()
                .filter_map(|candidate| {
                    let item = candidate.get_item_entity()?;
                    let item_entity = item.get_entity();
                    let distance_sq = item_entity.pos.load().squared_distance_to_vec(&pos);
                    (item_entity.is_alive()
                        && item_entity.bounding_box.load().intersects(&search_box)
                        && distance_sq < max_distance_sq
                        && self.wants_item_entity(item))
                    .then(|| (distance_sq, candidate.clone()))
                })
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            candidates
                .into_iter()
                .map(|(_, candidate)| candidate)
                .find(|candidate| {
                    world
                        .clip(&pumpkin_world::clip::ClipContext::new(
                            eye_pos,
                            candidate.get_entity().get_eye_pos(),
                            pumpkin_world::clip::ClipBlock::Visual,
                            pumpkin_world::clip::ClipFluid::None,
                        ))
                        .is_miss
                })
        } else {
            None
        };

        *self
            .nearest_wanted_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nearest.as_ref().map(Arc::downgrade);
    }

    fn refresh_nearest_visible_player(&self) {
        let living = &self.mob_entity.living_entity;
        let pos = living.entity.pos.load();
        let follow_range = living.get_attribute_value(&Attributes::FOLLOW_RANGE);

        let mut players = living
            .entity
            .world
            .load()
            .get_nearby_players(pos, follow_range);
        players.retain(|player| {
            !player.is_spectator()
                && player.get_entity().pos.load().squared_distance_to_vec(&pos)
                    < follow_range * follow_range
        });
        players.sort_by(|a, b| {
            a.get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&pos)
                .total_cmp(&b.get_entity().pos.load().squared_distance_to_vec(&pos))
        });
        let nearest = players
            .into_iter()
            .find(|player| PiglinAi::is_entity_targetable(self, player));

        *self
            .nearest_visible_player
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            nearest.as_ref().map(Arc::downgrade);
    }

    fn refresh_nearest_repellent(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        let world = entity.world.load();
        let center = entity.block_pos.load();
        let horizontal = PiglinAi::REPELLENT_DETECTION_RANGE_HORIZONTAL;
        let vertical = PiglinAi::REPELLENT_DETECTION_RANGE_VERTICAL;

        let mut found = false;
        'scan: for dy in -vertical..=vertical {
            for dx in -horizontal..=horizontal {
                for dz in -horizontal..=horizontal {
                    let pos = BlockPos::new(center.0.x + dx, center.0.y + dy, center.0.z + dz);
                    let (block, state) = world.get_block_and_state(&pos);
                    if !block.has_tag(&tag::Block::MINECRAFT_PIGLIN_REPELLENTS) {
                        continue;
                    }
                    if block.id == Block::SOUL_CAMPFIRE.id
                        && !CampfireLikeProperties::from_state_id(state.id).lit
                    {
                        continue;
                    }
                    found = true;
                    break 'scan;
                }
=======
        for item in items {
            if !item.is_empty() {
                entity.spawn_at_location(item);
>>>>>>> upstream/master
            }
        }
    }

    fn create_spawn_weapon(&self) -> ItemStack {
        let mut rng = self.get_random();
        let item = if rng.random::<f32>() < 0.5 {
            &Item::CROSSBOW
        } else if rng.random_range(0..10) == 0 {
            &Item::GOLDEN_SPEAR
        } else {
            &Item::GOLDEN_SWORD
        };
        ItemStack::new(1, item)
    }

    fn maybe_wear_armor(&self, slot: &EquipmentSlot, item: &'static Item) {
        if self.get_random().random::<f32>() < 0.1 {
            self.mob_entity.set_item_slot(slot, ItemStack::new(1, item));
        }
    }

    fn get_top_passenger(vehicle: Arc<dyn EntityBase>, counter: i32) -> Arc<dyn EntityBase> {
        if counter <= 1 {
            return vehicle;
        }
        let first_passenger = {
            vehicle
                .get_entity()
                .passengers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .first()
                .cloned()
        };
        first_passenger.map_or(vehicle, |passenger| {
            Self::get_top_passenger(passenger, counter - 1)
        })
    }

<<<<<<< HEAD
    pub fn stop_admiring_if_item_too_far_away(&self) {
        if !self.is_admiring() || self.is_holding_item_in_off_hand() {
            return;
        }
        if self.is_nearest_wanted_item_within(PiglinAi::MAX_DISTANCE_TO_WALK_TO_ITEM) {
            return;
        }
        self.admire_timer.store(0, Ordering::Relaxed);
    }

    pub fn stop_admiring_if_tired_of_trying_to_reach_item(&self) {
        if !self.is_admiring()
            || self.nearest_wanted_item().is_none()
            || self.is_holding_item_in_off_hand()
        {
            return;
        }
        // -1 stands in for the brain memory being absent.
        let time = self.time_trying_to_reach_item.load(Ordering::Relaxed);
        if time < 0 {
            self.time_trying_to_reach_item.store(0, Ordering::Relaxed);
        } else if time > PiglinAi::MAX_TIME_TRYING_TO_REACH_ITEM {
            self.admire_timer.store(0, Ordering::Relaxed);
            self.time_trying_to_reach_item.store(-1, Ordering::Relaxed);
            self.disable_walk_to_admire_timer
                .store(PiglinAi::DISABLE_WALK_TO_ADMIRE_DURATION, Ordering::Relaxed);
        } else {
            self.time_trying_to_reach_item
                .store(time + 1, Ordering::Relaxed);
        }
    }

    pub fn stop_holding_off_hand_item(&self, bartering_enabled: bool) {
        let item = self
            .mob_entity
            .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::EMPTY.clone());
        self.admiring_item
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();

        if self.is_adult() {
            let is_barter = PiglinAi::is_barter_currency(&item);
            if bartering_enabled && is_barter {
                let outcomes = PiglinAi::get_barter_response_items(self);
                let entity = &self.mob_entity.living_entity.entity;

                let mut event =
                    crate::plugin::api::events::entity::piglin_barter::PiglinBarterEvent::new(
                        entity.entity_id,
                        item,
                        outcomes,
                    );
                if let Some(server) = entity.world.load().server.upgrade() {
                    event = server.plugin_manager.fire_blocking(&server, event);
                }

                if !event.cancelled {
                    PiglinAi::throw_items(self, event.outcome);
                }
            } else if !is_barter
                && mob_equipment::equip_item_if_possible(self, item.clone()).is_empty()
            {
                self.put_in_inventory(item);
            }
        } else if mob_equipment::equip_item_if_possible(self, item.clone()).is_empty() {
            let main_hand = self.main_hand_item();
            if PiglinAi::is_loved_item(&main_hand) {
                self.put_in_inventory(main_hand);
            } else {
                PiglinAi::throw_items(self, vec![main_hand]);
            }
            self.hold_in_main_hand(item);
        }
    }

    pub fn was_hurt_by(&self, attacker: &dyn EntityBase) {
        let attacker_entity = attacker.get_entity();
        if attacker.get_living_entity().is_none()
            || attacker_entity.entity_type.id == EntityType::PIGLIN.id
        {
            return;
        }
        if self.is_holding_item_in_off_hand() {
            self.stop_holding_off_hand_item(false);
        }
        self.set_dancing(false);
        self.celebration_timer.store(0, Ordering::Relaxed);
        self.admire_timer.store(0, Ordering::Relaxed);
        if attacker_entity.entity_type.id == EntityType::PLAYER.id {
            self.admiring_disabled_timer
                .store(PiglinAi::ADMIRING_DISABLED_DURATION, Ordering::Relaxed);
        }
    }

    pub fn cancel_admiring(&self) {
        if self.is_admiring() && self.is_holding_item_in_off_hand() {
            self.mob_entity
                .living_entity
                .entity
                .spawn_at_location(self.off_hand_item());
            self.mob_entity
                .set_item_slot(&EquipmentSlot::OFF_HAND, ItemStack::EMPTY.clone());
            self.admiring_item
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
        }
    }

    pub fn drop_inventory(&self) {
        let items = self
            .inventory
            .try_lock()
            .map_or_else(|_| Vec::new(), |mut inv| std::mem::take(&mut *inv));
        let entity = &self.mob_entity.living_entity.entity;
        for item in items {
            entity.spawn_at_location(item);
        }
=======
    fn finish_conversion(&self) {
        PiglinAi::cancel_admiring(self);
        self.spawn_inventory_drops();
        abstract_piglin::finish_zombification(self);
>>>>>>> upstream/master
    }

    #[must_use]
    pub fn check_piglin_spawn_rules(world: &World, pos: &BlockPos) -> bool {
        let below = BlockPos::new(pos.0.x, pos.0.y - 1, pos.0.z);
        let state = world.get_block_state(&below);
        state.id != Block::NETHER_WART_BLOCK.default_state.id
    }
<<<<<<< HEAD

    fn convert_to_zombified(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        let world = entity.world.load();
        let pos = entity.pos.load();

        if world.level_info.load().difficulty != pumpkin_util::Difficulty::Peaceful {
            world.play_sound(
                Sound::EntityPiglinConvertedToZombified,
                SoundCategory::Hostile,
                &pos,
            );
        }

        self.drop_inventory();

        let zombified = crate::entity::r#type::from_type(
            &EntityType::ZOMBIFIED_PIGLIN,
            pos,
            &world,
            uuid::Uuid::new_v4(),
        );

        let zombified_base = zombified.get_entity();
        zombified_base.set_rotation(entity.yaw.load(), entity.pitch.load());
        zombified_base.head_yaw.store(entity.head_yaw.load());
        zombified_base.velocity.store(entity.velocity.load());

        if let Some(living) = zombified.get_living_entity() {
            living.set_health(self.mob_entity.living_entity.health.load());
        }

        if let Some(custom_name) = &**entity.custom_name.load() {
            zombified_base.set_custom_name(custom_name.clone());
        }

        {
            let src_equip = self
                .mob_entity
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(living) = zombified.get_living_entity() {
                let mut dst_equip = living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (slot, item) in &src_equip.equipment {
                    dst_equip.put(slot, item.clone());
                }
            }
        }

        crate::plugin::attachments::copy_on_conversion(entity, zombified.get_entity());
        crate::plugin::living_events::conversion_post(entity, &zombified);
        world.spawn_entity(zombified);
        entity.remove();
    }
=======
>>>>>>> upstream/master
}

impl Mob for PiglinEntity {
    // The death drops the inventory inside `dropAllDeathLoot`, where `LivingDropsEvent` holds it.
    fn drop_inventory(&self) {
        Self::drop_inventory(self);
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        PiglinAi::get_sound_for_current_activity(self)
    }

    /// Vanilla `AbstractPiglin.playAmbientSound`: only while idle.
    fn play_ambient_sound(&self) {
        if PiglinAi::is_idle(self)
            && let Some(sound) = self.get_ambient_sound()
        {
            Self::make_sound(self, sound);
        }
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityPiglinStep, 0.15, 1.0);
    }

    fn mob_metadata(&self) -> Option<MobMetadata> {
        let base = self.abstract_piglin.metadata(
            &self.mob_entity,
            tracked_data::piglin::DATA_IMMUNE_TO_ZOMBIFICATION,
        );
        let mut any = base.is_some();
        let mut meta = base.unwrap_or_default();
        if self.is_baby() {
            meta = meta.baby_with(tracked_data::piglin::DATA_BABY_ID, true);
            any = true;
        }
        if self.is_charging_crossbow() {
            meta = meta.java_bool(tracked_data::piglin::DATA_IS_CHARGING_CROSSBOW, true);
            any = true;
        }
        if self.is_dancing() {
            meta = meta.java_bool(tracked_data::piglin::DATA_IS_DANCING, true);
            any = true;
        }

        any.then_some(meta)
    }

    fn spawn_as_baby(&self) -> bool {
        self.set_baby(true);
        true
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn as_piglin(&self) -> Option<&PiglinEntity> {
        Some(self)
    }

    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        PiglinAi::make_brain(self, packed)
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        if reason != EntitySpawnReason::Structure {
            if self.get_random().random::<f32>() < BABY_CONVERT_PROBABILITY {
                self.set_baby(true);
            } else if self.is_adult() {
                self.mob_entity
                    .set_item_slot(&EquipmentSlot::MAIN_HAND, self.create_spawn_weapon());
            }
        }
        self.mob_entity
            .with_brain(self, |brain| PiglinAi::init_memories(self, brain));
        let difficulty = RegionalDifficulty::at(world, self.get_entity().pos.load());
        self.populate_default_equipment_slots(world, &difficulty);
        self.populate_default_equipment_enchantments(&difficulty);
        self.finalize_spawn_super(group_data)
    }

    fn populate_default_equipment_slots(
        &self,
        _world: &Arc<World>,
        _difficulty: &RegionalDifficulty,
    ) {
        if self.is_adult() {
            self.maybe_wear_armor(&EquipmentSlot::HEAD, &Item::GOLDEN_HELMET);
            self.maybe_wear_armor(&EquipmentSlot::CHEST, &Item::GOLDEN_CHESTPLATE);
            self.maybe_wear_armor(&EquipmentSlot::LEGS, &Item::GOLDEN_LEGGINGS);
            self.maybe_wear_armor(&EquipmentSlot::FEET, &Item::GOLDEN_BOOTS);
        }
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        if self.is_immune_to_zombification() {
            entity.set_synced_data(tracked_data::piglin::DATA_IMMUNE_TO_ZOMBIFICATION, true);
        }
        if self.is_baby() {
            entity.set_synced_data(tracked_data::piglin::DATA_BABY_ID, true);
        }
        if self.is_charging_crossbow() {
            entity.set_synced_data(tracked_data::piglin::DATA_IS_CHARGING_CROSSBOW, true);
        }
        if self.is_dancing() {
            entity.set_synced_data(tracked_data::piglin::DATA_IS_DANCING, true);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.abstract_piglin.write_nbt(nbt);
        if self.is_baby() {
            nbt.put_bool("IsBaby", true);
        }
        if self.cannot_hunt.load(Ordering::Relaxed) {
            nbt.put_bool("CannotHunt", true);
        }

        let inv = self
            .inventory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut items_tag = Vec::new();
        for item in inv.iter() {
            if !item.is_empty()
                && let Some(item_nbt) = item.to_nbt()
            {
                items_tag.push(NbtTag::Compound(item_nbt));
            }
        }
        if !items_tag.is_empty() {
            nbt.put_list("Inventory", items_tag);
        }
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.abstract_piglin.read_nbt(
            &self.mob_entity,
            tracked_data::piglin::DATA_IMMUNE_TO_ZOMBIFICATION,
            nbt,
        );
        self.set_baby(nbt.get_bool("IsBaby").unwrap_or(false));
        self.set_cannot_hunt(nbt.get_bool("CannotHunt").unwrap_or(false));

        {
            let mut inv = self
                .inventory
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for slot in inv.iter_mut() {
                *slot = ItemStack::EMPTY.clone();
            }
        }
        if let Some(inv_list) = nbt.get_list("Inventory") {
            for tag in inv_list {
                if let Some(compound) = tag.extract_compound()
                    && let Some(stack) = ItemStack::read_item_stack(compound)
                {
                    let _ = self.add_to_inventory(stack);
                }
            }
        }
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        PiglinAi::mob_interact(self, player, item_stack)
    }

    fn drop_inventory(&self) {
        if Mob::should_drop_loot(self) {
            self.spawn_inventory_drops();
        }
    }

    fn set_inventory_slot(&self, slot: usize, stack: ItemStack) -> bool {
        self.set_slot(slot, stack)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        PiglinAi::update_activity(self);
        abstract_piglin::tick_overworld_conversion(
            self,
            &self.abstract_piglin,
            || Self::make_sound(self, Sound::EntityPiglinConvertedToZombified),
            || self.finish_conversion(),
        );
    }

<<<<<<< HEAD
    fn wants_to_pick_up(&self, stack: &ItemStack) -> bool {
        let entity = self.get_entity();
        crate::plugin::entity_events::can_entity_grief(&entity.world.load(), entity)
=======
    fn wants_to_pick_up(
        &self,
        stack: &ItemStack,
        brain: Option<&crate::entity::ai::brain::BrainState>,
    ) -> bool {
        self.get_entity()
            .world
            .load()
            .level_info
            .load()
            .game_rules
            .mob_griefing
>>>>>>> upstream/master
            && self.mob_entity.can_pick_up_loot()
            && PiglinAi::wants_to_pickup_with_brain(self, stack, brain)
    }

    fn pick_up_item(&self, item: &ItemEntity) {
        PiglinAi::pick_up_item(self, item);
    }

    fn resolve_ride_target(&self, vehicle: Arc<dyn EntityBase>) -> Arc<dyn EntityBase> {
        if self.is_baby() && vehicle.get_entity().entity_type == &EntityType::HOGLIN {
            Self::get_top_passenger(vehicle, 3)
        } else {
            vehicle
        }
    }

    fn on_damage_with_context(
        &self,
        _damage_type: pumpkin_data::damage::DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if let Some(attacker) = cause.or(source)
            && attacker.get_living_entity().is_some()
        {
            PiglinAi::was_hurt_by(self, attacker);
        }
        true
    }

    fn can_use_non_melee_weapon(&self, stack: &ItemStack) -> bool {
        stack.item.id == Item::CROSSBOW.id
            || stack.get_data_component::<KineticWeaponImpl>().is_some()
    }

    fn get_preferred_weapon_type(&self) -> Option<&'static tag::Tag> {
        (!self.is_baby()).then_some(&tag::Item::MINECRAFT_PIGLIN_PREFERRED_WEAPONS)
    }

    fn can_replace_current_item(
        &self,
        new_item: &ItemStack,
        current_item: &ItemStack,
        slot: &EquipmentSlot,
    ) -> bool {
        if prevents_armor_change(current_item) {
            return false;
        }
        let preferred = self.get_preferred_weapon_type();
        let new_wanted = PiglinAi::is_loved_item(new_item)
            || preferred.is_some_and(|weapons| new_item.item.has_tag(weapons));
        let current_wanted = PiglinAi::is_loved_item(current_item)
            || preferred.is_some_and(|weapons| current_item.item.has_tag(weapons));
        new_wanted && !current_wanted
            || (new_wanted || !current_wanted)
                && mob_equipment::can_replace_current_item(
                    &self.mob_entity,
                    preferred,
                    new_item,
                    current_item,
                    slot,
                )
    }

    fn as_crossbow_attack_mob(&self) -> Option<&dyn CrossbowAttackMob> {
        Some(self)
    }

    fn get_base_experience_reward(&self) -> u32 {
        Self::XP_REWARD
    }
}

impl CrossbowAttackMob for PiglinEntity {
    fn set_charging_crossbow(&self, is_charging: bool) {
        self.set_charging_crossbow(is_charging);
    }

    fn is_charging_crossbow(&self) -> bool {
        self.is_charging_crossbow()
    }

    fn on_crossbow_attack_performed(&self) {
        self.mob_entity
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world_in_dimension;
    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::effect::StatusEffect;
    use pumpkin_protocol::bedrock::client::set_actor_data::{entity_data_flag, entity_data_key};
    use pumpkin_protocol::java::client::play::Metadata;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::version::JavaMinecraftVersion;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn piglin_in(world: &Arc<World>) -> Arc<PiglinEntity> {
        let piglin = PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIGLIN,
        ));
        piglin.mob_entity.with_brain(piglin.as_ref(), |_| {});
        piglin
    }

    fn meta_bytes_for_bool(tracked: pumpkin_data::tracked_data::TrackedData, val: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        let _ = Metadata::new(tracked, val).write(&mut buf, &JavaMinecraftVersion::V_26_3);
        buf
    }

    #[tokio::test]
    async fn metadata_uses_piglin_field_ids_and_masks_internal_mob_flags() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let piglin = piglin_in(&world);

        // Fresh piglins have `can_pick_up_loot == true` internally (bit 8); it must not leak
        // into wire `DATA_MOB_FLAGS_ID`.
        assert!(piglin.mob_metadata().is_none());

        piglin.set_immune_to_zombification(true);
        piglin.set_baby(true);
        piglin.set_charging_crossbow(true);
        piglin.set_dancing(true);
        piglin.mob_entity.set_attacking(true);

        let meta = piglin
            .mob_metadata()
            .ok_or("Expected non-empty Piglin metadata")?;
        let bedrock = meta.to_bedrock_actor_data();
        assert!(matches!(
            bedrock.0.get(&entity_data_key::FLAGS),
            Some(pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(flags))
                if (*flags & (1i64 << entity_data_flag::BABY)) != 0
        ));

        let java = meta
            .to_java_spawn_metadata(JavaMinecraftVersion::V_26_3)
            .ok_or("Expected Java spawn metadata")?;
        let mut expected = Vec::new();
        let _ = Metadata::new(tracked_data::piglin::DATA_MOB_FLAGS_ID, 4i8)
            .write(&mut expected, &JavaMinecraftVersion::V_26_3);
        expected.extend(meta_bytes_for_bool(
            tracked_data::piglin::DATA_IMMUNE_TO_ZOMBIFICATION,
            true,
        ));
        expected.extend(meta_bytes_for_bool(
            tracked_data::piglin::DATA_BABY_ID,
            true,
        ));
        expected.extend(meta_bytes_for_bool(
            tracked_data::piglin::DATA_IS_CHARGING_CROSSBOW,
            true,
        ));
        expected.extend(meta_bytes_for_bool(
            tracked_data::piglin::DATA_IS_DANCING,
            true,
        ));
        expected.push(255);
        assert_eq!(&*java, expected.as_slice());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn baby_speed_modifier_and_finalize_spawn_equipment_parity() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());

        let baby = piglin_in(&world);
        let base_speed = baby
            .mob_entity
            .living_entity
            .get_attribute_value(&Attributes::MOVEMENT_SPEED);
        assert!((base_speed - 0.349_999_994_039_535_5).abs() < 1.0e-6);
        assert!(baby.spawn_as_baby());
        assert!(baby.is_baby());
        let baby_speed = baby
            .mob_entity
            .living_entity
            .get_attribute_value(&Attributes::MOVEMENT_SPEED);
        assert!((baby_speed - base_speed * 1.2).abs() < 1.0e-6);

        baby.finalize_spawn(&world, EntitySpawnReason::Natural, None);
        assert!(baby.main_hand_item().is_empty());
        {
            let eq = baby
                .mob_entity
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for armor_slot in [
                &EquipmentSlot::HEAD,
                &EquipmentSlot::CHEST,
                &EquipmentSlot::LEGS,
                &EquipmentSlot::FEET,
            ] {
                assert!(eq.get(armor_slot).is_empty());
            }
        }

        baby.set_baby(false);
        assert!(!baby.is_baby());
        let grown_speed = baby
            .mob_entity
            .living_entity
            .get_attribute_value(&Attributes::MOVEMENT_SPEED);
        assert!((grown_speed - base_speed).abs() < 1.0e-6);

        let structure = piglin_in(&world);
        structure.finalize_spawn(&world, EntitySpawnReason::Structure, None);
        assert!(!structure.is_baby());
        assert!(structure.main_hand_item().is_empty());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn nbt_round_trip_and_inventory_slot_offset() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::OVERWORLD.clone());
        let piglin = piglin_in(&world);

        assert!(piglin.mob_entity.can_pick_up_loot());
        piglin.set_baby(true);
        piglin.set_cannot_hunt(true);
        piglin.set_immune_to_zombification(true);
        piglin.set_time_in_overworld(123);
        piglin.mob_entity.set_can_pick_up_loot(false);

        assert!(
            piglin
                .add_to_inventory(ItemStack::new(12, &Item::GOLD_NUGGET))
                .is_empty()
        );
        assert!(!piglin.set_slot(299, ItemStack::new(1, &Item::GOLD_INGOT)));
        assert!(!piglin.set_slot(308, ItemStack::new(1, &Item::GOLD_INGOT)));
        assert!(piglin.set_slot(307, ItemStack::new(2, &Item::PORKCHOP)));
        assert_eq!(
            piglin.get_slot(307).map(|s| (s.item.id, s.item_count)),
            Some((Item::PORKCHOP.id, 2))
        );
        assert!(piglin.get_slot(308).is_none());

        let mut saved = NbtCompound::new();
        piglin.mob_entity.write_mob_nbt(piglin.as_ref(), &mut saved);
        piglin.mob_write_nbt(&mut saved);

        let restored = piglin_in(&world);
        restored.mob_entity.read_mob_nbt(&saved);
        restored.mob_read_nbt(&saved);

        assert!(restored.is_baby());
        assert!(!restored.can_hunt());
        assert!(restored.is_immune_to_zombification());
        assert_eq!(restored.time_in_overworld(), 123);
        assert!(!restored.mob_entity.can_pick_up_loot());
        assert_eq!(
            restored.get_slot(300).map(|s| (s.item.id, s.item_count)),
            Some((Item::GOLD_NUGGET.id, 12))
        );
        assert_eq!(
            restored.get_slot(301).map(|s| (s.item.id, s.item_count)),
            Some((Item::PORKCHOP.id, 2))
        );

        // Missing `CanPickUpLoot` tag defaults to `true` for legacy Piglin saves.
        let bare = piglin_in(&world);
        bare.mob_entity.read_mob_nbt(&NbtCompound::new());
        bare.mob_read_nbt(&NbtCompound::new());
        assert!(bare.mob_entity.can_pick_up_loot());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn overworld_zombification_adds_nausea_and_drops_inventory() -> TestResult {
        let folder = tempfile::tempdir()?;
        let nether = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let nether_piglin = piglin_in(&nether);
        nether_piglin.set_time_in_overworld(250);
        assert!(!nether_piglin.is_converting(&nether));
        nether_piglin.custom_server_ai_step(nether_piglin.as_ref());
        assert_eq!(nether_piglin.time_in_overworld(), 0);

        let overworld_folder = tempfile::tempdir()?;
        let overworld = world_in_dimension(&overworld_folder, Dimension::OVERWORLD.clone());
        overworld.level_info.rcu(|info| {
            let mut next = (**info).clone();
            next.difficulty = pumpkin_util::Difficulty::Normal;
            next.game_rules.mob_drops = false;
            next
        });

        let immune = piglin_in(&overworld);
        immune.set_immune_to_zombification(true);
        immune.set_time_in_overworld(299);
        assert!(!immune.is_converting(&overworld));
        immune.custom_server_ai_step(immune.as_ref());
        assert_eq!(immune.time_in_overworld(), 0);

        let converting = piglin_in(&overworld);
        assert!(overworld.spawn_entity(converting.clone()));
        assert!(
            converting
                .add_to_inventory(ItemStack::new(3, &Item::GOLD_INGOT))
                .is_empty()
        );
        converting.set_time_in_overworld(PiglinEntity::CONVERSION_TIME - 1);

        // Tick 300: still below `> 300`, must not convert yet.
        converting.custom_server_ai_step(converting.as_ref());
        assert_eq!(
            converting.time_in_overworld(),
            PiglinEntity::CONVERSION_TIME
        );
        assert!(converting.get_entity().is_alive());

        // Tick 301: converts into ZombifiedPiglin with Nausea 200 ticks and drops inventory even
        // when `mob_drops` is disabled.
        converting.custom_server_ai_step(converting.as_ref());
        assert!(converting.get_entity().is_removed());

        let entities = overworld.entities.load();
        let zombified = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::ZOMBIFIED_PIGLIN)
            .ok_or("Expected converted ZombifiedPiglin")?;
        let (nausea_duration, nausea_amplifier) = {
            let effects = zombified
                .get_living_entity()
                .ok_or("Expected LivingEntity on ZombifiedPiglin")?
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let nausea = effects
                .get(&StatusEffect::NAUSEA)
                .ok_or("Expected Nausea effect after zombification")?;
            (nausea.duration, nausea.amplifier)
        };
        assert_eq!(nausea_duration, abstract_piglin::NAUSEA_DURATION_TICKS);
        assert_eq!(nausea_amplifier, 0);

        let dropped_gold = entities.iter().any(|entity| {
            entity.get_item_entity().is_some_and(|item_entity| {
                let stack = item_entity
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                stack.item.id == Item::GOLD_INGOT.id && stack.item_count == 3
            })
        });
        assert!(dropped_gold);

        nether.level.shutdown().await;
        overworld.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn death_inventory_drops_respect_mob_drops_rule() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());

        let piglin_no_drops = piglin_in(&world);
        assert!(
            piglin_no_drops
                .add_to_inventory(ItemStack::new(4, &Item::GOLD_NUGGET))
                .is_empty()
        );
        world.level_info.rcu(|info| {
            let mut next = (**info).clone();
            next.game_rules.mob_drops = false;
            next
        });
        piglin_no_drops.drop_inventory();
        assert!(world.entities.load().is_empty());

        world.level_info.rcu(|info| {
            let mut next = (**info).clone();
            next.game_rules.mob_drops = true;
            next
        });
        piglin_no_drops.drop_inventory();
        let has_nuggets = world.entities.load().iter().any(|entity| {
            entity.get_item_entity().is_some_and(|item_entity| {
                let stack = item_entity
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                stack.item.id == Item::GOLD_NUGGET.id && stack.item_count == 4
            })
        });
        assert!(has_nuggets);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn baby_hoglin_ride_stack_limit() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());

        // Vanilla `Piglin.startRiding` stacks baby piglins up to depth 3 for any mount path.
        let hoglin = crate::entity::r#type::from_type(
            &EntityType::HOGLIN,
            Vector3::new(0.5, 64.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        );
        let p1 = piglin_in(&world);
        p1.set_baby(true);
        let p2 = piglin_in(&world);
        p2.set_baby(true);
        let p3 = piglin_in(&world);
        p3.set_baby(true);
        let p4 = piglin_in(&world);
        p4.set_baby(true);

        assert!(
            hoglin
                .get_entity()
                .add_passenger(hoglin.clone(), p1.clone())
        );
        assert!(
            hoglin
                .get_entity()
                .add_passenger(hoglin.clone(), p2.clone())
        );
        assert!(
            hoglin
                .get_entity()
                .add_passenger_forced(hoglin.clone(), p3.clone())
        );
        assert!(
            !hoglin
                .get_entity()
                .add_passenger(hoglin.clone(), p4.clone())
        );

        assert_eq!(
            p1.get_entity()
                .get_vehicle()
                .map(|v| v.get_entity().entity_id),
            Some(hoglin.get_entity().entity_id)
        );
        assert_eq!(
            p2.get_entity()
                .get_vehicle()
                .map(|v| v.get_entity().entity_id),
            Some(p1.get_entity().entity_id)
        );
        assert_eq!(
            p3.get_entity()
                .get_vehicle()
                .map(|v| v.get_entity().entity_id),
            Some(p2.get_entity().entity_id)
        );
        assert!(!p4.get_entity().has_vehicle());

        world.level.shutdown().await;
        Ok(())
    }
}
