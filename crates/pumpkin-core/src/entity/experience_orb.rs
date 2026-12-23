use core::f32;
use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering},
};

use rand::RngExt as _;

use pumpkin_data::{damage::DamageType, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    vector3::{Axis, Vector3},
};

use crate::{
    block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION,
    server::Server,
    world::{
        World,
        entity_islands::{self, AuditedReach},
    },
};

use super::{Entity, EntityBase, living::LivingEntity, player::Player, weak_slot::WeakSlot};

pub struct ExperienceOrbEntity {
    entity: Entity,
    /// Vanilla `ExperienceOrb.DATA_VALUE`, NBT `Value` as a short.
    value: AtomicI32,
    health: AtomicI32,
    /// Vanilla `ExperienceOrb.age`, NBT `Age` as a short.
    orb_age: AtomicI32,
    /// Vanilla `ExperienceOrb.count`, NBT `Count`: the awards of `value` that the orb still holds.
    /// It is 0 once the orb merged into another orb or a player took the last award, so a
    /// concurrent merge never adds to an orb that is gone.
    count: AtomicI32,
    following_player: WeakSlot<Player>,
}

impl ExperienceOrbEntity {
    /// The experience of the orb and the orbs merged into it: `value` times `count`.
    #[cfg(test)]
    pub(crate) fn experience_amount(&self) -> u32 {
        u32::try_from(self.value().saturating_mul(self.count())).unwrap_or(0)
    }

    const AIR_DRAG: f32 = 0.98;
    const DEFAULT_HEALTH: i32 = 5;
    const DEFAULT_COUNT: i32 = 1;
    /// Vanilla `ExperienceOrb.LIFETIME`.
    const LIFETIME: i32 = 6000;
    /// Vanilla `ExperienceOrb.ENTITY_SCAN_PERIOD`.
    const ENTITY_SCAN_PERIOD: i32 = 20;
    /// Vanilla `ExperienceOrb.ORB_GROUPS_PER_AREA`.
    const ORB_GROUPS_PER_AREA: i32 = 40;
    /// Vanilla `ExperienceOrb.ORB_MERGE_DISTANCE`.
    const ORB_MERGE_DISTANCE: f64 = 0.5;
    /// The scan distance that `ExperienceOrb.followNearbyPlayer` gives `XpOrbTargetingEvent`.
    const FOLLOW_SCAN_DISTANCE: f64 = 8.0;

    pub fn new(entity: Entity, amount: u32) -> Self {
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self {
            entity,
            value: AtomicI32::new(i32::try_from(amount).unwrap_or(i32::MAX)),
            health: AtomicI32::new(Self::DEFAULT_HEALTH),
            orb_age: AtomicI32::new(0),
            count: AtomicI32::new(Self::DEFAULT_COUNT),
            following_player: WeakSlot::new(),
        }
    }

    /// Vanilla `ExperienceOrb.getValue`.
    pub fn value(&self) -> i32 {
        self.value.load(Ordering::Relaxed)
    }

    /// Vanilla `ExperienceOrb.count`.
    pub fn count(&self) -> i32 {
        self.count.load(Ordering::Relaxed)
    }

    /// Vanilla `ExperienceOrb.age`.
    pub fn age(&self) -> i32 {
        self.orb_age.load(Ordering::Relaxed)
    }

    pub fn spawn(world: &Arc<World>, position: Vector3<f64>, amount: u32) {
        Self::spawn_with_direction(world, position, Vector3::new(0.0, 0.0, 0.0), amount);
    }

    /// Spawns a single orb with `amount`, like vanilla `new ExperienceOrb(level, pos, Vec3.ZERO, amount)`.
    pub fn spawn_single(world: &Arc<World>, position: Vector3<f64>, amount: u32) {
        if amount == 0 {
            return;
        }
        let orb = Arc::new(Self::new_with_direction(
            world,
            position,
            Vector3::new(0.0, 0.0, 0.0),
            amount,
        ));
        world.spawn_entity(orb);
    }

    fn new_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) -> Self {
        let entity = Entity::new(world.clone(), position, &EntityType::EXPERIENCE_ORB);
        let orb = Self::new(entity, amount);
        let mut velocity = Vector3::new(
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
            rand::random::<f64>() * 0.2 * 2.0,
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
        );
        if direction.length_squared() > 0.0 && direction.dot(&velocity) < 0.0 {
            velocity = velocity.multiply(-1.0, -1.0, -1.0);
        }
        let size = orb.entity.bounding_box.load().get_average_side_length();
        let offset = direction.normalize() * (size * 0.5);
        orb.entity.set_pos(position.add(&offset));
        orb.entity.set_velocity(velocity);
        if !world.is_space_empty(orb.entity.bounding_box.load()) {
            orb.unstuck_if_possible(size);
        }
        orb
    }

    fn unstuck_if_possible(&self, max_distance: f64) {
        let bounding_box = self.entity.bounding_box.load();
        let size = bounding_box.max - bounding_box.min;
        let center = (bounding_box.min + bounding_box.max) * 0.5;
        let half_distance = Vector3::new(max_distance, max_distance, max_distance) * 0.5;
        let allowed_centers = BoundingBox {
            min: center - half_distance,
            max: center + half_distance,
        };
        let world = self.entity.world.load();
        let (mut collisions, _) =
            world.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), self);
        {
            let border = world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let half = border.new_diameter * 0.5;
            let epsilon = f64::from(1.0e-5f32);
            collisions.retain(|shape| {
                shape.min.x >= border.center_x - half
                    && shape.max.x - epsilon < border.center_x + half
                    && shape.min.z >= border.center_z - half
                    && shape.max.z - epsilon < border.center_z + half
            });
        };
        let expanded_collisions = collisions
            .into_iter()
            .map(|shape| shape.expand(size.x * 0.5, size.y * 0.5, size.z * 0.5));
        if let Some(position) = closest_free_center(allowed_centers, center, expanded_collisions) {
            self.entity
                .set_pos(position.add_raw(0.0, -size.y * 0.5, 0.0));
        }
    }

    /// Vanilla `ExperienceOrb.awardWithDirection`: splits `amount` into orbs of the vanilla sizes,
    /// and adds each one to an orb nearby when one can take it.
    pub fn spawn_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) {
        let mut amount = amount;
        while amount > 0 {
            let i = Self::round_to_orb_size(amount);
            amount -= i;
            let value = i32::try_from(i).unwrap_or(i32::MAX);
            if !Self::try_merge_to_existing(world, position, value) {
                let orb = Arc::new(Self::new_with_direction(world, position, direction, i));
                world.spawn_entity(orb);
            }
        }
    }

    /// Vanilla `ExperienceOrb.tryMergeToExisting`: the first orb of the area that matches the
    /// random group and the value takes one more award, and its age restarts.
    fn try_merge_to_existing(world: &World, position: Vector3<f64>, value: i32) -> bool {
        let half = 0.5;
        let area = BoundingBox::new(
            position.sub_raw(half, half, half),
            position.add_raw(half, half, half),
        );
        let id = rand::rng().random_range(0..Self::ORB_GROUPS_PER_AREA);
        for other in world.get_entities_of_type_at_box(&area, Self::is_orb_type) {
            if let Some(orb) = Self::of(&other)
                && Self::can_merge_with(orb, id, value)
                && orb.add_award()
            {
                orb.orb_age.store(0, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    const fn is_orb_type(entity_type: &'static EntityType) -> bool {
        entity_type.id == EntityType::EXPERIENCE_ORB.id
    }

    fn of(entity: &Arc<dyn EntityBase>) -> Option<&Self> {
        entity.cast_any().downcast_ref::<Self>()
    }

    /// Vanilla `ExperienceOrb.canMerge(orb, id, value)`: an orb merges only with an orb of the
    /// same value whose entity id is in the same one of the 40 groups.
    fn can_merge_with(orb: &Self, id: i32, value: i32) -> bool {
        !orb.entity.is_removed()
            && orb.entity.entity_id.wrapping_sub(id) % Self::ORB_GROUPS_PER_AREA == 0
            && orb.value() == value
    }

    /// Vanilla `ExperienceOrb.canMerge(orb)`.
    fn can_merge(&self, orb: &Self) -> bool {
        !std::ptr::eq(self, orb) && Self::can_merge_with(orb, self.entity.entity_id, self.value())
    }

    /// Vanilla `ExperienceOrb.scanForMerges`.
    fn scan_for_merges(&self) {
        let area = self.entity.bounding_box.load().expand(
            Self::ORB_MERGE_DISTANCE,
            Self::ORB_MERGE_DISTANCE,
            Self::ORB_MERGE_DISTANCE,
        );
        let world = self.entity.world.load();
        let orbs: Vec<_> = world
            .get_entities_of_type_at_box(&area, Self::is_orb_type)
            .into_iter()
            .filter(|other| Self::of(other).is_some_and(|orb| self.can_merge(orb)))
            .collect();
        for other in &orbs {
            if let Some(orb) = Self::of(other) {
                self.merge(orb);
            }
        }
    }

    /// Vanilla `ExperienceOrb.merge`.
    fn merge(&self, orb: &Self) {
        let taken = orb.count.swap(0, Ordering::AcqRel);
        if taken <= 0 {
            return;
        }
        self.count.fetch_add(taken, Ordering::AcqRel);
        self.orb_age
            .fetch_min(orb.orb_age.load(Ordering::Relaxed), Ordering::Relaxed);
        orb.entity.remove();
    }

    /// Vanilla `orb.count++`. Fails when the orb has no award left.
    fn add_award(&self) -> bool {
        self.count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then(|| count.saturating_add(1))
            })
            .is_ok()
    }

    /// Vanilla `this.count--`: takes one award and returns the awards that are left, or `None`
    /// when the orb has none.
    fn take_award(&self) -> Option<i32> {
        self.count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count > 0).then(|| count - 1)
            })
            .ok()
            .map(|before| before - 1)
    }

    /// Vanilla `ExperienceOrb.followNearbyPlayer`
    /// accelerate towards a player within 8 blocks.
    fn follow_nearby_player(&self) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let lost = self.following_player.get().is_none_or(|player| {
            player.get_entity().is_removed()
                || player.is_spectator()
                || player.get_entity().pos.load().squared_distance_to_vec(&pos) > 64.0
        });
        if lost {
            // Vanilla `Level.getNearestPlayer(entity, 8.0)` skips spectators only: a dying player
            // that is the nearest makes the orb follow nobody.
            let nearest = crate::plugin::entity_events::xp_orb_target(
                entity,
                Self::FOLLOW_SCAN_DISTANCE,
                || {
                    entity.world.load().get_nearest_player(
                        pos,
                        Self::FOLLOW_SCAN_DISTANCE,
                        |player| !player.is_spectator(),
                    )
                },
            );
            match nearest {
                Some(player)
                    if !player.is_spectator() && !player.living_entity.is_dead_or_dying() =>
                {
                    self.following_player.set(&player);
                }
                _ => self.following_player.clear(),
            }
        }
        let Some(player) = self.following_player.get() else {
            return;
        };

        let target = player.get_entity();
        let target_pos = target
            .pos
            .load()
            .add_raw(0.0, target.get_eye_height() / 2.0, 0.0);
        let delta = target_pos.sub(&pos);
        let power = 1.0 - delta.length() / 8.0;
        entity
            .velocity
            .store(entity.velocity.load() + delta.normalize() * (power * power * 0.1));
        entity.velocity_dirty.store(true, Ordering::SeqCst);
    }

    const fn round_to_orb_size(value: u32) -> u32 {
        if value >= 2477 {
            2477
        } else if value >= 1237 {
            1237
        } else if value >= 617 {
            617
        } else if value >= 307 {
            307
        } else if value >= 149 {
            149
        } else if value >= 73 {
            73
        } else if value >= 37 {
            37
        } else if value >= 17 {
            17
        } else if value >= 7 {
            7
        } else if value >= 3 {
            3
        } else {
            1
        }
    }
}

fn closest_free_center(
    allowed_centers: BoundingBox,
    center: Vector3<f64>,
    collisions: impl Iterator<Item = BoundingBox>,
) -> Option<Vector3<f64>> {
    // Subtract expanded collision boxes, matching vanilla's ONLY_FIRST shape operation.
    let mut free_boxes = vec![allowed_centers];
    for collision in collisions {
        let mut remaining = Vec::new();
        for mut free in free_boxes {
            if !free.intersects(&collision) {
                remaining.push(free);
                continue;
            }
            for axis in [Axis::X, Axis::Y, Axis::Z] {
                if free.min.get_axis(axis) < collision.min.get_axis(axis) {
                    let mut piece = free;
                    piece.max.set_axis(axis, collision.min.get_axis(axis));
                    remaining.push(piece);
                    free.min.set_axis(axis, collision.min.get_axis(axis));
                }
                if free.max.get_axis(axis) > collision.max.get_axis(axis) {
                    let mut piece = free;
                    piece.min.set_axis(axis, collision.max.get_axis(axis));
                    remaining.push(piece);
                    free.max.set_axis(axis, collision.max.get_axis(axis));
                }
            }
        }
        free_boxes = remaining;
    }
    free_boxes
        .into_iter()
        .map(|free| {
            Vector3::new(
                center.x.clamp(free.min.x, free.max.x),
                center.y.clamp(free.min.y, free.max.y),
                center.z.clamp(free.min.z, free.max.z),
            )
        })
        .min_by(|a, b| {
            a.squared_distance_to_vec(&center)
                .total_cmp(&b.squared_distance_to_vec(&center))
        })
}

impl EntityBase for ExperienceOrbEntity {
    /// Vanilla `ExperienceOrb.doWaterSplashEffect` does nothing.
    fn do_water_splash_effect(&self, _caller: &dyn EntityBase) {}

    fn audited_reach(&self) -> Option<AuditedReach> {
        let entity = &self.entity;
        let world = entity.world.load();
        let fluid_push = super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let mut reach = AuditedReach {
            bounding_box: entity.bounding_box.load(),
            motion: (
                velocity.x.hypot(velocity.z) + fluid_push,
                velocity.y.abs() + self.get_gravity() + SURFACE_UPWARD_ACCELERATION + fluid_push,
            ),
            entities: Self::ORB_MERGE_DISTANCE,
            players: 0.0,
            block_reads: 1.0,
            route: None,
            changes_blocks: false,
            global: false,
            links: entity_islands::links_of(self),
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_short("Health", self.health.load(Ordering::Relaxed) as i16);
        nbt.put_short("Age", self.orb_age.load(Ordering::Relaxed) as i16);
        nbt.put_short("Value", self.value() as i16);
        nbt.put_int("Count", self.count());
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.health.store(
            nbt.get_short("Health")
                .map_or(Self::DEFAULT_HEALTH, i32::from),
            Ordering::Relaxed,
        );
        self.orb_age
            .store(nbt.get_short("Age").map_or(0, i32::from), Ordering::Relaxed);
        self.value.store(
            nbt.get_short("Value").map_or(0, i32::from),
            Ordering::Relaxed,
        );
        // `ExtraCodecs.POSITIVE_INT`: a count below 1 reads as the default.
        self.count.store(
            nbt.get_int("Count")
                .filter(|count| *count > 0)
                .unwrap_or(Self::DEFAULT_COUNT),
            Ordering::Relaxed,
        );
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = &self.entity;
        entity.tick(caller, server);
        let bounding_box = entity.bounding_box.load();

        let original_velo = entity.velocity.load();

        let mut velo = original_velo;

        let no_physics = !self
            .entity
            .world
            .load()
            .is_space_empty(bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7));
        self.entity.no_physics.store(no_physics, Ordering::Relaxed);
        // TODO: isSubmergedIn
        if !no_physics {
            velo.y -= self.get_gravity();
        }

        entity.velocity.store(velo);
        if entity.tick_count.load(Ordering::Relaxed) % Self::ENTITY_SCAN_PERIOD == 1 {
            self.scan_for_merges();
        }
        self.follow_nearby_player();
        let velo = entity.velocity.load();

        entity.move_entity(caller, velo);

        entity.apply_effects_from_blocks(caller);

        let on_ground = entity.on_ground.load(Ordering::Relaxed);
        let mut friction = Self::AIR_DRAG;
        if on_ground {
            let pos = entity.get_on_pos_with_offset(0.999_999);
            let block = entity.world.load().get_block(&pos);
            friction *= block.slipperiness;
        }
        let mut velocity = entity.velocity.load() * f64::from(friction);
        if on_ground && velo.y < -self.get_gravity() {
            velocity.y = -velo.y * 0.4;
        }
        entity.velocity.store(velocity);

        let age = self.orb_age.fetch_add(1, Ordering::Relaxed) + 1;
        if age >= Self::LIFETIME {
            // A late `add_award` of another island must fail and spawn an orb of its own.
            self.count.store(0, Ordering::Release);
            entity.remove();
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn receives_player_touch(&self) -> bool {
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }

        let event_world = self.entity.world.load_full();
        let mut event = crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::new(
            event_world.clone(),
            self.entity.entity_id,
            damage_type,
            amount,
        );
        if let Some(server) = event_world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return false;
        }
        if !event.damage().is_finite() || event.damage() <= 0.0 {
            return false;
        }

        self.entity.velocity_dirty.store(true, Ordering::Relaxed);
        let mut health = self.health.load(Ordering::Relaxed);
        loop {
            let remaining = (health as f32 - event.damage()) as i32;
            match self.health.compare_exchange_weak(
                health,
                remaining,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    if remaining <= 0 {
                        self.entity.remove();
                    }
                    return true;
                }
                Err(current) => health = current,
            }
        }
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        let ready = player
            .experience_pick_up_delay
            .try_lock()
            .is_ok_and(|delay| *delay == 0);
        if ready
            && crate::plugin::player_events::pickup_xp_cancelled(
                player,
                self.entity.entity_id,
                u32::try_from(self.value()).unwrap_or_default(),
            )
        {
            return;
        }
        let can_pickup = if ready
            && let Ok(mut delay) = player.experience_pick_up_delay.try_lock()
            && *delay == 0
        {
            *delay = 2;
            true
        } else {
            false
        };
        if can_pickup {
            // Vanilla `ExperienceOrb.playerTouch` awards `value` once and takes one off `count`.
            let Some(left) = self.take_award() else {
                return;
            };
            player.living_entity.pickup(&self.entity, 1);
            let remaining = player.apply_mending_from_xp(self.value());
            if remaining > 0 {
                player.add_experience_points(remaining);
            }
            if left == 0 {
                self.entity.remove();
            }
        }
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }
    fn get_gravity(&self) -> f64 {
        0.03
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstuck_selects_nearest_free_center_and_leaves_enclosed_orbs_in_place() {
        let allowed = BoundingBox {
            min: Vector3::new(0.0, 0.0, 0.0),
            max: Vector3::new(1.0, 1.0, 1.0),
        };
        let center = Vector3::new(0.5, 0.5, 0.5);
        let wall = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(0.75, 2.0, 2.0),
        };
        let floor = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(2.0, 0.625, 2.0),
        };
        assert_eq!(
            closest_free_center(allowed, center, [wall, floor].into_iter()),
            Some(Vector3::new(0.75, 0.625, 0.5))
        );
        assert_eq!(
            closest_free_center(allowed, center, [allowed].into_iter()),
            None
        );
    }
}
