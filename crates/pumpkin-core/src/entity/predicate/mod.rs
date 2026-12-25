use crate::entity::{Entity, EntityBase};

pub enum EntityPredicate<'a> {
    ValidEntity,
    ValidLivingEntity,
    NotMounted,
    ValidInventories,
    ExceptCreativeOrSpectator,
    ExceptSpectator,
    CanCollide,
    CanHit,
    /// Vanilla `EntitySelector.notRiding`.
    NotRiding(&'a Entity),
}

impl EntityPredicate<'_> {
    /// Vanilla `EntitySelector`. Give it the entity itself: its [`Entity`] alone is no player and no
    /// living entity.
    #[must_use]
    pub fn test(&self, entity: &dyn EntityBase) -> bool {
        match self {
            EntityPredicate::ValidEntity => entity.is_entity_alive(),
            EntityPredicate::ValidLivingEntity => {
                entity.is_entity_alive() && entity.get_living_entity().is_some()
            }
            EntityPredicate::NotMounted => {
                let base = entity.get_entity();
                entity.is_entity_alive() && !base.has_passengers() && !base.has_vehicle()
            }
            EntityPredicate::ValidInventories => {
                // TODO: implement
                false
            }
            EntityPredicate::ExceptCreativeOrSpectator => !entity
                .get_player()
                .is_some_and(|player| player.is_spectator() || player.is_creative()),
            EntityPredicate::ExceptSpectator => !entity.is_spectator(),
            EntityPredicate::CanCollide => {
                EntityPredicate::ExceptSpectator.test(entity) && entity.is_collidable(None)
            }
            EntityPredicate::CanHit => {
                EntityPredicate::ExceptSpectator.test(entity) && entity.can_hit()
            }
            EntityPredicate::NotRiding(target_entity) => {
                let mut vehicle = entity.get_entity().get_vehicle();
                while let Some(current) = vehicle {
                    let current = current.get_entity();
                    if current.entity_id == target_entity.entity_id {
                        return false;
                    }
                    vehicle = current.get_vehicle();
                }
                true
            }
        }
    }
}
