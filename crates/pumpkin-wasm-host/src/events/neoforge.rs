//! The Wasm conversions of the `NeoForge` 26.3 events at fire sites where Pumpkin has no event.
//!
//! These are the events of `pumpkin_core::plugin::level`, `UseItemOnBlockEvent`,
//! `PotionBrewEventPost` and the level tick events, and the `NeoForge` result types that the
//! player interact event shares with them.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use std::sync::{
    Arc, Mutex as StdMutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use crate::state::PluginHostState;
use pumpkin_core::plugin::{
    api::events::results::{InteractionResult, TriState},
    block::{BlockBreakEvent, BlockMultiPlaceEvent, BlockPlaceEvent},
    inventory::potion_brew_post::PotionBrewEventPost,
    level::{
        BlockEventBlockToolModificationEvent, BlockEventEntityPlaceEvent,
        BlockEventFarmlandTrampleEvent, ChunkWatchEventUnWatch, CreateFluidSourceEvent,
        CropGrowEventPost, CropGrowEventPre, CropGrowResult, EntityTickEventPost,
        EntityTickEventPre, ExplosionEventDetonate, ExplosionEventStart, ExplosionKnockbackEvent,
        GameRuleChangedEvent, LevelEventCreateSpawnPosition, LevelEventPotentialSpawns,
        NoteBlockEventChange, PistonEventPost, PistonMoveType, PlayerTickEventPost,
        PlayerTickEventPre,
    },
    player::{
        player_interact_event::{LeftClickBlockAction, PlayerInteractEvent},
        use_item_on_block::{UseItemOnBlockEvent, UsePhase},
    },
    world::{ChunkLoad, LevelTickEventPost, LevelTickEventPre},
};
use pumpkin_data::{
    BlockState, BlockStateId, biome::Spawner, entity::EntityType, entity::MobCategory,
};

use crate::{
    events::{
        CleanupEvent, EventExtension, ToFromWasmEvent,
        neoforge_support::{
            add, add_item_stack, discard, from_wasm_block_position, from_wasm_position,
            take_item_stack, to_wasm_block_position, to_wasm_hand, to_wasm_position,
            to_wit_block_direction, to_wit_game_rule, to_wit_game_rule_value,
        },
    },
    pumpkin::plugin::neoforge_events::{
        BlockBreakDetails, BlockEventBlockToolModificationEventData,
        BlockEventEntityPlaceEventData, BlockEventFarmlandTrampleEventData, BlockMultiPlaceDetails,
        BlockPlaceDetails, ChunkLoadDetails, ChunkWatchEventUnWatchData,
        CreateFluidSourceEventData, CropGrowEventPostData, CropGrowEventPreData,
        CropGrowResult as WitCropGrowResult, EntityTickEventPostData, EntityTickEventPreData,
        ExplosionEventDetonateData, ExplosionEventStartData, ExplosionKnockbackEventData,
        GameRuleChangedEventData, InteractionResult as WitInteractionResult,
        LeftClickBlockAction as WitLeftClickBlockAction, LevelEventCreateSpawnPositionData,
        LevelEventPotentialSpawnsData, LevelTickEventPostData, LevelTickEventPreData,
        MobCategory as WitMobCategory, NoteBlockEventChangeData, PistonEventPostData,
        PistonMoveType as WitPistonMoveType, PlayerInteractDetails, PlayerTickEventPostData,
        PlayerTickEventPreData, PotionBrewEventPostData, SpawnerData, TriState as WitTriState,
        UseItemOnBlockEventData, UsePhase as WitUsePhase,
    },
};

pub(super) const fn to_wasm_tri_state(value: TriState) -> WitTriState {
    match value {
        TriState::True => WitTriState::True,
        TriState::Default => WitTriState::Default,
        TriState::False => WitTriState::False,
    }
}

pub(super) const fn from_wasm_tri_state(value: WitTriState) -> TriState {
    match value {
        WitTriState::True => TriState::True,
        WitTriState::Default => TriState::Default,
        WitTriState::False => TriState::False,
    }
}

pub(super) const fn to_wasm_interaction_result(value: InteractionResult) -> WitInteractionResult {
    match value {
        InteractionResult::Success => WitInteractionResult::Success,
        InteractionResult::SuccessServer => WitInteractionResult::SuccessServer,
        InteractionResult::Consume => WitInteractionResult::Consume,
        InteractionResult::Fail => WitInteractionResult::Fail,
        InteractionResult::Pass => WitInteractionResult::Pass,
        InteractionResult::TryWithEmptyHand => WitInteractionResult::TryWithEmptyHand,
    }
}

pub(super) const fn from_wasm_interaction_result(value: WitInteractionResult) -> InteractionResult {
    match value {
        WitInteractionResult::Success => InteractionResult::Success,
        WitInteractionResult::SuccessServer => InteractionResult::SuccessServer,
        WitInteractionResult::Consume => InteractionResult::Consume,
        WitInteractionResult::Fail => InteractionResult::Fail,
        WitInteractionResult::Pass => InteractionResult::Pass,
        WitInteractionResult::TryWithEmptyHand => InteractionResult::TryWithEmptyHand,
    }
}

pub(super) const fn to_wasm_left_click_action(
    action: LeftClickBlockAction,
) -> WitLeftClickBlockAction {
    match action {
        LeftClickBlockAction::Start => WitLeftClickBlockAction::Start,
        LeftClickBlockAction::Stop => WitLeftClickBlockAction::Stop,
        LeftClickBlockAction::Abort => WitLeftClickBlockAction::Abort,
    }
}

const fn to_wasm_use_phase(phase: UsePhase) -> WitUsePhase {
    match phase {
        UsePhase::ItemBeforeBlock => WitUsePhase::ItemBeforeBlock,
        UsePhase::Block => WitUsePhase::Block,
        UsePhase::ItemAfterBlock => WitUsePhase::ItemAfterBlock,
    }
}

const fn to_wasm_piston_move_type(move_type: PistonMoveType) -> WitPistonMoveType {
    match move_type {
        PistonMoveType::Extend => WitPistonMoveType::Extend,
        PistonMoveType::Retract => WitPistonMoveType::Retract,
    }
}

const fn to_wasm_mob_category(category: &MobCategory) -> WitMobCategory {
    match category.id {
        id if id == MobCategory::MONSTER.id => WitMobCategory::Monster,
        id if id == MobCategory::CREATURE.id => WitMobCategory::Creature,
        id if id == MobCategory::AMBIENT.id => WitMobCategory::Ambient,
        id if id == MobCategory::AXOLOTLS.id => WitMobCategory::Axolotls,
        id if id == MobCategory::UNDERGROUND_WATER_CREATURE.id => {
            WitMobCategory::UndergroundWaterCreature
        }
        id if id == MobCategory::WATER_CREATURE.id => WitMobCategory::WaterCreature,
        id if id == MobCategory::WATER_AMBIENT.id => WitMobCategory::WaterAmbient,
        _ => WitMobCategory::Misc,
    }
}

/// The spawner entries that a Wasm handler added to a spawn list. A new entry must be a
/// `&'static Spawner`, so each distinct entry is leaked once, up to this many.
const MAX_ADDED_SPAWNERS: usize = 256;

/// The longest spawn list that the host takes back from a Wasm handler.
const MAX_GUEST_SPAWNS: usize = 256;

static ADDED_SPAWNERS: StdMutex<Vec<&'static Spawner>> = StdMutex::new(Vec::new());

static ADDED_SPAWNERS_FULL: AtomicBool = AtomicBool::new(false);

fn spawner_entity_type(name: &str) -> Option<&'static EntityType> {
    EntityType::from_name(name.strip_prefix("minecraft:").unwrap_or(name))
}

fn spawner_matches(
    spawner: &Spawner,
    entity_type: &'static EntityType,
    data: &SpawnerData,
) -> bool {
    spawner_entity_type(spawner.r#type).is_some_and(|other| std::ptr::eq(other, entity_type))
        && spawner.min_count == data.min_count
        && spawner.max_count == data.max_count
        && spawner.weight == data.weight
}

/// The native entry of `data`: an entry of the list before the handler, an entry added before,
/// or a new entry. `None` for an unknown entity type, counts that the natural spawner cannot
/// use, or a full table of added entries.
fn from_wasm_spawner(
    original: &[&'static Spawner],
    category: &MobCategory,
    data: &SpawnerData,
) -> Option<&'static Spawner> {
    // A group larger than the mob cap of the category never spawns.
    if data.min_count < 1
        || data.max_count < data.min_count
        || data.max_count > category.max
        || data.weight < 1
    {
        return None;
    }
    let entity_type = spawner_entity_type(&data.entity_type)?;
    if let Some(spawner) = original
        .iter()
        .find(|spawner| spawner_matches(spawner, entity_type, data))
    {
        return Some(spawner);
    }
    let mut added = ADDED_SPAWNERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(spawner) = added
        .iter()
        .find(|spawner| spawner_matches(spawner, entity_type, data))
    {
        return Some(spawner);
    }
    if added.len() >= MAX_ADDED_SPAWNERS {
        if !ADDED_SPAWNERS_FULL.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "Wasm plugins added {MAX_ADDED_SPAWNERS} distinct spawn entries; further new entries are dropped"
            );
        }
        return None;
    }
    let spawner: &'static Spawner = Box::leak(Box::new(Spawner {
        r#type: entity_type.resource_name,
        min_count: data.min_count,
        max_count: data.max_count,
        weight: data.weight,
    }));
    added.push(spawner);
    Some(spawner)
}

impl ToFromWasmEvent for UseItemOnBlockEvent {
    type Wit = UseItemOnBlockEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<UseItemOnBlockEventData> {
        Ok(UseItemOnBlockEventData {
            player: add(state, self.player.clone())?,
            hand: to_wasm_hand(self.hand),
            item: add_item_stack(state, &self.item)?,
            block_pos: to_wasm_block_position(self.pos),
            face: to_wit_block_direction(self.face),
            hit_vector: to_wasm_position(self.hit_vector),
            phase: to_wasm_use_phase(self.phase),
            cancellation_result: to_wasm_interaction_result(self.cancellation_result),
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: UseItemOnBlockEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancellation_result = from_wasm_interaction_result(data.cancellation_result);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for BlockEventEntityPlaceEvent {
    type Wit = BlockEventEntityPlaceEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<BlockEventEntityPlaceEventData> {
        Ok(BlockEventEntityPlaceEventData {
            entity: add(state, self.entity.clone())?,
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            placed_state_id: self.placed_state.id.as_u16(),
            replaced_state_id: self.replaced_state.id.as_u16(),
            placed_against_state_id: self.placed_against.id.as_u16(),
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: BlockEventEntityPlaceEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for BlockEventBlockToolModificationEvent {
    type Wit = BlockEventBlockToolModificationEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<BlockEventBlockToolModificationEventData> {
        Ok(BlockEventBlockToolModificationEventData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            player: self
                .player
                .clone()
                .map(|player| add(state, player))
                .transpose()?,
            held_item: add_item_stack(state, &self.held_item)?,
            item_ability: self.item_ability.to_string(),
            simulated: self.simulated,
            state_id: self.state.id.as_u16(),
            final_state_id: self.final_state.map(|state| state.id.as_u16()),
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: BlockEventBlockToolModificationEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        // An id that names no state keeps the final state that the handlers before left.
        if let Some(final_state) = data.final_state_id.map(BlockStateId::new) {
            self.final_state = final_state.map(BlockState::from_id).or(self.final_state);
        } else {
            self.final_state = None;
        }
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for CropGrowEventPost {
    type Wit = CropGrowEventPostData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<CropGrowEventPostData> {
        Ok(CropGrowEventPostData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            original_state_id: self.original_state.id.as_u16(),
            state_id: self.state.id.as_u16(),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: CropGrowEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

const fn to_wasm_crop_grow_result(result: CropGrowResult) -> WitCropGrowResult {
    match result {
        CropGrowResult::Grow => WitCropGrowResult::Grow,
        CropGrowResult::Default => WitCropGrowResult::Default,
        CropGrowResult::DoNotGrow => WitCropGrowResult::DoNotGrow,
    }
}

const fn from_wasm_crop_grow_result(result: WitCropGrowResult) -> CropGrowResult {
    match result {
        WitCropGrowResult::Grow => CropGrowResult::Grow,
        WitCropGrowResult::Default => CropGrowResult::Default,
        WitCropGrowResult::DoNotGrow => CropGrowResult::DoNotGrow,
    }
}

impl ToFromWasmEvent for CropGrowEventPre {
    type Wit = CropGrowEventPreData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> wasmtime::Result<CropGrowEventPreData> {
        Ok(CropGrowEventPreData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            result: to_wasm_crop_grow_result(self.result),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: CropGrowEventPreData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.result = from_wasm_crop_grow_result(data.result);

        Ok(())
    }
}

impl ToFromWasmEvent for BlockEventFarmlandTrampleEvent {
    type Wit = BlockEventFarmlandTrampleEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<BlockEventFarmlandTrampleEventData> {
        Ok(BlockEventFarmlandTrampleEventData {
            entity: add(state, self.entity.clone())?,
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            fall_distance: self.fall_distance,
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: BlockEventFarmlandTrampleEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for LevelEventCreateSpawnPosition {
    type Wit = LevelEventCreateSpawnPositionData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<LevelEventCreateSpawnPositionData> {
        Ok(LevelEventCreateSpawnPositionData {
            target_world: add(state, self.world.clone())?,
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: LevelEventCreateSpawnPositionData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for CreateFluidSourceEvent {
    type Wit = CreateFluidSourceEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<CreateFluidSourceEventData> {
        Ok(CreateFluidSourceEventData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            vanilla_result: self.vanilla_result,
            can_convert: self.can_convert,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: CreateFluidSourceEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.can_convert = data.can_convert;

        Ok(())
    }
}

impl ToFromWasmEvent for NoteBlockEventChange {
    type Wit = NoteBlockEventChangeData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<NoteBlockEventChangeData> {
        Ok(NoteBlockEventChangeData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            old_note: self.old_note,
            note: self.note,
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: NoteBlockEventChangeData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.note = data.note;
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for PistonEventPost {
    type Wit = PistonEventPostData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> wasmtime::Result<PistonEventPostData> {
        Ok(PistonEventPostData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            direction: to_wit_block_direction(self.direction),
            move_type: to_wasm_piston_move_type(self.move_type),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: PistonEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for ExplosionEventDetonate {
    type Wit = ExplosionEventDetonateData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ExplosionEventDetonateData> {
        let affected_entities = self
            .affected_entities
            .iter()
            .map(|entity| add(state, entity.clone()))
            .collect::<wasmtime::Result<Vec<_>>>()?;
        Ok(ExplosionEventDetonateData {
            target_world: add(state, self.world.clone())?,
            center: to_wasm_position(self.center),
            power: self.power,
            affected_blocks: self
                .affected_blocks
                .iter()
                .copied()
                .map(to_wasm_block_position)
                .collect(),
            affected_entities,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ExplosionEventDetonateData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        discard(state, &data.target_world);
        self.affected_blocks = data
            .affected_blocks
            .into_iter()
            .map(from_wasm_block_position)
            .collect();
        // The guest hands the entities back: an entity it dropped leaves the list.
        self.affected_entities = data
            .affected_entities
            .into_iter()
            .filter_map(|entity| state.take(entity).ok())
            .collect();

        Ok(())
    }
}

impl ToFromWasmEvent for ExplosionEventStart {
    type Wit = ExplosionEventStartData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ExplosionEventStartData> {
        Ok(ExplosionEventStartData {
            target_world: add(state, self.world.clone())?,
            center: to_wasm_position(self.center),
            power: self.power,
            source_entity_id: self.source_entity_id,
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ExplosionEventStartData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for ExplosionKnockbackEvent {
    type Wit = ExplosionKnockbackEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ExplosionKnockbackEventData> {
        Ok(ExplosionKnockbackEventData {
            target_world: add(state, self.world.clone())?,
            center: to_wasm_position(self.center),
            power: self.power,
            entity: add(state, self.entity.clone())?,
            knockback: to_wasm_position(self.knockback),
            affected_blocks: self
                .affected_blocks
                .iter()
                .copied()
                .map(to_wasm_block_position)
                .collect(),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ExplosionKnockbackEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.knockback = from_wasm_position(data.knockback);

        Ok(())
    }
}

impl ToFromWasmEvent for ChunkWatchEventUnWatch {
    type Wit = ChunkWatchEventUnWatchData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ChunkWatchEventUnWatchData> {
        Ok(ChunkWatchEventUnWatchData {
            player: add(state, self.player.clone())?,
            target_world: add(state, self.world.clone())?,
            chunk_x: self.pos.x,
            chunk_z: self.pos.y,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ChunkWatchEventUnWatchData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for GameRuleChangedEvent {
    type Wit = GameRuleChangedEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<GameRuleChangedEventData> {
        Ok(GameRuleChangedEventData {
            rule: to_wit_game_rule(&self.rule),
            value: to_wit_game_rule_value(&self.value),
            target_world: self
                .world
                .clone()
                .map(|world| add(state, world))
                .transpose()?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: GameRuleChangedEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for LevelEventPotentialSpawns {
    type Wit = LevelEventPotentialSpawnsData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<LevelEventPotentialSpawnsData> {
        Ok(LevelEventPotentialSpawnsData {
            target_world: add(state, self.world.clone())?,
            category: to_wasm_mob_category(self.category),
            block_pos: to_wasm_block_position(self.pos),
            spawns: self
                .spawns
                .iter()
                .map(|spawner| SpawnerData {
                    entity_type: spawner.r#type.to_string(),
                    min_count: spawner.min_count,
                    max_count: spawner.max_count,
                    weight: spawner.weight,
                })
                .collect(),
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: LevelEventPotentialSpawnsData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.spawns = data
            .spawns
            .iter()
            .take(MAX_GUEST_SPAWNS)
            .filter_map(|spawner| from_wasm_spawner(&self.spawns, self.category, spawner))
            .collect();
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for EntityTickEventPre {
    type Wit = EntityTickEventPreData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<EntityTickEventPreData> {
        Ok(EntityTickEventPreData {
            entity: add(state, self.entity.clone())?,
            cancelled: self.cancelled,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityTickEventPreData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;

        Ok(())
    }
}

impl ToFromWasmEvent for EntityTickEventPost {
    type Wit = EntityTickEventPostData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<EntityTickEventPostData> {
        Ok(EntityTickEventPostData {
            entity: add(state, self.entity.clone())?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityTickEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for PlayerTickEventPre {
    type Wit = PlayerTickEventPreData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<PlayerTickEventPreData> {
        Ok(PlayerTickEventPreData {
            player: add(state, self.player.clone())?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: PlayerTickEventPreData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for PlayerTickEventPost {
    type Wit = PlayerTickEventPostData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<PlayerTickEventPostData> {
        Ok(PlayerTickEventPostData {
            player: add(state, self.player.clone())?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: PlayerTickEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for PotionBrewEventPost {
    type Wit = PotionBrewEventPostData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<PotionBrewEventPostData> {
        Ok(PotionBrewEventPostData {
            block_pos: to_wasm_block_position(self.block_pos),
            stacks: self
                .stacks
                .iter()
                .map(|stack| add_item_stack(state, stack))
                .collect::<wasmtime::Result<Vec<_>>>()?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: PotionBrewEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        let mut returned = data.stacks.into_iter();
        for stack in &mut self.stacks {
            if let Some(changed) = returned.next().and_then(|res| take_item_stack(state, res)) {
                *stack = changed;
            }
        }
        for extra in returned {
            discard(state, &extra);
        }

        Ok(())
    }
}

impl ToFromWasmEvent for LevelTickEventPre {
    type Wit = LevelTickEventPreData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<LevelTickEventPreData> {
        Ok(LevelTickEventPreData {
            target_world: add(state, self.world.clone())?,
            has_time: self.has_time(),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: LevelTickEventPreData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

impl ToFromWasmEvent for LevelTickEventPost {
    type Wit = LevelTickEventPostData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<LevelTickEventPostData> {
        Ok(LevelTickEventPostData {
            target_world: add(state, self.world.clone())?,
            has_time: self.has_time(),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: LevelTickEventPostData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
    }
}

neoforge_cleanup!(UseItemOnBlockEventData { player, item });
neoforge_cleanup!(BlockEventEntityPlaceEventData {
    entity,
    target_world
});
neoforge_cleanup!(BlockEventBlockToolModificationEventData {
    target_world,
    player,
    held_item
});
neoforge_cleanup!(CropGrowEventPostData { target_world });
neoforge_cleanup!(CropGrowEventPreData { target_world });
neoforge_cleanup!(BlockEventFarmlandTrampleEventData {
    entity,
    target_world
});
neoforge_cleanup!(LevelEventCreateSpawnPositionData { target_world });
neoforge_cleanup!(CreateFluidSourceEventData { target_world });
neoforge_cleanup!(NoteBlockEventChangeData { target_world });
neoforge_cleanup!(PistonEventPostData { target_world });
neoforge_cleanup!(ExplosionEventDetonateData {
    target_world,
    affected_entities
});
neoforge_cleanup!(ExplosionEventStartData { target_world });
neoforge_cleanup!(ExplosionKnockbackEventData {
    target_world,
    entity
});
neoforge_cleanup!(ChunkWatchEventUnWatchData {
    player,
    target_world
});
neoforge_cleanup!(GameRuleChangedEventData { target_world });
neoforge_cleanup!(LevelEventPotentialSpawnsData { target_world });
neoforge_cleanup!(EntityTickEventPreData { entity });
neoforge_cleanup!(EntityTickEventPostData { entity });
neoforge_cleanup!(PlayerTickEventPreData { player });
neoforge_cleanup!(PlayerTickEventPostData { player });
neoforge_cleanup!(PotionBrewEventPostData { stacks });
neoforge_cleanup!(LevelTickEventPreData { target_world });
neoforge_cleanup!(LevelTickEventPostData { target_world });

macro_rules! read_only_details {
    ($event:ty, $record:ident, |$this:ident, $state:ident| $read:expr) => {
        impl EventExtension<$record> for $event {
            fn to_wasm_extension(&self, $state: &mut PluginHostState) -> wasmtime::Result<$record> {
                let $this = self;
                Ok($read)
            }

            fn apply_wasm_extension(
                &mut self,
                data: $record,
                state: &mut PluginHostState,
            ) -> wasmtime::Result<()> {
                data.cleanup_event(state);
                Ok(())
            }
        }
    };
}

read_only_details!(BlockBreakEvent, BlockBreakDetails, |this, _state| {
    BlockBreakDetails {
        state_id: this.state.id.as_u16(),
    }
});
read_only_details!(BlockPlaceEvent, BlockPlaceDetails, |this, _state| {
    BlockPlaceDetails {
        placed_state_id: this.placed_state.id.as_u16(),
        replaced_state_id: this.replaced_state.id.as_u16(),
    }
});
read_only_details!(
    BlockMultiPlaceEvent,
    BlockMultiPlaceDetails,
    |this, _state| BlockMultiPlaceDetails {
        replaced_blocks: this
            .replaced_blocks
            .iter()
            .map(|(pos, state)| (to_wasm_block_position(*pos), state.id.as_u16()))
            .collect(),
    }
);
read_only_details!(ChunkLoad, ChunkLoadDetails, |this, state| {
    ChunkLoadDetails {
        chunk: add(state, (this.world.clone(), Arc::downgrade(&this.chunk)))?,
    }
});

impl EventExtension<PlayerInteractDetails> for PlayerInteractEvent {
    fn to_wasm_extension(
        &self,
        _state: &mut PluginHostState,
    ) -> wasmtime::Result<PlayerInteractDetails> {
        Ok(PlayerInteractDetails {
            hit_vector: self.hit_vector.map(to_wasm_position),
            left_click_action: self.left_click_action.map(to_wasm_left_click_action),
            use_block: to_wasm_tri_state(self.use_block),
            use_item: to_wasm_tri_state(self.use_item),
            cancellation_result: to_wasm_interaction_result(self.cancellation_result),
        })
    }

    // NeoForge has no setter for the hit vector and the dig action: keep the native ones.
    fn apply_wasm_extension(
        &mut self,
        data: PlayerInteractDetails,
        _state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        self.use_block = from_wasm_tri_state(data.use_block);
        self.use_item = from_wasm_tri_state(data.use_item);
        self.cancellation_result = from_wasm_interaction_result(data.cancellation_result);
        Ok(())
    }
}

neoforge_cleanup!(BlockBreakDetails {});
neoforge_cleanup!(BlockPlaceDetails {});
neoforge_cleanup!(BlockMultiPlaceDetails {});
neoforge_cleanup!(ChunkLoadDetails { chunk });
neoforge_cleanup!(PlayerInteractDetails {});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wit_mob_categories_match_internal_mob_categories() {
        let cases = [
            (&MobCategory::MONSTER, WitMobCategory::Monster),
            (&MobCategory::CREATURE, WitMobCategory::Creature),
            (&MobCategory::AMBIENT, WitMobCategory::Ambient),
            (&MobCategory::AXOLOTLS, WitMobCategory::Axolotls),
            (
                &MobCategory::UNDERGROUND_WATER_CREATURE,
                WitMobCategory::UndergroundWaterCreature,
            ),
            (&MobCategory::WATER_CREATURE, WitMobCategory::WaterCreature),
            (&MobCategory::WATER_AMBIENT, WitMobCategory::WaterAmbient),
            (&MobCategory::MISC, WitMobCategory::Misc),
        ];
        for category in MobCategory::SPAWNING_CATEGORIES {
            assert!(cases.iter().any(|(case, _)| case.id == category.id));
        }
        for (category, wit) in cases {
            assert_eq!(to_wasm_mob_category(category), wit, "{}", category.id);
        }
    }
}
