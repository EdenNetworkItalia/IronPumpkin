use pumpkin_data::{BlockState, BlockStateId, game_event::GameEvent};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    position::{BlockPos, chunk_section_from_pos},
    vector3::Vector3,
};
use pumpkin_world::chunk::ChunkData;
use pumpkin_world::generation::section_coords::section_to_block;
use std::sync::{Arc, Weak, atomic::Ordering};

pub(crate) mod vibration;

use super::{World, entity_islands};
use crate::entity::EntityBase;
pub use vibration::is_occluded as is_vibration_occluded;

/// The context of a game event, vanilla `GameEvent.Context`: the entity that causes the event
/// and the block state that the event affects. Build it with the constructors, as the vanilla
/// `Context.of` calls.
pub struct GameEventContext<'a> {
    /// The entity that causes the event (`sourceEntity`).
    pub source_entity: Option<&'a dyn EntityBase>,
    /// The block state that the event affects (`affectedState`). A vibration listener ignores a
    /// state in the `dampens_vibrations` tag.
    pub affected_state: Option<BlockStateId>,
    /// The source entity as the world holds it, when the caller holds it or the world listed it
    /// at the build of the context. The cause of the event is then this entity, also after the
    /// world has removed it: a synchronous game event callback can remove the source before the
    /// listeners run.
    pub(crate) captured_source: Option<Arc<dyn EntityBase>>,
    /// The facts of the source entity that a listener reads, when the caller captured them. A
    /// queued fire captures them, because it cannot keep the borrowed source entity.
    facts: Option<SourceFacts>,
}

/// What the vanilla listeners read of the entity that causes a game event
/// (`VibrationSystem.Listener.isValidVibration`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceFacts {
    pub spectator: bool,
    pub stepping_carefully: bool,
    pub dampens_vibrations: bool,
}

impl<'a> GameEventContext<'a> {
    /// `Context.of((Entity) null)`: no entity and no state.
    pub const NONE: Self = Self {
        source_entity: None,
        affected_state: None,
        captured_source: None,
        facts: None,
    };

    /// `Context.of(entity, state)`. The context captures `source_entity` when the world lists it.
    #[must_use]
    pub fn new(
        source_entity: Option<&'a dyn EntityBase>,
        affected_state: Option<&'a BlockState>,
    ) -> Self {
        let captured_source = source_entity.and_then(|source| {
            let entity = source.get_entity();
            entity
                .world
                .load()
                .get_entity_by_uuid(entity.entity_uuid)
                .filter(|found| std::ptr::eq(found.get_entity(), entity))
        });
        Self {
            source_entity,
            affected_state: affected_state.map(|state| state.id),
            captured_source,
            facts: None,
        }
    }

    /// `Context.of(entity, state)` for an entity that the caller holds, see [`Self::of_owner`].
    pub(crate) fn from_source(
        source: Option<&'a Arc<dyn EntityBase>>,
        affected_state: Option<&'a BlockState>,
    ) -> Self {
        Self {
            source_entity: source.map(AsRef::as_ref),
            affected_state: affected_state.map(|state| state.id),
            captured_source: source.cloned(),
            facts: None,
        }
    }

    /// `Context.of(entity)`.
    #[must_use]
    pub const fn of_entity(entity: Option<&'a dyn EntityBase>) -> Self {
        Self {
            source_entity: entity,
            affected_state: None,
            captured_source: None,
            facts: None,
        }
    }

    /// `Context.of(state)`.
    #[must_use]
    pub const fn of_state(state: BlockStateId) -> Self {
        Self {
            source_entity: None,
            affected_state: Some(state),
            captured_source: None,
            facts: None,
        }
    }

    /// `Context.of(entity, state)`.
    #[must_use]
    pub const fn of_entity_state(entity: Option<&'a dyn EntityBase>, state: BlockStateId) -> Self {
        Self {
            source_entity: entity,
            affected_state: Some(state),
            captured_source: None,
            facts: None,
        }
    }

    /// `Context.of(entity)` for an entity that the caller owns. The cause of the event is `owner`,
    /// also when the world does not list it: an entity that the world removed (the shulker bullet
    /// emits `entity_damage` after its removal) or that it has not yet added (a bee leaves its
    /// hive before it joins the world). Vanilla `Entity.kill` also emits `entity_die` after the
    /// removal, and `Entity::kill_and_emit_die` does so with this constructor.
    #[must_use]
    pub fn of_owner(owner: &'a Arc<dyn EntityBase>) -> Self {
        Self::from_source(Some(owner), None)
    }

    /// `Context.of(entity, state)` for an entity that the caller owns, see [`Self::of_owner`].
    #[must_use]
    pub fn of_owner_state(owner: &'a Arc<dyn EntityBase>, state: BlockStateId) -> Self {
        Self {
            affected_state: Some(state),
            ..Self::of_owner(owner)
        }
    }

    /// The same context with `state` as the affected state, `None` for no state.
    #[must_use]
    pub const fn with_state(mut self, state: Option<BlockStateId>) -> Self {
        self.affected_state = state;
        self
    }

    /// The facts of the source entity, from the capture or from the entity itself.
    #[must_use]
    pub fn source_facts(&self) -> Option<SourceFacts> {
        self.facts.or_else(|| {
            self.source_entity.map(|entity| SourceFacts {
                spectator: entity.is_spectator(),
                stepping_carefully: entity.is_stepping_carefully(),
                dampens_vibrations: entity.dampens_vibrations(),
            })
        })
    }

    /// The same context with captured source facts.
    #[must_use]
    pub const fn with_facts(mut self, facts: Option<SourceFacts>) -> Self {
        self.facts = facts;
        self
    }

    /// The source entity as the world holds it, when the context captured it.
    #[must_use]
    pub const fn owner(&self) -> Option<&Arc<dyn EntityBase>> {
        self.captured_source.as_ref()
    }
}

pub trait GameEventListener {
    fn listener_position(&self) -> Vector3<f64>;

    fn listener_radius(&self) -> i32;

    fn delivery_by_distance(&self) -> bool {
        false
    }

    fn handle_game_event(
        &self,
        world: &World,
        event: GameEvent,
        context: &GameEventContext<'_>,
        source_position: Vector3<f64>,
    ) -> bool;
}

/// Vanilla `VibrationSystem.getRedstoneStrengthForDistance`.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to [1, 15]"
)]
pub fn redstone_strength_for_distance(distance: f32, listener_radius: i32) -> u8 {
    let power_scale = 15.0 / f64::from(listener_radius);
    let strength = 15 - (power_scale * f64::from(distance)).floor() as i32;
    strength.clamp(1, 15) as u8
}

fn notified_sections(center: BlockPos, radius: i32) -> (Vector3<i32>, Vector3<i32>) {
    (
        chunk_section_from_pos(&center.offset(Vector3::new(-radius, -radius, -radius))),
        chunk_section_from_pos(&center.offset(Vector3::new(radius, radius, radius))),
    )
}

/// The chunk sections whose listeners an event at `position` can notify.
#[must_use]
pub fn notified_area(position: Vector3<f64>, radius: i32) -> BoundingBox {
    let (section_min, section_max) = notified_sections(BlockPos::floored_v(position), radius);
    let block_min = |section: i32| f64::from(section_to_block(section));
    BoundingBox::new(
        Vector3::new(
            block_min(section_min.x),
            block_min(section_min.y),
            block_min(section_min.z),
        ),
        Vector3::new(
            block_min(section_max.x + 1),
            block_min(section_max.y + 1),
            block_min(section_max.z + 1),
        ),
    )
}

impl World {
    pub(crate) fn game_event(
        &self,
        source: Option<&dyn EntityBase>,
        event: GameEvent,
        position: Vector3<f64>,
    ) {
        self.emit_game_event_with_context(
            event.name(),
            position,
            &GameEventContext::new(source, None),
        );
    }

    pub(crate) fn block_change_event(
        &self,
        source: Option<&dyn EntityBase>,
        pos: &BlockPos,
        state: &BlockState,
    ) {
        self.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            pos.to_centered_f64(),
            &GameEventContext::new(source, Some(state)),
        );
    }

    // Saved entries remain in the chunk after promotion. Cache only the latest snapshots
    // in a small neighbourhood per thread. A collision simply repeats the lazy lookup.
    fn prepare_event_listeners(&self, pos: Vector2<i32>) -> bool {
        thread_local! {
            static PROMOTED: std::cell::RefCell<[(Weak<ChunkData>, u64); 16]> =
                const { std::cell::RefCell::new([const { (Weak::new(), 0) }; 16]) };
        }
        let slot = ((pos.x & 3) + 4 * (pos.y & 3)) as usize;
        let Some(snapshot) = self.level.read_chunk_sync(&pos, |chunk| {
            // Vanilla `LevelChunk.postProcessGeneration` makes the saved listeners of a generated
            // chunk after its marks ran.
            if !chunk
                .post_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
            {
                return None;
            }
            let revision = chunk.block_entity_snapshot_revision.load(Ordering::Acquire);
            let seen = PROMOTED.with_borrow(|entries| {
                let (previous, version) = &entries[slot];
                *version == revision && std::ptr::eq(previous.as_ptr(), Arc::as_ptr(chunk))
            });
            (!seen).then(|| (Arc::downgrade(chunk), revision))
        }) else {
            return false;
        };
        if let Some(snapshot) = snapshot {
            // Callbacks can write new NBT or unload the chunk. Only remember the revision
            // we actually inspected, and release all guards before promotion.
            self.migrate_pending_block_entities(pos);
            PROMOTED.with_borrow_mut(|entries| entries[slot] = snapshot);
        }
        true
    }

    pub(super) fn post_game_event(
        &self,
        event: GameEvent,
        position: Vector3<f64>,
        context: &GameEventContext<'_>,
    ) {
        let radius = event.notification_radius();
        let center = BlockPos::floored_v(position);
        let (section_min, section_max) = notified_sections(center, radius);
        let area = notified_area(position, radius);
        let mut by_distance = Vec::new();
        for x in section_min.x..=section_max.x {
            for z in section_min.z..=section_max.z {
                let chunk = Vector2::new(x, z);
                if !self.prepare_event_listeners(chunk) {
                    continue;
                }
                let listeners: Vec<_> =
                    self.block_entities
                        .get(&chunk)
                        .map_or_else(Vec::new, |entities| {
                            entities
                                .values()
                                .filter(|entity| entity.game_event_listener().is_some())
                                .cloned()
                                .collect()
                        });
                for entity in listeners {
                    let Some(listener) = entity.game_event_listener() else {
                        continue;
                    };
                    let block = BlockPos::floored_v(listener.listener_position());
                    let section = chunk_section_from_pos(&block);
                    if section.y >= section_min.y
                        && section.y <= section_max.y
                        && block.squared_distance(&center) <= listener.listener_radius().pow(2)
                    {
                        if listener.delivery_by_distance() {
                            let distance = listener
                                .listener_position()
                                .squared_distance_to_vec(&position);
                            by_distance.push((distance, entity));
                        } else {
                            listener.handle_game_event(self, event, context, position);
                        }
                    }
                }
            }
        }
        for entity in self.entity_index.listeners(self.entities.load_full(), area) {
            let Some(mob) = entity.get_mob() else {
                continue;
            };
            if !self
                .level
                .is_chunk_loaded(&entity.get_entity().chunk_pos.load())
            {
                continue;
            }
            mob.for_each_game_event_listener(&mut |listener| {
                let listener_block = BlockPos::floored_v(listener.listener_position());
                let section = chunk_section_from_pos(&listener_block);
                let listener_radius = listener.listener_radius();
                if section.x < section_min.x
                    || section.y < section_min.y
                    || section.z < section_min.z
                    || section.x > section_max.x
                    || section.y > section_max.y
                    || section.z > section_max.z
                    || listener_block.squared_distance(&center) > listener_radius * listener_radius
                {
                    return;
                }
                entity_islands::check_reached(entity.get_entity().entity_id);
                listener.handle_game_event(self, event, context, position);
            });
        }
        by_distance.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, entity) in by_distance {
            if let Some(listener) = entity.game_event_listener() {
                listener.handle_game_event(self, event, context, position);
            }
        }
    }
}
