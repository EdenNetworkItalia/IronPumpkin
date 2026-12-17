<<<<<<< HEAD
use super::EnderDragonPhase;
use crate::entity::boss::ender_dragon::{DEATH_TIMER_MAX, EnderDragonEntity, Vector3Ext};
use crate::entity::experience_orb::ExperienceOrbEntity;
use pumpkin_data::particle::Particle;
use pumpkin_data::world::WorldEvent;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
=======
use super::{EnderDragonEntity, Phase};
use pumpkin_world::chunk::ChunkHeightmapType;
>>>>>>> upstream/master

impl Phase {
    pub(super) fn die(&self, dragon: &EnderDragonEntity) {
        self.flight()
            .target
            .get_or_insert_with(|| dragon.podium(ChunkHeightmapType::MotionBlocking).to_f64());
        dragon
            .mob_entity
            .living_entity
            .set_health(if self.needs_new_target(dragon) {
                0.0
            } else {
<<<<<<< HEAD
                dragon.mob_entity.living_entity.health.store(0.0);
            }
        }

        // 3. The death sound is a global level event, `ServerLevel.globalLevelEvent(1028, ..)`:
        // every player hears it, not only the players within 16 blocks.
        if death_time == 1 && !entity.is_silent() {
            world.sync_global_world_event(
                WorldEvent::SoundDragonDeath,
                BlockPos::floored_v(pos),
                0,
            );
        }

        // 4. Explosion particles matching doClientTick (every 10 ticks and during final ticks)
        if death_time % 10 == 0 || (180..=200).contains(&death_time) {
            let xo = (rand::random::<f32>() - 0.5) * 8.0;
            let yo = (rand::random::<f32>() - 0.5) * 4.0;
            let zo = (rand::random::<f32>() - 0.5) * 8.0;
            world.spawn_particle(
                Vector3::new(
                    pos.x + xo as f64,
                    pos.y + 2.0 + yo as f64,
                    pos.z + zo as f64,
                ),
                Vector3::new(0.0, 0.0, 0.0),
                0.0,
                1,
                Particle::ExplosionEmitter,
            );
        }

        // 5. Spawn experience orbs
        let xp_count = if let Some(ref fight_mutex) = world.dragon_fight
            && !fight_mutex
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .has_previously_killed_dragon()
        {
            12000
        } else {
            500
        };

        if death_time > 150 && death_time % 5 == 0 {
            ExperienceOrbEntity::spawn(&world, pos, (xp_count as f32 * 0.08) as u32);
        }

        entity.velocity.store(Vector3::new(0.0, 0.1, 0.0));

        // 6. Complete death sequence at DEATH_TIMER_MAX
        if death_time >= DEATH_TIMER_MAX {
            ExperienceOrbEntity::spawn(&world, pos, (xp_count as f32 * 0.2) as u32);

            if let Some(ref fight_mutex) = world.dragon_fight {
                fight_mutex
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .set_dragon_killed(&world, entity.entity_uuid);
            }
            for part in &dragon.parts {
                part.entity.remove();
            }
            // `EnderDragon.tickDeath`: removes the dragon, then emits `entity_die`.
            entity.kill_and_emit_die(None);
        }
=======
                1.0
            });
>>>>>>> upstream/master
    }
}
