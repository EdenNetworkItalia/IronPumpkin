use super::ParrotEntity;
use crate::entity::{
    EntityBase,
    ai::goal::{Controls, Goal},
    mob::Mob,
    passive::tamable::TamableAnimal,
};
use pumpkin_nbt::compound::NbtCompound;
use std::sync::{Weak, atomic::Ordering::Relaxed};

const RIDE_COOLDOWN: i32 = 100;

pub(super) struct LandOnShoulderGoal {
    parrot: Weak<ParrotEntity>,
    perched: bool,
}

impl LandOnShoulderGoal {
    pub(super) const fn new(parrot: Weak<ParrotEntity>) -> Self {
        Self {
            parrot,
            perched: false,
        }
    }
}

impl Goal for LandOnShoulderGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        let Some(parrot) = self.parrot.upgrade() else {
            return false;
        };
        let e = parrot.get_entity();
        let world = e.world.load();
        let Some(owner) = parrot
            .get_owner()
            .and_then(|id| world.get_player_by_uuid(id))
        else {
            return false;
        };
        !parrot.is_ordered_to_sit()
            && e.tick_count.load(Relaxed) > RIDE_COOLDOWN
            && !owner.is_spectator()
            && !owner.get_entity().is_in_water()
            && !owner.get_entity().is_in_powder_snow()
            && !owner
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .flying
    }
    fn start(&mut self, _mob: &dyn Mob) {
        self.perched = false;
    }
    fn tick(&mut self, _mob: &dyn Mob) {
        let Some(parrot) = self.parrot.upgrade() else {
            return;
        };
        let e = parrot.get_entity();
        if self.perched || parrot.is_in_sitting_pose() || e.is_leashed() {
            return;
        }
        let world = e.world.load();
        let Some(owner) = parrot
            .get_owner()
            .and_then(|id| world.get_player_by_uuid(id))
        else {
            return;
        };
        if e.bounding_box
            .load()
            .intersects(&owner.get_entity().bounding_box.load())
        {
            let mut nbt = NbtCompound::new();
            // The passengers stay in the world.
            EntityBase::save_nbt_alone(parrot.as_ref(), &mut nbt);
            nbt.put_string("id", "minecraft:parrot".to_string());
            if owner.accept_shoulder_parrot(nbt) {
                self.perched = true;
                e.remove();
            }
        }
    }
    fn can_stop(&self) -> bool {
        !self.perched
    }
    fn controls(&self) -> Controls {
        Controls::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use uuid::Uuid;

    /// The parrot goes to the player file, and what it carries stays in the world.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_parrot_takes_no_copy_of_its_passenger_to_the_shoulder()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        let pos = Vector3::new(8.5, 64.0, 8.5);
        player.get_entity().set_pos(pos);
        player.get_entity().on_ground.store(true, Relaxed);
        let parrot = ParrotEntity::new(Entity::new(world.clone(), pos, &EntityType::PARROT));
        parrot.set_owner(Some(player.gameprofile.id));
        let rider = Uuid::new_v4();
        let mut record = NbtCompound::new();
        record.put_string("id", "gone:rider".to_owned());
        record.put_uuid("UUID", rider);
        parrot.get_entity().keep_unread_passenger(record);
        assert!(world.spawn_entity(parrot.clone()));

        LandOnShoulderGoal::new(std::sync::Arc::downgrade(&parrot)).tick(parrot.as_ref());
        assert!(parrot.get_entity().is_removed(), "not on the shoulder");
        world.save().await?;
        let mut saved = NbtCompound::new();
        player.save_nbt(&mut saved);
        let shoulder = saved
            .get_compound("ShoulderEntityLeft")
            .ok_or("no parrot on the shoulder")?;
        assert!(!shoulder.has("Passengers"));
        let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
        let uuids: Vec<_> = chunk
            .data
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.get_uuid("UUID"))
            .collect();
        assert_eq!(uuids, [Some(rider)]);
        server.shutdown().await;
        Ok(())
    }
}
