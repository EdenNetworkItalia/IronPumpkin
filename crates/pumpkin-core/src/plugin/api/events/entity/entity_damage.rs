use pumpkin_data::damage::DamageType;
use pumpkin_macros::{Event, cancellable};

use crate::plugin::api::events::living::DamageContainer;

/// An event that occurs when an entity takes damage.
///
/// `NeoForge`: `LivingIncomingDamageEvent`. `damage` is `setAmount`, and `container` is
/// `getContainer()`: a handler adds a reduction function to it with
/// [`DamageContainer::add_modifier`], and sets the post attack invulnerability ticks. A handler
/// that changes both `damage` and the damage of the container gets the value of `damage`. Only a
/// damage of a living entity has the container; the other entities ignore it.
#[cancellable]
#[derive(Event, Clone)]
pub struct EntityDamageEvent {
    /// The ID of the entity taking damage.
    pub entity_id: i32,

    /// The amount of damage taken.
    pub damage: f32,

    /// The damage type.
    pub damage_type: DamageType,

    /// The damage container of the hit.
    pub container: DamageContainer,
}

impl EntityDamageEvent {
    #[must_use]
    pub fn new(entity_id: i32, damage_type: DamageType, damage_amount: f32) -> Self {
        Self::with_container(
            entity_id,
            damage_type,
            damage_amount,
            DamageContainer::new(damage_amount),
        )
    }

    /// An event for a hit with the damage container `container`.
    #[must_use]
    pub const fn with_container(
        entity_id: i32,
        damage_type: DamageType,
        damage_amount: f32,
        container: DamageContainer,
    ) -> Self {
        Self {
            entity_id,
            damage: damage_amount,
            damage_type,
            container,
            cancelled: false,
        }
    }
}
