use super::{Entity, EntityBase, living::LivingEntity, projectile::owner::EntityReference};
use crate::server::Server;
use crate::world::World;
use core::f32;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::Block;
use pumpkin_data::BlockStateId;
use pumpkin_data::entity::EntityType;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::block::state_nbt::{block_state_from_nbt, block_state_to_nbt};
use std::{
    f64::consts::TAU,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{
            AtomicU32,
            Ordering::{self, Relaxed},
        },
    },
};

/// Vanilla `Entity.getAirDrag`, applied every tick.
const AIR_DRAG: f32 = 0.98;

// TODO: `usedPortal` damage calculator.
pub struct TNTEntity {
    entity: Entity,
    power: AtomicCell<f32>,
    fuse: AtomicU32,
    /// Whoever lit it, credited for the explosion.
    pub owner: EntityReference,
    /// Vanilla `PrimedTnt.getBlockState`, the block that the client draws.
    block_state: AtomicCell<BlockStateId>,
    /// A saved `block_state` of a block that is not here. It is written back unchanged.
    unread_block_state: Mutex<Option<NbtTag>>,
}

impl TNTEntity {
    /// Vanilla `PrimedTnt.DEFAULT_FUSE_TIME`.
    pub const DEFAULT_FUSE: u32 = 80;
    /// Vanilla `PrimedTnt.DEFAULT_EXPLOSION_POWER`.
    pub const DEFAULT_POWER: f32 = 4.0;

    pub const fn new(mut entity: Entity, power: f32, fuse: u32) -> Self {
        entity.blocks_building = true;
        Self {
            entity,
            power: AtomicCell::new(power),
            fuse: AtomicU32::new(fuse),
            owner: EntityReference::none(),
            block_state: AtomicCell::new(Block::TNT.default_state.id),
            unread_block_state: Mutex::new(None),
        }
    }

    pub(crate) fn is_about_to_explode(&self) -> bool {
        self.fuse.load(Relaxed) <= 1
    }

    /// Vanilla primed-TNT constructor: block centre plus the random launch impulse.
    pub fn primed(
        world: &Arc<World>,
        position: &BlockPos,
        fuse: u32,
        owner: Option<&Entity>,
    ) -> Arc<Self> {
        let pos = Vector3::new(
            f64::from(position.0.x) + 0.5,
            f64::from(position.0.y),
            f64::from(position.0.z) + 0.5,
        );
        let entity = Entity::new(world.clone(), pos, &EntityType::TNT);
        // TODO: vanilla rolls from `level.random`; same odds, not seed-reproducible.
        let rot = rand::random::<f64>() * TAU;
        entity
            .velocity
            .store(Vector3::new(-rot.sin() * 0.02, 0.2, -rot.cos() * 0.02));
        let tnt = Self::new(entity, Self::DEFAULT_POWER, fuse);
        tnt.owner.set_uuid(owner.map(|owner| owner.entity_uuid));
        Arc::new(tnt)
    }

    /// Vanilla `PrimedTnt.getRandomShortFuse`.
    #[must_use]
    pub fn random_short_fuse(fuse: u32) -> u32 {
        rand::random_range(0..(fuse / 4).max(1)) + fuse / 8
    }
}

impl EntityBase for TNTEntity {
    /// Vanilla `PrimedTnt.getOwner`: whoever lit it.
    fn get_owner_entity(&self) -> Option<Arc<dyn EntityBase>> {
        self.owner.get(&self.entity.world.load())
    }

    fn can_hit(&self) -> bool {
        !self.get_entity().is_removed()
    }

    /// Vanilla `PrimedTnt.addAdditionalSaveData`. Without it a chunk reload resets a
    /// nearly-detonated fuse and the TNT explodes late.
    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_short("fuse", self.fuse.load(Relaxed) as i16);
        let power = self.power.load();
        if (power - Self::DEFAULT_POWER).abs() > f32::EPSILON {
            nbt.put_float("explosion_power", power);
        }
        self.owner.write_nbt(nbt, "owner");
        let unread = self
            .unread_block_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        nbt.put(
            "block_state",
            unread
                .clone()
                .unwrap_or_else(|| NbtTag::Compound(block_state_to_nbt(self.block_state.load()))),
        );
    }

    /// Vanilla `PrimedTnt.readAdditionalSaveData`.
    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let fuse = nbt
            .get_numeric_short("fuse")
            .map_or(Self::DEFAULT_FUSE, |fuse| fuse.max(0) as u32);
        self.fuse.store(fuse, Relaxed);
        self.power.store(
            nbt.get_numeric_float("explosion_power")
                .unwrap_or(Self::DEFAULT_POWER)
                .clamp(0.0, 128.0),
        );
        self.owner.read_nbt(nbt, "owner");
        let saved = nbt.get("block_state");
        let state = saved.and_then(block_state_from_nbt);
        self.block_state
            .store(state.unwrap_or(Block::TNT.default_state.id));
        *self
            .unread_block_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = saved.filter(|_| state.is_none()).cloned();
    }

    fn tick(&self, caller: &dyn EntityBase, _server: &Server) {
        let entity = &self.entity;

        let mut velo = entity.velocity.load();
        velo.y -= self.get_gravity();
        entity.velocity.store(velo);

        entity.move_entity(caller, velo);
        entity.apply_effects_from_blocks(caller);

        // Read back what actually happened instead of reusing the pre-move value:
        // `move_entity` clamps on collision, and an explosion may have pushed us while we
        // were moving above. Air drag applies every tick, the ground factors on top of it.
        let drag = f64::from(AIR_DRAG);
        let velo = entity.velocity.load().multiply(drag, drag, drag);
        let velo = if entity.on_ground.load(Ordering::Relaxed) {
            velo.multiply(0.7, -0.5, 0.7)
        } else {
            velo
        };
        entity.velocity.store(velo);

        // Vanilla `setFuse` every tick; the tracker picks it up through `is_dirty`.
        let fuse = self.fuse.load(Relaxed).saturating_sub(1);
        self.fuse.store(fuse, Relaxed);
        entity.set_synced_data(
            pumpkin_data::tracked_data::tnt::FUSE_ID,
            VarInt(fuse as i32),
        );

        if fuse == 0 {
            entity.remove();
            let world = entity.world.load_full();
            if world.level_info.load().game_rules.tnt_explodes {
                // Vanilla `PrimedTnt.explode`: `getY(0.0625)`.
                let pos = entity.pos.load();
                let y = f64::from(entity.entity_type.dimension[1]).mul_add(0.0625, pos.y);
                world.explode_from(
                    caller,
                    Vector3::new(pos.x, y, pos.z),
                    self.power.load(),
                    crate::world::ExplosionInteraction::Tnt,
                );
            }
        } else {
            entity.update_fluid_state(caller);
        }
    }

    fn init_data_tracker(&self) {
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::tnt::FUSE_ID,
            VarInt(self.fuse.load(Relaxed) as i32),
        );
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::tnt::BLOCK_STATE_ID,
            VarInt(i32::from(self.block_state.load().as_u16())),
        );
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn get_gravity(&self) -> f64 {
        0.04
    }

    fn entity_bedrock_spawn_metadata(
        &self,
    ) -> Option<pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList> {
        let mut meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        let fuse = self.fuse.load(Ordering::Relaxed) as i32;
        meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::FUSE_TIME,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int(fuse),
        );
        Some(meta)
    }

    fn bedrock_y_offset(&self) -> f64 {
        0.49
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestServer;
    use pumpkin_data::dimension::Dimension;

    fn tnt(world: &Arc<World>) -> TNTEntity {
        let entity = Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::TNT,
        );
        TNTEntity::new(entity, TNTEntity::DEFAULT_POWER, TNTEntity::DEFAULT_FUSE)
    }

    fn round_trip(world: &Arc<World>, state: Option<NbtTag>) -> NbtCompound {
        let mut loaded = NbtCompound::new();
        if let Some(state) = state {
            loaded.put("block_state", state);
        }
        let entity = tnt(world);
        entity.read_custom_nbt(&loaded);
        let mut saved = NbtCompound::new();
        entity.write_custom_nbt(&mut saved);
        saved
            .get_compound("block_state")
            .cloned()
            .unwrap_or_default()
    }

    /// Vanilla `PrimedTnt` saves `block_state`; an unknown one stays in the save.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_state_survives_a_load_and_a_save() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);

        let mut stone = NbtCompound::new();
        stone.put_string("id", "minecraft:stone".to_string());
        let compound = NbtTag::Compound(stone.clone());
        assert_eq!(round_trip(&world, Some(compound)), stone);

        let name = NbtTag::String("minecraft:stone".into());
        assert_eq!(round_trip(&world, Some(name)), stone);

        let mut modded = NbtCompound::new();
        modded.put_string("id", "absent:charge".to_string());
        let compound = NbtTag::Compound(modded.clone());
        assert_eq!(round_trip(&world, Some(compound)), modded);

        assert_eq!(
            round_trip(&world, None).get_string("id"),
            Some("minecraft:tnt")
        );
    }
}
