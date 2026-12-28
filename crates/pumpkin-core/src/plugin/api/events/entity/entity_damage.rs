use std::sync::Arc;

use pumpkin_data::damage::DamageType;
use pumpkin_macros::{Event, cancellable};

use crate::plugin::api::events::living::DamageContainer;
use crate::world::World;

/// An event that occurs when an entity takes damage.
///
/// `NeoForge`: `LivingIncomingDamageEvent`. The container is the only holder of the damage, as in
/// `NeoForge`: [`damage`](Self::damage) and [`set_damage`](Self::set_damage) are `getAmount` and
/// `setAmount`, and they read and write the damage of the container, so every handler sees the
/// change of the handlers before it. A handler also adds a reduction function to the container
/// with [`DamageContainer::add_modifier`], and sets its post attack invulnerability ticks. Only
/// the damage of a living entity uses the rest of the container; the other entities use the
/// damage.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntityDamageEvent {
    pub world: Arc<World>,

    /// The ID of the entity taking damage.
    pub entity_id: i32,

    /// The damage container of the hit. A handler reads it with [`container`](Self::container) and
    /// changes it with [`container_mut`](Self::container_mut). A Wasm plugin sees the damage only.
    #[event(accessor = "f32")]
    pub(crate) damage: DamageContainer,

    /// The damage type.
    pub damage_type: DamageType,
}

impl EntityDamageEvent {
    #[must_use]
    pub fn new(
        world: Arc<World>,
        entity_id: i32,
        damage_type: DamageType,
        damage_amount: f32,
    ) -> Self {
        Self::with_container(
            world,
            entity_id,
            damage_type,
            DamageContainer::new(damage_amount),
        )
    }

    /// An event for a hit with the damage container `container`.
    #[must_use]
    pub const fn with_container(
        world: Arc<World>,
        entity_id: i32,
        damage_type: DamageType,
        container: DamageContainer,
    ) -> Self {
        Self {
            world,
            entity_id,
            damage: container,
            damage_type,
            cancelled: false,
        }
    }

    /// The damage container of the hit.
    #[must_use]
    pub const fn container(&self) -> &DamageContainer {
        &self.damage
    }

    /// The damage container of the hit, to add a reduction function to it.
    ///
    /// A handler changes the container, it does not replace it: a replacement drops the reduction
    /// functions, the source and the blocked damage that other handlers set.
    pub const fn container_mut(&mut self) -> &mut DamageContainer {
        &mut self.damage
    }

    /// The amount of damage taken.
    #[must_use]
    pub const fn damage(&self) -> f32 {
        self.damage.new_damage()
    }

    /// Sets the amount of damage taken, as [`DamageContainer::set_new_damage`] does.
    pub const fn set_damage(&mut self, damage: f32) {
        self.damage.set_new_damage(damage);
    }
}
