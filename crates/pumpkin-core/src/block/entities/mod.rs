use std::{any::Any, sync::Arc};

use pumpkin_data::data_component_impl::LockImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, block_properties::BLOCK_ENTITY_TYPES};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::world::World;
use pumpkin_data::BlockStateId;
use pumpkin_inventory::Inventory;

pub mod barrel;
pub mod beacon;
pub mod bed;
pub mod bedrock;
pub mod bell;
pub mod blasting_furnace;
pub mod brewing_stand;
pub mod chest;
pub mod chest_like_block_entity;
pub mod chiseled_bookshelf;
pub mod command_block;
pub mod comparator;
pub mod daylight_detector;
pub mod dropper;
pub mod end_portal;
pub mod ender_chest;
pub mod furnace;
pub mod furnace_like_block_entity;
pub mod hopper;
pub mod jigsaw_block;
pub mod jukebox;
pub mod lectern;
pub mod map;
pub mod mob_spawner;
pub mod piston;
pub mod shulker_box;
pub mod sign;
pub mod smoker;
pub mod trapped_chest;

pub mod banner;
pub mod beehive;
pub mod brushable_block;
pub mod calibrated_sculk_sensor;
pub mod campfire;
pub mod conduit;
pub mod copper_golem_statue;
pub mod crafter;
pub mod creaking_heart;
pub mod decorated_pot;
pub mod dispenser;
pub mod enchanting_table;
pub mod end_gateway;
pub mod hanging_sign;
pub mod potent_sulfur;
pub mod sculk_catalyst;
pub mod sculk_sensor;
pub mod sculk_shrieker;
pub mod shelf;
pub mod skull;
pub(crate) mod spawn_data;
pub mod structure_block;
pub mod test_block;
pub mod test_instance_block;
pub mod trial_spawner;
pub mod vault;

pub use furnace_like_block_entity::ExperienceContainer;
pub use pumpkin_inventory::PropertyDelegate;

pub trait BlockEntity: Any + Send + Sync {
    fn write_nbt(&self, nbt: &mut NbtCompound);
    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self
    where
        Self: Sized;
    fn is_ticking(&self) -> bool {
        false
    }
    fn tick(&self, _world: &Arc<World>) {}
    fn game_event_listener(&self) -> Option<&dyn crate::world::game_event::GameEventListener> {
        None
    }
    fn pre_remove_side_effects(&self, _world: &Arc<World>, _state: BlockStateId) {}
    fn resource_location(&self) -> &'static str;
    fn get_position(&self) -> BlockPos;

    /// Clears the pending loot-table key and runs `generate` with it and the seed.
    /// Implementations reserve the one-time unpack under the loot lock, release both chest locks
    /// before generation, then place into still-empty slots.
    // TODO vanilla `RandomizableContainerBlockEntity`: barrels, shulker boxes, dispensers, droppers, hoppers,
    // crafters and decorated pots hold loot tables too. Only chests implement this.
    fn unpack_loot_table_with(
        &self,
        _generate: &mut dyn FnMut(String, i64) -> (Vec<ItemStack>, crate::world::loot::RollRandom),
    ) {
    }

    /// Returns `true` if this block entity has a pending deferred loot table that has
    /// not yet been unpacked. Does not consume the loot table.
    fn has_loot_table(&self) -> bool {
        false
    }

    /// Vanilla `getLootTable`: the pending loot table key, without consuming it.
    fn loot_table_key(&self) -> Option<String> {
        None
    }

    fn write_internal(&self, nbt: &mut NbtCompound) {
        nbt.put_string("id", self.resource_location().to_string());
        let position = self.get_position();
        nbt.put_int("x", position.0.x);
        nbt.put_int("y", position.0.y);
        nbt.put_int("z", position.0.z);
        self.write_nbt(nbt);
    }
<<<<<<< HEAD
    fn get_id(&self) -> Option<u16> {
        block_entity_type_id(self.resource_location())
=======
    fn get_id(&self) -> u32 {
        let name = self
            .resource_location()
            .split(':')
            .next_back()
            .unwrap_or("");
        block_entity_type_ids().get(name).copied().unwrap_or(0)
>>>>>>> upstream/master
    }

    /// The update tag: what the client gets in the chunk packet and in the block entity data
    /// packet (vanilla `getUpdateTag`). `None` for the types that keep the empty default.
    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        None
    }

<<<<<<< HEAD
    /// The update tag in the block state `state`. Vanilla `getUpdateTag` of some types reads
    /// `getBlockState()`; the other types return [`Self::chunk_data_nbt`].
    fn update_tag(&self, _state: BlockStateId) -> Option<NbtCompound> {
        self.chunk_data_nbt()
    }

    /// Whether a change sends the update tag in a block entity data packet: vanilla
    /// `getUpdatePacket` is not null.
    fn sends_update_packet(&self) -> bool {
        true
    }

=======
    /// NBT for the block entity update packet. `None` sends no packet, like a vanilla block
    /// entity without `getUpdatePacket`.
    fn update_packet_nbt(&self) -> Option<NbtCompound> {
        self.chunk_data_nbt()
    }

>>>>>>> upstream/master
    /// Obtain block actor NBT for fields Bedrock does not include in its block state.
    fn bedrock_block_actor_data(&self, _state_id: BlockStateId) -> Option<NbtCompound> {
        None
    }

    fn get_inventory(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        None
    }

    /// Vanilla `Container`: the inventory hoppers, droppers and crafters move items through.
    ///
    /// Hoppers on parallel threads write through `Inventory::update_stack`, so the returned
    /// inventory must override it with one lock for read and write (`update_locked_stack`).
    fn get_container(self: Arc<Self>) -> Option<Arc<dyn Inventory>> {
        self.get_inventory()
    }

    /// Copies the block entity's state on the item stack dropped for it.
    fn collect_item_components(&self, _stack: &mut ItemStack) {}

    fn is_loot_item(&self, block: &Block, stack: &ItemStack) -> bool {
        Block::from_item_id(stack.item.id) == Some(block)
    }

    /// Copies components onto a loot-table block drop, with the mining tool when available.
    fn collect_loot_components(&self, stack: &mut ItemStack, _tool: Option<&ItemStack>) {
        self.collect_item_components(stack);
    }

    /// Components included even when picking without block entity data.
    fn collect_clone_item_components(&self, _stack: &mut ItemStack) {}

    /// Copies all implicit components onto a Creative Ctrl+Pick Block item stack (`BlockEntity.collectComponents`).
    fn collect_pick_item_components(&self, stack: &mut ItemStack) {
        self.collect_item_components(stack);
    }

    /// Removes NBT keys already carried as implicit item components.
    fn remove_components_from_tag(&self, _nbt: &mut NbtCompound) {}

    /// Restores the state from the item stack the block was placed from.
    fn apply_item_components(&self, _stack: &ItemStack) {}

    fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        None
    }

    fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        None
    }

    fn drops_for_creative_player(&self) -> bool {
        false
    }

    fn set_block_state(&mut self, _block_state: BlockStateId) {}

    fn set_world(&self, _world: std::sync::Weak<World>) {}

    /// Runs instance-specific `BlockEntity.setChanged` effects after a live edit.
    fn set_changed(&self, _world: &Arc<World>) {}

    /// Runs post-load side effects matching vanilla `BlockEntity.loadAdditional` when NBT is
    /// applied to a live block entity in a world.
    fn on_nbt_loaded(&self, _world: &Arc<World>, _previous: Option<&dyn BlockEntity>) {}

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        if let Some(inventory) = self.get_inventory() {
            world.scatter_inventory(position, &inventory);
        }
    }

    fn on_player_destroyed(
        &self,
        _world: &Arc<World>,
        _state: BlockStateId,
        _player: &Arc<crate::entity::player::Player>,
        _tool: &ItemStack,
    ) {
    }
    fn is_dirty(&self) -> bool {
        false
    }

    /// Returns whether this block entity differs from its saved NBT snapshot.
    ///
    /// Entities with ticking timers that avoid setting the dirty flag every tick
    /// override this to compare their live timer state at save boundaries.
    fn has_unsaved_changes(&self, _saved: &NbtCompound) -> bool {
        self.is_dirty()
    }

    fn clear_dirty(&self) {}

    /// Same idea as [`Self::is_dirty`]/[`Self::clear_dirty`], tracked separately.
    fn is_comparator_dirty(&self) -> bool {
        false
    }

    fn clear_comparator_dirty(&self) {}

    fn as_any(&self) -> &dyn Any;
    fn to_property_delegate(self: Arc<Self>) -> Option<Arc<dyn PropertyDelegate>> {
        None
    }
    fn to_experience_container(self: Arc<Self>) -> Option<Arc<dyn ExperienceContainer>> {
        None
    }

    /// Called when detached, including chunk unloads and replacements that suppress drops.
    fn set_removed(&self, _world: &World) {}
}

fn block_entity_type_ids() -> &'static rustc_hash::FxHashMap<&'static str, u32> {
    static IDS: std::sync::OnceLock<rustc_hash::FxHashMap<&'static str, u32>> =
        std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        BLOCK_ENTITY_TYPES
            .iter()
            .enumerate()
            .map(|(index, &name)| (name, index as u32))
            .collect()
    })
}

/// Shared `BaseContainerBlockEntity` / `BeaconBlockEntity` `CustomName` + `lock` state (`26.3`).
#[derive(Default)]
pub struct ContainerMetadata {
    pub custom_name: std::sync::Mutex<Option<pumpkin_util::text::TextComponent>>,
    pub lock: std::sync::Mutex<Option<pumpkin_data::data_component_impl::LockImpl>>,
}

// NbtPredicate accepts compounds but vanilla saves custom_data predicates as SNBT.
// Exact lock components need the same representation on both sides of the comparison.
fn decode_lock(lock: &mut LockImpl) {
    use pumpkin_command::{snbt::SnbtParser, string_reader::StringReader};
    use pumpkin_nbt::tag::NbtTag;

    fn decode_item(item: &mut NbtCompound) {
        if let Some(NbtTag::Compound(components)) = item.child_tags.get_mut("components") {
            for (name, value) in &mut components.child_tags {
                match (name.strip_prefix("minecraft:").unwrap_or(name), value) {
                    ("lock", NbtTag::Compound(nested)) => decode_item(nested),
                    ("bundle_contents", NbtTag::List(items)) => {
                        for item in items {
                            if let NbtTag::Compound(item) = item {
                                decode_item(item);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let Some(NbtTag::Compound(tests)) = item.child_tags.get_mut("predicates") else {
            return;
        };
        for (id, value) in &mut tests.child_tags {
            match (id.strip_prefix("minecraft:").unwrap_or(id), &mut *value) {
                ("custom_data", NbtTag::String(snbt)) => {
                    let mut reader = StringReader::new(snbt.as_ref());
                    if let Ok(parsed @ NbtTag::Compound(_)) =
                        SnbtParser::parse_for_commands(&mut reader)
                        && reader.remaining_part().trim().is_empty()
                    {
                        *value = parsed;
                    }
                }
                ("container" | "bundle_contents", NbtTag::Compound(contents)) => {
                    let Some(NbtTag::Compound(items)) = contents.child_tags.get_mut("items") else {
                        continue;
                    };
                    for field in ["contains", "count"] {
                        let Some(NbtTag::List(entries)) = items.child_tags.get_mut(field) else {
                            continue;
                        };
                        for entry in entries {
                            if let NbtTag::Compound(entry) = entry {
                                if field == "contains" {
                                    decode_item(entry);
                                } else if let Some(NbtTag::Compound(test)) =
                                    entry.child_tags.get_mut("test")
                                {
                                    decode_item(test);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    decode_item(&mut lock.predicate);
}

pub(crate) fn can_unlock(lock: &LockImpl, mut key: ItemStack) -> bool {
    use pumpkin_data::data_component::DataComponent;
    use pumpkin_data::data_component_impl::{BundleContentsImpl, ContainerImpl, get_mut};

    fn decode_key(stack: &mut ItemStack) {
        // Materializing default components would change exact stack comparisons.
        for (id, value) in &mut stack.patch {
            let Some(value) = value.as_deref_mut() else {
                continue;
            };
            match id {
                DataComponent::Lock => decode_lock(get_mut(value)),
                DataComponent::Container => {
                    for (_, item) in &mut get_mut::<ContainerImpl>(value).items {
                        decode_key(item);
                    }
                }
                DataComponent::BundleContents => {
                    for item in &mut get_mut::<BundleContentsImpl>(value).items {
                        decode_key(item);
                    }
                }
                _ => {}
            }
        }
    }

    decode_key(&mut key);
    lock.unlocks_with(&key)
}

impl ContainerMetadata {
    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let custom_name = nbt
            .get("CustomName")
            .or_else(|| nbt.get("custom_name"))
            .and_then(pumpkin_data::data_component_impl::CustomNameImpl::read_data)
            .map(|c| c.name);
        let mut lock = nbt
            .get("lock")
            .or_else(|| nbt.get("Lock"))
            .and_then(LockImpl::read_data);
        if let Some(lock) = &mut lock {
            decode_lock(lock);
        }
        Self {
            custom_name: std::sync::Mutex::new(custom_name),
            lock: std::sync::Mutex::new(lock),
        }
    }

    pub fn write_nbt(&self, nbt: &mut NbtCompound) {
        use pumpkin_data::data_component_impl::{CustomNameImpl, DataComponentImpl};
        if let Some(name) = self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            nbt.put("CustomName", CustomNameImpl { name }.write_data());
        }
        if let Some(lock) = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            nbt.put("lock", lock.write_data());
        }
    }

    pub fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(name) =
            stack.get_data_component::<pumpkin_data::data_component_impl::CustomNameImpl>()
        {
            *self
                .custom_name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(name.name.clone());
        }
        if let Some(mut lock) = stack.get_data_component::<LockImpl>().cloned() {
            decode_lock(&mut lock);
            *self
                .lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(lock);
        }
    }

    pub fn collect_name_only(&self, stack: &mut ItemStack) {
        if let Some(name) = self
            .custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            stack.set_data_component(pumpkin_data::data_component_impl::CustomNameImpl { name });
        }
    }

    pub fn collect_item_components(&self, stack: &mut ItemStack) {
        self.collect_name_only(stack);
        if let Some(lock) = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            stack.set_data_component(lock);
        }
    }

    #[must_use]
    pub fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
        self.lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
        self.custom_name
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

pub fn apply_container_items_to_slice(stack: &ItemStack, items: &mut [ItemStack]) -> bool {
    let Some(container) =
        stack.get_data_component::<pumpkin_data::data_component_impl::ContainerImpl>()
    else {
        return false;
    };
    for (slot, item) in &container.items {
        if let Some(target) = items.get_mut(*slot as usize) {
            *target = item.clone();
        }
    }
    true
}

pub fn collect_container_items_from_slice(items: &[ItemStack], stack: &mut ItemStack) {
    let contents: Vec<(u8, ItemStack)> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.is_empty())
        .map(|(slot, item)| (slot as u8, item.clone()))
        .collect();
    if !contents.is_empty() {
        stack.set_data_component(pumpkin_data::data_component_impl::ContainerImpl {
            items: contents,
        });
    }
}

#[must_use]
pub fn block_entity_from_generic<T: BlockEntity>(nbt: &NbtCompound) -> T {
    let x = nbt.get_int("x").unwrap_or(0);
    let y = nbt.get_int("y").unwrap_or(0);
    let z = nbt.get_int("z").unwrap_or(0);
    T::from_nbt(nbt, BlockPos::new(x, y, z))
}

type BlockEntityFromNbtFn = fn(&NbtCompound, BlockPos) -> Arc<dyn BlockEntity>;
type BlockEntityCreateFn = fn(BlockPos) -> Arc<dyn BlockEntity>;
type BlockEntityCreateForStateFn = fn(&Block, BlockStateId, BlockPos) -> Arc<dyn BlockEntity>;

struct BlockEntityFactory {
    id: &'static str,
    name: &'static str,
    from_nbt: BlockEntityFromNbtFn,
    create: Option<BlockEntityCreateFn>,
    create_for_state: Option<BlockEntityCreateForStateFn>,
}

macro_rules! block_entity_entry {
    ($name:literal, $ty:ty) => {
        BlockEntityFactory {
            id: <$ty>::ID,
            name: $name,
            from_nbt: |nbt, pos| Arc::new(<$ty>::from_nbt(nbt, pos)),
            create: Some(|pos| Arc::new(<$ty>::new(pos))),
            create_for_state: None,
        }
    };
    ($name:literal, $ty:ty, create: $create:expr) => {
        BlockEntityFactory {
            id: <$ty>::ID,
            name: $name,
            from_nbt: |nbt, pos| Arc::new(<$ty>::from_nbt(nbt, pos)),
            create: Some($create),
            create_for_state: None,
        }
    };
    ($name:literal, $ty:ty, create: $create:expr, for_state: $for_state:expr) => {
        BlockEntityFactory {
            id: <$ty>::ID,
            name: $name,
            from_nbt: |nbt, pos| Arc::new(<$ty>::from_nbt(nbt, pos)),
            create: Some($create),
            create_for_state: Some($for_state),
        }
    };
    ($name:literal, $ty:ty, for_state: $for_state:expr) => {
        BlockEntityFactory {
            id: <$ty>::ID,
            name: $name,
            from_nbt: |nbt, pos| Arc::new(<$ty>::from_nbt(nbt, pos)),
            create: Some(|pos| Arc::new(<$ty>::new(pos))),
            create_for_state: Some($for_state),
        }
    };
}

fn create_structure_block_for_state(
    _block: &Block,
    state_id: BlockStateId,
    pos: BlockPos,
) -> Arc<dyn BlockEntity> {
    let mode = structure_block::StructureBlockBlockEntity::mode_from_block_state(state_id)
        .unwrap_or(pumpkin_data::block_properties::StructureblockMode::Load);
    Arc::new(structure_block::StructureBlockBlockEntity::new_with_mode(
        pos, mode,
    ))
}

fn create_test_block_for_state(
    _block: &Block,
    state_id: BlockStateId,
    pos: BlockPos,
) -> Arc<dyn BlockEntity> {
    let mode = test_block::TestBlockMode::from_block_state(state_id)
        .unwrap_or(test_block::TestBlockMode::Start);
    Arc::new(test_block::TestBlockBlockEntity::new_with_mode(pos, mode))
}

fn create_crafter_for_state(
    _block: &Block,
    state_id: BlockStateId,
    pos: BlockPos,
) -> Arc<dyn BlockEntity> {
    let props = pumpkin_data::block_properties::CrafterLikeProperties::from_state_id(state_id);
    let crafter = crafter::CrafterBlockEntity::new(pos);
    crafter.set_triggered(props.triggered);
    Arc::new(crafter)
}

fn create_command_block_for_state(
    block: &Block,
    _state_id: BlockStateId,
    pos: BlockPos,
) -> Arc<dyn BlockEntity> {
    Arc::new(command_block::CommandBlockEntity::new(
        pos,
        true,
        block == &Block::CHAIN_COMMAND_BLOCK,
    ))
}

const BLOCK_ENTITY_FACTORIES: &[BlockEntityFactory] = &[
    block_entity_entry!("furnace", furnace::FurnaceBlockEntity),
    block_entity_entry!("chest", chest::ChestBlockEntity),
    block_entity_entry!("trapped_chest", trapped_chest::TrappedChestBlockEntity),
    block_entity_entry!("ender_chest", ender_chest::EnderChestBlockEntity),
    block_entity_entry!("jukebox", jukebox::JukeboxBlockEntity),
    block_entity_entry!("dispenser", dispenser::DispenserBlockEntity),
    block_entity_entry!("dropper", dropper::DropperBlockEntity),
    block_entity_entry!("sign", sign::SignBlockEntity, create: |pos| Arc::new(sign::SignBlockEntity::empty(pos))),
    block_entity_entry!("hanging_sign", hanging_sign::HangingSignBlockEntity, create: |pos| Arc::new(hanging_sign::HangingSignBlockEntity::empty(pos))),
    block_entity_entry!("mob_spawner", mob_spawner::MobSpawnerBlockEntity, create: |pos| Arc::new(mob_spawner::MobSpawnerBlockEntity::new(pos, None))),
    block_entity_entry!("creaking_heart", creaking_heart::CreakingHeartBlockEntity),
    block_entity_entry!("piston", piston::PistonBlockEntity, create: |pos| Arc::new(piston::PistonBlockEntity::from_nbt(&NbtCompound::new(), pos))),
    block_entity_entry!("brewing_stand", brewing_stand::BrewingStandBlockEntity),
    block_entity_entry!(
        "enchanting_table",
        enchanting_table::EnchantingTableBlockEntity
    ),
    block_entity_entry!("end_portal", end_portal::EndPortalBlockEntity),
    block_entity_entry!("beacon", beacon::BeaconBlockEntity),
    block_entity_entry!("skull", skull::SkullBlockEntity),
    block_entity_entry!(
        "daylight_detector",
        daylight_detector::DaylightDetectorBlockEntity
    ),
    block_entity_entry!("hopper", hopper::HopperBlockEntity),
    block_entity_entry!("comparator", comparator::ComparatorBlockEntity),
    block_entity_entry!("banner", banner::BannerBlockEntity),
    block_entity_entry!("structure_block", structure_block::StructureBlockBlockEntity, for_state: create_structure_block_for_state),
    block_entity_entry!("end_gateway", end_gateway::EndGatewayBlockEntity),
    block_entity_entry!(
        "command_block",
        command_block::CommandBlockEntity,
        create: |pos| Arc::new(command_block::CommandBlockEntity::new(pos, true, false)),
        for_state: create_command_block_for_state
    ),
    block_entity_entry!("shulker_box", shulker_box::ShulkerBoxBlockEntity),
    block_entity_entry!("conduit", conduit::ConduitBlockEntity),
    block_entity_entry!("barrel", barrel::BarrelBlockEntity),
    block_entity_entry!("smoker", smoker::SmokerBlockEntity),
    block_entity_entry!(
        "blast_furnace",
        blasting_furnace::BlastingFurnaceBlockEntity
    ),
    block_entity_entry!("lectern", lectern::LecternBlockEntity),
    block_entity_entry!("bell", bell::BellBlockEntity),
    block_entity_entry!("jigsaw", jigsaw_block::JigsawBlockEntity),
    block_entity_entry!("campfire", campfire::CampfireBlockEntity),
    block_entity_entry!("beehive", beehive::BeehiveBlockEntity),
    block_entity_entry!("sculk_sensor", sculk_sensor::SculkSensorBlockEntity),
    block_entity_entry!(
        "calibrated_sculk_sensor",
        calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity
    ),
    block_entity_entry!("sculk_catalyst", sculk_catalyst::SculkCatalystBlockEntity),
    block_entity_entry!("sculk_shrieker", sculk_shrieker::SculkShriekerBlockEntity),
    block_entity_entry!(
        "chiseled_bookshelf",
        chiseled_bookshelf::ChiseledBookshelfBlockEntity
    ),
    block_entity_entry!("shelf", shelf::ShelfBlockEntity),
    block_entity_entry!(
        "brushable_block",
        brushable_block::BrushableBlockBlockEntity
    ),
    block_entity_entry!("decorated_pot", decorated_pot::DecoratedPotBlockEntity),
    block_entity_entry!("crafter", crafter::CrafterBlockEntity, for_state: create_crafter_for_state),
    block_entity_entry!("trial_spawner", trial_spawner::TrialSpawnerBlockEntity),
    block_entity_entry!("vault", vault::VaultBlockEntity),
    block_entity_entry!("test_block", test_block::TestBlockBlockEntity, for_state: create_test_block_for_state),
    block_entity_entry!(
        "test_instance_block",
        test_instance_block::TestInstanceBlockBlockEntity
    ),
    block_entity_entry!(
        "copper_golem_statue",
        copper_golem_statue::CopperGolemStatueBlockEntity
    ),
    block_entity_entry!("potent_sulfur", potent_sulfur::PotentSulfurBlockEntity),
    BlockEntityFactory {
        id: bed::BedBlockEntity::ID,
        name: "bed",
        from_nbt: |nbt, pos| Arc::new(bed::BedBlockEntity::from_nbt(nbt, pos)),
        create: None,
        create_for_state: None,
    },
    BlockEntityFactory {
        id: map::MAP_BLOCK_ENTITY_ID,
        name: "map",
        from_nbt: |nbt, pos| Arc::new(map::MapBlockEntity::from_nbt(nbt, pos)),
        create: Some(|pos| Arc::new(map::MapBlockEntity::new(pos, 0))),
        create_for_state: None,
    },
];

fn factories_by_id() -> &'static rustc_hash::FxHashMap<&'static str, &'static BlockEntityFactory> {
    static BY_ID: std::sync::OnceLock<
        rustc_hash::FxHashMap<&'static str, &'static BlockEntityFactory>,
    > = std::sync::OnceLock::new();
    BY_ID.get_or_init(|| {
        BLOCK_ENTITY_FACTORIES
            .iter()
            .map(|factory| (factory.id, factory))
            .collect()
    })
}

fn factories_by_name() -> &'static rustc_hash::FxHashMap<&'static str, &'static BlockEntityFactory>
{
    static BY_NAME: std::sync::OnceLock<
        rustc_hash::FxHashMap<&'static str, &'static BlockEntityFactory>,
    > = std::sync::OnceLock::new();
    BY_NAME.get_or_init(|| {
        BLOCK_ENTITY_FACTORIES
            .iter()
            .map(|factory| (factory.name, factory))
            .collect()
    })
}

#[must_use]
pub fn block_entity_from_nbt(nbt: &NbtCompound) -> Option<Arc<dyn BlockEntity>> {
    let id = nbt.get_string("id")?;
    // Vanilla `Identifier.parse` reads a name without a namespace as `minecraft`.
    let id: std::borrow::Cow<'_, str> = if id.contains(':') {
        id.into()
    } else {
        format!("minecraft:{id}").into()
    };
    let x = nbt.get_int("x")?;
    let y = nbt.get_int("y")?;
    let z = nbt.get_int("z")?;
<<<<<<< HEAD
    let pos = BlockPos::new(x, y, z);
    match id.as_ref() {
        barrel::BarrelBlockEntity::ID => {
            Some(Arc::new(barrel::BarrelBlockEntity::from_nbt(nbt, pos)))
        }
        chest::ChestBlockEntity::ID => Some(Arc::new(chest::ChestBlockEntity::from_nbt(nbt, pos))),
        trapped_chest::TrappedChestBlockEntity::ID => Some(Arc::new(
            trapped_chest::TrappedChestBlockEntity::from_nbt(nbt, pos),
        )),
        ender_chest::EnderChestBlockEntity::ID => Some(Arc::new(
            ender_chest::EnderChestBlockEntity::from_nbt(nbt, pos),
        )),
        furnace::FurnaceBlockEntity::ID => {
            Some(Arc::new(furnace::FurnaceBlockEntity::from_nbt(nbt, pos)))
        }
        blasting_furnace::BlastingFurnaceBlockEntity::ID => Some(Arc::new(
            blasting_furnace::BlastingFurnaceBlockEntity::from_nbt(nbt, pos),
        )),
        smoker::SmokerBlockEntity::ID => {
            Some(Arc::new(smoker::SmokerBlockEntity::from_nbt(nbt, pos)))
        }
        brewing_stand::BrewingStandBlockEntity::ID => Some(Arc::new(
            brewing_stand::BrewingStandBlockEntity::from_nbt(nbt, pos),
        )),
        hopper::HopperBlockEntity::ID => {
            Some(Arc::new(hopper::HopperBlockEntity::from_nbt(nbt, pos)))
        }
        jukebox::JukeboxBlockEntity::ID => {
            Some(Arc::new(jukebox::JukeboxBlockEntity::from_nbt(nbt, pos)))
        }
        mob_spawner::MobSpawnerBlockEntity::ID => Some(Arc::new(
            mob_spawner::MobSpawnerBlockEntity::from_nbt(nbt, pos),
        )),
        sign::SignBlockEntity::ID => Some(Arc::new(sign::SignBlockEntity::from_nbt(nbt, pos))),
        piston::PistonBlockEntity::ID => {
            Some(Arc::new(piston::PistonBlockEntity::from_nbt(nbt, pos)))
        }
        chiseled_bookshelf::ChiseledBookshelfBlockEntity::ID => Some(Arc::new(
            chiseled_bookshelf::ChiseledBookshelfBlockEntity::from_nbt(nbt, pos),
        )),
        dropper::DropperBlockEntity::ID => {
            Some(Arc::new(dropper::DropperBlockEntity::from_nbt(nbt, pos)))
        }
        command_block::CommandBlockEntity::ID => Some(Arc::new(
            command_block::CommandBlockEntity::from_nbt(nbt, pos),
        )),
        jigsaw_block::JigsawBlockEntity::ID => Some(Arc::new(
            jigsaw_block::JigsawBlockEntity::from_nbt(nbt, pos),
        )),
        comparator::ComparatorBlockEntity::ID => Some(Arc::new(
            comparator::ComparatorBlockEntity::from_nbt(nbt, pos),
        )),
        daylight_detector::DaylightDetectorBlockEntity::ID => Some(Arc::new(
            daylight_detector::DaylightDetectorBlockEntity::from_nbt(nbt, pos),
        )),
        end_portal::EndPortalBlockEntity::ID => Some(Arc::new(
            end_portal::EndPortalBlockEntity::from_nbt(nbt, pos),
        )),
        beacon::BeaconBlockEntity::ID => {
            Some(Arc::new(beacon::BeaconBlockEntity::from_nbt(nbt, pos)))
        }
        bed::BedBlockEntity::ID => Some(Arc::new(bed::BedBlockEntity::from_nbt(nbt, pos))),
        bell::BellBlockEntity::ID => Some(Arc::new(bell::BellBlockEntity::from_nbt(nbt, pos))),
        shulker_box::ShulkerBoxBlockEntity::ID => Some(Arc::new(
            shulker_box::ShulkerBoxBlockEntity::from_nbt(nbt, pos),
        )),
        lectern::LecternBlockEntity::ID => {
            Some(Arc::new(lectern::LecternBlockEntity::from_nbt(nbt, pos)))
        }
        dispenser::DispenserBlockEntity::ID => Some(Arc::new(
            dispenser::DispenserBlockEntity::from_nbt(nbt, pos),
        )),
        hanging_sign::HangingSignBlockEntity::ID => Some(Arc::new(
            hanging_sign::HangingSignBlockEntity::from_nbt(nbt, pos),
        )),
        creaking_heart::CreakingHeartBlockEntity::ID => Some(Arc::new(
            creaking_heart::CreakingHeartBlockEntity::from_nbt(nbt, pos),
        )),
        enchanting_table::EnchantingTableBlockEntity::ID => Some(Arc::new(
            enchanting_table::EnchantingTableBlockEntity::from_nbt(nbt, pos),
        )),
        skull::SkullBlockEntity::ID => Some(Arc::new(skull::SkullBlockEntity::from_nbt(nbt, pos))),
        banner::BannerBlockEntity::ID => {
            Some(Arc::new(banner::BannerBlockEntity::from_nbt(nbt, pos)))
        }
        structure_block::StructureBlockBlockEntity::ID => Some(Arc::new(
            structure_block::StructureBlockBlockEntity::from_nbt(nbt, pos),
        )),
        end_gateway::EndGatewayBlockEntity::ID => Some(Arc::new(
            end_gateway::EndGatewayBlockEntity::from_nbt(nbt, pos),
        )),
        conduit::ConduitBlockEntity::ID => {
            Some(Arc::new(conduit::ConduitBlockEntity::from_nbt(nbt, pos)))
        }
        map::MAP_BLOCK_ENTITY_ID => Some(Arc::new(map::MapBlockEntity::from_nbt(nbt, pos))),
        campfire::CampfireBlockEntity::ID => {
            Some(Arc::new(campfire::CampfireBlockEntity::from_nbt(nbt, pos)))
        }
        beehive::BeehiveBlockEntity::ID => {
            Some(Arc::new(beehive::BeehiveBlockEntity::from_nbt(nbt, pos)))
        }
        sculk_sensor::SculkSensorBlockEntity::ID => Some(Arc::new(
            sculk_sensor::SculkSensorBlockEntity::from_nbt(nbt, pos),
        )),
        calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity::ID => Some(Arc::new(
            calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity::from_nbt(nbt, pos),
        )),
        sculk_catalyst::SculkCatalystBlockEntity::ID => Some(Arc::new(
            sculk_catalyst::SculkCatalystBlockEntity::from_nbt(nbt, pos),
        )),
        sculk_shrieker::SculkShriekerBlockEntity::ID => Some(Arc::new(
            sculk_shrieker::SculkShriekerBlockEntity::from_nbt(nbt, pos),
        )),
        shelf::ShelfBlockEntity::ID => Some(Arc::new(shelf::ShelfBlockEntity::from_nbt(nbt, pos))),
        brushable_block::BrushableBlockBlockEntity::ID => Some(Arc::new(
            brushable_block::BrushableBlockBlockEntity::from_nbt(nbt, pos),
        )),
        decorated_pot::DecoratedPotBlockEntity::ID => Some(Arc::new(
            decorated_pot::DecoratedPotBlockEntity::from_nbt(nbt, pos),
        )),
        crafter::CrafterBlockEntity::ID => {
            Some(Arc::new(crafter::CrafterBlockEntity::from_nbt(nbt, pos)))
        }
        trial_spawner::TrialSpawnerBlockEntity::ID => Some(Arc::new(
            trial_spawner::TrialSpawnerBlockEntity::from_nbt(nbt, pos),
        )),
        vault::VaultBlockEntity::ID => Some(Arc::new(vault::VaultBlockEntity::from_nbt(nbt, pos))),
        test_block::TestBlockBlockEntity::ID => Some(Arc::new(
            test_block::TestBlockBlockEntity::from_nbt(nbt, pos),
        )),
        test_instance_block::TestInstanceBlockBlockEntity::ID => Some(Arc::new(
            test_instance_block::TestInstanceBlockBlockEntity::from_nbt(nbt, pos),
        )),
        copper_golem_statue::CopperGolemStatueBlockEntity::ID => Some(Arc::new(
            copper_golem_statue::CopperGolemStatueBlockEntity::from_nbt(nbt, pos),
        )),
        potent_sulfur::PotentSulfurBlockEntity::ID => Some(Arc::new(
            potent_sulfur::PotentSulfurBlockEntity::from_nbt(nbt, pos),
        )),
        _ => None,
    }
}

/// The network id of the block entity type `name`. The generated list answers only for the
/// `minecraft` namespace; a name without a namespace is in it, as `Identifier.parse` reads it.
#[must_use]
pub fn block_entity_type_id(name: &str) -> Option<u16> {
    let path = match name.split_once(':') {
        Some(("minecraft", path)) => path,
        Some(_) => return None,
        None => name,
    };
    BLOCK_ENTITY_TYPES
        .iter()
        .position(|ty| *ty == path)
        .and_then(|id| u16::try_from(id).ok())
}

/// How vanilla `BlockEntity.getUpdateTag` builds the update tag of a block entity type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateTagSource {
    /// The empty default tag.
    Empty,
    /// A tag of its own, without `saveAdditional`.
    Own,
    /// `saveCustomOnly` or `saveWithoutMetadata`: the saved data.
    SavedData,
}

/// The update tag source of the block entity type `name`, `Empty` for a type outside the
/// `minecraft` namespace.
#[must_use]
pub fn update_tag_source(name: &str) -> UpdateTagSource {
    match name.strip_prefix("minecraft:").unwrap_or(name) {
        "banner"
        | "beacon"
        | "conduit"
        | "creaking_heart"
        | "decorated_pot"
        | "end_gateway"
        | "hanging_sign"
        | "jigsaw"
        | "mob_spawner"
        | "piston"
        | "sign"
        | "skull"
        | "structure_block"
        | "test_block"
        | "test_instance_block" => UpdateTagSource::SavedData,
        "brushable_block" | "campfire" | "shelf" | "trial_spawner" | "vault" => {
            UpdateTagSource::Own
        }
        _ => UpdateTagSource::Empty,
    }
}

/// Vanilla `BlockEntityType.onlyOpCanSetNbt`: the types in `BlockEntityTypes.OP_ONLY_CUSTOM_DATA`,
/// whose item data only a game master applies.
#[must_use]
pub fn only_op_can_set_nbt(name: &str) -> bool {
    matches!(
        name.strip_prefix("minecraft:").unwrap_or(name),
        "command_block" | "lectern" | "sign" | "hanging_sign" | "mob_spawner" | "trial_spawner"
    )
}

#[must_use]
pub fn has_block_block_entity(block: &Block) -> bool {
    BLOCK_ENTITY_TYPES.contains(&block.name)
=======
    let factory = factories_by_id().get(id)?;
    Some((factory.from_nbt)(nbt, BlockPos::new(x, y, z)))
>>>>>>> upstream/master
}

#[must_use]
pub fn create_block_entity_for_state(
    state_id: BlockStateId,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    let block = Block::from_state_id(state_id);
    if !block.has_block_entity() {
        return None;
    }
    let name = BLOCK_ENTITY_TYPES.get(block.block_entity_type as usize)?;
    let factory = factories_by_name().get(name)?;
    factory.create_for_state.map_or_else(
        || factory.create.map(|create| create(position)),
        |create_for_state| Some(create_for_state(block, state_id, position)),
    )
}

#[must_use]
pub fn create_block_entity(
    block_entity_type_id: u16,
    position: BlockPos,
) -> Option<Arc<dyn BlockEntity>> {
    if block_entity_type_id == u16::MAX {
        return None;
    }
    let name = BLOCK_ENTITY_TYPES.get(block_entity_type_id as usize)?;
    let factory = factories_by_name().get(name)?;
    factory.create.map(|create| create(position))
}

#[cfg(test)]
mod test {
    use super::{
        BlockEntity, block_entity_from_nbt, create_block_entity, furnace::FurnaceBlockEntity,
    };
    use pumpkin_data::{block_properties::BLOCK_ENTITY_TYPES, item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;
    use std::sync::Arc;

    /// A loaded block entity is serialized back into its chunk with
    /// `write_internal`, so whatever it holds has to survive that round trip or
    /// it is gone the next time the chunk is read.
    #[tokio::test]
    async fn furnace_contents_survive_a_chunk_round_trip() {
        let position = BlockPos::new(0, 100, 0);
        let furnace = Arc::new(FurnaceBlockEntity::new(position));
        furnace.set_stack(0, ItemStack::new(5, &Item::DIAMOND));

        let mut nbt = NbtCompound::new();
        furnace.write_internal(&mut nbt);

        let inventory = block_entity_from_nbt(&nbt).and_then(BlockEntity::get_inventory);
        assert!(
            inventory.is_some(),
            "furnace should be readable back from its own NBT"
        );

        if let Some(inventory) = inventory {
            let stack = inventory.get_stack(0);
            assert_eq!(stack.get_item().id, Item::DIAMOND.id);
            assert_eq!(stack.item_count, 5);
        }
    }

    #[test]
    fn every_block_entity_type_can_be_created_and_reloaded_from_nbt() {
        let pos = BlockPos::new(1, 64, 2);
        for (index, &name) in BLOCK_ENTITY_TYPES.iter().enumerate() {
            let entity = create_block_entity(index as u16, pos);
            assert!(
                entity.is_some(),
                "missing factory for block entity type `{name}`"
            );
            let Some(entity) = entity else {
                continue;
            };
            assert_eq!(entity.get_id(), index as u32, "id mismatch for `{name}`");

            let mut nbt = NbtCompound::new();
            entity.write_internal(&mut nbt);
            assert!(
                block_entity_from_nbt(&nbt).is_some(),
                "block entity `{name}` failed to reload from its own NBT"
            );
        }
    }

    fn blocks_with_block_entities() -> impl Iterator<Item = &'static pumpkin_data::Block> {
        (0..pumpkin_data::BlockId::COUNT)
            .filter_map(pumpkin_data::BlockId::new)
            .map(pumpkin_data::BlockId::to_block)
            .filter(|block| block.has_block_entity())
    }

    /// Vanilla `EntityBlock.newBlockEntity` gives every state an entity of the block's own type.
    #[test]
    fn every_block_state_creates_an_entity_of_its_blocks_type() {
        use super::create_block_entity_for_state;
        let pos = BlockPos::new(1, 64, 2);
        let mut mismatches = Vec::new();
        for block in blocks_with_block_entities() {
            for state in block.states {
                match create_block_entity_for_state(state.id, pos) {
                    Some(entity) if entity.get_id() == u32::from(block.block_entity_type) => {}
                    Some(entity) => mismatches.push(format!(
                        "{}: created `{}`",
                        block.name,
                        entity.resource_location()
                    )),
                    None => mismatches.push(format!("{}: no block entity", block.name)),
                }
            }
        }
        mismatches.dedup();
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }

    /// Vanilla `StructureBlockEntity` and `TestBlockEntity` read their mode from the
    /// block state they are created for.
    #[test]
    fn structure_and_test_block_entities_take_their_mode_from_the_state() {
        use super::{
            create_block_entity_for_state,
            structure_block::StructureBlockBlockEntity,
            test_block::{TestBlockBlockEntity, TestBlockMode},
        };
        use pumpkin_data::Block;
        let pos = BlockPos::new(0, 64, 0);
        for state in Block::STRUCTURE_BLOCK.states {
            let entity = create_block_entity_for_state(state.id, pos);
            let structure = entity
                .as_ref()
                .and_then(|e| e.as_any().downcast_ref::<StructureBlockBlockEntity>());
            assert_eq!(
                structure.map(StructureBlockBlockEntity::mode),
                StructureBlockBlockEntity::mode_from_block_state(state.id),
                "structure block state {}",
                state.id.as_u16()
            );
        }
        for state in Block::TEST_BLOCK.states {
            let entity = create_block_entity_for_state(state.id, pos);
            let test_block = entity
                .as_ref()
                .and_then(|e| e.as_any().downcast_ref::<TestBlockBlockEntity>());
            assert_eq!(
                test_block.map(TestBlockBlockEntity::mode),
                TestBlockMode::from_block_state(state.id),
                "test block state {}",
                state.id.as_u16()
            );
        }
    }

    /// Block entity types whose vanilla 26.4.1 block returns a server-side ticker from
    /// `getTicker`. They have to be in the world's ticking set, or they stop working.
    #[test]
    fn block_entities_with_a_vanilla_server_ticker_are_ticking() {
        const SERVER_TICKED: &[&str] = &[
            "furnace",
            "blast_furnace",
            "smoker",
            "brewing_stand",
            "beacon",
            "beehive",
            "bell",
            "campfire",
            "conduit",
            "crafter",
            "creaking_heart",
            "daylight_detector",
            "end_gateway",
            "hopper",
            "jukebox",
            "mob_spawner",
            "trial_spawner",
            "potent_sulfur",
            "sculk_sensor",
            "calibrated_sculk_sensor",
            "sculk_shrieker",
            "shulker_box",
            "sign",
            "hanging_sign",
            "piston",
        ];
        let pos = BlockPos::new(0, 64, 0);
        for &name in SERVER_TICKED {
            let index = BLOCK_ENTITY_TYPES
                .iter()
                .position(|&candidate| candidate == name);
            let entity = index.and_then(|index| create_block_entity(index as u16, pos));
            assert!(
                entity.is_some_and(|entity| entity.is_ticking()),
                "`{name}` has a vanilla server ticker but is not ticking"
            );
        }
    }
}
