//! The v0.2 conversions of the `NeoForge` 26.3 entity, mob and spawn events (`event.entity` and
//! the mob and spawn events of `event.entity.living`).
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use std::sync::Arc;

use pumpkin_core::{
    entity::projectile::ProjectileHit,
    plugin::level::{
        EndermanAngerEvent, EntityEventEnteringSection, EntityEventEntityConstructing,
        EntityInvulnerabilityCheckEvent, EntityLeaveLevelEvent, EntityMobGriefingEvent,
        EntitySpawnReason, EntityStruckByLightningEvent, EntityTeleportEventSpreadPlayersCommand,
        MobDespawnEvent, MobDespawnResult, MobSpawnEventPositionCheck,
        MobSpawnEventSpawnPlacementCheck, MobSpawnResult, MobSplitEvent, ProjectileImpactEvent,
        SpawnClusterSizeEvent, XpOrbTargetingEvent,
    },
};
use pumpkin_wasm_host_common::state::PluginHostState;

use crate::{
    events::{
        CleanupEvent, ToFromWasmEvent, from_wasm_position,
        neoforge::{add, discard},
        to_wasm_block_position, to_wasm_entity_type, to_wasm_position,
    },
    living_entity::to_wit_damage_type,
    mob::to_wit_block_direction,
    pumpkin::plugin::neoforge_events::{
        EndermanAngerEventData, EntityEventEnteringSectionData, EntityEventEntityConstructingData,
        EntityInvulnerabilityCheckEventData, EntityLeaveLevelEventData, EntityMobGriefingEventData,
        EntitySpawnReason as WitEntitySpawnReason, EntityStruckByLightningEventData,
        EntityTeleportEventSpreadPlayersCommandData, MobDespawnEventData,
        MobDespawnResult as WitMobDespawnResult, MobSpawnEventPositionCheckData,
        MobSpawnEventSpawnPlacementCheckData, MobSpawnResult as WitMobSpawnResult,
        MobSplitEventData, ProjectileBlockHit, ProjectileEntityHit,
        ProjectileHit as WitProjectileHit, ProjectileImpactEventData, SpawnClusterSizeEventData,
        XpOrbTarget as WitXpOrbTarget, XpOrbTargetingEventData,
    },
    uuid::UuidExt,
};

const fn to_wasm_spawn_reason(reason: EntitySpawnReason) -> WitEntitySpawnReason {
    match reason {
        EntitySpawnReason::Natural => WitEntitySpawnReason::Natural,
        EntitySpawnReason::ChunkGeneration => WitEntitySpawnReason::ChunkGeneration,
        EntitySpawnReason::Spawner => WitEntitySpawnReason::Spawner,
        EntitySpawnReason::Structure => WitEntitySpawnReason::Structure,
        EntitySpawnReason::Breeding => WitEntitySpawnReason::Breeding,
        EntitySpawnReason::MobSummoned => WitEntitySpawnReason::MobSummoned,
        EntitySpawnReason::Jockey => WitEntitySpawnReason::Jockey,
        EntitySpawnReason::Event => WitEntitySpawnReason::Event,
        EntitySpawnReason::Conversion => WitEntitySpawnReason::Conversion,
        EntitySpawnReason::Reinforcement => WitEntitySpawnReason::Reinforcement,
        EntitySpawnReason::Triggered => WitEntitySpawnReason::Triggered,
        EntitySpawnReason::Bucket => WitEntitySpawnReason::Bucket,
        EntitySpawnReason::SpawnItemUse => WitEntitySpawnReason::SpawnItemUse,
        EntitySpawnReason::Command => WitEntitySpawnReason::Command,
        EntitySpawnReason::Dispenser => WitEntitySpawnReason::Dispenser,
        EntitySpawnReason::Patrol => WitEntitySpawnReason::Patrol,
        EntitySpawnReason::TrialSpawner => WitEntitySpawnReason::TrialSpawner,
        EntitySpawnReason::Load => WitEntitySpawnReason::Load,
        EntitySpawnReason::DimensionTravel => WitEntitySpawnReason::DimensionTravel,
    }
}

const fn to_wasm_spawn_result(result: MobSpawnResult) -> WitMobSpawnResult {
    match result {
        MobSpawnResult::Succeed => WitMobSpawnResult::Succeed,
        MobSpawnResult::Default => WitMobSpawnResult::Default,
        MobSpawnResult::Fail => WitMobSpawnResult::Fail,
    }
}

const fn from_wasm_spawn_result(result: WitMobSpawnResult) -> MobSpawnResult {
    match result {
        WitMobSpawnResult::Succeed => MobSpawnResult::Succeed,
        WitMobSpawnResult::Default => MobSpawnResult::Default,
        WitMobSpawnResult::Fail => MobSpawnResult::Fail,
    }
}

const fn to_wasm_despawn_result(result: MobDespawnResult) -> WitMobDespawnResult {
    match result {
        MobDespawnResult::Allow => WitMobDespawnResult::Allow,
        MobDespawnResult::Default => WitMobDespawnResult::Default,
        MobDespawnResult::Deny => WitMobDespawnResult::Deny,
    }
}

const fn from_wasm_despawn_result(result: WitMobDespawnResult) -> MobDespawnResult {
    match result {
        WitMobDespawnResult::Allow => MobDespawnResult::Allow,
        WitMobDespawnResult::Default => MobDespawnResult::Default,
        WitMobDespawnResult::Deny => MobDespawnResult::Deny,
    }
}

fn to_wasm_projectile_hit(hit: &ProjectileHit, state: &mut PluginHostState) -> WitProjectileHit {
    match hit {
        ProjectileHit::Block {
            pos, face, hit_pos, ..
        } => WitProjectileHit::Block(ProjectileBlockHit {
            block_pos: to_wasm_block_position(*pos),
            face: to_wit_block_direction(*face),
            location: to_wasm_position(*hit_pos),
        }),
        ProjectileHit::Entity {
            entity, hit_pos, ..
        } => WitProjectileHit::Entity(ProjectileEntityHit {
            entity: add(state, entity.clone()),
            location: to_wasm_position(*hit_pos),
        }),
    }
}

impl ToFromWasmEvent for EntityLeaveLevelEvent {
    type Wit = EntityLeaveLevelEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EntityLeaveLevelEventData {
        EntityLeaveLevelEventData {
            entity: add(state, self.entity.clone()),
            target_world: add(state, self.world.clone()),
        }
    }

    fn apply_wasm_event(&mut self, data: EntityLeaveLevelEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
    }

    fn from_wasm_event(_data: EntityLeaveLevelEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct EntityLeaveLevelEvent from WASM")
    }
}

impl ToFromWasmEvent for EntityMobGriefingEvent {
    type Wit = EntityMobGriefingEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EntityMobGriefingEventData {
        EntityMobGriefingEventData {
            entity: add(state, self.entity.clone()),
            mob_griefing_enabled: self.mob_griefing_enabled,
            can_grief: self.can_grief,
        }
    }

    fn apply_wasm_event(&mut self, data: EntityMobGriefingEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.can_grief = data.can_grief;
    }

    fn from_wasm_event(_data: EntityMobGriefingEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct EntityMobGriefingEvent from WASM")
    }
}

impl ToFromWasmEvent for EntityStruckByLightningEvent {
    type Wit = EntityStruckByLightningEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EntityStruckByLightningEventData {
        EntityStruckByLightningEventData {
            entity: add(state, self.entity.clone()),
            lightning: add(state, self.lightning.clone()),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityStruckByLightningEventData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(
        _data: EntityStruckByLightningEventData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct EntityStruckByLightningEvent from WASM")
    }
}

impl ToFromWasmEvent for EntityTeleportEventSpreadPlayersCommand {
    type Wit = EntityTeleportEventSpreadPlayersCommandData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> EntityTeleportEventSpreadPlayersCommandData {
        EntityTeleportEventSpreadPlayersCommandData {
            entity: add(state, self.entity.clone()),
            target_world: add(state, self.world.clone()),
            target: to_wasm_position(self.target),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityTeleportEventSpreadPlayersCommandData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        let target = from_wasm_position(data.target);
        // A position that is not finite would move the entity nowhere a client can follow.
        if target.x.is_finite() && target.y.is_finite() && target.z.is_finite() {
            self.target = target;
        }
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(
        _data: EntityTeleportEventSpreadPlayersCommandData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct EntityTeleportEventSpreadPlayersCommand from WASM")
    }
}

impl ToFromWasmEvent for ProjectileImpactEvent {
    type Wit = ProjectileImpactEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> ProjectileImpactEventData {
        let ray = to_wasm_projectile_hit(&self.ray, state);
        ProjectileImpactEventData {
            projectile: add(state, self.projectile.clone()),
            ray,
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: ProjectileImpactEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: ProjectileImpactEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct ProjectileImpactEvent from WASM")
    }
}

impl ToFromWasmEvent for EndermanAngerEvent {
    type Wit = EndermanAngerEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EndermanAngerEventData {
        EndermanAngerEventData {
            entity: add(state, self.entity.clone()),
            player: add(state, self.player.clone()),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: EndermanAngerEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: EndermanAngerEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct EndermanAngerEvent from WASM")
    }
}

impl ToFromWasmEvent for MobDespawnEvent {
    type Wit = MobDespawnEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> MobDespawnEventData {
        MobDespawnEventData {
            entity: add(state, self.entity.clone()),
            target_world: add(state, self.world.clone()),
            position: to_wasm_position(self.pos),
            result: to_wasm_despawn_result(self.result),
        }
    }

    fn apply_wasm_event(&mut self, data: MobDespawnEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.result = from_wasm_despawn_result(data.result);
    }

    fn from_wasm_event(_data: MobDespawnEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct MobDespawnEvent from WASM")
    }
}

impl ToFromWasmEvent for MobSpawnEventPositionCheck {
    type Wit = MobSpawnEventPositionCheckData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> MobSpawnEventPositionCheckData {
        MobSpawnEventPositionCheckData {
            entity: add(state, self.entity.clone()),
            target_world: add(state, self.world.clone()),
            position: to_wasm_position(self.pos),
            spawn_type: to_wasm_spawn_reason(self.spawn_type),
            spawner: self.spawner.map(to_wasm_block_position),
            result: to_wasm_spawn_result(self.result),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: MobSpawnEventPositionCheckData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        self.result = from_wasm_spawn_result(data.result);
    }

    fn from_wasm_event(
        _data: MobSpawnEventPositionCheckData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct MobSpawnEventPositionCheck from WASM")
    }
}

impl ToFromWasmEvent for MobSpawnEventSpawnPlacementCheck {
    type Wit = MobSpawnEventSpawnPlacementCheckData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> MobSpawnEventSpawnPlacementCheckData {
        MobSpawnEventSpawnPlacementCheckData {
            entity_type: to_wasm_entity_type(self.entity_type),
            target_world: add(state, self.world.clone()),
            spawn_type: to_wasm_spawn_reason(self.spawn_type),
            block_pos: to_wasm_block_position(self.pos),
            default_result: self.default_result,
            result: to_wasm_spawn_result(self.result),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: MobSpawnEventSpawnPlacementCheckData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        self.result = from_wasm_spawn_result(data.result);
    }

    fn from_wasm_event(
        _data: MobSpawnEventSpawnPlacementCheckData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct MobSpawnEventSpawnPlacementCheck from WASM")
    }
}

impl ToFromWasmEvent for MobSplitEvent {
    type Wit = MobSplitEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> MobSplitEventData {
        let children = self
            .children
            .iter()
            .map(|child| add(state, child.clone()))
            .collect();
        MobSplitEventData {
            parent: add(state, self.parent.clone()),
            children,
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: MobSplitEventData, state: &mut PluginHostState) {
        discard(state, &data.parent);
        // The guest can only hand back entities it holds, which may be live ones. Only the
        // children of the event are new entities that the server may spawn.
        let mut children = Vec::with_capacity(self.children.len());
        for child in data.children {
            let Ok(child) = state.take(child) else {
                continue;
            };
            if self.children.iter().any(|own| Arc::ptr_eq(own, &child))
                && !children.iter().any(|kept| Arc::ptr_eq(kept, &child))
            {
                children.push(child);
            }
        }
        self.children = children;
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: MobSplitEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct MobSplitEvent from WASM")
    }
}

impl ToFromWasmEvent for SpawnClusterSizeEvent {
    type Wit = SpawnClusterSizeEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> SpawnClusterSizeEventData {
        SpawnClusterSizeEventData {
            entity: add(state, self.entity.clone()),
            size: self.size,
        }
    }

    fn apply_wasm_event(&mut self, data: SpawnClusterSizeEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.size = data.size;
    }

    fn from_wasm_event(_data: SpawnClusterSizeEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct SpawnClusterSizeEvent from WASM")
    }
}

impl ToFromWasmEvent for XpOrbTargetingEvent {
    type Wit = XpOrbTargetingEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> XpOrbTargetingEventData {
        let target = match &self.following_player {
            None => WitXpOrbTarget::Vanilla,
            Some(None) => WitXpOrbTarget::Nobody,
            Some(Some(player)) => WitXpOrbTarget::Follow(add(state, player.clone())),
        };
        XpOrbTargetingEventData {
            xp_orb: add(state, self.xp_orb.clone()),
            scan_distance: self.scan_distance,
            target,
        }
    }

    fn apply_wasm_event(&mut self, data: XpOrbTargetingEventData, state: &mut PluginHostState) {
        discard(state, &data.xp_orb);
        self.following_player = match data.target {
            WitXpOrbTarget::Vanilla => None,
            WitXpOrbTarget::Nobody => Some(None),
            WitXpOrbTarget::Follow(player) => state.take(player).ok().map(Some),
        };
    }

    fn from_wasm_event(_data: XpOrbTargetingEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct XpOrbTargetingEvent from WASM")
    }
}

impl ToFromWasmEvent for EntityInvulnerabilityCheckEvent {
    type Wit = EntityInvulnerabilityCheckEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EntityInvulnerabilityCheckEventData {
        let attacker = self
            .attacker
            .as_ref()
            .map(|attacker| add(state, attacker.clone()));
        EntityInvulnerabilityCheckEventData {
            entity: add(state, self.entity.clone()),
            damage_type: to_wit_damage_type(&self.damage_type),
            attacker,
            original_invulnerable: self.original_invulnerable,
            invulnerable: self.invulnerable,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityInvulnerabilityCheckEventData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        self.invulnerable = data.invulnerable;
    }

    fn from_wasm_event(
        _data: EntityInvulnerabilityCheckEventData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct EntityInvulnerabilityCheckEvent from WASM")
    }
}

impl ToFromWasmEvent for EntityEventEnteringSection {
    type Wit = EntityEventEnteringSectionData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EntityEventEnteringSectionData {
        EntityEventEnteringSectionData {
            entity: add(state, self.entity.clone()),
            packed_old_pos: self.packed_old_pos,
            packed_new_pos: self.packed_new_pos,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: EntityEventEnteringSectionData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
    }

    fn from_wasm_event(
        _data: EntityEventEnteringSectionData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct EntityEventEnteringSection from WASM")
    }
}

/// The entity is under construction and not shared yet, so the record has its id, its UUID and
/// its type and no `entity` resource.
impl ToFromWasmEvent for EntityEventEntityConstructing {
    type Wit = EntityEventEntityConstructingData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> EntityEventEntityConstructingData {
        EntityEventEntityConstructingData {
            entity_id: self.entity.entity_id,
            entity_uuid: crate::pumpkin::plugin::uuid::Uuid::to_wit(&self.entity.entity_uuid),
            entity_type: to_wasm_entity_type(self.entity.entity_type),
        }
    }

    fn apply_wasm_event(
        &mut self,
        _data: EntityEventEntityConstructingData,
        _state: &mut PluginHostState,
    ) {
    }

    fn from_wasm_event(
        _data: EntityEventEntityConstructingData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct EntityEventEntityConstructing from WASM")
    }
}

neoforge_cleanup!(EntityLeaveLevelEventData {
    entity,
    target_world
});
neoforge_cleanup!(EntityMobGriefingEventData { entity });
neoforge_cleanup!(EntityStruckByLightningEventData { entity, lightning });
neoforge_cleanup!(EntityTeleportEventSpreadPlayersCommandData {
    entity,
    target_world
});
neoforge_cleanup!(EndermanAngerEventData { entity, player });
neoforge_cleanup!(MobDespawnEventData {
    entity,
    target_world
});
neoforge_cleanup!(MobSpawnEventPositionCheckData {
    entity,
    target_world
});
neoforge_cleanup!(MobSpawnEventSpawnPlacementCheckData { target_world });
neoforge_cleanup!(MobSplitEventData { parent, children });
neoforge_cleanup!(SpawnClusterSizeEventData { entity });
neoforge_cleanup!(EntityInvulnerabilityCheckEventData { entity, attacker });
neoforge_cleanup!(EntityEventEnteringSectionData { entity });
neoforge_cleanup!(EntityEventEntityConstructingData {});

impl CleanupEvent for XpOrbTargetingEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.xp_orb);
        if let WitXpOrbTarget::Follow(player) = &self.target {
            discard(state, player);
        }
    }
}

impl CleanupEvent for ProjectileImpactEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.projectile);
        if let WitProjectileHit::Entity(hit) = &self.ray {
            discard(state, &hit.entity);
        }
    }
}
