//! The v0.2 conversions of the `NeoForge` 26.3 living entity events (`event.entity.living`) of
//! `pumpkin_core::plugin::living`.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use std::sync::Arc;

use crate::state::{FromResource, PluginHostState};
use pumpkin_core::plugin::living::{
    CanContinueSleepingEvent, DamageReductions, DamageSource, EffectParticleModificationEvent,
    ItemDrop, LivingConversionEventPost, LivingDamageEventPost, LivingDamageEventPre,
    LivingDestroyBlockEvent, LivingDropsEvent, LivingDrownEvent, LivingEntityUseItemEventStart,
    LivingEntityUseItemEventStop, LivingEntityUseItemEventTick, LivingEquipmentChangeEvent,
    LivingEventLivingJumpEvent, LivingEventLivingVisibilityEvent, LivingExperienceDropEvent,
    LivingFallEvent, LivingGetProjectileEvent, LivingKnockBackEvent, LivingShieldBlockEvent,
    MobEffectEventApplicable, MobEffectEventApplicableResult,
};
use pumpkin_data::{item_stack::ItemStack, potion::Effect};
use pumpkin_util::math::vector3::Vector3;
use tokio::sync::Mutex;
use wasmtime::component::Resource;

use crate::{
    events::{CleanupEvent, ToFromWasmEvent, to_wasm_block_position, to_wasm_hand},
    living_entity::{to_wit_damage_type, to_wit_equipment_slot},
    pumpkin::plugin::neoforge_events::{
        BedSleepingProblem as WitBedSleepingProblem, CanContinueSleepingEventData,
        DamageReductions as WitDamageReductions, DamageSource as WitDamageSource,
        EffectParticleModificationEventData, LivingConversionEventPostData,
        LivingDamageEventPostData, LivingDamageEventPreData, LivingDestroyBlockEventData,
        LivingDrop as WitLivingDrop, LivingDropsEventData, LivingDrownEventData,
        LivingEntityUseItemEventStartData, LivingEntityUseItemEventStopData,
        LivingEntityUseItemEventTickData, LivingEquipmentChangeEventData,
        LivingEventLivingJumpEventData, LivingEventLivingVisibilityEventData,
        LivingExperienceDropEventData, LivingFallEventData, LivingGetProjectileEventData,
        LivingKnockBackEventData, LivingShieldBlockEventData, MobEffectData,
        MobEffectEventApplicableData,
        MobEffectEventApplicableResult as WitMobEffectEventApplicableResult,
    },
};

fn add<T: FromResource>(state: &mut PluginHostState, item: T::Internal) -> Resource<T> {
    state.add(item).expect("failed to add resource")
}

fn add_item_stack(
    state: &mut PluginHostState,
    item: &ItemStack,
) -> Resource<crate::pumpkin::plugin::item_stack::ItemStack> {
    add(state, Arc::new(Mutex::new(item.clone())))
}

fn discard<T: FromResource>(state: &mut PluginHostState, res: &Resource<T>) {
    state.discard_to_be_removed(res);
}

pub(super) fn to_wasm_damage_source(
    state: &mut PluginHostState,
    source: &DamageSource,
) -> WitDamageSource {
    WitDamageSource {
        damage_type: to_wit_damage_type(&source.damage_type),
        direct_entity: source
            .direct_entity
            .clone()
            .map(|entity| add(state, entity)),
        causing_entity: source
            .causing_entity
            .clone()
            .map(|entity| add(state, entity)),
        source_position: source.source_position.map(super::to_wasm_position),
    }
}

pub(super) fn discard_damage_source(state: &mut PluginHostState, source: &WitDamageSource) {
    if let Some(entity) = &source.direct_entity {
        discard(state, entity);
    }
    if let Some(entity) = &source.causing_entity {
        discard(state, entity);
    }
}

const fn to_wasm_reductions(reductions: DamageReductions) -> WitDamageReductions {
    WitDamageReductions {
        invulnerability: reductions.invulnerability,
        armor: reductions.armor,
        magic: reductions.magic,
        absorption: reductions.absorption,
        innate_resistance: reductions.innate_resistance,
    }
}

fn to_wasm_effect(effect: &Effect) -> MobEffectData {
    MobEffectData {
        effect_id: effect.effect_type.minecraft_name.to_string(),
        duration: effect.duration,
        amplifier: effect.amplifier,
        ambient: effect.ambient,
        show_particles: effect.show_particles,
        show_icon: effect.show_icon,
    }
}

const fn to_wasm_applicable_result(
    result: MobEffectEventApplicableResult,
) -> WitMobEffectEventApplicableResult {
    match result {
        MobEffectEventApplicableResult::Apply => WitMobEffectEventApplicableResult::Apply,
        MobEffectEventApplicableResult::Default => WitMobEffectEventApplicableResult::Default,
        MobEffectEventApplicableResult::DoNotApply => WitMobEffectEventApplicableResult::DoNotApply,
    }
}

const fn from_wasm_applicable_result(
    result: WitMobEffectEventApplicableResult,
) -> MobEffectEventApplicableResult {
    match result {
        WitMobEffectEventApplicableResult::Apply => MobEffectEventApplicableResult::Apply,
        WitMobEffectEventApplicableResult::Default => MobEffectEventApplicableResult::Default,
        WitMobEffectEventApplicableResult::DoNotApply => MobEffectEventApplicableResult::DoNotApply,
    }
}

macro_rules! living_event {
    ($($event:tt)*) => {
        neoforge_event!($($event)*);
    };
}

living_event!(
    LivingDamageEventPre,
    LivingDamageEventPreData,
    |this, state| LivingDamageEventPreData {
        entity: add(state, this.entity.clone()),
        source: to_wasm_damage_source(state, &this.source),
        original_damage: this.original_damage,
        new_damage: this.new_damage(),
    },
    |target, data| {
        target.set_new_damage(data.new_damage);
    }
);

living_event!(
    LivingDamageEventPost,
    LivingDamageEventPostData,
    |this, state| LivingDamageEventPostData {
        entity: add(state, this.entity.clone()),
        source: to_wasm_damage_source(state, &this.source),
        original_damage: this.original_damage,
        inflicted_damage: this.inflicted_damage,
        health_damage: this.health_damage,
        blocked_damage: this.blocked_damage,
        shield_damage: this.shield_damage,
        post_attack_invulnerability_ticks: this.post_attack_invulnerability_ticks,
        should_cause_side_effects: this.should_cause_side_effects,
        reductions: to_wasm_reductions(this.reductions),
    },
    |target, data| {}
);

living_event!(
    LivingEntityUseItemEventStart,
    LivingEntityUseItemEventStartData,
    |this, state| LivingEntityUseItemEventStartData {
        entity: add(state, this.entity.clone()),
        item: add_item_stack(state, &this.item),
        hand: to_wasm_hand(this.hand),
        duration: this.duration,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.duration = data.duration;
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingEntityUseItemEventTick,
    LivingEntityUseItemEventTickData,
    |this, state| LivingEntityUseItemEventTickData {
        entity: add(state, this.entity.clone()),
        item: add_item_stack(state, &this.item),
        hand: to_wasm_hand(this.hand),
        duration: this.duration,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.duration = data.duration;
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingEntityUseItemEventStop,
    LivingEntityUseItemEventStopData,
    |this, state| LivingEntityUseItemEventStopData {
        entity: add(state, this.entity.clone()),
        item: add_item_stack(state, &this.item),
        hand: to_wasm_hand(this.hand),
        duration: this.duration,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingKnockBackEvent,
    LivingKnockBackEventData,
    |this, state| LivingKnockBackEventData {
        entity: add(state, this.entity.clone()),
        strength: this.strength,
        ratio_x: this.ratio_x,
        ratio_z: this.ratio_z,
        original_strength: this.original_strength,
        original_ratio_x: this.original_ratio_x,
        original_ratio_z: this.original_ratio_z,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.strength = data.strength;
        target.ratio_x = data.ratio_x;
        target.ratio_z = data.ratio_z;
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingFallEvent,
    LivingFallEventData,
    |this, state| LivingFallEventData {
        entity: add(state, this.entity.clone()),
        distance: this.distance,
        damage_multiplier: this.damage_multiplier,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.distance = data.distance;
        target.damage_multiplier = data.damage_multiplier;
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingDrownEvent,
    LivingDrownEventData,
    |this, state| LivingDrownEventData {
        entity: add(state, this.entity.clone()),
        drowning: this.drowning,
        damage_amount: this.damage_amount,
        bubble_count: this.bubble_count,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.drowning = data.drowning;
        target.damage_amount = data.damage_amount;
        target.bubble_count = data.bubble_count;
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingExperienceDropEvent,
    LivingExperienceDropEventData,
    |this, state| LivingExperienceDropEventData {
        entity: add(state, this.entity.clone()),
        attacking_player: this
            .attacking_player
            .clone()
            .map(|player| add(state, player)),
        original_experience: this.original_experience,
        dropped_experience: this.dropped_experience,
        cancelled: this.cancelled,
    },
    |target, data| {
        target.dropped_experience = data.dropped_experience;
        target.cancelled = data.cancelled;
    }
);

fn to_wasm_drop(state: &mut PluginHostState, drop: &ItemDrop) -> WitLivingDrop {
    WitLivingDrop {
        stack: add_item_stack(state, &drop.stack),
        position: super::to_wasm_position(drop.position),
        velocity: super::to_wasm_position(drop.velocity),
    }
}

impl ToFromWasmEvent for LivingDropsEvent {
    type Wit = LivingDropsEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> LivingDropsEventData {
        LivingDropsEventData {
            entity: add(state, self.entity.clone()),
            source: to_wasm_damage_source(state, &self.source),
            drops: self
                .drops
                .iter()
                .map(|drop| to_wasm_drop(state, drop))
                .collect(),
            recently_hit: self.recently_hit,
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: LivingDropsEventData, state: &mut PluginHostState) {
        discard(state, &data.entity);
        discard_damage_source(state, &data.source);
        // The list that the guest hands back replaces the list of the event: the drops it kept,
        // the drops it added and none of the drops it removed. The stack of an entry is its own
        // or a new one. An entry at a position or with a velocity that is not finite is dropped:
        // an item entity there is out of reach of every client. The record has no lifetime flag:
        // a drop keeps the extended lifetime of a drop of the event with the same item and
        // components (the nether star of a wither).
        let extended: Vec<ItemStack> = self
            .drops
            .iter()
            .filter(|drop| drop.extended_lifetime)
            .map(|drop| drop.stack.clone())
            .collect();
        self.drops = data
            .drops
            .into_iter()
            .filter_map(|drop| {
                let stack = state.take(drop.stack).ok()?;
                let stack = stack.try_lock().ok()?.clone();
                let position = super::from_wasm_position(drop.position);
                let velocity = super::from_wasm_position(drop.velocity);
                let finite = |vector: &Vector3<f64>| {
                    vector.x.is_finite() && vector.y.is_finite() && vector.z.is_finite()
                };
                let extended_lifetime = extended
                    .iter()
                    .any(|kept| kept.are_items_and_components_equal(&stack));
                (finite(&position) && finite(&velocity)).then_some(ItemDrop {
                    stack,
                    position,
                    velocity,
                    extended_lifetime,
                })
            })
            .collect();
        self.cancelled = data.cancelled;
    }

    fn from_wasm_event(_data: LivingDropsEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct LivingDropsEvent from WASM")
    }
}

living_event!(
    LivingShieldBlockEvent,
    LivingShieldBlockEventData,
    |this, state| LivingShieldBlockEventData {
        entity: add(state, this.entity.clone()),
        source: to_wasm_damage_source(state, &this.source),
        damage: this.damage,
        original_blocked_damage: this.original_blocked_damage,
        blocked_damage: this.blocked_damage,
        shield_damage: this.shield_damage,
        original_blocked: this.original_blocked,
        blocked: this.blocked,
    },
    |target, data| {
        target.blocked_damage = data.blocked_damage;
        target.shield_damage = data.shield_damage;
        target.blocked = data.blocked;
    }
);

impl ToFromWasmEvent for LivingGetProjectileEvent {
    type Wit = LivingGetProjectileEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> LivingGetProjectileEventData {
        LivingGetProjectileEventData {
            entity: add(state, self.entity.clone()),
            projectile_weapon: add_item_stack(state, &self.projectile_weapon),
            projectile: add_item_stack(state, &self.projectile),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: LivingGetProjectileEventData,
        state: &mut PluginHostState,
    ) {
        discard(state, &data.entity);
        discard(state, &data.projectile_weapon);
        // The guest hands back the stack of `projectile`, its own or a new one.
        if let Ok(stack) = state.take(data.projectile)
            && let Ok(stack) = stack.try_lock()
        {
            self.projectile = stack.clone();
        }
    }

    fn from_wasm_event(_data: LivingGetProjectileEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct LivingGetProjectileEvent from WASM")
    }
}

living_event!(
    LivingEventLivingJumpEvent,
    LivingEventLivingJumpEventData,
    |this, state| LivingEventLivingJumpEventData {
        entity: add(state, this.entity.clone()),
    },
    |target, data| {}
);

living_event!(
    LivingEventLivingVisibilityEvent,
    LivingEventLivingVisibilityEventData,
    |this, state| LivingEventLivingVisibilityEventData {
        entity: add(state, this.entity.clone()),
        looking_entity: this.looking_entity.clone().map(|entity| add(state, entity)),
        visibility_modifier: this.visibility_modifier,
    },
    |target, data| {
        target.visibility_modifier = data.visibility_modifier;
    }
);

living_event!(
    LivingDestroyBlockEvent,
    LivingDestroyBlockEventData,
    |this, state| LivingDestroyBlockEventData {
        entity: add(state, this.entity.clone()),
        block_pos: to_wasm_block_position(this.pos),
        state_id: this.state.id.as_u16(),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.cancelled = data.cancelled;
    }
);

living_event!(
    LivingConversionEventPost,
    LivingConversionEventPostData,
    |this, state| LivingConversionEventPostData {
        entity: add(state, this.entity.clone()),
        outcome: add(state, this.outcome.clone()),
    },
    |target, data| {}
);

living_event!(
    LivingEquipmentChangeEvent,
    LivingEquipmentChangeEventData,
    |this, state| LivingEquipmentChangeEventData {
        entity: add(state, this.entity.clone()),
        slot: to_wit_equipment_slot(&this.slot),
        from: add_item_stack(state, &this.from),
        to: add_item_stack(state, &this.to),
    },
    |target, data| {}
);

living_event!(
    CanContinueSleepingEvent,
    CanContinueSleepingEventData,
    |this, state| CanContinueSleepingEventData {
        entity: add(state, this.entity.clone()),
        problem: this.problem.as_ref().map(|problem| WitBedSleepingProblem {
            message: problem.message.clone().map(|message| add(state, message)),
        }),
        may_continue_sleeping: this.may_continue_sleeping,
    },
    |target, data| {
        target.may_continue_sleeping = data.may_continue_sleeping;
    }
);

living_event!(
    EffectParticleModificationEvent,
    EffectParticleModificationEventData,
    |this, state| EffectParticleModificationEventData {
        entity: add(state, this.entity.clone()),
        effect: to_wasm_effect(&this.effect),
        original_particle_color: this.original_particle_color,
        particle_color: this.particle_color,
        visible: this.visible,
    },
    |target, data| {
        target.particle_color = data.particle_color;
        target.visible = data.visible;
    }
);

living_event!(
    MobEffectEventApplicable,
    MobEffectEventApplicableData,
    |this, state| MobEffectEventApplicableData {
        entity: add(state, this.entity.clone()),
        effect: to_wasm_effect(&this.effect),
        effect_source: this.effect_source.clone().map(|entity| add(state, entity)),
        result: to_wasm_applicable_result(this.result),
    },
    |target, data| {
        target.result = from_wasm_applicable_result(data.result);
    }
);

neoforge_cleanup!(LivingEntityUseItemEventStartData { entity, item });
neoforge_cleanup!(LivingEntityUseItemEventTickData { entity, item });
neoforge_cleanup!(LivingEntityUseItemEventStopData { entity, item });
neoforge_cleanup!(LivingKnockBackEventData { entity });
neoforge_cleanup!(LivingFallEventData { entity });
neoforge_cleanup!(LivingDrownEventData { entity });
neoforge_cleanup!(LivingExperienceDropEventData {
    entity,
    attacking_player
});
neoforge_cleanup!(LivingGetProjectileEventData {
    entity,
    projectile_weapon,
    projectile
});
neoforge_cleanup!(LivingEventLivingJumpEventData { entity });
neoforge_cleanup!(LivingEventLivingVisibilityEventData {
    entity,
    looking_entity
});
neoforge_cleanup!(LivingDestroyBlockEventData { entity });
neoforge_cleanup!(LivingConversionEventPostData { entity, outcome });
neoforge_cleanup!(LivingEquipmentChangeEventData { entity, from, to });
neoforge_cleanup!(EffectParticleModificationEventData { entity });
neoforge_cleanup!(MobEffectEventApplicableData {
    entity,
    effect_source
});

impl CleanupEvent for CanContinueSleepingEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.entity);
        if let Some(message) = self
            .problem
            .as_ref()
            .and_then(|problem| problem.message.as_ref())
        {
            discard(state, message);
        }
    }
}

macro_rules! damage_source_cleanup {
    ($($record:ty),+) => {$(
        impl CleanupEvent for $record {
            fn cleanup_event(&self, state: &mut PluginHostState) {
                discard(state, &self.entity);
                discard_damage_source(state, &self.source);
            }
        }
    )+};
}

damage_source_cleanup!(
    LivingDamageEventPreData,
    LivingDamageEventPostData,
    LivingShieldBlockEventData
);

impl CleanupEvent for LivingDropsEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.entity);
        discard_damage_source(state, &self.source);
        for drop in &self.drops {
            discard(state, &drop.stack);
        }
    }
}
