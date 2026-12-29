use crate::plugin::api::events::player::player_teleport::TeleportCause;
use pumpkin_data::dynamic_registries;
use pumpkin_data::particle::Particle;
use pumpkin_data::potion::Effect;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_inventory::build_equipment_slots;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_protocol::bedrock::client::take_item_actor::CTakeItemActor;
use pumpkin_protocol::bedrock::server::actor_event::{ActorEventID, SActorEvent};
use pumpkin_protocol::codec::var_ulong::VarULong;
use pumpkin_util::Difficulty;
use pumpkin_util::GameMode;
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU8, AtomicU16,
    Ordering::{Relaxed, SeqCst},
};
use uuid::Uuid;

use super::experience_orb::ExperienceOrbEntity;
use super::{Entity, EntityBase, GearDamage, NBTStorageInit};
use crate::entity::NBTStorage;
use crate::entity::ai::util::RandomExt;
use crate::entity::attributes::Modifier;
use crate::entity::attributes::ModifierOperation;
use crate::entity::attributes::{AttributeInstance, apply_attributes, pack_attributes};
use crate::entity::breath::DROWNING_INTERVAL;
use crate::entity::combat::{CombatRules, CombatTracker, FallLocation, knockback_after_resistance};
use crate::entity::mob::neutral::find_by_uuid;
use crate::entity::mob::{Mob, equipment::DEFAULT_EQUIPMENT_DROP_CHANCE};
use crate::entity::player::Player;
use crate::entity::player::statistics::{CustomStatistic, StatisticCategory};
use crate::plugin::api::events::living::{DamageContainer, Reduction};
use crate::plugin::api::events::player::player_item_consume::PlayerItemConsumeEvent;
use crate::plugin::living_events::hold_drops;
use crate::server::Server;
use crate::world::World;
use crate::world::loot::{LootContextParameters, player_luck};
use crate::world::scoreboard::NameTagVisibility;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::AttributeModifierSlot;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::block_properties::{LadderLikeProperties, OakTrapdoorLikeProperties};
use pumpkin_data::data_component_impl::Operation;
use pumpkin_data::data_component_impl::food::{ConsumableImpl, ConsumeAnimation, ConsumeEffect};
use pumpkin_data::data_component_impl::{
    BlocksAttacksImpl, DeathProtectionImpl, EquipmentSlot, EquipmentType, EquippableImpl, FoodImpl,
    GliderImpl, UseRemainderImpl,
};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::{EntityPose, EntityStatus, EntityType};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_data::item_stack::{DamageResult, ItemStack};
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{Block, Enchantment};
use pumpkin_data::{damage::DamageType, sound::Sound};
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CHurtAnimation, CTakeItemEntity};
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::client::play::{CEntityStatus, CSetEquipment, MetadataSerializer},
    ser::{NetworkWriteExt, WritingError},
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use rand::RngExt;
use std::sync::RwLock;

#[derive(Clone, Copy)]
struct LastHurtByMob {
    uuid: Uuid,
    entity_id: i32,
}

pub type ActiveLocationEffects = FxHashMap<
    crate::enchantment::helper::ActiveLocationEffectKey,
    &'static pumpkin_data::Enchantment,
>;

/// Represents a living entity within the game world.
///
/// This struct encapsulates the core properties and behaviors of living entities, including players, mobs, and other creatures.
#[repr(C)]
pub struct LivingEntity {
    /// The underlying entity object, providing basic entity information and functionality.
    pub entity: Entity,
    /// Tracks the remaining time until the entity can regenerate health.
    pub hurt_cooldown: AtomicI32,
    /// Arrows sticking out of the entity, synced so the client renders them.
    arrow_count: AtomicI32,
    remove_arrow_time: AtomicI32,
    stinger_count: AtomicI32,
    remove_stinger_time: AtomicI32,
    /// Stores the amount of damage the entity last received.
    pub last_damage_taken: AtomicCell<f32>,
    /// The current health level of the entity.
    pub health: AtomicCell<f32>,
    /// The current absorption (yellow hearts) on the entity.
    pub absorption: AtomicCell<f32>,
    pub item_use_time: AtomicI32,
    pub item_in_use: std::sync::Mutex<Option<ItemStack>>,
    pub active_hand: std::sync::Mutex<Option<Hand>>,
    pub(crate) swing_state: super::swing::SwingState,
    pub recent_kinetic_enemies: std::sync::Mutex<FxHashMap<i32, i32>>,
    pub death_time: AtomicU8,
    /// Indicates whether the entity is dead. (`on_death` called)
    pub dead: AtomicBool,
    experience_consumed: AtomicBool,
    /// A bit per equipment slot index, see [`Self::note_equipment_mutation`].
    mutated_equipment: AtomicU16,
    pub active_effects: std::sync::Mutex<FxHashMap<&'static StatusEffect, Effect>>,
    pub(super) unread: std::sync::Mutex<super::unread::UnreadLivingData>,
    // Only effects observed during Bedrock pairing need an identity. Lock after active_effects.
    pairing_effects: std::sync::Mutex<FxHashMap<u8, Arc<()>>>,
    pub active_location_effects: std::sync::Mutex<ActiveLocationEffects>,
    /// Effects queued behind the active one of the same type, nearest first. Lock after `active_effects`.
    pub hidden_effects: std::sync::Mutex<FxHashMap<&'static StatusEffect, Vec<Effect>>>,
    pub entity_equipment: Arc<std::sync::Mutex<EntityEquipment>>,
    /// What each equipment slot held at the last diff (vanilla `lastEquipmentItems`), by
    /// `EquipmentSlot::get_slot_index`. `detect_equipment_updates` compares it with the slots.
    last_equipment_items: std::sync::Mutex<[ItemStack; 8]>,
    pub equipment_drop_chances: Arc<std::sync::Mutex<FxHashMap<EquipmentSlot, f32>>>,
    pub movement_input: AtomicCell<Vector3<f64>>,
    speed: AtomicCell<f32>,
    pub equipment_slots: Arc<FxHashMap<usize, EquipmentSlot>>,

    pub jumping: AtomicBool,
    /// Air movement keeps its horizontal speed and skips drag, used during long jumps.
    pub discard_friction: AtomicBool,

    pub jumping_cooldown: AtomicU8,

    pub climbing: AtomicBool,

    /// The position where the entity was last climbing, used for death messages
    pub climbing_pos: AtomicCell<Option<BlockPos>>,

    last_hurt_by_mob: AtomicCell<Option<LastHurtByMob>>,
    last_hurt_by_mob_timestamp: AtomicI32,
    last_damage_type: std::sync::Mutex<Option<DamageType>>,
    /// Entity id of the last damage source's causing entity, 0 when it had none.
    last_damage_attacker: AtomicI32,
    last_damage_stamp: std::sync::atomic::AtomicI64,

    /// The entity ID of the living entity this one last hurt, 0 when there is none.
    pub last_attacking_id: AtomicI32,
    /// The tick at which this entity last attacked something (entity age).
    pub last_attack_time: AtomicI32,

    /// Tracks combat entries, assisted falls, kill credit, and death messages.
    pub combat_tracker: std::sync::Mutex<CombatTracker>,

    pub last_hurt_by_player: AtomicCell<Option<Uuid>>,
    pub last_hurt_by_player_memory_time: AtomicI32,
    pub no_action_time: AtomicI32,

    water_movement_speed_multiplier: f32,
    livings_flags: AtomicU8,

    /// The last block position the entity occupied, used to trigger location changed effects.
    pub last_block_pos: AtomicCell<Option<BlockPos>>,

    /// Vanilla `currentImpulseImpactPos` (persisted as `current_explosion_impact_pos`).
    pub current_impulse_impact_pos: AtomicCell<Option<Vector3<f64>>>,
    /// Vanilla `currentImpulseContextResetGraceTime`.
    pub current_impulse_context_reset_grace_time: AtomicI32,

    /// Vanilla `autoSpinAttackTicks`, `autoSpinAttackDmg`, and `autoSpinAttackItemStack`.
    pub auto_spin_attack_ticks: AtomicI32,
    pub auto_spin_attack_dmg: AtomicCell<f32>,
    pub auto_spin_attack_item_stack: std::sync::Mutex<Option<(ItemStack, Option<EquipmentSlot>)>>,

    /// The attributes of the entity
    pub attributes: RwLock<FxHashMap<u8, AttributeInstance>>,
    /// Modifier ids applied from the current item in each equipment slot.
    /// Used to remove them on unequip without the previous stack.
    equipment_attribute_modifier_ids: std::sync::Mutex<FxHashMap<EquipmentSlot, Vec<(u8, String)>>>,
}

#[derive(Clone)]
struct EffectParticle {
    particle_id: VarInt,
    color: Option<i32>,
}

#[derive(Clone)]
struct EffectParticles(Vec<EffectParticle>);

impl MetadataSerializer for EffectParticles {
    fn write_metadata(
        &self,
        writer: &mut impl std::io::Write,
        _version: &pumpkin_protocol::EncodingKey,
    ) -> Result<(), WritingError> {
        let count = i32::try_from(self.0.len())
            .map_err(|_| WritingError::Message("Too many effect particles".into()))?;
        writer.write_var_int(&VarInt(count))?;
        for particle in &self.0 {
            writer.write_var_int(&particle.particle_id)?;
            if let Some(color) = particle.color {
                writer.write_i32(color)?;
            }
        }
        Ok(())
    }
}

impl EffectParticle {
    fn from_effect(effect: &Effect) -> Self {
        let own_particle = [
            (&StatusEffect::FREEZING, Particle::Freezing),
            (&StatusEffect::INFESTED, Particle::Infested),
            (&StatusEffect::OOZING, Particle::ItemSlime),
            (&StatusEffect::WEAVING, Particle::ItemCobweb),
            (&StatusEffect::WIND_CHARGED, Particle::SmallGust),
            (&StatusEffect::TRIAL_OMEN, Particle::TrialOmen),
            (&StatusEffect::RAID_OMEN, Particle::RaidOmen),
        ]
        .into_iter()
        .find_map(|(effect_type, particle)| {
            (effect.effect_type == effect_type).then_some(particle)
        });

        own_particle.map_or(
            Self {
                particle_id: VarInt(Particle::EntityEffect as i32),
                color: Some(
                    (((if effect.ambient { 38 } else { 255 }) as u32) << 24
                        | effect.effect_type.color as u32) as i32,
                ),
            },
            |particle| Self {
                particle_id: VarInt(particle as i32),
                color: None,
            },
        )
    }
}

pub(crate) fn is_allowed_by_team_rules(
    own_team: Option<&crate::world::scoreboard::Team>,
    their_team: Option<&crate::world::scoreboard::Team>,
) -> bool {
    use crate::world::scoreboard::CollisionRule;

    let own_rule = own_team.map_or(CollisionRule::Always, |team| team.collision_rule);
    let their_rule = their_team.map_or(CollisionRule::Always, |team| team.collision_rule);

    if own_rule == CollisionRule::Never || their_rule == CollisionRule::Never {
        return false;
    }

    let same_team = own_team
        .zip(their_team)
        .is_some_and(|(own, their)| own.name == their.name);

    if (own_rule == CollisionRule::PushOwnTeam || their_rule == CollisionRule::PushOwnTeam)
        && same_team
    {
        return false;
    }

    (own_rule != CollisionRule::PushOtherTeams && their_rule != CollisionRule::PushOtherTeams)
        || same_team
}

/// Who an instant effect came from: the potion or cloud, and who threw or placed it.
#[derive(Clone, Copy)]
pub struct EffectSource<'a> {
    pub direct: &'a dyn EntityBase,
    pub owner: Option<&'a dyn EntityBase>,
}

/// The players that read the death message of `victim`, as vanilla `ServerPlayer.die` picks them
/// by the death message visibility of its team.
pub(crate) fn death_message_audience(
    world: &World,
    server: &Server,
    victim: &str,
) -> Vec<Arc<crate::entity::player::Player>> {
    let team = world
        .scoreboard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_entity_team(victim)
        .map(|team| (team.death_message_visibility, team.players.clone()));
    let mut players = server.get_all_players();
    if let Some((visibility, members)) = team {
        players.retain(|player| {
            let name = &player.gameprofile.name;
            match visibility {
                NameTagVisibility::Always => true,
                NameTagVisibility::Never => false,
                NameTagVisibility::HideForOtherTeams => name != victim && members.contains(name),
                NameTagVisibility::HideForOwnTeam => !members.contains(name),
            }
        });
    }
    players
}

/// The experience that a death drops, after `PlayerDeathEvent` for a player.
enum DeathExperience {
    /// A cancel, or a leave that kept the player whole.
    Nothing,
    /// The reward of the entity.
    Reward,
    /// The `dropped_exp` that a handler set.
    Set(u32),
}

impl LivingEntity {
    pub(crate) const DEFAULT_OFF_GROUND_SPEED: f64 = 0.02;
    pub(crate) const FRICTION_SPEED_THRESHOLD: f64 = 0.6;

    pub fn is_dead_or_dying(&self) -> bool {
        self.health.load() <= 0.0 || self.dead.load(Relaxed)
    }

    pub fn get_speed(&self) -> f32 {
        self.speed.load()
    }

    pub fn set_speed(&self, speed: f32) {
        self.speed.store(speed);
    }

    const USING_ITEM_FLAG: u8 = 1;
    const OFF_HAND_ACTIVE_FLAG: u8 = 2;
    const RANDOM_TELEPORT_ATTEMPTS: usize = 16;
    const USING_RIPTIDE_FLAG: u8 = 4;

    #[must_use]
    pub fn is_auto_spin_attack(&self) -> bool {
        (self.livings_flags.load(Relaxed) & Self::USING_RIPTIDE_FLAG) != 0
    }

    pub fn start_auto_spin_attack(
        &self,
        activation_ticks: i32,
        dmg: f32,
        item_stack: ItemStack,
        slot: Option<EquipmentSlot>,
    ) {
        self.auto_spin_attack_ticks.store(activation_ticks, Relaxed);
        self.auto_spin_attack_dmg.store(dmg);
        *self
            .auto_spin_attack_item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((item_stack, slot));
        self.set_living_flag(Self::USING_RIPTIDE_FLAG, true);
    }

    pub fn stop_auto_spin_attack(&self) {
        self.auto_spin_attack_ticks.store(0, Relaxed);
        self.set_living_flag(Self::USING_RIPTIDE_FLAG, false);
        self.auto_spin_attack_dmg.store(0.0);
        *self
            .auto_spin_attack_item_stack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// Vanilla `LivingEntity.checkAutoSpinAttack`.
    pub(crate) fn check_auto_spin_attack(
        &self,
        caller: &dyn EntityBase,
        old_box: BoundingBox,
        current_box: BoundingBox,
    ) {
        let minmax = old_box.minmax(&current_box);
        let world = self.entity.world.load();
        let entities: Vec<Arc<dyn EntityBase>> = world
            .get_all_at_box(&minmax)
            .into_iter()
            .filter(|e| {
                let ent = e.get_entity();
                ent.entity_id != self.entity.entity_id && !e.is_spectator()
            })
            .collect();

        if !entities.is_empty() {
            for entity in entities {
                if entity.get_living_entity().is_some() {
                    if let Some(player) = caller.get_player() {
                        player.attack(&entity);
                    }
                    self.auto_spin_attack_ticks.store(0, Relaxed);
                    self.entity
                        .velocity
                        .store(self.entity.velocity.load() * -0.2);
                    self.entity.velocity_dirty.store(true, SeqCst);
                    break;
                }
            }
        } else if self.entity.horizontal_collision.load(Relaxed) {
            self.auto_spin_attack_ticks.store(0, Relaxed);
        }

        if self.auto_spin_attack_ticks.load(Relaxed) <= 0 {
            self.stop_auto_spin_attack();
        }
    }

    /// Vanilla `LivingEntity.hasLandedInLiquid`.
    #[must_use]
    pub fn has_landed_in_liquid(&self) -> bool {
        self.entity.velocity.load().y < f64::from(1.0e-5f32) && self.entity.is_in_liquid()
    }

    pub fn set_ignore_fall_damage_from_current_impulse(
        &self,
        ignore_fall_damage: bool,
        new_impulse_impact_pos: Vector3<f64>,
    ) {
        if ignore_fall_damage {
            self.apply_post_impulse_grace_time(40);
            self.current_impulse_impact_pos
                .store(Some(new_impulse_impact_pos));
        } else {
            self.current_impulse_context_reset_grace_time
                .store(0, Relaxed);
        }
    }

    pub fn apply_post_impulse_grace_time(&self, ticks: i32) {
        self.current_impulse_context_reset_grace_time
            .fetch_max(ticks, Relaxed);
    }

    #[must_use]
    pub fn is_ignoring_fall_damage_from_current_impulse(&self) -> bool {
        self.current_impulse_impact_pos.load().is_some()
    }

    pub fn try_reset_current_impulse_context(&self) {
        if self.current_impulse_context_reset_grace_time.load(Relaxed) == 0 {
            self.reset_current_impulse_context();
        }
    }

    #[must_use]
    pub fn is_in_post_impulse_grace_time(&self) -> bool {
        self.current_impulse_context_reset_grace_time.load(Relaxed) > 0
    }

    pub fn reset_current_impulse_context(&self) {
        self.current_impulse_context_reset_grace_time
            .store(0, Relaxed);
        self.current_impulse_impact_pos.store(None);
    }

    /// Mirrors `MaceItem.calculateImpactPosition`.
    #[must_use]
    pub fn calculate_impact_position(&self) -> Vector3<f64> {
        let current_pos = self.entity.pos.load();
        match self.current_impulse_impact_pos.load() {
            Some(impact_pos) if impact_pos.y <= current_pos.y => impact_pos,
            _ => current_pos,
        }
    }

    const PREVENT_AREA_FALL_DAMAGE_BLOCKS: [&'static Block; 3] =
        [&Block::COBWEB, &Block::LADDER, &Block::POWDER_SNOW];

    fn hurt_sound_for_entity(entity_type: &'static EntityType) -> Sound {
        entity_type.hurt_sound.unwrap_or(Sound::EntityGenericHurt)
    }

    fn death_sound_for_entity(entity_type: &'static EntityType) -> Sound {
        entity_type.death_sound.unwrap_or(Sound::EntityGenericDeath)
    }

    #[must_use]
    pub fn is_baby(&self) -> bool {
        self.entity.age.load(Relaxed) < 0
    }

    #[must_use]
    pub fn should_drop_loot(&self) -> bool {
        !self.is_baby()
            && self
                .entity
                .world
                .load()
                .level_info
                .load()
                .game_rules
                .mob_drops
    }

    pub(crate) fn consume_experience(&self) -> bool {
        !self.experience_consumed.swap(true, Relaxed)
    }

    pub(crate) fn restore_experience(&self) {
        self.experience_consumed.store(false, Relaxed);
    }

    pub(crate) fn award_it_spreads(&self) {
        use crate::entity::player::advancement::trigger::AdvancementTrigger;
        if let Some(attacker) = self.get_last_hurt_by_mob()
            && let Some(player) = attacker.get_player()
            && let Some(pending) = player.begin_kill_credit()
        {
            let trigger = AdvancementTrigger::KillMobNearSculkCatalyst;
            if Arc::ptr_eq(&player.world(), &self.entity.world.load()) {
                player.credit_kill(&pending, trigger);
            } else {
                pending.push(trigger);
            }
        }
    }

    #[must_use]
    pub fn should_drop_experience(&self) -> bool {
        !self.is_baby()
    }

    pub fn make_sound(&self, sound: Sound, category: SoundCategory, volume: f32, pitch: f32) {
        if self.entity.is_silent() {
            return;
        }
        self.entity.world.load().play_sound_fine(
            sound,
            category,
            &self.entity.pos.load(),
            volume,
            pitch,
        );
    }

    fn play_secondary_hurt_sound(&self, caller: &dyn EntityBase, damage_type: DamageType) {
        if damage_type == DamageType::THORNS {
            let category = if caller.get_player().is_some() {
                SoundCategory::Players
            } else {
                SoundCategory::Hostile
            };
            self.make_sound(Sound::EnchantThornsHit, category, 1.0, 1.0);
        }
    }

    fn make_voice_sound(&self, caller: &dyn EntityBase, sound: Sound) {
        let custom_sound = caller.get_mob().and_then(|mob| mob.as_custom_sound());
        self.make_sound(
            sound,
            custom_sound.map_or_else(
                || caller.sound_source(),
                super::custom_sound::CustomSound::sound_category,
            ),
            custom_sound.map_or(1.0, super::custom_sound::CustomSound::sound_volume),
            custom_sound.map_or_else(
                || self.get_pitch(),
                super::custom_sound::CustomSound::voice_pitch,
            ),
        );
    }

    pub(crate) fn get_pitch(&self) -> f32 {
        let mut rng = rand::rng();
        if self.is_baby() {
            (rng.random::<f32>() - rng.random::<f32>()) * 0.2 + 1.5
        } else {
            (rng.random::<f32>() - rng.random::<f32>()) * 0.2 + 1.0
        }
    }

    pub fn new(mut entity: Entity) -> Self {
        entity.blocks_building = true;
        let water_movement_speed_multiplier = if entity.entity_type == &EntityType::POLAR_BEAR {
            0.98
        } else if entity.entity_type == &EntityType::SKELETON_HORSE {
            0.96
        } else {
            0.8
        };
        let mut max_health: f32 = 20.0; // Overridden by attribute base below
        Self {
            // Populate local attribute instances from the default registry and get initial vars
            attributes: {
                let mut m = FxHashMap::default();

                for (attr, base) in
                    crate::content::attributes::default_attributes(entity.entity_type)
                {
                    if attr.id == Attributes::MAX_HEALTH.id {
                        max_health = *base as f32;
                    }
                    m.insert(attr.id, AttributeInstance::new(*base));
                }
                std::sync::RwLock::new(m)
            },
            health: AtomicCell::new(max_health), // Initial health value from attributes
            entity,
            hurt_cooldown: AtomicI32::new(0),
            arrow_count: AtomicI32::new(0),
            remove_arrow_time: AtomicI32::new(0),
            stinger_count: AtomicI32::new(0),
            remove_stinger_time: AtomicI32::new(0),
            last_damage_taken: AtomicCell::new(0.0),
            absorption: AtomicCell::new(0.0),
            death_time: AtomicU8::new(0),
            dead: AtomicBool::new(false),
            experience_consumed: AtomicBool::new(false),
            mutated_equipment: AtomicU16::new(0),
            item_use_time: AtomicI32::new(0),
            item_in_use: std::sync::Mutex::new(None),
            active_hand: std::sync::Mutex::new(None),
            swing_state: super::swing::SwingState::default(),
            recent_kinetic_enemies: std::sync::Mutex::new(FxHashMap::default()),
            livings_flags: AtomicU8::new(0),
            active_effects: std::sync::Mutex::new(FxHashMap::default()),
            unread: std::sync::Mutex::default(),
            pairing_effects: std::sync::Mutex::default(),
            active_location_effects: std::sync::Mutex::new(FxHashMap::default()),
            hidden_effects: std::sync::Mutex::new(FxHashMap::default()),
            entity_equipment: Arc::new(std::sync::Mutex::new(EntityEquipment::new())),
            last_equipment_items: std::sync::Mutex::new(std::array::from_fn(|_| {
                ItemStack::EMPTY.clone()
            })),
            equipment_drop_chances: Arc::new(std::sync::Mutex::new(FxHashMap::default())),
            equipment_slots: Arc::new(build_equipment_slots()),
            jumping: AtomicBool::new(false),
            discard_friction: AtomicBool::new(false),
            jumping_cooldown: AtomicU8::new(0),
            climbing: AtomicBool::new(false),
            climbing_pos: AtomicCell::new(None),
            last_hurt_by_mob: AtomicCell::new(None),
            last_hurt_by_mob_timestamp: AtomicI32::new(0),
            last_damage_type: std::sync::Mutex::new(None),
            last_damage_attacker: AtomicI32::new(0),
            last_damage_stamp: std::sync::atomic::AtomicI64::new(0),
            last_attacking_id: AtomicI32::new(0),
            last_attack_time: AtomicI32::new(0),
            combat_tracker: std::sync::Mutex::new(CombatTracker::new()),
            last_hurt_by_player: AtomicCell::new(None),
            last_hurt_by_player_memory_time: AtomicI32::new(0),
            no_action_time: AtomicI32::new(0),
            movement_input: AtomicCell::new(Vector3::default()),
            speed: AtomicCell::new(0.0),
            water_movement_speed_multiplier,
            last_block_pos: AtomicCell::new(None),
            current_impulse_impact_pos: AtomicCell::new(None),
            current_impulse_context_reset_grace_time: AtomicI32::new(0),
            auto_spin_attack_ticks: AtomicI32::new(0),
            auto_spin_attack_dmg: AtomicCell::new(0.0),
            auto_spin_attack_item_stack: std::sync::Mutex::new(None),
            equipment_attribute_modifier_ids: std::sync::Mutex::new(FxHashMap::default()),
        }
    }

    pub fn get_last_hurt_by_mob(&self) -> Option<Arc<dyn EntityBase>> {
        let reference = self.last_hurt_by_mob.load()?;
        let world = self.entity.world.load();
        if reference.entity_id != 0 {
            return world.get_entity_by_id(reference.entity_id);
        }
        let attacker = find_by_uuid(&world, reference.uuid)?;
        self.last_hurt_by_mob.store(Some(LastHurtByMob {
            entity_id: attacker.get_entity().entity_id,
            ..reference
        }));
        Some(attacker)
    }

    pub fn get_last_hurt_by_mob_id(&self) -> Option<i32> {
        match self.last_hurt_by_mob.load()?.entity_id {
            0 => self
                .get_last_hurt_by_mob()
                .map(|attacker| attacker.get_entity().entity_id),
            entity_id => Some(entity_id),
        }
    }

    /// Still inside the hurt animation of the last hit taken.
    #[must_use]
    pub fn was_hurt_recently(&self) -> bool {
        self.hurt_cooldown.load(Relaxed) > HURT_DURATION
    }

    pub fn get_last_hurt_by_mob_timestamp(&self) -> i32 {
        self.last_hurt_by_mob_timestamp.load(Relaxed)
    }

    pub fn set_last_hurt_by_mob(&self, attacker: Option<&dyn EntityBase>) {
        self.last_hurt_by_mob.store(attacker.map(|attacker| {
            let entity = attacker.get_entity();
            LastHurtByMob {
                uuid: entity.entity_uuid,
                entity_id: entity.entity_id,
            }
        }));
        self.last_hurt_by_mob_timestamp
            .store(self.entity.tick_count.load(Relaxed), Relaxed);
    }

    /// Remembers `target` as the last mob this entity hurt, or none when it is not living.
    pub fn set_last_hurt_mob(&self, target: &dyn EntityBase) {
        let target_id = target
            .get_living_entity()
            .map_or(0, |living| living.entity.entity_id);
        self.last_attacking_id.store(target_id, Relaxed);
        self.last_attack_time
            .store(self.entity.tick_count.load(Relaxed), Relaxed);
    }

    pub(crate) fn resolve_mob_responsible_for_damage(
        &self,
        damage_type: DamageType,
        attacker: Option<&dyn EntityBase>,
    ) {
        if let Some(attacker) = attacker
            && attacker.get_living_entity().is_some()
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_NO_ANGER)
            && (damage_type != DamageType::WIND_CHARGE
                || !self
                    .entity
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_NO_ANGER_FROM_WIND_CHARGE))
        {
            self.set_last_hurt_by_mob(Some(attacker));
        }
    }

    fn tick_last_hurt_by_mob(&self) {
        if self.last_hurt_by_mob.load().is_none() {
            return;
        }
        if self.entity.tick_count.load(Relaxed) - self.get_last_hurt_by_mob_timestamp() > 100
            || self
                .get_last_hurt_by_mob()
                .is_some_and(|attacker| !attacker.get_living_entity().is_some_and(Self::is_alive))
        {
            self.set_last_hurt_by_mob(None);
        }
    }

    pub fn remove_all_effects(&self) -> bool {
        let effects: Vec<_> = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
            .copied()
            .collect();

        let mut succeeded = self.clear_unread_effects();
        for effect in effects {
            if self.remove_effect(effect) {
                succeeded = true;
            }
        }

        succeeded
    }

    pub fn get_last_hurt_by_player(&self) -> Option<Arc<crate::entity::player::Player>> {
        self.resolve_credited_player(self.last_hurt_by_player.load()?)
    }

    fn resolve_credited_player(&self, uuid: Uuid) -> Option<Arc<crate::entity::player::Player>> {
        let world = self.entity.world.load();
        world
            .get_player_by_uuid(uuid)
            .or_else(|| world.server.upgrade()?.get_player_by_uuid(uuid))
    }

    /// The tick can reach the credited player, including in another dimension.
    pub(crate) fn player_kill_credit_id(&self) -> Option<i32> {
        let uuid = self
            .last_hurt_by_player
            .load()
            .or_else(|| self.last_hurt_by_mob.load().map(|attacker| attacker.uuid))?;
        self.resolve_credited_player(uuid)
            .map(|player| player.get_entity().entity_id)
    }

    pub(crate) fn set_last_hurt_by_player(&self, uuid: Option<Uuid>) {
        self.last_hurt_by_player.store(uuid);
        self.last_hurt_by_player_memory_time
            .store(uuid.map_or(0, |_| LAST_HURT_BY_PLAYER_MEMORY_TIME), Relaxed);
    }

    /// Returns the entity that should receive kill credit for this entity's death.
    /// Following vanilla Java logic (`LivingEntity.getKillCredit`):
    /// 1. Prioritize `last_hurt_by_player`, which is forgotten 100 ticks after the hit.
    /// 2. Then `last_hurt_by_mob`, which is cleared 100 ticks after the hit.
    pub fn get_kill_credit(&self) -> Option<Arc<dyn EntityBase>> {
        if let Some(uuid) = self.last_hurt_by_player.load() {
            return self
                .resolve_credited_player(uuid)
                .map(|player| player as Arc<dyn EntityBase>);
        }

        self.get_last_hurt_by_mob().or_else(|| {
            let attacker = self.last_hurt_by_mob.load()?;
            self.resolve_credited_player(attacker.uuid)
                .map(|player| player as Arc<dyn EntityBase>)
        })
    }

    /// Triggers location-based enchantment effects (e.g. Frost Walker) when the entity's block position changes.
    pub fn on_changed_block(&self, caller: &dyn EntityBase, pos: BlockPos) {
        if caller.is_spectator() {
            return;
        }
        crate::enchantment::EnchantmentHelper::run_location_changed_effects(caller);
        if let Some(mob) = caller.get_mob() {
            mob.on_changed_block(pos);
        }
    }

    /// Forgets the stacks of the last equipment diff, as a new vanilla entity has empty
    /// `lastEquipmentItems`: the next diff fires the events and sends each worn stack again.
    pub fn reset_equipment_diff(&self) {
        *self
            .last_equipment_items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            std::array::from_fn(|_| ItemStack::EMPTY.clone());
        self.mutated_equipment.store(u16::MAX, Relaxed);
    }

    /// Notes that the stack in `slot` changes by wear, a break or a consumption. Vanilla changes
    /// the stack in place there, so the change is no `LivingEntity.onEquipItem`.
    pub(crate) fn note_equipment_mutation(&self, slot: &EquipmentSlot) {
        self.mutated_equipment
            .fetch_or(1 << slot.get_slot_index(), Relaxed);
    }

    /// The `equip` and `unequip` events of `LivingEntity.onEquipItem`, sent with the equipment
    /// diff.
    fn emit_equip_events(
        &self,
        caller: &dyn EntityBase,
        changes: &[(EquipmentSlot, ItemStack, ItemStack)],
        mutated: u16,
    ) {
        if self.entity.first_tick.load(Relaxed) || caller.is_spectator() {
            return;
        }
        let is_player = caller.get_player().is_some();
        for (slot, from, to) in changes {
            // `Player.doesEmitEquipEvent`: only the armor of a player emits.
            if mutated & (1 << slot.get_slot_index()) != 0
                || is_player && slot.slot_type() != EquipmentType::HumanoidArmor
            {
                continue;
            }
            // The wear of the stack that stays is no equip.
            let mut worn = to.clone();
            if !to.is_empty() && to.item.id == from.item.id {
                worn.set_damage(from.get_damage());
            }
            if worn.are_items_and_components_equal(from) {
                continue;
            }
            let event = if to.get_data_component::<EquippableImpl>().is_some() {
                GameEvent::Equip
            } else {
                GameEvent::Unequip
            };
            self.entity.emit_own_game_event(caller, event);
        }
    }

    /// Vanilla `LivingEntity.detectEquipmentUpdates`, run by the living tick: compares what each
    /// equipment slot holds with the stack that the last diff stored, fires
    /// `LivingEquipmentChangeEvent` for each changed slot, applies the attribute modifiers of the
    /// new stacks and tells the tracking clients.
    ///
    /// A slot that something writes through the inventory, the equipment map or a command goes
    /// out with the next diff: nothing sends an equipment packet by itself.
    pub fn detect_equipment_updates(&self, caller: &dyn EntityBase) {
        let mutated = self.mutated_equipment.swap(0, Relaxed);
        let changes = self.collect_equipment_changes(caller);
        if changes.is_empty() {
            return;
        }
        for (slot, from, to) in &changes {
            crate::plugin::living_events::equipment_change(self, slot, from, to);
            if !from.is_empty() {
                crate::enchantment::EnchantmentHelper::stop_location_based_effects_in_slot(
                    self, slot,
                );
            }
        }
        let changed: Vec<(EquipmentSlot, ItemStack)> = changes
            .iter()
            .map(|(slot, _, to)| (slot.clone(), to.clone()))
            .collect();
        self.apply_and_send_equipment_attribute_modifiers(&changed);
        for (slot, stack) in &changed {
            if *slot == EquipmentSlot::MAIN_HAND {
                // The weapon modifiers of a broken stack do not apply either.
                self.update_weapon_attributes(if stack.is_broken() {
                    ItemStack::EMPTY
                } else {
                    stack
                });
            }
            if !stack.is_empty() && !stack.is_broken() {
                crate::enchantment::EnchantmentHelper::run_location_changed_effects_in_slot(
                    caller, self, slot, stack,
                );
            }
        }
        self.send_bedrock_equipment(&changed);

        // Vanilla `handleHandSwap`: a swap of the hands sends a status instead of the stacks.
        let hand = |slot: &EquipmentSlot| changes.iter().find(|(changed, _, _)| changed == slot);
        let swapped = matches!(
            (hand(&EquipmentSlot::MAIN_HAND), hand(&EquipmentSlot::OFF_HAND)),
            (Some((_, main_from, main_to)), Some((_, off_from, off_to)))
                if main_to.are_equal(off_from) && off_to.are_equal(main_from)
        );
        let to_send: Vec<(i8, ItemStackSerializer)> = changed
            .iter()
            .filter(|(slot, _)| {
                !(swapped
                    && (*slot == EquipmentSlot::MAIN_HAND || *slot == EquipmentSlot::OFF_HAND))
            })
            .map(|(slot, stack)| {
                (
                    slot.discriminant(),
                    ItemStackSerializer::from(stack.clone()),
                )
            })
            .collect();
        let world = self.entity.world.load();
        if swapped {
            world.send_to_tracking_players(
                &self.entity,
                &CEntityStatus::new(self.entity.entity_id, EntityStatus::SwapHands as i8),
            );
        }
        if !to_send.is_empty() {
            world.send_to_tracking_players(
                &self.entity,
                &CSetEquipment::new(self.entity_id().into(), to_send),
            );
        }

        let mut last = self
            .last_equipment_items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (slot, stack) in changed {
            last[slot.get_slot_index() as usize] = stack;
        }
        drop(last);
        self.emit_equip_events(caller, &changes, mutated);
    }

    /// The slots whose stack differs from the one that the last diff stored, as the slot, the
    /// stored stack and the stack now, in the order of vanilla `EquipmentSlot.VALUES`. Only a
    /// changed slot clones a stack.
    fn collect_equipment_changes(
        &self,
        caller: &dyn EntityBase,
    ) -> Vec<(EquipmentSlot, ItemStack, ItemStack)> {
        let held = caller
            .get_player()
            .map(|player| player.inventory.held_item());
        let equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let last = self
            .last_equipment_items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let empty: &ItemStack = ItemStack::EMPTY;
        EQUIPMENT_SLOTS
            .iter()
            .filter_map(|slot| {
                let current = match (&held, slot) {
                    (Some(held), EquipmentSlot::MainHand(_)) => held,
                    _ => equipment.equipment.get(slot).unwrap_or(empty),
                };
                let previous = &last[slot.get_slot_index() as usize];
                let changed = caller.get_mob().map_or_else(
                    || !previous.are_equal(current),
                    |mob| mob.equipment_has_changed(previous, current),
                );
                changed.then(|| (slot.clone(), previous.clone(), current.clone()))
            })
            .collect()
    }

    /// Whether the equipment diff compares with `stacks`, the slots that hold an item, in each of
    /// `slots`. A viewer that shows `stacks` then gets each later change from the diff.
    pub(crate) fn last_diff_saw(
        &self,
        caller: &dyn EntityBase,
        stacks: &[(i8, ItemStack)],
        slots: &[EquipmentSlot],
    ) -> bool {
        let last = self
            .last_equipment_items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slots.iter().all(|slot| {
            let previous = &last[slot.get_slot_index() as usize];
            let current = stack_in(stacks, slot.discriminant());
            is_same_stack(previous, current)
                || caller
                    .get_mob()
                    .is_some_and(|mob| !mob.equipment_has_changed(previous, current))
        })
    }

    fn send_bedrock_equipment(&self, equipment: &[(EquipmentSlot, ItemStack)]) {
        let world = self.entity.world.load();
        let mut armor_changed = false;
        for (slot, stack) in equipment {
            if *slot == EquipmentSlot::MAIN_HAND || *slot == EquipmentSlot::OFF_HAND {
                let window_id = if *slot == EquipmentSlot::OFF_HAND {
                    pumpkin_protocol::bedrock::server::inventory_transaction::WINDOW_ID_OFF_HAND
                        as u8
                } else {
                    0
                };

                let be_packet = self.bedrock_hand_packet(stack, window_id);
                world.send_to_tracking_players_bedrock(&self.entity, &be_packet);
            } else if slot.is_armor_slot() || matches!(slot, EquipmentSlot::Body(_)) {
                armor_changed = true;
            }
        }

        if armor_changed {
            let armor_packet = self.bedrock_armor_packet(equipment);
            world.send_to_tracking_players_bedrock(&self.entity, &armor_packet);
        }
    }

    pub(crate) fn bedrock_hand_packet(
        &self,
        stack: &ItemStack,
        container_id: u8,
    ) -> pumpkin_protocol::bedrock::client::CMobEquipment {
        pumpkin_protocol::bedrock::client::CMobEquipment {
            target_runtime_id: (self.entity_id() as u64).into(),
            item: stack.into(),
            slot: 0,
            selected_slot: 0,
            container_id,
        }
    }

    #[must_use]
    pub fn bedrock_armor_packet(
        &self,
        overrides: &[(EquipmentSlot, ItemStack)],
    ) -> pumpkin_protocol::bedrock::client::CMobArmorEquipment {
        let equipment_guard = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.bedrock_armor_from_equipment(&equipment_guard, overrides)
    }

    pub(crate) fn bedrock_armor_from_equipment(
        &self,
        equipment_guard: &EntityEquipment,
        overrides: &[(EquipmentSlot, ItemStack)],
    ) -> pumpkin_protocol::bedrock::client::CMobArmorEquipment {
        use pumpkin_protocol::bedrock::network_item::NetworkItemStackDescriptor;
        let slot_desc = |target: &EquipmentSlot| -> NetworkItemStackDescriptor {
            if let Some((_, stack)) = overrides.iter().rfind(|(slot, _)| slot == target) {
                NetworkItemStackDescriptor::from(stack)
            } else {
                let stack = equipment_guard.get(target);
                NetworkItemStackDescriptor::from(&stack)
            }
        };

        pumpkin_protocol::bedrock::client::CMobArmorEquipment {
            target_runtime_id: (self.entity_id() as u64).into(),
            head: slot_desc(&EquipmentSlot::HEAD),
            chest: slot_desc(&EquipmentSlot::CHEST),
            legs: slot_desc(&EquipmentSlot::LEGS),
            feet: slot_desc(&EquipmentSlot::FEET),
            body: slot_desc(&EquipmentSlot::BODY),
        }
    }

    /// Whether the entity type does not have this attribute. Vanilla `AttributeMap#getInstance` is
    /// null then, so it takes no modifier, and the client does not receive it. A mod gives an
    /// attribute to a type with `EntityAttributeModificationEvent`: the map has it from the start.
    pub(crate) fn lacks_attribute(&self, attribute: &Attributes) -> bool {
        !self.neoforge_gives(attribute)
            && !self
                .attributes
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&attribute.id)
    }

    /// Whether `NeoForge` gives this attribute to the entity, in `LivingEntity#createLivingAttributes`
    /// or `Player#createAttributes`. The generated data does not list these.
    pub(crate) fn neoforge_gives(&self, attribute: &Attributes) -> bool {
        attribute.id == Attributes::NEOFORGE_SWIM_SPEED.id
            || attribute.id == Attributes::NEOFORGE_GLIDING_FLIGHT.id
            || (attribute.id == Attributes::NEOFORGE_CREATIVE_FLIGHT.id
                && self.entity.entity_type == &EntityType::PLAYER)
    }

    /// Applies the held item's attack attribute modifiers to this entity's
    /// attribute map and sends the changed attributes to clients. Without this
    /// the client never sees the reduced attack speed and does not show the
    /// crosshair attack indicator.
    fn update_weapon_attributes(&self, stack: &ItemStack) {
        let component = stack.get_attribute_modifiers();

        // Single pass over the item's modifiers, split by attribute.
        let mut speed_modifiers: Vec<Modifier> = Vec::new();
        let mut damage_modifiers: Vec<Modifier> = Vec::new();
        for modifier in component
            .as_deref()
            .into_iter()
            .flat_map(|c| c.attribute_modifiers.iter())
        {
            let target = if modifier.r#type == &Attributes::ATTACK_SPEED {
                &mut speed_modifiers
            } else if modifier.r#type == &Attributes::ATTACK_DAMAGE {
                &mut damage_modifiers
            } else {
                continue;
            };
            target.push(Modifier {
                id: modifier.id.to_string(),
                amount: modifier.amount,
                operation: match modifier.operation {
                    Operation::AddValue => ModifierOperation::Add,
                    Operation::AddMultipliedBase => ModifierOperation::MultiplyBase,
                    Operation::AddMultipliedTotal => ModifierOperation::MultiplyTotal,
                },
            });
        }

        let mut changed: Vec<Attributes> = Vec::new();
        {
            let mut attributes = self
                .attributes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (attribute, modifiers) in [
                (Attributes::ATTACK_SPEED, speed_modifiers),
                (Attributes::ATTACK_DAMAGE, damage_modifiers),
            ] {
                // Not `or_insert`: see `lacks_attribute`.
                let Some(instance) = attributes.get_mut(&attribute.id) else {
                    continue;
                };
                if instance.modifiers == modifiers {
                    continue;
                }
                instance.modifiers = modifiers;
                instance.mark_dirty();
                changed.push(attribute);
            }
        }
        if !changed.is_empty() {
            crate::entity::attributes::send_attribute_updates_for_living(self, changed);
        }
    }

    /// Applies item `attribute_modifiers` for the given slots and notifies clients.
    ///
    /// The local HUD armor bar is driven by `minecraft:armor` / `minecraft:armor_toughness`
    /// on `UPDATE_ATTRIBUTES`, not by `SET_EQUIPMENT`.
    pub fn apply_and_send_equipment_attribute_modifiers(
        &self,
        equipment: &[(EquipmentSlot, ItemStack)],
    ) {
        let mut touched = Vec::new();
        for (slot, stack) in equipment {
            self.apply_equipment_slot_attribute_modifiers(slot, stack, &mut touched);
        }
        if !touched.is_empty() {
            crate::entity::attributes::send_attribute_updates_for_living(self, touched);
        }
    }

    /// Re-applies modifiers from every currently equipped stack without notifying clients.
    pub fn apply_current_equipment_attribute_modifiers(&self) {
        let equipment = self.snapshot_equipped_stacks();
        let mut touched = Vec::new();
        for (slot, stack) in &equipment {
            self.apply_equipment_slot_attribute_modifiers(slot, stack, &mut touched);
        }
    }

    /// Re-applies modifiers from every currently equipped stack and sends updates.
    pub fn send_current_equipment_attribute_modifiers(&self) {
        let mut equipment = self.snapshot_equipped_stacks();
        for slot in self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
        {
            if *slot != EquipmentSlot::MAIN_HAND
                && equipment.iter().all(|(equipped, _)| equipped != slot)
            {
                equipment.push((slot.clone(), ItemStack::EMPTY.clone()));
            }
        }
        self.apply_and_send_equipment_attribute_modifiers(&equipment);
    }

    fn snapshot_equipped_stacks(&self) -> Vec<(EquipmentSlot, ItemStack)> {
        let guard = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .equipment
            .iter()
            .map(|(slot, stack)| (slot.clone(), stack.clone()))
            .collect()
    }

    fn apply_equipment_slot_attribute_modifiers(
        &self,
        slot: &EquipmentSlot,
        stack: &ItemStack,
        touched: &mut Vec<Attributes>,
    ) {
        let previous = {
            let mut map = self
                .equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(slot).unwrap_or_default()
        };
        for (attr_id, modifier_id) in previous {
            if let Some(attr) = attributes_by_id(attr_id) {
                self.update_attribute(attr, |inst| inst.remove_modifier(&modifier_id));
                push_unique_attribute(touched, attr);
            }
        }

        // Vanilla `collectEquipmentChanges` skips the modifiers of an empty or a broken stack.
        if stack.is_empty() || stack.is_broken() {
            return;
        }

        let mut applied = Vec::new();
        let item_component = stack.get_attribute_modifiers();
        let item_modifiers = item_component
            .as_deref()
            .into_iter()
            .flat_map(|modifiers| modifiers.attribute_modifiers.iter());
        for item_mod in item_modifiers {
            if !attribute_modifier_slot_matches(&item_mod.slot, slot) {
                continue;
            }
            let operation = match item_mod.operation {
                Operation::AddValue => ModifierOperation::Add,
                Operation::AddMultipliedBase => ModifierOperation::MultiplyBase,
                Operation::AddMultipliedTotal => ModifierOperation::MultiplyTotal,
            };
            self.update_attribute(item_mod.r#type, |inst| {
                inst.add_or_replace_modifier(Modifier {
                    id: item_mod.id.to_string(),
                    amount: item_mod.amount,
                    operation,
                });
            });
            applied.push((item_mod.r#type.id, item_mod.id.to_string()));
            push_unique_attribute(touched, item_mod.r#type);
        }

        if let Some(enchantments) = stack.get_all_enchantments() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                if !enchantment
                    .slots
                    .iter()
                    .any(|modifier_slot| attribute_modifier_slot_matches(modifier_slot, slot))
                {
                    continue;
                }
                for effect in enchantment.effects.attributes {
                    let modifier = crate::enchantment::EnchantmentHelper::attribute_modifier(
                        effect.id,
                        &effect.amount,
                        &effect.operation,
                        *level,
                        slot,
                    );
                    applied.push((effect.attribute.id, modifier.id.clone()));
                    self.update_attribute(effect.attribute, |inst| {
                        inst.add_or_replace_modifier(modifier);
                    });
                    push_unique_attribute(touched, effect.attribute);
                }
            }
        }

        // `NeoForgeMod.onItemAttributeModifiers`: a NeoForge client glides only with this
        // attribute, as `LivingEntity#canGlideUsing` for the glider component.
        if stack.get_data_component::<GliderImpl>().is_some()
            && !stack.next_damage_will_break()
            && stack
                .get_data_component::<EquippableImpl>()
                .is_some_and(|equippable| equippable.slot == slot)
        {
            let attribute = &Attributes::NEOFORGE_GLIDING_FLIGHT;
            self.update_attribute(attribute, |inst| {
                inst.add_or_replace_modifier(Modifier {
                    id: GLIDER_COMPONENT_FLIGHT_MODIFIER_ID.to_string(),
                    amount: 1.0,
                    operation: ModifierOperation::Add,
                });
            });
            applied.push((
                attribute.id,
                GLIDER_COMPONENT_FLIGHT_MODIFIER_ID.to_string(),
            ));
            push_unique_attribute(touched, attribute);
        }

        if !applied.is_empty() {
            let mut map = self
                .equipment_attribute_modifier_ids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.insert(slot.clone(), applied);
        }
    }

    /// Vanilla `Mob.pickUpItem` steps shared by every mob: pickup event, `onItemPickup`, `take`,
    /// then shrinking or discarding the item entity.
    ///
    /// `take` moves items out of the ground stack under its lock, so a parallel pickup can't take
    /// the same items, and returns what the mob keeps. `planned` is the count the event reports.
    /// `None` when cancelled, already gone, or nothing moved.
    pub fn pick_up_from<R>(
        &self,
        item: &crate::entity::item::ItemEntity,
        planned: u8,
        take: impl FnOnce(&mut ItemStack) -> R,
    ) -> Option<R> {
        if planned == 0 {
            return None;
        }
        // The stack that the handlers saw: nobody else can change it between the event and the
        // take, so a pickup that no handler sees copies nothing.
        let mut approved = None;
        if self.entity.world.load().cancelled_by_plugin(|| {
            let stack = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let event =
                crate::plugin::api::events::entity::entity_pickup_item::EntityPickupItemEvent::new(
                    self.entity.entity_id,
                    stack.item.registry_key.to_string(),
                    planned,
                );
            approved = Some(stack);
            event
        }) {
            return None;
        }
        // A handler may have killed the collector or swapped the item the caller checked.
        if self.entity.is_removed() || self.is_dead_or_dying() {
            return None;
        }

        let (before, kept, taken, emptied) = {
            let mut ground = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if ground.is_empty()
                || item.get_entity().is_removed()
                || approved
                    .as_ref()
                    .is_some_and(|approved| !ground.are_items_and_components_equal(approved))
            {
                return None;
            }
            let before = ground.clone();
            let kept = take(&mut ground);
            let left = if ground.is_empty() {
                0
            } else {
                ground.item_count
            };
            let taken = before.item_count.saturating_sub(left);
            (before, kept, taken, ground.is_empty())
        };
        if taken == 0 {
            return None;
        }

        self.on_item_pickup(item, &before);
        self.send_pickup_animation(item.get_entity(), u32::from(taken));
        if emptied {
            item.get_entity().remove();
        } else {
            item.on_count_changed();
        }
        Some(kept)
    }

    /// Vanilla `LivingEntity.onItemPickup`, with the ground stack as it was before the pickup.
    pub(crate) fn on_item_pickup(&self, item: &crate::entity::item::ItemEntity, stack: &ItemStack) {
        let Some(owner) = item.get_owner_entity() else {
            return;
        };
        let Some(player) = owner.get_player() else {
            return;
        };
        player.trigger_advancement(crate::entity::player::advancement::trigger::AdvancementTrigger::ThrownItemPickedUpByEntity {
            entity_type: format!("minecraft:{}", self.entity.entity_type.resource_name),
            item_id: stack.item.registry_key.to_string(),
            is_baby: self.is_baby(),
            player_wearing_safe_armor: crate::entity::mob::piglin_ai::PiglinAi::is_wearing_safe_armor(&player.living_entity),
        });
    }

    // TODO the XP orb, arrow and trident callers ignore the result and insert or apply before the event,
    // so a cancelled `EntityPickupItemEvent` still picks up. They should fire it first and stop on `false`.
    /// Picks up a non-item entity such as an XP orb or arrow.
    pub fn pickup(&self, item: &Entity, stack_amount: u32) -> bool {
        if self.entity.world.load().cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::entity_pickup_item::EntityPickupItemEvent::new(
                self.entity.entity_id,
                item.entity_type.id.to_string(),
                stack_amount as u8,
            )
        }) {
            return false;
        }

        self.send_pickup_animation(item, stack_amount);
        true
    }

    /// The take-item packets after a pickup
    pub fn send_pickup_animation(&self, item: &Entity, stack_amount: u32) {
        let chunk_pos = self.entity.chunk_pos.load();
        self.entity.world.load().broadcast_to_chunk_editioned(
            chunk_pos,
            &CTakeItemEntity::new(
                item.entity_id.into(),
                self.entity.entity_id.into(),
                VarInt(stack_amount as i32),
            ),
            &CTakeItemActor {
                item_runtime_id: VarULong(item.entity_id as u64),
                actor_runtime_id: VarULong(self.entity.entity_id as u64),
            },
        );
    }

    /// Sends the Hand animation to all others, used when Eating for example
    /// Vanilla `ItemStack.causeUseVibration`: emits the game event only when `use_effects.interact_vibrations` is true.
    pub fn cause_use_vibration(
        &self,
        stack: &ItemStack,
        event: pumpkin_data::game_event::GameEvent,
    ) {
        if !stack.is_empty()
            && stack
                .get_data_component::<pumpkin_data::data_component_impl::UseEffectsImpl>()
                .is_some_and(|u| u.interact_vibrations)
        {
            let world = self.entity.world.load();
            let source = world.get_entity_by_id(self.entity.entity_id);
            world.game_event(source.as_deref(), event, self.entity.pos.load());
        }
    }

    pub fn set_active_hand(&self, hand: Hand, stack: ItemStack, duration: i32) {
        let Some(duration) =
            crate::plugin::living_events::use_item_start(self, hand, &stack, duration)
        else {
            return;
        };
        let is_blocking = stack.get_data_component::<BlocksAttacksImpl>().is_some();
        self.cause_use_vibration(
            &stack,
            pumpkin_data::game_event::GameEvent::ItemInteractStart,
        );
        self.item_use_time.store(duration, Ordering::Relaxed);
        *self
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stack);
        *self
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hand);
        self.recent_kinetic_enemies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.set_living_flag(Self::USING_ITEM_FLAG, true);
        self.set_living_flag(Self::OFF_HAND_ACTIVE_FLAG, hand == Hand::Left);
        if is_blocking {
            self.set_bedrock_blocking(true);
        }
    }

    fn set_living_flag(&self, flag: u8, value: bool) {
        let index = flag;
        let mut b = self.livings_flags.load(Ordering::Relaxed);
        if value {
            b |= index;
        } else {
            b &= !index;
        }
        self.livings_flags.store(b, Ordering::Relaxed);

        let bedrock_flag = if flag == Self::USING_ITEM_FLAG {
            Some(pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::USING_ITEM)
        } else if flag == Self::USING_RIPTIDE_FLAG {
            Some(
                pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::DAMAGE_NEARBY_MOBS,
            )
        } else {
            None
        };
        let bedrock_meta = bedrock_flag.map(|index| {
            let mask = 1i64 << index;
            if value {
                self.entity.bedrock_flags.fetch_or(mask, Ordering::Relaxed);
            } else {
                self.entity
                    .bedrock_flags
                    .fetch_and(!mask, Ordering::Relaxed);
            }

            let mut meta =
                pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
            meta.set(
                pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::FLAGS,
                pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(
                    self.entity.bedrock_flags.load(Ordering::Relaxed),
                ),
            );
            meta
        });

        self.entity
            .set_synced_data(tracked_data::living_entity::DATA_LIVING_ENTITY_FLAGS, b);
        if let Some(bedrock_meta) = &bedrock_meta {
            self.entity.send_bedrock_actor_data(bedrock_meta);
        }
    }

    pub fn set_bedrock_blocking(&self, blocking: bool) {
        let flag = pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::BLOCKING;
        let index = (flag - 64) as u8;
        let mask = 1i64 << index;
        if blocking {
            self.entity
                .bedrock_flags_two
                .fetch_or(mask, Ordering::Relaxed);
        } else {
            self.entity
                .bedrock_flags_two
                .fetch_and(!mask, Ordering::Relaxed);
        }

        let mut meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::FLAGS_TWO,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(
                self.entity.bedrock_flags_two.load(Ordering::Relaxed),
            ),
        );
        self.entity.send_bedrock_actor_data(&meta);
    }

    pub fn clear_active_hand(&self) {
        let prev = self
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(ref stack) = prev {
            self.cause_use_vibration(
                stack,
                pumpkin_data::game_event::GameEvent::ItemInteractFinish,
            );
        }
        *self
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.recent_kinetic_enemies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.item_use_time.store(0, Ordering::Relaxed);

        self.set_living_flag(Self::USING_ITEM_FLAG, false);
        self.set_bedrock_blocking(false);
    }

    /// Vanilla `LivingEntity.updatingUsingItem`: the item in use is the live stack of the active
    /// hand, and the use stops when the hand holds another item. Returns the item in use.
    pub(crate) fn refresh_item_in_use(&self, caller: &dyn EntityBase) -> Option<ItemStack> {
        let (item, hand) = self.item_and_hand_in_use()?;
        let live = self.get_stack_in_hand(caller, hand);
        if live.is_empty() || live.item.id != item.item.id {
            self.clear_active_hand();
            return None;
        }
        *self
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(live.clone());
        Some(live)
    }

    fn item_and_hand_in_use(&self) -> Option<(ItemStack, Hand)> {
        let item = self
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let hand = *self
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Some((item, hand.unwrap_or(Hand::Right)))
    }

    /// Vanilla `LivingEntity.completeUsingItem`. The item leaves the hand of a player before its
    /// effects and its remainder appear, so an item that left the hand has none. The goals of a
    /// mob take the item out of its hand.
    fn complete_using_item(&self, caller: &dyn EntityBase) {
        let Some((item, hand)) = self.item_and_hand_in_use() else {
            return;
        };
        let Some(player) = caller.get_player() else {
            self.consume_food_and_effects(caller, &item);
            self.clear_active_hand();
            return;
        };
        // The saved data of a player that left holds the item.
        if player.is_leaving() {
            self.clear_active_hand();
            return;
        }

        // `LivingEntityUseItemEvent.Finish`, before the stack changes: a cancel changes nothing.
        if item.get_data_component::<ConsumableImpl>().is_some()
            && self.is_consume_cancelled(player, &item)
        {
            self.clear_active_hand();
            player.resync_hand_slot(hand);
            return;
        }

        let mut extras = Vec::new();
        let used = Self::apply_use_remainder(
            &item,
            item.clone(),
            player.gamemode.load() == GameMode::Creative,
            |extra| extras.push(extra),
        );
        if !player.replace_slot(player.hand_slot(hand), &item, used) {
            player.release_using_item();
            return;
        }
        for mut extra in extras {
            player.inventory.insert_stack_anywhere(&mut extra);
            if !extra.is_empty() {
                player.spawn_dropped_item(extra, false);
            }
        }

        self.consume_food_and_effects(caller, &item);
        // `Consumable.onConsume` awards `Stats.ITEM_USED` with the trigger.
        if item.get_data_component::<ConsumableImpl>().is_some() {
            player.increment_stat(StatisticCategory::Used, i32::from(item.item.id), 1);
        }
        player.trigger_advancement(
            crate::entity::player::advancement::trigger::AdvancementTrigger::ConsumeItem {
                item_id: pumpkin_data::dynamic::namespaced_name(item.item.registry_key)
                    .into_owned(),
            },
        );
        player.apply_use_cooldown(&item);
        self.clear_active_hand();
    }

    fn is_consume_cancelled(&self, player: &Player, item: &ItemStack) -> bool {
        let world = self.entity.world.load();
        let Some(server) = world.server.upgrade() else {
            return false;
        };
        let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id) else {
            return false;
        };
        let event = PlayerItemConsumeEvent::new(player_arc, item.item.registry_key.to_string());
        server
            .plugin_manager
            .fire_action(&server, player, event)
            .cancelled
    }

    pub fn was_recently_stabbed(&self, target_id: i32, now: i32, allowed_ticks: i32) -> bool {
        self.recent_kinetic_enemies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&target_id)
            .is_some_and(|stabbed_at| now - stabbed_at < allowed_ticks)
    }

    pub fn remember_stabbed_entity(&self, target_id: i32, now: i32) {
        self.recent_kinetic_enemies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(target_id, now);
    }

    pub fn is_blocking(&self) -> bool {
        let item_in_use = self
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(item) = item_in_use.as_ref()
            && let Some(blocks_attacks) = item.get_data_component::<BlocksAttacksImpl>()
        {
            let use_time = self.item_use_time.load(Ordering::Relaxed);
            let required_time = if let Some(dyn_self) = self
                .entity
                .world
                .load()
                .get_entity_by_id(self.entity.entity_id)
                && let Some(player) = dyn_self
                    .cast_any()
                    .downcast_ref::<crate::entity::player::Player>()
                && matches!(
                    player.client.as_ref(),
                    crate::net::ClientPlatform::Bedrock(_)
                ) {
                0
            } else {
                blocks_attacks.block_delay_ticks()
            };
            return item.get_max_use_time() - use_time >= required_time;
        }
        false
    }

    /// `NeoForge` `LivingEntity.heal`: `LivingHealEvent` (`EntityRegainHealthEvent`) fires first,
    /// for every call. A cancel heals nothing and a handler sets the amount. An amount that is
    /// not more than 0 then heals nothing, so the negative amount of an overflowing instant
    /// health amplifier takes no health, unlike vanilla. The dead are not healed.
    pub fn heal(&self, additional_health: f32) {
        let mut amount = additional_health;
        if let Some(server) = self.entity.world.load().server.upgrade()
            && let Some(event) = server.plugin_manager.fire_blocking_with(&server, || {
                crate::plugin::api::events::entity::entity_regain_health::EntityRegainHealthEvent::new(
                    self.entity.entity_id,
                    additional_health,
                )
            })
        {
            if event.cancelled {
                return;
            }
            // A NaN would heal to 0 health through the clamp of `set_health`.
            if event.amount.is_finite() {
                amount = event.amount;
            }
        }
        if amount <= 0.0 {
            return;
        }
        // A handler may have changed health, or killed the entity.
        let health = self.health.load();
        if health > 0.0 {
            self.set_health(health + amount);
        }
    }

    pub fn heal_naturally(&self, additional_health: f32) {
        if additional_health > 0.0 && self.can_heal_naturally() {
            self.heal(additional_health);
        }
    }

    #[must_use]
    pub fn can_heal_naturally(&self) -> bool {
        let health = self.health.load();
        health > 0.0 && health < self.get_max_health()
    }

    #[must_use]
    pub fn is_wearing_freeze_immune_wearables(&self) -> bool {
        self.entity_equipment.try_lock().is_ok_and(|equipment| {
            equipment.equipment.iter().any(|(slot, stack)| {
                slot.is_armor_slot()
                    && stack
                        .get_item()
                        .has_tag(&tag::Item::MINECRAFT_FREEZE_IMMUNE_WEARABLES)
            })
        })
    }

    pub fn set_health(&self, health: f32) {
        // Clamp to [0, max_health]
        let max_health = self.get_max_health();
        let clamped = health.max(0.0).min(max_health);
        self.health.store(clamped);
        // tell everyone entities health changed
        self.entity
            .set_synced_data(tracked_data::living_entity::DATA_HEALTH_ID, clamped);
    }

    /// Returns the current maximum health for this entity
    pub fn get_max_health(&self) -> f32 {
        self.get_attribute_value(&Attributes::MAX_HEALTH) as f32
    }

    /// Sets the maximum health for this entity
    pub fn set_max_health(&self, max_health: f32) {
        // Update base attribute
        self.set_attribute_base(&Attributes::MAX_HEALTH, max_health as f64);

        // Broadcast the attribute change
        crate::entity::attributes::send_attribute_updates_for_living(
            self,
            vec![Attributes::MAX_HEALTH],
        );

        // Clamp current health to new max if needed and send metadata update
        let current_health = self.health.load();
        if current_health > max_health {
            self.set_health(max_health);
        }
    }

    /// Returns the current absorption amount for this entity (yellow hearts)
    pub fn get_absorption(&self) -> f32 {
        self.absorption.load()
    }

    pub fn get_max_absorption(&self) -> f32 {
        self.get_attribute_value(&Attributes::MAX_ABSORPTION) as f32
    }

    /// Sets the current absorption amount for this entity (yellow hearts)
    pub fn set_absorption(&self, new_abs: f32) {
        // Must be at least 0
        let new_abs = new_abs.max(0.0);

        // Set local state
        self.absorption.store(new_abs);

        // Broadcast attribute update for max_absorption so clients receive
        // the updated absorption value via the attribute packet.
        crate::entity::attributes::send_attribute_updates_for_living(
            self,
            vec![Attributes::MAX_ABSORPTION],
        );

        // Send absorption metadata for players (visual yellow hearts)
        if self.entity.entity_type == &EntityType::PLAYER {
            self.entity
                .set_synced_data(tracked_data::player::DATA_PLAYER_ABSORPTION_ID, new_abs);
        }
    }

    /// Convenience helper to mutate an attribute instance. Automatically inserts
    /// a new instance populated from the registry base if needed.
    pub fn update_attribute<F: FnOnce(&mut AttributeInstance)>(
        &self,
        attribute: &Attributes,
        f: F,
    ) {
        if self.lacks_attribute(attribute) {
            return;
        }
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // Only an attribute that `NeoForge` gives has no instance here.
        let inst = map
            .entry(attribute.id)
            .or_insert_with(|| AttributeInstance::new(attribute.default_value));

        f(inst);
        inst.mark_dirty();
    }

    /// Vanilla `refreshDirtyAttributes`: reports every attribute modified since the last refresh.
    fn refresh_dirty_attributes(&self, caller: &dyn EntityBase) {
        let updated: Vec<u8> = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
            .filter_map(|(id, instance)| std::mem::take(instance.updated.get_mut()).then_some(*id))
            .collect();
        if let Some(mob) = caller.get_mob() {
            for attribute in updated {
                mob.get_mob_entity().on_attribute_updated(attribute);
            }
        }
    }

    #[must_use]
    pub fn get_arrow_count(&self) -> i32 {
        self.arrow_count.load(Relaxed)
    }

    pub fn set_arrow_count(&self, count: i32) {
        self.arrow_count.store(count, Relaxed);
        self.entity.set_synced_data(
            tracked_data::living_entity::DATA_ARROW_COUNT_ID,
            VarInt(count),
        );
    }

    pub fn get_stinger_count(&self) -> i32 {
        self.stinger_count.load(Relaxed)
    }

    pub fn set_stinger_count(&self, count: i32) {
        self.stinger_count.store(count, Relaxed);
        self.entity.set_synced_data(
            tracked_data::living_entity::DATA_STINGER_COUNT_ID,
            VarInt(count),
        );
    }

    /// Stuck arrows and stingers fall out one at a time, faster the more there are.
    fn tick_stuck_count(count: i32, removal_time: &AtomicI32) -> bool {
        if count <= 0 {
            return false;
        }
        if removal_time.load(Relaxed) <= 0 {
            removal_time.store(20 * (30 - count), Relaxed);
        }
        removal_time.fetch_sub(1, Relaxed) - 1 <= 0
    }

    fn update_scale(&self) {
        let scale = self.get_attribute_value(&Attributes::SCALE) as f32;
        let scale = self
            .entity
            .behavior
            .as_ref()
            .map_or(scale, |behavior| behavior.sanitize_scale(scale));
        if (self.entity.scale.load() - scale).abs() > f32::EPSILON {
            self.entity.scale.store(scale);
            self.entity.refresh_dimensions();
        }
    }

    #[must_use]
    pub fn burning_ticks(&self, ticks: u32) -> u32 {
        (f64::from(ticks) * self.get_attribute_value(&Attributes::BURNING_TIME)).ceil() as u32
    }

    /// Returns the computed value for `attribute` using the local instance, falling back
    /// to `attribute.default_value` if no local instance exists.
    pub fn get_attribute_value(&self, attribute: &Attributes) -> f64 {
        let map = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(&attribute.id).map_or_else(
            || dynamic_registries::attribute_range(attribute).sanitize(attribute.default_value),
            |instance| instance.sanitized_value(attribute),
        )
    }

    /// Returns the base attribute value for `attribute` for this entity's type.
    pub fn get_attribute_base(&self, attribute: &Attributes) -> f64 {
        // Check the local base value first (could be modified)
        let map = self
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(instance) = map.get(&attribute.id) {
            return instance.base_value;
        }

        // Fall back to registry base value if no local instance exists
        crate::content::attributes::default_attributes(self.entity.entity_type)
            .iter()
            .find(|a| a.0.id == attribute.id)
            .map_or(attribute.default_value, |a| a.1)
    }

    /// Undead: healing hurts them, harming heals them.
    #[must_use]
    pub fn is_inverted_heal_and_harm(&self) -> bool {
        self.entity
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_INVERTED_HEALING_AND_HARM)
    }

    /// Vanilla `HealOrHarmMobEffect`. False for other effects.
    /// `scale` from splash distance or 1 when drunk, `None` for an added effect,
    /// whose heal never goes negative. With a `source`, harm is indirect magic
    /// credited to it and its owner.
    pub fn apply_instant_effect(
        &self,
        effect_type: &StatusEffect,
        amplifier: u8,
        scale: Option<f64>,
        source: Option<EffectSource<'_>>,
    ) -> bool {
        let is_harm = if effect_type == &StatusEffect::INSTANT_DAMAGE {
            true
        } else if effect_type == &StatusEffect::INSTANT_HEALTH {
            false
        } else {
            return false;
        };
        // Java's int shift: wraps the count, so high amplifiers stay in range.
        let scaled = |base: i32| {
            let shifted = base.wrapping_shl(u32::from(amplifier));
            scale.map_or(shifted, |scale| (scale * f64::from(shifted) + 0.5) as i32) as f32
        };
        if is_harm == self.is_inverted_heal_and_harm() {
            let amount = scaled(4);
            self.heal(if scale.is_none() {
                amount.max(0.0)
            } else {
                amount
            });
        } else if let Some(dyn_self) = self
            .entity
            .world
            .load()
            .get_entity_by_id(self.entity.entity_id)
        {
            let (damage_type, direct, owner) = source
                .map_or((DamageType::MAGIC, None, None), |s| {
                    (DamageType::INDIRECT_MAGIC, Some(s.direct), s.owner)
                });
            dyn_self.damage_with_context(&*dyn_self, scaled(6), damage_type, None, direct, owner);
        }
        true
    }

    /// Update or insert the base value for an attribute on this entity.
    /// If the attribute doesn't exist locally yet, it will be inserted, unless the entity type
    /// lacks it: see [`Self::lacks_attribute`].
    pub fn set_attribute_base(&self, attribute: &Attributes, new_base: f64) {
        if self.lacks_attribute(attribute) {
            return;
        }
        let mut map = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(inst) = map.get_mut(&attribute.id) {
            inst.base_value = new_base;
            inst.mark_dirty();
        } else {
            let ai = AttributeInstance::new(new_base);
            ai.mark_dirty();
            map.insert(attribute.id, ai);
        }
    }

    pub fn reset_effects_and_attributes(&self) {
        // Clear active effects and reset modified attributes
        let effects_to_remove: Vec<_> = {
            let lock = self
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            lock.keys().copied().collect()
        };

        for effect_type in effects_to_remove {
            self.remove_effect(effect_type);
        }
        self.clear_unread_effects();
    }

    /// Gives every attribute the base value of a new entity of this type and removes its modifiers.
    /// The effects and the equipment stay, and so do their modifiers.
    pub fn reset_attributes(&self) {
        self.clear_unread_attributes();
        self.reset_attributes_where(|_| true);
    }

    /// [`Self::reset_attributes`] for one attribute.
    pub fn reset_attribute(&self, attribute: &Attributes) {
        self.reset_attributes_where(|id| id == attribute.id);
    }

    /// The modifiers that stay at a respawn. Vanilla `ServerPlayer#restoreFrom` gives the new
    /// player the base values, and the permanent modifiers only when the player did not die. The
    /// equipment gives its modifiers again, so they stay here.
    pub(crate) fn restore_attribute_modifiers(&self, keep_permanent: bool) {
        let equipment: Vec<(u8, String)> = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .flatten()
            .cloned()
            .collect();
        let mut changed = Vec::new();
        for (id, instance) in self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter_mut()
        {
            let worn = |modifier: &str| equipment.iter().any(|(a, m)| a == id && m == modifier);
            let count = instance.modifiers.len();
            instance
                .permanent_modifiers
                .retain(|modifier| keep_permanent || worn(modifier));
            let permanent = &instance.permanent_modifiers;
            instance
                .modifiers
                .retain(|modifier| worn(&modifier.id) || permanent.contains(&modifier.id));
            if instance.modifiers.len() != count {
                instance.mark_dirty();
                changed.extend(attributes_by_id(*id).cloned());
            }
        }
        crate::entity::attributes::send_attribute_updates_for_living(self, changed);
    }

    fn reset_attributes_where(&self, is_reset: impl Fn(u8) -> bool) {
        let mut kept: Vec<(u8, String)> = self
            .equipment_attribute_modifier_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .flatten()
            .cloned()
            .collect();
        for effect in self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .keys()
        {
            let modifiers = effect.attribute_modifiers.iter();
            kept.extend(modifiers.map(|m| (m.attribute.id, m.id.to_string())));
        }

        let defaults = crate::content::attributes::default_attributes(self.entity.entity_type);
        let mut attributes = self
            .attributes
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (attribute, base) in defaults.iter().filter(|(a, _)| is_reset(a.id)) {
            attributes
                .entry(attribute.id)
                .or_insert_with(|| AttributeInstance::new(*base));
        }
        let mut reset = Vec::with_capacity(attributes.len());
        for (id, instance) in attributes.iter_mut().filter(|(id, _)| is_reset(**id)) {
            let default = defaults.iter().find(|(attribute, _)| attribute.id == *id);
            let base = default
                .map(|(_, base)| *base)
                .or_else(|| attributes_by_id(*id).map(|attribute| attribute.default_value));
            if let Some(base) = base {
                instance.base_value = base;
            }
            let is_kept = |modifier: &str| kept.iter().any(|(a, m)| a == id && m == modifier);
            instance.modifiers.retain(|modifier| is_kept(&modifier.id));
            instance
                .permanent_modifiers
                .retain(|modifier| is_kept(modifier));
            instance.mark_dirty();
            reset.extend(attributes_by_id(*id).cloned());
        }
        drop(attributes);
        crate::entity::attributes::send_attribute_updates_for_living(self, reset);
        let max_health = self.get_max_health();
        if self.health.load() > max_health {
            self.set_health(max_health);
        }
    }

    pub const fn entity_id(&self) -> i32 {
        self.entity.entity_id
    }

    // canBeAffected
    pub(crate) fn can_be_affected(&self, effect: &StatusEffect) -> bool {
        let entity_type = self.entity.entity_type;
        let immunities = [
            (
                &StatusEffect::INFESTED,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_INFESTED,
            ),
            (
                &StatusEffect::FREEZING,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_FREEZING,
            ),
            (
                &StatusEffect::OOZING,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_OOZING,
            ),
            (
                &StatusEffect::REGENERATION,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_REGENERATION,
            ),
            (
                &StatusEffect::POISON,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_POISON,
            ),
            (
                &StatusEffect::WITHER,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_WITHER,
            ),
            (
                &StatusEffect::WEAKNESS,
                &tag::EntityType::MINECRAFT_IMMUNE_TO_WEAKNESS,
            ),
        ];
        !immunities
            .iter()
            .any(|(status, tag)| effect == *status && entity_type.has_tag(tag))
    }

    pub fn add_effect(&self, effect: Effect) -> bool {
        self.add_effect_with_source(effect, None)
    }

    pub fn add_effect_with_source(&self, effect: Effect, source: Option<&dyn EntityBase>) -> bool {
        // Vanilla `EnderDragon.addEffect` and `WitherBoss.addEffect` refuse before the event.
        if self
            .entity
            .behavior
            .as_ref()
            .is_some_and(|behavior| !behavior.accepts_effects())
        {
            return false;
        }
        let can_be_affected = self.can_be_affected(effect.effect_type);
        if !crate::plugin::living_events::effect_applicable(self, &effect, source, can_be_affected)
        {
            return false;
        }

        if self.entity.world.load().cancelled_by_plugin(|| {
            crate::plugin::api::events::entity::entity_potion_effect::EntityPotionEffectEvent::new(
                self.entity.entity_id,
                effect.effect_type.translation_key.to_string(),
                effect.duration,
                effect.amplifier,
            )
        }) {
            return false;
        }

        let effect_type = effect.effect_type;
        let amplifier = effect.amplifier;
        let merged = self.merge_effect(effect);

        if merged.changed {
            // The client only blends in a newly added effect.
            self.refresh_effect(&merged.active, merged.added);
        }

        // Runs on every add, after the new max absorption is in place.
        if effect_type == &StatusEffect::ABSORPTION {
            let granted = 4.0 * (f32::from(amplifier) + 1.0);
            self.set_absorption(
                self.absorption
                    .load()
                    .max(granted)
                    .min(self.get_max_absorption()),
            );
        }

        if !merged.changed {
            return false;
        }

        if effect_type == &StatusEffect::INVISIBILITY {
            self.entity.set_invisible(true);
        }
        if effect_type == &StatusEffect::GLOWING {
            self.entity.set_glowing_from_effect(true);
        }

        if merged.added
            && let Some(sound) = effect_type.apply_sound
        {
            let category = self.entity.entity_type.sound_source;
            self.entity.world.load().play_sound_fine(
                sound,
                category,
                &self.entity.pos.load(),
                1.0,
                1.0,
            );
        }
        if merged.added
            && let Some(mob_effect) = crate::entity::effect::get_mob_effect(effect_type)
        {
            mob_effect.on_effect_added(self, amplifier);
        }
        self.trigger_effects_changed(source);
        self.sync_effect_particles();

        true
    }

    pub(crate) fn bedrock_pairing_effects(&self) -> Vec<(Effect, std::sync::Weak<()>)> {
        let Ok(active) = self.active_effects.try_lock() else {
            return Vec::new();
        };
        let mut identities = self
            .pairing_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active
            .values()
            .map(|effect| {
                let identity = identities.entry(effect.effect_type.id).or_default();
                (effect.clone(), Arc::downgrade(identity))
            })
            .collect()
    }

    fn invalidate_pairing_effect(&self, effect_type: &StatusEffect) {
        self.pairing_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&effect_type.id);
    }

    fn merge_effect(&self, effect: Effect) -> MergedEffect {
        let mut effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(current) = effects.get_mut(&effect.effect_type) else {
            effects.insert(effect.effect_type, effect.clone());
            return MergedEffect {
                active: effect,
                changed: true,
                added: true,
            };
        };
        let mut hidden_effects = self
            .hidden_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut chain = vec![current.clone()];
        chain.extend(
            hidden_effects
                .remove(&effect.effect_type)
                .unwrap_or_default(),
        );
        let changed = update_effect(&mut chain, 0, &effect);
        if changed {
            self.invalidate_pairing_effect(effect.effect_type);
        }
        let mut chain = chain.into_iter();
        if let Some(updated) = chain.next() {
            *current = updated;
        }
        let hidden: Vec<_> = chain.collect();
        if !hidden.is_empty() {
            hidden_effects.insert(effect.effect_type, hidden);
        }
        MergedEffect {
            active: current.clone(),
            changed,
            added: false,
        }
    }

    fn refresh_effect(&self, effect: &Effect, added: bool) {
        if !effect.effect_type.attribute_modifiers.is_empty() {
            for m in effect.effect_type.attribute_modifiers {
                let op = match m.operation {
                    Operation::AddValue => ModifierOperation::Add,
                    Operation::AddMultipliedBase => ModifierOperation::MultiplyBase,
                    Operation::AddMultipliedTotal => ModifierOperation::MultiplyTotal,
                };
                let mod_inst = Modifier {
                    id: m.id.to_string(),
                    amount: m.base_value * (f64::from(effect.amplifier) + 1.),
                    operation: op,
                };
                self.update_attribute(m.attribute, |inst| {
                    inst.add_or_replace_permanent_modifier(mod_inst.clone());
                });
            }

            let mut touched_attrs: Vec<pumpkin_data::attributes::Attributes> = Vec::new();
            for m in effect.effect_type.attribute_modifiers {
                if !touched_attrs.iter().any(|a| a.id == m.attribute.id) {
                    touched_attrs.push(m.attribute.clone());
                }
            }
            let touches_max_health = touched_attrs
                .iter()
                .any(|a| a.id == pumpkin_data::attributes::Attributes::MAX_HEALTH.id);
            let touches_max_absorption = touched_attrs
                .iter()
                .any(|a| a.id == pumpkin_data::attributes::Attributes::MAX_ABSORPTION.id);
            crate::entity::attributes::send_attribute_updates_for_living(self, touched_attrs);

            if touches_max_health {
                let max_health = self.get_max_health();
                if self.health.load() > max_health {
                    self.set_health(max_health);
                }
            }
            if touches_max_absorption {
                let max_absorption = self.get_max_absorption();
                if self.absorption.load() > max_absorption {
                    self.set_absorption(max_absorption);
                }
            }
        }

        self.send_effect_update(effect, added);
    }

    /// `added` marks a newly added effect, which the client blends in.
    fn send_effect_update(&self, effect: &Effect, added: bool) {
        let bedrock_event = if added {
            pumpkin_protocol::bedrock::client::CMobEffect::EVENT_ADD
        } else {
            pumpkin_protocol::bedrock::client::CMobEffect::EVENT_MODIFY
        };
        let (je_packet, be_packet) = crate::entity::effect::effect_update_packets(
            self.entity.entity_id,
            effect,
            added,
            bedrock_event,
        );
        let chunk_pos = self.entity.chunk_pos.load();
        let world = self.entity.world.load();
        if dynamic_registries::is_custom_mob_effect(effect.effect_type) {
            // Bedrock has no mod effects.
            world.broadcast_to_chunk(chunk_pos, &je_packet);
        } else {
            world.broadcast_to_chunk_editioned(chunk_pos, &je_packet, &be_packet);
        }
    }

    /// Vanilla `onEffectUpdated` reaches only the entity's own player
    /// (`ServerPlayer.onEffectUpdated`) and players riding it (`sendEffectToPassengers`).
    fn send_effect_to_self_and_passengers(&self, effect: &Effect) {
        let (je_packet, be_packet) = crate::entity::effect::effect_update_packets(
            self.entity.entity_id,
            effect,
            false,
            pumpkin_protocol::bedrock::client::CMobEffect::EVENT_MODIFY,
        );
        // Bedrock has no mod effects.
        let custom = dynamic_registries::is_custom_mob_effect(effect.effect_type);
        let send = |player: &crate::entity::player::Player| {
            if !(custom && matches!(*player.client, crate::net::ClientPlatform::Bedrock(_))) {
                player.try_enqueue_packet_editioned(&je_packet, &be_packet);
            }
        };
        if let Some(player) = self
            .entity
            .world
            .load()
            .get_player_by_id(self.entity.entity_id)
        {
            send(player.as_ref());
        }
        let passengers = self
            .entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for passenger in passengers {
            if let Some(player) = passenger.get_player() {
                send(player);
            }
        }
    }

    fn trigger_effects_changed(&self, source: Option<&dyn EntityBase>) {
        let world = self.entity.world.load();
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            player.trigger_effects_changed(source);
        }
    }

    fn sync_effect_particles(&self) {
        let effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_effects = !effects.is_empty();
        let ambient = effects
            .values()
            .filter(|effect| effect.show_particles)
            .all(|effect| effect.ambient);
        let particles = if crate::plugin::living_events::listens_to_effect_particles(self) {
            // The handlers run outside the effect lock.
            let active: Vec<Effect> = effects.values().cloned().collect();
            drop(effects);
            EffectParticles(
                active
                    .iter()
                    .filter_map(|effect| {
                        let particle = EffectParticle::from_effect(effect);
                        // A particle of its own (freezing, infested, ...) has no tint: the event
                        // decides only whether it shows.
                        crate::plugin::living_events::effect_particle(
                            self,
                            effect,
                            particle.color.unwrap_or(0),
                        )
                        .map(|color| EffectParticle {
                            color: particle.color.map(|_| color),
                            ..particle
                        })
                    })
                    .collect(),
            )
        } else {
            let particles = EffectParticles(
                effects
                    .values()
                    .filter(|effect| effect.show_particles)
                    .map(EffectParticle::from_effect)
                    .collect(),
            );
            drop(effects);
            particles
        };

        self.entity
            .set_synced_data(tracked_data::living_entity::EFFECT_PARTICLES, particles);
        if has_effects {
            self.entity
                .set_synced_data(tracked_data::living_entity::EFFECT_AMBIENCE_ID, ambient);
        }
    }

    pub fn remove_effect(&self, effect_type: &'static StatusEffect) -> bool {
        // Remove the effect
        let succeeded = {
            let mut active = self
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut hidden = self
                .hidden_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            hidden.remove(&effect_type);
            self.invalidate_pairing_effect(effect_type);
            active.remove(&effect_type).is_some()
        };

        // Broadcast effect removal
        self.entity
            .world
            .load()
            .send_remove_mob_effect(&self.entity, effect_type);

        // Remove attribute modifiers, if any
        if !effect_type.attribute_modifiers.is_empty() {
            let mut touched_attrs = Vec::new();

            for m in effect_type.attribute_modifiers {
                let id = m.id.to_string();

                // Clean local server state
                self.update_attribute(m.attribute, |inst| {
                    inst.remove_modifier(&id);
                });

                // Track unique attributes for the packet update
                if !touched_attrs
                    .iter()
                    .any(|a: &Attributes| a.id == m.attribute.id)
                {
                    touched_attrs.push(m.attribute.clone());
                }
            }

            // Sync the clean state to the client
            if !touched_attrs.is_empty() {
                crate::entity::attributes::send_attribute_updates_for_living(self, touched_attrs);
            }
        }

        // If absorption effect removed, clear current absorption amount and notify clients
        if effect_type == &StatusEffect::ABSORPTION {
            self.set_absorption(0.0);
        }

        // If health boost effect removed, clamp current health to new max and notify clients
        if effect_type == &StatusEffect::HEALTH_BOOST {
            let new_max = self.get_max_health();
            if self.health.load() > new_max {
                // Update local health and send both health and absorption metadata together
                self.set_health(new_max.max(0.0));
            }
        }

        // If invisible effect removed, disable invisibility
        if effect_type == &StatusEffect::INVISIBILITY {
            self.entity.set_invisible(false);
        }

        // If glowing effect removed, disable glowing
        if effect_type == &StatusEffect::GLOWING {
            self.entity.set_glowing_from_effect(false);
        }

        if succeeded {
            self.sync_effect_particles();
            self.trigger_effects_changed(None);
        }

        succeeded
    }

    pub fn has_effect(&self, effect: &'static StatusEffect) -> bool {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&effect)
    }

    pub fn get_effect(&self, effect: &'static StatusEffect) -> Option<Effect> {
        self.active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&effect)
            .cloned()
    }

    pub fn is_in_fall_damage_resetting(&self) -> (bool, &Block) {
        let block_pos = self.entity.block_pos.load();
        let block = self.entity.world.load().get_block(&block_pos);
        (
            block.has_tag(&tag::Block::MINECRAFT_FALL_DAMAGE_RESETTING),
            block,
        )
    }

    // Check if the entity is in water
    pub fn is_in_water(&self) -> bool {
        self.entity.touching_water.load(Ordering::Relaxed)
    }

    // Check if the entity is in powder snow
    pub fn is_in_powder_snow(&self) -> bool {
        self.entity.is_in_powder_snow.load(Ordering::Relaxed)
    }

    pub fn should_prevent_fall_damage(&self) -> bool {
        let (prevents, block) = self.is_in_fall_damage_resetting();

        if block == &Block::SCAFFOLDING && !self.entity.is_sneaking() {
            return false;
        }

        if block == &Block::WATER {
            return true;
        }

        if self.entity.entity_type == &EntityType::PLAYER {
            if block == &Block::END_GATEWAY || block == &Block::END_PORTAL {
                return true;
            }

            if block == &Block::NETHER_PORTAL {
                let world = self.entity.world.load();
                let level_info = world.level_info.load();

                return level_info.game_rules.players_nether_portal_default_delay == 0;
            }
        }

        prevents
    }

    pub fn should_prevent_fall_damage_in_area(&self) -> bool {
        let world = self.entity.world.load();
        let block_pos = self.entity.block_pos.load().down();
        let entity_pos = self.entity.pos.load();

        let min = BlockPos(Vector3::new(
            block_pos.0.x - 1,
            block_pos.0.y,
            block_pos.0.z - 1,
        ));
        let max = BlockPos(Vector3::new(
            block_pos.0.x + 1,
            block_pos.0.y,
            block_pos.0.z + 1,
        ));
        let pos_iter = BlockPos::iterate(min, max);

        // FIXME: it seems the java server checks all blocks around with a raycast and check if miss or hit,
        // then added to a collision checker to handle in the tick handler
        for pos in pos_iter {
            let block = world.get_block(&pos);

            if Self::PREVENT_AREA_FALL_DAMAGE_BLOCKS.contains(&block) {
                let block_center = Vector3::new(
                    f64::from(pos.0.x) + 0.5,
                    f64::from(pos.0.y) + 0.5,
                    f64::from(pos.0.z) + 0.5,
                );
                let distance = entity_pos.squared_distance_to_vec(&block_center);

                // Fetch safe fall distance from attribute
                let safe_distance = self.get_attribute_value(&Attributes::SAFE_FALL_DISTANCE);
                return distance.sqrt() <= safe_distance * safe_distance;
            }
        }

        false
    }

    pub fn is_immune_to_fall_damage(&self) -> bool {
        self.entity
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_FALL_DAMAGE_IMMUNE)
    }

    pub(crate) fn get_effective_gravity(&self, caller: &dyn EntityBase) -> f64 {
        let final_gravity = if self.entity.has_no_gravity() {
            0.0
        } else {
            caller.get_gravity()
        };

        if self.entity.velocity.load().y <= 0.0 && self.has_effect(&StatusEffect::SLOW_FALLING) {
            final_gravity.min(0.01)
        } else {
            final_gravity
        }
    }

    fn tick_movement(&self, caller: &dyn EntityBase) {
        if let Some(mob) = caller.get_mob() {
            mob.before_mob_ai_step();
            if self.entity.is_removed() {
                return;
            }
            if mob.as_raider().is_some()
                || (mob.is_monster_class() && mob.get_light_level_dependent_magic_value() > 0.5)
            {
                self.no_action_time.fetch_add(2, Relaxed);
            }
        }
        let client_controlled = caller.get_mob().is_some()
            && caller
                .get_controlling_passenger()
                .is_some_and(|rider| rider.get_player().is_some());
        if self.jumping_cooldown.load(Relaxed) != 0 {
            self.jumping_cooldown.fetch_sub(1, Relaxed);
        }

        let should_swim_in_fluids = caller.get_player().is_none_or(|player| !player.is_flying());

        self.entity.check_zero_velo();

        let mut movement_input = self.movement_input.load();

        movement_input.x *= 0.98;

        movement_input.z *= 0.98;

        self.movement_input.store(movement_input);

        if caller.is_immobile() {
            self.jumping.store(false, Relaxed);
            let input = self.movement_input.load();
            self.movement_input.store(Vector3::new(0.0, input.y, 0.0));
        } else if let Some(mob) = caller.get_mob()
            && !mob.get_mob_entity().is_no_ai()
            && !client_controlled
        {
            // Prepare old motion before controllers produce this tick's inputs.
            mob.get_mob_entity().server_ai_step(mob, caller);
        }

        if self.jumping.load(SeqCst) && should_swim_in_fluids {
            let on_ground = self.entity.on_ground.load(SeqCst);
            let threshold = if on_ground {
                self.get_swim_height()
            } else {
                0.0
            };
            let in_lava = self.entity.lava_height.load() > threshold;
            let in_water = self.entity.water_height.load() > threshold;
            if in_water || in_lava {
                let mut velo = self.entity.velocity.load();

                // NeoForge `jumpInFluid`: the swim speed scales the upward push in water only. The
                // bee overrides it with its own 0.01 push, which the swim speed does not scale.
                let swim_speed = if in_lava || self.entity.entity_type == &EntityType::BEE {
                    1.0
                } else {
                    self.get_attribute_value(&Attributes::NEOFORGE_SWIM_SPEED)
                };
                if let Some(mob) = caller.get_mob() {
                    let before = velo.y;
                    mob.jump_in_liquid(&mut velo, in_lava && !in_water);
                    velo.y = (velo.y - before).mul_add(swim_speed, before);
                } else {
                    velo.y += 0.04 * swim_speed;
                }

                self.entity.velocity.store(velo);
            } else if on_ground && self.jumping_cooldown.load(SeqCst) == 0 {
                self.jump(caller);

                self.jumping_cooldown.store(10, SeqCst);
            }
        } else {
            self.jumping_cooldown.store(0, SeqCst);
        }

        if self.has_effect(&StatusEffect::SLOW_FALLING)
            || self.has_effect(&StatusEffect::LEVITATION)
        {
            self.entity.fall_distance.store(0.0);
        }

        // Vanilla Mob.isEffectiveAi / Mannequin.isEffectiveAi: non-effective AI entities don't travel.
        let effective_ai = caller.is_effective_ai() && !client_controlled;

        if client_controlled {
            self.entity.velocity.store(Vector3::default());
        } else if effective_ai && !caller.get_mob().is_some_and(|mob| mob.travel(caller)) {
            // A mob with its own travel, e.g. the allay, replaces the default one
            self.travel(caller);
        }

        let suffocating = self.entity.apply_effects_from_blocks(caller);

        if suffocating && self.entity.pose.load() != EntityPose::Sleeping {
            caller.damage(caller, 1.0, DamageType::IN_WALL);
        }

        self.push_entities(caller);

        if caller.is_sensitive_to_water() && self.entity.is_in_water_or_rain() {
            caller.damage(caller, 1.0, DamageType::DROWN);
        }

        if let Some(ageable) = caller.get_mob().and_then(|mob| mob.as_ageable())
            && self.is_alive()
        {
            ageable.ageable_ai_step();
        }

        if let Some(mob) = caller.get_mob() {
            mob.mob_ai_step();
            crate::entity::mob::pick_up_nearby_items(mob);
            if mob.ticks_body_rotation() {
                mob.tick_body_rotation(mob);
            }
        }
    }

    pub(crate) fn push_entities(&self, dyn_self: &dyn EntityBase) {
        if dyn_self.get_mob().is_some_and(|mob| !mob.pushes_entities()) {
            return;
        }

        let world = self.entity.world.load();
        let entity_bb = self.entity.bounding_box.load();
        let mut own_team: Option<Option<crate::world::scoreboard::Team>> = None;

        let pushable: Vec<Arc<dyn EntityBase>> = world
            .get_all_at_box(&entity_bb)
            .into_iter()
            .filter(|entity| {
                let entity_ref = entity.get_entity();
                if entity_ref.entity_id == self.entity.entity_id
                    || entity.is_spectator()
                    || !entity.is_pushable()
                {
                    return false;
                }
                let own = own_team.get_or_insert_with(|| dyn_self.get_team());
                is_allowed_by_team_rules(own.as_ref(), entity.get_team().as_ref())
            })
            .collect();

        if pushable.is_empty() {
            return;
        }

        // Entity cramming check
        let max_cramming = match world.get_game_rule(&GameRule::MaxEntityCramming) {
            GameRuleValue::Int(value) => value,
            GameRuleValue::Bool(_) => 0,
        };
        if max_cramming > 0
            && pushable.len() as i64 > max_cramming - 1
            && rand::random::<u32>().is_multiple_of(4)
        {
            let count = pushable
                .iter()
                .filter(|entity| !entity.is_passenger())
                .count();
            if count as i64 > max_cramming - 1 {
                dyn_self.damage(dyn_self, 6.0, DamageType::CRAMMING);
            }
        }

        for entity in pushable {
            let mob = dyn_self.get_mob();
            if let Some(mob) = mob {
                mob.do_push(&entity);
            }
            if mob.is_none_or(|mob| mob.can_push_entity(entity.as_ref())) {
                entity.push(dyn_self);
            }
        }
    }

    /// Vanilla `LivingEntity.travel`, without gliding yet. Returns the horizontal friction.
    fn travel(&self, caller: &dyn EntityBase) -> f64 {
        let should_swim_in_fluids = caller.get_player().is_none_or(|player| !player.is_flying());
        let touching_water = self.entity.touching_water.load(SeqCst);
        let can_stand_on_fluid = || {
            caller.get_mob().is_some_and(|mob| {
                let world = self.entity.world.load();
                mob.can_stand_on_fluid(world.get_fluid(&self.entity.block_pos.load()))
            })
        };
        if self.entity.is_in_liquid() && should_swim_in_fluids && !can_stand_on_fluid() {
            self.travel_in_fluid(caller, touching_water)
        } else {
            self.travel_in_air(caller)
        }
    }

    pub(crate) fn compute_modified_friction(friction: f32, modifier: f32) -> f64 {
        f64::from((1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0))
    }

    /// Vanilla `LivingEntity.getAirDrag`.
    pub(crate) fn get_air_drag(&self, caller: &dyn EntityBase) -> f64 {
        Self::compute_modified_friction(
            if caller.is_flutterer() { 0.91 } else { 0.98 },
            self.get_attribute_value(&Attributes::AIR_DRAG_MODIFIER) as f32,
        )
    }

    /// `getFrictionInfluencedSpeed`.
    pub(crate) fn friction_influenced_speed(speed: f64, block_friction: f64) -> f64 {
        if block_friction > Self::FRICTION_SPEED_THRESHOLD {
            speed * 0.216_000_02 / block_friction.powi(3)
        } else {
            speed
        }
    }

    fn get_block_friction(&self) -> f64 {
        if self.entity.on_ground.load(Relaxed) {
            Self::compute_modified_friction(
                self.entity
                    .world
                    .load()
                    .get_block(&self.entity.get_block_pos_below_that_affects_my_movement())
                    .slipperiness,
                self.get_attribute_value(&Attributes::FRICTION_MODIFIER) as f32,
            )
        } else {
            1.0
        }
    }

    fn travel_in_air(&self, caller: &dyn EntityBase) -> f64 {
        // applyMovementInput

        let effective_speed = if caller.get_mob().is_some() {
            f64::from(self.get_speed())
        } else {
            self.get_attribute_value(&Attributes::MOVEMENT_SPEED)
        };

        let air_drag_modifier = self.get_attribute_value(&Attributes::AIR_DRAG_MODIFIER) as f32;
        let air_drag = Self::compute_modified_friction(0.91, air_drag_modifier);
        let block_friction = self.get_block_friction();
        let speed = if self.entity.on_ground.load(Relaxed) {
            Self::friction_influenced_speed(effective_speed, block_friction)
        } else {
            caller.get_player().map_or(
                Self::DEFAULT_OFF_GROUND_SPEED,
                super::player::Player::get_off_ground_speed,
            )
        };
        let friction = block_friction * air_drag;

        self.entity
            .update_velocity_from_input(self.movement_input.load(), speed);

        self.apply_climbing_speed(caller);

        self.make_move(caller);

        let mut velo = self.entity.velocity.load();

        let can_powder_snow_climb = self.entity.was_in_powder_snow.load(Relaxed)
            && crate::block::blocks::powder_snow::can_entity_walk_on_powder_snow(caller);

        if (self.entity.horizontal_collision.load(SeqCst) || self.jumping.load(SeqCst))
            && (caller.on_climbable() || can_powder_snow_climb)
        {
            velo.y = 0.2;
        }

        let levitation = self.get_effect(&StatusEffect::LEVITATION);

        if let Some(lev) = levitation {
            velo.y += 0.05f64.mul_add(f64::from(lev.amplifier + 1), -velo.y) * 0.2;
        } else {
            velo.y -= self.get_effective_gravity(caller);

            // TODO: If world is not loaded: replace effective gravity with:

            // if below world's bottom y then -0.1, else 0.0
        }

        if !self.discard_friction.load(Relaxed) {
            velo.x *= friction;
            velo.z *= friction;
            velo.y *= caller.get_y_velocity_drag().unwrap_or_else(|| {
                if caller.is_flutterer() {
                    air_drag
                } else {
                    Self::compute_modified_friction(0.98, air_drag_modifier)
                }
            });
        }

        self.entity.velocity.store(velo);
        friction
    }

    pub(crate) fn travel_flying(&self, caller: &dyn EntityBase) {
        self.travel_flying_with_speed(caller, self.get_speed());
    }

    /// Flies with `air_speed` out of fluids, slowing down in water and lava.
    pub(crate) fn travel_flying_with_speed(&self, caller: &dyn EntityBase, air_speed: f32) {
        let (speed, drag) = if self.entity.is_in_water() {
            (f64::from(0.02f32), f64::from(0.8f32))
        } else if self.entity.touching_lava.load(Relaxed) {
            (f64::from(0.02f32), 0.5)
        } else {
            (f64::from(air_speed), f64::from(0.91f32))
        };
        self.entity
            .update_velocity_from_input(self.movement_input.load(), speed);
        self.make_move(caller);
        self.entity
            .velocity
            .store(self.entity.velocity.load() * drag);
    }

    /// Vanilla `LivingEntity.travelInWater`. Returns the horizontal friction.
    pub(crate) fn travel_in_water(
        &self,
        caller: &dyn EntityBase,
        gravity: f64,
        falling: bool,
    ) -> f64 {
        let old_y = self.entity.pos.load().y;
        let movement_input = self.movement_input.load();
        let effective_speed = if caller.get_mob().is_some() {
            f64::from(self.get_speed())
        } else {
            self.get_attribute_value(&Attributes::MOVEMENT_SPEED)
        };
        let mut friction = if self.entity.sprinting.load(Relaxed) {
            0.9
        } else {
            f64::from(self.water_movement_speed_multiplier)
        };

        let mut speed = 0.02;

        // Apply water movement efficiency attribute
        let mut water_movement_efficiency =
            self.get_attribute_value(&Attributes::WATER_MOVEMENT_EFFICIENCY);

        if water_movement_efficiency > 0.0 {
            if !self.entity.on_ground.load(SeqCst) {
                water_movement_efficiency *= 0.5;
            }

            friction += (0.546_000_06 - friction) * water_movement_efficiency;
            speed += (effective_speed - speed) * water_movement_efficiency;
        }

        if self.has_effect(&StatusEffect::DOLPHINS_GRACE) {
            friction = 0.96;
        }

        // NeoForge `LivingEntity.travelInWater`.
        speed *= self.get_attribute_value(&Attributes::NEOFORGE_SWIM_SPEED);

        self.entity
            .update_velocity_from_input(movement_input, speed);

        self.make_move(caller);

        let mut velo = self.entity.velocity.load();
        if self.entity.horizontal_collision.load(SeqCst) && caller.on_climbable() {
            velo.y = 0.2;
        }

        velo = velo.multiply(friction, 0.8, friction);

        self.apply_fluid_moving_speed(&mut velo.y, gravity, falling);
        self.entity.velocity.store(velo);
        self.jump_out_of_fluid(caller, old_y);
        friction
    }

    fn travel_in_fluid(&self, caller: &dyn EntityBase, water: bool) -> f64 {
        let movement_input = self.movement_input.load();

        let falling = self.entity.velocity.load().y <= 0.0;
        let gravity = self.get_effective_gravity(caller);

        if water {
            // Only players read the friction, and they are never mobs.
            if let Some(mob) = caller.get_mob() {
                mob.travel_in_water(caller, gravity, falling);
                mob.mob_travel_in_fluid(caller);
                return 1.0;
            }
            return self.travel_in_water(caller, gravity, falling);
        }

        let old_y = self.entity.pos.load().y;
        self.entity.update_velocity_from_input(movement_input, 0.02);

        self.make_move(caller);

        let mut velo = self.entity.velocity.load();

        if self.entity.lava_height.load() <= self.get_swim_height() {
            velo.x *= 0.5;
            velo.z *= 0.5;
            velo.y *= 0.8;

            self.apply_fluid_moving_speed(&mut velo.y, gravity, falling);
        } else {
            velo = velo * 0.5;
        }

        if gravity != 0.0 {
            velo.y -= gravity / 4.0; // Negative gravity = buoyancy
        }

        self.entity.velocity.store(velo);
        self.jump_out_of_fluid(caller, old_y);
        if let Some(mob) = caller.get_mob() {
            mob.mob_travel_in_fluid(caller);
        }
        0.5
    }

    fn jump_out_of_fluid(&self, caller: &dyn EntityBase, old_y: f64) {
        if !self.jumping.load(SeqCst)
            && !self.entity.is_swimming()
            && caller.get_controlling_passenger().is_none()
        {
            return;
        }
        let mut velo = self.entity.velocity.load();
        if !self.entity.horizontal_collision.load(SeqCst) {
            return;
        }
        let lift = velo.y + f64::from(0.6f32) - self.entity.pos.load().y + old_y;
        let bounding_box = self
            .entity
            .bounding_box
            .load()
            .shift(Vector3::new(velo.x, lift, velo.z));
        let world = self.entity.world.load();
        if world.is_space_empty(bounding_box) && !world.contains_any_liquid(bounding_box) {
            velo.y = f64::from(0.3f32);
            self.entity.velocity.store(velo);
        }
    }

    fn apply_fluid_moving_speed(&self, dy: &mut f64, gravity: f64, falling: bool) {
        if gravity != 0.0 && !self.entity.sprinting.load(Relaxed) {
            if falling && (*dy - 0.005).abs() >= 0.003 && (*dy - gravity / 16.0).abs() < 0.003 {
                *dy = -0.003;
            } else {
                *dy -= gravity / 16.0;
            }
        }
    }

    pub(crate) fn make_move(&self, caller: &dyn EntityBase) {
        if self.entity.entity_type == &EntityType::PLAYER {
            // The client owns the position, only the landing of `move` applies
            let mut velo = self.entity.velocity.load();
            if self.entity.on_ground.load(Relaxed) && velo.y < 0.0 {
                velo.y = 0.0;
            }
            // Vanilla `restituteMovementAfterCollisions`: a wall stops or bounces that axis
            let moved = if velo.horizontal_length_squared() > 0.0 {
                self.entity.collide(velo, caller).movement
            } else {
                velo
            };
            let x_hit = (velo.x - moved.x).abs() >= 1.0e-5;
            let z_hit = (velo.z - moved.z).abs() >= 1.0e-5;
            if x_hit || z_hit {
                let bounce = if caller.is_suppressing_bounce() {
                    0.0
                } else {
                    -super::bouncy::entity_bounciness(caller)
                };
                if x_hit {
                    velo.x *= bounce;
                }
                if z_hit {
                    velo.z *= bounce;
                }
            }
            self.entity.velocity.store(velo);
        } else {
            self.entity.move_entity(caller, self.entity.velocity.load());
        }

        self.check_climbing(caller);
    }

    /// Vanilla `LivingEntity.onClimbable` for the block at the feet. Read-only, since other
    /// entities query it from their own tick (`is_pushable`).
    pub fn on_climbable(&self) -> bool {
        let pos = self.entity.block_pos.load();
        let world = self.entity.world.load();
        let (block, state_id) = world.get_block_and_state_id(&pos);

        if self.entity.fall_flying.load(Relaxed)
            && block.has_tag(&tag::Block::MINECRAFT_CAN_GLIDE_THROUGH)
        {
            return false;
        }

        if block.has_tag(&tag::Block::MINECRAFT_CLIMBABLE) {
            return true;
        }

        if block.has_built_in_tag(&tag::Block::MINECRAFT_TRAPDOORS) {
            let trapdoor = OakTrapdoorLikeProperties::from_state_id(state_id);
            if trapdoor.open {
                let below = pos.down();
                let (below_block, below_id) = world.get_block_and_state_id(&below);
                if below_block == &Block::LADDER {
                    let ladder = LadderLikeProperties::from_state_id(below_id);
                    if ladder.facing == trapdoor.facing {
                        return true;
                    }
                }
            }
        }

        false
    }

    /// Vanilla `LivingEntity.isPushable` for the caller's own `onClimbable`, without the
    /// unloaded-chunk short circuit: Pumpkin only ticks entities in ticking chunks.
    pub fn can_be_pushed(&self, on_climbable: bool) -> bool {
        self.health.load() > 0.0 && !self.dead.load(Relaxed) && !on_climbable
    }

    /// Stores the climb state of the end position, only from this entity's own tick.
    fn check_climbing(&self, caller: &dyn EntityBase) {
        let climbing = caller.on_climbable();
        self.climbing.store(climbing, Relaxed);
        if climbing {
            self.climbing_pos.store(Some(self.entity.block_pos.load()));
        } else if self.entity.on_ground.load(SeqCst) {
            self.climbing_pos.store(None);
        }
    }

    fn apply_climbing_speed(&self, caller: &dyn EntityBase) {
        if caller.on_climbable() {
            self.entity.fall_distance.store(0.0);

            let mut velo = self.entity.velocity.load();

            let pos = 0.15;

            let neg = -0.15;

            if velo.x < neg {
                velo.x = neg;
            } else if velo.x > pos {
                velo.x = pos;
            }

            if velo.z < neg {
                velo.z = neg;
            } else if velo.z > pos {
                velo.z = pos;
            }

            velo.y = velo.y.max(neg);

            // TODO
            // if velo.y < 0.0
            //     && self.entity.entity_type == &EntityType::PLAYER
            //     && self.entity.sneaking.load(Relaxed)
            // {
            //     let block = self
            //         .entity
            //         .world
            //         .read()
            //         .await
            //         .get_block(&self.entity.block_pos.load())
            //         .await;

            //     if let Some(props) = block.properties(block.default_state.id) {
            //         if props.name() == "ScaffoldingLikeProperties" {
            //             velo.y = 0.0;
            //         }
            //     }
            // }

            self.entity.velocity.store(velo);
        }
    }

    pub fn get_swim_height(&self) -> f64 {
        let eye_height = self.entity.get_eye_height();

        if self.entity.entity_type == &EntityType::BREEZE {
            eye_height
        } else if self.entity.entity_type == &EntityType::SULFUR_CUBE {
            f64::from(self.entity.height()) * 0.2
        } else if eye_height < 0.4 {
            0.0
        } else {
            0.4
        }
    }

    pub(super) fn jump(&self, caller: &dyn EntityBase) {
        let mob = caller.get_mob();
        if let Some(cube) = mob.and_then(crate::entity::mob::Mob::as_cube_mob) {
            crate::entity::mob::cube_mob::jump_from_ground(cube);
            return;
        }
        self.jump_from_ground(mob.map_or(1.0, crate::entity::mob::Mob::jump_power_multiplier));
        if let Some(mob) = mob {
            mob.on_jump_from_ground();
        }
    }

    pub(crate) fn jump_from_ground(&self, multiplier: f32) {
        let jump = self.get_jump_velocity(f64::from(multiplier));

        if jump <= 1.0e-5 {
            return;
        }

        let mut velo = self.entity.velocity.load();

        velo.y = jump.max(velo.y);

        if self.entity.sprinting.load(Relaxed) {
            let yaw = f64::from(self.entity.yaw.load()).to_radians();

            velo.x -= yaw.sin() * 0.2;
            velo.z += yaw.cos() * 0.2;
        }

        self.entity.velocity.store(velo);

        self.entity.velocity_dirty.store(true, SeqCst);
        crate::plugin::living_events::jump(&self.entity);
    }

    /// Vanilla `LivingEntity.getJumpPower`.
    pub(crate) fn get_jump_velocity(&self, mut strength: f64) -> f64 {
        strength *= self.get_attribute_value(&Attributes::JUMP_STRENGTH);
        strength *= f64::from(self.entity.get_jump_velocity_multiplier());
        strength + f64::from(self.get_jump_boost_power())
    }

    #[must_use]
    pub fn get_jump_boost_power(&self) -> f32 {
        self.get_effect(&StatusEffect::JUMP_BOOST)
            .map_or(0.0, |effect| 0.1 * (f32::from(effect.amplifier) + 1.0))
    }

    pub fn fall(&self, caller: &dyn EntityBase, height_difference: f64, ground: bool) {
        if caller
            .get_mob()
            .is_some_and(|mob| !mob.should_check_fall_damage())
        {
            return;
        }
        if !ground && height_difference >= 0.0 {
            return;
        }
        let reset = self.should_prevent_fall_damage();
        let prevent_fall_damage = reset || self.should_prevent_fall_damage_in_area();
        // Vanilla `Entity.checkFallDamage` counts the landing move too.
        if height_difference < 0.0 {
            if !prevent_fall_damage {
                let distance = self.entity.fall_distance.load();
                self.entity
                    .fall_distance
                    .store(distance - f64::from(height_difference as f32));
            } else if !ground {
                self.entity.fall_distance.store(0.0);
            }
        }
        if ground {
            let fall_distance = self.entity.fall_distance.swap(0.0);
            if fall_distance > 0.0 {
                self.on_changed_block(caller, self.entity.block_pos.load());
                if let Some(player) = caller.get_player() {
                    let current_y = self.entity.pos.load().y;
                    player.trigger_advancement(
                        crate::entity::player::advancement::trigger::AdvancementTrigger::FallFromHeight {
                            distance_y: fall_distance,
                            from_y: current_y + fall_distance,
                            to_y: current_y,
                        },
                    );
                }
            }
            // Vanilla `fallOn` runs for creative players and fall immune mobs too (farmland,
            // turtle eggs); `cause_fall_damage` filters the damage itself
            if !prevent_fall_damage && fall_distance > 0.0 {
                self.entity.land_on_block(caller, fall_distance);
            } else if !reset
                && prevent_fall_damage
                && (fall_distance > 0.0 || height_difference < 0.0)
            {
                // Nearby climbable blocks suppress damage even on a solid landing.
                let world = self.entity.world.load_full();
                let state = world.get_block_state(&self.entity.get_on_pos_legacy());
                self.entity.emit_hit_ground(caller, &world, state);
            }
        }
    }

    /// Applies fall damage through the mob's override when it has one.
    pub fn handle_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
    ) -> bool {
        self.handle_fall_damage_from(caller, fall_distance, damage_modifier, DamageType::FALL)
    }

    /// `handle_fall_damage` with a damage source other than `fall`, such as `stalagmite`.
    pub fn handle_fall_damage_from(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        caller.get_mob().map_or_else(
            || self.cause_fall_damage(caller, fall_distance, damage_modifier, damage_type),
            |mob| {
                crate::entity::mob::Mob::cause_fall_damage(
                    mob,
                    caller,
                    fall_distance,
                    damage_modifier,
                    damage_type,
                )
            },
        )
    }

    pub fn cause_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        let may_fly = caller
            .get_player()
            .is_some_and(crate::entity::player::Player::may_fly);
        if may_fly {
            crate::plugin::player_events::flyable_fall(caller, fall_distance, damage_modifier);
            return false;
        }
        if self.is_immune_to_fall_damage() {
            return false;
        }

        // Vanilla parity: the fall_damage gamerule only affects players.
        if caller.get_player().is_some()
            && !self
                .entity
                .world
                .load()
                .level_info
                .load()
                .game_rules
                .fall_damage
        {
            return false;
        }

        if fall_distance >= 2.0
            && let Some(player) = caller.get_player()
        {
            player.increment_stat(
                StatisticCategory::Custom,
                CustomStatistic::FallOneCm as i32,
                (fall_distance * 100.0).round() as i32,
            );
        }

        let effective_fall_distance =
            self.current_impulse_impact_pos
                .load()
                .map_or(fall_distance, |impact_pos| {
                    let effective = fall_distance.min(impact_pos.y - self.entity.pos.load().y);
                    if effective <= 0.0 {
                        self.reset_current_impulse_context();
                    } else {
                        self.try_reset_current_impulse_context();
                    }
                    effective
                });

        // NeoForge `CommonHooks.onLivingFall`, on the fall distance after the impulse context.
        let Some((effective_fall_distance, damage_modifier)) =
            crate::plugin::living_events::fall(self, effective_fall_distance, damage_modifier)
        else {
            return false;
        };

        self.entity.propagate_fall_to_passengers(
            effective_fall_distance,
            damage_modifier,
            damage_type,
        );
        let damage = self.calculate_fall_damage(caller, effective_fall_distance, damage_modifier);
        if damage <= 0 {
            return false;
        }
        self.reset_current_impulse_context();
        caller.play_entity_sound(Self::get_fall_damage_sound(caller, damage), 1.0, 1.0);
        self.play_block_fall_sound(caller);
        self.damage(caller, damage as f32, damage_type);
        true
    }

    fn calculate_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
    ) -> i32 {
        caller.get_mob().map_or_else(
            || self.base_fall_damage(fall_distance, damage_modifier),
            |mob| mob.calculate_fall_damage(fall_distance, damage_modifier),
        )
    }

    pub fn base_fall_damage(&self, fall_distance: f64, damage_modifier: f32) -> i32 {
        if self.is_immune_to_fall_damage() {
            return 0;
        }
        let fall_power =
            fall_distance + 1.0E-6 - self.get_attribute_value(&Attributes::SAFE_FALL_DISTANCE);
        (fall_power
            * f64::from(damage_modifier)
            * self.get_attribute_value(&Attributes::FALL_DAMAGE_MULTIPLIER))
        .floor() as i32
    }

    /// Vanilla `getFallDamageSound`.
    pub(crate) fn get_fall_damage_sound(caller: &dyn EntityBase, damage: i32) -> Sound {
        let (small, big) = caller.get_fall_sounds();
        if damage > 4 { big } else { small }
    }

    /// Vanilla `playBlockFallSound`: the fall sound of the block landed on.
    pub fn play_block_fall_sound(&self, caller: &dyn EntityBase) {
        if self.entity.is_silent() {
            return;
        }
        let pos = self.entity.pos.load();
        let block_pos = BlockPos::new(
            pos.x.floor() as i32,
            (pos.y - 0.2).floor() as i32,
            pos.z.floor() as i32,
        );
        let state = self.entity.world.load().get_block_state(&block_pos);
        if !state.is_air() {
            let sound_type = state.get_sound_type();
            if let Some(fall_sound) = sound_type.fall_sound {
                caller.play_entity_sound(
                    fall_sound,
                    sound_type.volume * 0.5,
                    sound_type.pitch * 0.75,
                );
            }
        }
    }

    #[allow(clippy::redundant_closure_for_method_calls)]
    /// Builds the chat death message for this entity: picks the
    /// `death.attack.<id>` (or the `.player` variant when a killer entity is
    /// known, or the kill-credit name when the killer is offline/removed)
    /// translation and fills in the victim and killer display names.
    pub fn get_death_message(
        dyn_self: &dyn EntityBase,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> TextComponent {
        let kill_credit = dyn_self.get_living_entity().and_then(Self::get_kill_credit);
        let kill_credit_name = kill_credit.as_ref().map(|c| c.get_display_name());

        if let Some(living) = dyn_self.get_living_entity() {
            let tracker = living
                .combat_tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return tracker.get_death_message(dyn_self.get_display_name(), kill_credit_name);
        }

        if let Some(cause) = cause
            && source.is_some()
        {
            TextComponent::translate_cross(
                format!("death.attack.{}", damage_type.message_id),
                format!("death.attack.{}", damage_type.message_id),
                [dyn_self.get_display_name(), cause.get_display_name()],
            )
        } else if let Some(killer) = cause
            .or(source)
            .map(|c| c.get_display_name())
            .or(kill_credit_name)
        {
            TextComponent::translate_cross(
                format!("death.attack.{}.player", damage_type.message_id),
                format!("death.attack.{}.player", damage_type.message_id),
                [dyn_self.get_display_name(), killer],
            )
        } else {
            TextComponent::translate_cross(
                format!("death.attack.{}", damage_type.message_id),
                format!("death.attack.{}", damage_type.message_id),
                [dyn_self.get_display_name()],
            )
        }
    }

    /// Marks the entity as dead exactly once and runs the server-side death
    /// flow: stop movement input, attribute the kill, drop loot, broadcast the
    /// `Death` (3) entity event, and hand out XP. Safe to call on every lethal
    /// damage event; only the first call has an effect.
    pub fn on_death(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) {
        self.on_death_with_sound(damage_type, source, cause, true);
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn on_death_with_sound(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        play_death_sound: bool,
    ) {
        let world = self.entity.world.load();
        let Some(dyn_self) = world.get_entity_by_id(self.entity.entity_id) else {
            return;
        };
        if self
            .dead
            .compare_exchange(false, true, Relaxed, Relaxed)
            .is_ok()
        {
            let emit_die = || {
                world.emit_game_event_with_context(
                    pumpkin_data::game_event::GameEvent::EntityDie.name(),
                    self.entity.pos.load(),
                    &crate::world::game_event::GameEventContext::of_entity(Some(dyn_self.as_ref())),
                );
            };
            let is_player = dyn_self.get_player().is_some();
            // `LivingEntity.dropAllDeathLoot` captures the drops of a death for
            // `LivingDropsEvent`. A player fires it in `Player::handle_killed`, with its inventory.
            let holds_drops = !is_player && crate::plugin::living_events::listens_to_drops(self);
            let mut held_drops = Vec::new();
            if let Some(mob) = dyn_self.get_mob() {
                hold_drops(holds_drops, &mut held_drops, || {
                    mob.on_die(cause.or(source));
                });
            }
            self.movement_input.store(Vector3::default());
            self.jumping.store(false, Relaxed);

            // Like vanilla, stats go to the kill credit, loot and XP to the killing blow.
            let kill_credit = self.get_kill_credit();
            let killer = cause.or(source);

            self.update_death_stats(&*dyn_self, kill_credit.as_deref(), damage_type, source);

            if play_death_sound {
                self.make_voice_sound(&*dyn_self, self.death_sound(&*dyn_self));
            }
            let perished = killer
                .and_then(EntityBase::get_mob)
                .is_none_or(|mob| mob.killed_entity(&*dyn_self));
            // `LivingEntity.die`: the event follows `killedEntity` and precedes the loot.
            if perished && !is_player {
                emit_die();
            }
            let looting_level;
            let tool = if let Some(cause_ent) = cause {
                if let Some(player) = cause_ent
                    .cast_any()
                    .downcast_ref::<crate::entity::player::Player>()
                {
                    let hand_stack = player
                        .inventory()
                        .get_stack_in_hand(pumpkin_util::Hand::Right);
                    looting_level = hand_stack
                        .get_enchantment_level(&Enchantment::LOOTING)
                        .max(0) as u32;
                    (!hand_stack.is_empty()).then(|| hand_stack.clone())
                } else {
                    looting_level = 0;
                    None
                }
            } else {
                looting_level = 0;
                None
            };

            let is_raining = world.is_raining();
            let is_thundering = world.is_thundering();

            let has_player_kill = self.last_hurt_by_player_memory_time.load(Relaxed) > 0;
            let last_damage_player = has_player_kill
                .then(|| self.get_last_hurt_by_player())
                .flatten();

            // `LivingEntity.dropFromLootTable`: a player kill sets the player and its luck.
            let params = LootContextParameters {
                luck: last_damage_player.as_deref().map_or(0.0, player_luck),
                last_damage_player: last_damage_player
                    .as_deref()
                    .map(|player| player as &dyn EntityBase),
                damage_source: Some(crate::world::loot::LootDamageSource {
                    damage_type,
                    attacker: killer,
                    direct: source,
                }),
                world: Some(&world),
                this_entity: Some(dyn_self.as_ref()),
                killer_entity: killer,
                direct_killer_entity: source,
                position: Some(self.entity.pos.load()),
                world_time: world.get_time_of_day() as u64,
                damage_type: Some(damage_type),
                tool,
                is_raining: Some(is_raining),
                is_thundering: Some(is_thundering),
                is_on_fire: Some(dyn_self.is_on_fire()),
                direct_attacker_weapon: source.and_then(|direct| {
                    direct
                        .get_living_entity()
                        .map(|living| living.held_item(direct))
                }),
                ..Default::default()
            };

            if perished && let Some(mob) = dyn_self.get_mob() {
                hold_drops(holds_drops, &mut held_drops, || mob.pre_drop_death_loot());
            }

            // `ServerPlayer.die` skips `dropAllDeathLoot` for a spectator.
            let is_spectator = is_player && dyn_self.is_spectator();
            let should_drop_loot = perished && !is_spectator && dyn_self.should_drop_loot();
            if should_drop_loot {
                hold_drops(holds_drops, &mut held_drops, || {
                    self.drop_loot(&*dyn_self, &params);
                    if let Some(mob) = dyn_self.get_mob() {
                        mob.drop_custom_death_loot();
                    }
                });
            }

            // `LivingEntity.dropExperience`, where a player is an `isAlwaysExperienceDropper`.
            let gives_experience = || {
                perished
                    && !is_spectator
                    && (is_player
                        || has_player_kill
                            && world.level_info.load().game_rules.mob_drops
                            && dyn_self.should_drop_experience())
            };
            let reward = || {
                if gives_experience() {
                    dyn_self.get_experience_reward(killer)
                } else {
                    0
                }
            };
            let award_experience = |amount: u32| {
                // Takes the experience before the orbs appear. Under a `FireDeferral` the death event
                // reaches a sculk catalyst only later, and it must find none then.
                if !self.consume_experience() {
                    return;
                }
                let amount = crate::plugin::living_events::experience_drop(
                    self,
                    || crate::plugin::living_events::attacking_player(self, killer),
                    amount,
                );
                if amount > 0 {
                    ExperienceOrbEntity::spawn(&world, self.entity.pos.load(), amount);
                }
            };
            // A player drops after `PlayerDeathEvent`, see `broadcast_death_message`.
            if !is_player && gives_experience() {
                award_experience(dyn_self.get_experience_reward(killer));
            }

            // Players drop every inventory slot in `Player::handle_killed`.
            if should_drop_loot && dyn_self.get_player().is_none() {
                // Vanilla `processEquipmentDropChance` asks `getEntityLootEnchantmentLevel` for
                // the level of each equipment drop effect of the attacker.
                let equipment_looting = if looting_level > 0 {
                    crate::plugin::item_events::entity_loot_enchantment_level(
                        &params,
                        &Enchantment::LOOTING,
                        looting_level.cast_signed(),
                    )
                    .cast_unsigned()
                } else {
                    0
                };
                hold_drops(holds_drops, &mut held_drops, || {
                    self.drop_equipment(equipment_looting);
                });
            }
            if perished && let Some(mob) = dyn_self.get_mob() {
                hold_drops(holds_drops, &mut held_drops, || mob.drop_inventory());
            }
            if perished && holds_drops {
                crate::plugin::living_events::living_drops(
                    self,
                    || {
                        crate::plugin::living_events::damage_source(
                            self,
                            damage_type,
                            None,
                            source,
                            cause,
                        )
                    },
                    std::mem::take(&mut held_drops),
                    has_player_kill,
                );
            }
            // A kill that `killedEntity` refused keeps the drops of `on_die`, which ran before it.
            world.spawn_item_drops(held_drops);
            world.send_entity_status(&self.entity, EntityStatus::Death, ActorEventID::Death);
            self.entity.pose.store(EntityPose::Dying);

            // Broadcast death message if it's a player and the gamerule is enabled
            let experience =
                self.broadcast_death_message(&*dyn_self, damage_type, source, cause, &reward);
            // After `PlayerDeathEvent`: a sculk catalyst takes no experience that the player keeps.
            if is_player && !matches!(experience, DeathExperience::Nothing) {
                emit_die();
            }
            match experience {
                DeathExperience::Set(amount) if is_player => award_experience(amount),
                DeathExperience::Reward if is_player && gives_experience() => {
                    award_experience(dyn_self.get_experience_reward(killer));
                }
                _ => {}
            }

            self.trigger_on_death_mob_effects(damage_type);

            // Vanilla keeps the effects until the removal, where split cubes copy them.
            if dyn_self
                .get_mob()
                .is_none_or(|mob| mob.as_cube_mob().is_none())
            {
                self.reset_effects_and_attributes();
            }
        }
    }

    pub(crate) fn trigger_on_death_mob_effects(&self, damage_type: DamageType) {
        let active_effects_vec: Vec<_> = {
            let effects = self
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            effects
                .values()
                .map(|e| (e.effect_type, e.amplifier))
                .collect()
        };
        for (effect_type, amplifier) in active_effects_vec {
            if let Some(mob_effect) = crate::entity::effect::get_mob_effect(effect_type) {
                mob_effect.on_mob_death(self, amplifier, &damage_type);
            }
        }
    }

    fn drop_equipment(&self, looting_level: u32) {
        let world = self.entity.world.load();
        let block_pos = self.entity.block_pos.load();

        // `prevents_equipment_drop` fires `GetEnchantmentLevelEvent`: a handler may set a drop
        // chance, so the loop reads a copy.
        let drop_chances = self
            .equipment_drop_chances
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let slots_to_drop: Vec<EquipmentSlot> = {
            let mut slots: Vec<_> = self.equipment_slots.values().cloned().collect();
            slots.extend([
                EquipmentSlot::MAIN_HAND,
                EquipmentSlot::BODY,
                EquipmentSlot::SADDLE,
            ]);
            slots
        };

        for slot in &slots_to_drop {
            let mut chance = drop_chances
                .get(slot)
                .copied()
                .unwrap_or(DEFAULT_EQUIPMENT_DROP_CHANCE);
            if chance <= 0.0 {
                continue;
            }
            // A chance above 1.0 marks a guaranteed, undamaged drop.
            let preserved = chance > 1.0;
            // Vanilla approximation: EnchantmentHelper.processEquipmentDropChance
            // adds lootingLevel * 0.01 to the per-slot equipment drop chance.
            chance += looting_level as f32 * 0.01;
            chance = chance.min(1.0);
            if !preserved && rand::random::<f32>() >= chance {
                continue;
            }
            let mut item = self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .equipment
                .remove(slot)
                .unwrap_or_else(|| ItemStack::EMPTY.clone());
            if item.is_empty() {
                continue;
            }
            if prevents_equipment_drop(&item) {
                continue;
            }
            // Vanilla approximation: Mob.dropCustomDeathLoot applies random
            // damage to dropped equipment using two chained random calls:
            // setDamageValue(maxDamage - random.nextInt(1 + random.nextInt(max(maxDamage - 3, 1))))
            if !preserved && let Some(max_damage) = item.get_max_damage() {
                let mut rng = rand::rng();
                let inner = rng.random_range(0..(max_damage - 3).max(1));
                let outer = rng.random_range(0..=inner);
                item.set_damage((max_damage - outer).max(0));
            }
            world.drop_stack(&block_pos, item);
        }
    }

    /// Returns the experience that a player drops. A mob drops its own before this call. `reward`
    /// is the experience that the death gives without a handler.
    fn broadcast_death_message(
        &self,
        dyn_self: &dyn EntityBase,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        reward: &dyn Fn() -> u32,
    ) -> DeathExperience {
        let mut experience = DeathExperience::Reward;
        let world = self.entity.world.load();
        let show_death_messages = { world.level_info.load().game_rules.show_death_messages };
        if self.entity.entity_type == &EntityType::PLAYER {
            let death_message = Self::get_death_message(dyn_self, damage_type, source, cause);
            let mut final_death_message = death_message;
            if let Some(player) = dyn_self.get_player() {
                // The respawn after a cancelled death follows the game rule.
                player.death_keeps_inventory.store(None);
                let mut keep_inventory = world.level_info.load().game_rules.keep_inventory;
                let initial = if keep_inventory {
                    0
                } else {
                    i32::try_from(reward()).unwrap_or(i32::MAX)
                };
                if let Some(player_arc) = world.get_player_by_uuid(player.gameprofile.id)
                    && let Some(server) = world.server.upgrade()
                    && let Some(event) = server.plugin_manager.fire_blocking_with(&server, || {
                        let mut event =
                            crate::plugin::api::events::entity::entity_death::PlayerDeathEvent::new(
                                player_arc,
                                final_death_message.clone(),
                                initial,
                            );
                        event.keep_inventory = keep_inventory;
                        event
                    })
                {
                    if event.cancelled {
                        return DeathExperience::Nothing;
                    }
                    final_death_message = event.death_message;
                    keep_inventory = event.keep_inventory;
                    // A player that keeps its levels drops none, so no experience exists twice.
                    if event.dropped_exp != initial && !keep_inventory && !player.is_spectator() {
                        experience =
                            DeathExperience::Set(u32::try_from(event.dropped_exp).unwrap_or(0));
                    }
                }

                let has_died =
                    player.handle_killed_keeping(&final_death_message, keep_inventory, || {
                        crate::plugin::living_events::damage_source(
                            self,
                            damage_type,
                            None,
                            source,
                            cause,
                        )
                    });
                if !has_died {
                    return DeathExperience::Nothing;
                }
            }

            if show_death_messages
                && let Some(server) = world.server.upgrade()
                && let Some(victim) = dyn_self.get_player()
            {
                for player in death_message_audience(&world, &server, &victim.gameprofile.name) {
                    player.send_system_message(&final_death_message);
                }
            }
            return experience;
        }

        if show_death_messages
            && let Some(owner) = dyn_self
                .get_mob()
                .and_then(|mob| mob.as_tamable())
                .and_then(super::passive::tamable::TamableAnimal::get_owner)
            && let Some(server) = world.server.upgrade()
            && let Some(player) = server.get_player_by_uuid(owner)
        {
            player.send_system_message(&Self::get_death_message(
                dyn_self,
                damage_type,
                source,
                cause,
            ));
        }
        if self.entity.custom_name.load().is_some() {
            let death_message = Self::get_death_message(dyn_self, damage_type, source, cause);
            tracing::info!(
                "Named entity {} died: {}",
                dyn_self.get_display_name().to_pretty_console(),
                death_message.to_pretty_console()
            );
        }
        experience
    }

    fn update_death_stats(
        &self,
        dyn_self: &dyn EntityBase,
        cause: Option<&dyn EntityBase>,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
    ) {
        use crate::entity::player::advancement::trigger::AdvancementTrigger;
        use crate::world::scoreboard::criteria::ObjectiveCriterion;

        let world = self.entity.world.load();
        if let Some(victim_player) = dyn_self.get_player() {
            world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .add_criterion_score(
                    world.as_ref(),
                    victim_player,
                    ObjectiveCriterion::DeathCount,
                    1,
                );
            victim_player.increment_custom_stat(CustomStatistic::Deaths, 1);
            victim_player.reset_custom_stat(CustomStatistic::TimeSinceDeath);
            victim_player.reset_custom_stat(CustomStatistic::TimeSinceRest);
            if let Some(killer_entity) = cause.map(EntityBase::get_entity) {
                victim_player.increment_stat(
                    StatisticCategory::KilledBy,
                    killer_entity.entity_type.id as i32,
                    1,
                );
            }
        }

        // Admit the entire kill before statistic listeners can remove the player.
        if let Some(killer_player) = cause.and_then(|c| c.get_player())
            && killer_player.gameprofile.id != self.entity.entity_uuid
            && let Some(pending) = killer_player.begin_kill_credit()
        {
            world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .award_kill_criteria(world.as_ref(), killer_player, dyn_self);
            killer_player.increment_stat(
                StatisticCategory::Killed,
                self.entity.entity_type.id as i32,
                1,
            );
            if dyn_self.get_player().is_some() {
                killer_player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::PlayerKills as i32,
                    1,
                );
            } else {
                killer_player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::MobKills as i32,
                    1,
                );

                // Worlds tick concurrently. Apply remote rewards on the player's own tick.
                let credit = |trigger| {
                    if Arc::ptr_eq(&killer_player.world(), &self.entity.world.load()) {
                        killer_player.credit_kill(&pending, trigger);
                    } else {
                        pending.push(trigger);
                    }
                };
                let resource_name = self.entity.entity_type.resource_name;
                let distance = killer_player.position() - self.entity.pos.load();
                credit(AdvancementTrigger::PlayerKilledEntity {
                    entity_type_resource: pumpkin_data::dynamic::namespaced_name(resource_name)
                        .into_owned(),
                    horizontal_distance: distance.horizontal_length(),
                    absolute_distance: distance.length(),
                    damage_type,
                    direct_entity_type: source
                        .map(|entity| entity.get_entity().entity_type.resource_name),
                });
            }
        }
    }

    fn drop_loot(&self, dyn_self: &dyn EntityBase, params: &LootContextParameters) {
        let mob = dyn_self
            .get_mob()
            .map(crate::entity::mob::Mob::get_mob_entity);
        let key = mob
            .and_then(|mob| {
                mob.death_loot_table
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
            })
            .unwrap_or_else(|| {
                format!(
                    "minecraft:entities/{}",
                    self.get_entity().entity_type.resource_name
                )
            });
        let world = self.entity.world.load();
        if let Some(loot_table) = world.get_loot_table(&key) {
            // `LivingEntity.getLootTableSeed`: 0 is no seed, so the roll draws from the sequence.
            let seed = mob.map_or(0, |mob| mob.death_loot_table_seed.load(Relaxed));
            for stack in crate::world::loot::roll_loot(&loot_table, seed, params) {
                self.entity.spawn_at_location(stack);
            }
        }
    }

    fn tick_effects(&self) {
        let effect_types: Vec<&'static StatusEffect> = {
            let Ok(effects) = self.active_effects.try_lock() else {
                return;
            };
            if effects.is_empty() {
                return;
            }
            effects.keys().copied().collect()
        };

        let entity_age = self.entity.tick_count.load(Relaxed);
        let mut effects_changed = false;

        for effect_type in effect_types {
            let (mob_effect, amplifier, expired_before_tick) = {
                let effects = self
                    .active_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(effect) = effects.get(&effect_type) else {
                    continue;
                };
                if has_remaining_duration(effect) {
                    let tick_duration = if effect.duration == INFINITE_DURATION {
                        entity_age
                    } else {
                        effect.duration
                    };
                    let mob_effect = crate::entity::effect::get_mob_effect(effect_type)
                        .filter(|me| me.should_apply_effect_tick(tick_duration, effect.amplifier));
                    (mob_effect, effect.amplifier, false)
                } else {
                    (None, 0, true)
                }
            };

            if expired_before_tick {
                self.remove_effect(effect_type);
                continue;
            }

            if let Some(mob_effect) = mob_effect
                && !mob_effect.apply_effect_tick(self, amplifier)
            {
                self.remove_effect(effect_type);
                continue;
            }

            let mut downgraded = None;
            let mut resent = None;
            let mut expired = false;
            {
                let mut effects = self
                    .active_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut hidden_effects = self
                    .hidden_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(effect) = effects.get_mut(&effect_type) else {
                    continue;
                };
                tick_down_duration(effect);
                if let Some(hidden) = hidden_effects.get_mut(&effect_type) {
                    hidden.iter_mut().for_each(tick_down_duration);
                    if effect.duration == 0 && !hidden.is_empty() {
                        self.invalidate_pairing_effect(effect_type);
                        *effect = hidden.remove(0);
                        downgraded = Some(effect.clone());
                    }
                    if hidden.is_empty() {
                        hidden_effects.remove(&effect_type);
                    }
                }
                if !has_remaining_duration(effect) {
                    expired = true;
                } else if effect.duration % EFFECT_RESEND_INTERVAL == 0 {
                    resent = Some(effect.clone());
                }
            }

            if let Some(effect) = &downgraded {
                self.refresh_effect(effect, false);
                self.sync_effect_particles();
                effects_changed = true;
            }
            if let Some(effect) = &resent {
                self.send_effect_to_self_and_passengers(effect);
                effects_changed = true;
            }
            if expired {
                self.remove_effect(effect_type);
            }
        }

        if effects_changed {
            self.trigger_effects_changed(None);
        }
    }

    /// Vanilla `LivingEntity.checkTotemDeathProtection`: checks both hands in `MAIN_HAND`,
    /// `OFF_HAND` order for `minecraft:death_protection`, consumes 1 item, sets health to `1.0`,
    /// executes `DeathProtection.death_effects`, and broadcasts entity status `35`.
    fn check_totem_death_protection(
        &self,
        caller: &dyn EntityBase,
        damage_type: &DamageType,
    ) -> bool {
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY) {
            return false;
        }

        for hand in Hand::all() {
            let stack = self.get_stack_in_hand(caller, hand);
            let Some(death_protection) = stack.get_data_component::<DeathProtectionImpl>().cloned()
            else {
                continue;
            };

            let mut resurrect_event =
                crate::plugin::api::events::entity::entity_resurrect::EntityResurrectEvent::new(
                    self.entity.entity_id,
                );
            if let Some(server) = self.entity.world.load().server.upgrade() {
                resurrect_event = server
                    .plugin_manager
                    .fire_blocking(&server, resurrect_event);
            }
            if resurrect_event.cancelled {
                return false;
            }

            let protection_item = stack;

            // The victim can have moved the totem during the event: then it protects nobody.
            if let Some(player) = caller.get_player() {
                let slot_index = player.hand_slot(hand);
                if player
                    .take_from_slot(slot_index, &protection_item, 1)
                    .is_none()
                {
                    continue;
                }
                player.sync_hand_slot(slot_index, player.inventory.get_slot(slot_index));
                player.increment_stat(
                    StatisticCategory::Used,
                    i32::from(protection_item.item.id),
                    1,
                );
                player.trigger_advancement(
                    crate::entity::player::advancement::trigger::AdvancementTrigger::UsedTotem {
                        item_id: protection_item.item.registry_key.to_string(),
                    },
                );
                self.cause_use_vibration(
                    &protection_item,
                    pumpkin_data::game_event::GameEvent::ItemInteractFinish,
                );
                player.set_health(1.0);
            } else {
                let slot = match hand {
                    Hand::Right => EquipmentSlot::MAIN_HAND,
                    Hand::Left => EquipmentSlot::OFF_HAND,
                };
                let mut equipment = self
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut held = equipment.get(&slot);
                if held.is_empty() || !held.are_items_and_components_equal(&protection_item) {
                    continue;
                }
                held.decrement(1);
                equipment.put(&slot, held);
                drop(equipment);
                self.note_equipment_mutation(&slot);
                self.set_health(1.0);
            }

            self.apply_consume_effects_slice(caller, &death_protection.death_effects);
            self.entity.world.load().send_entity_status(
                &self.entity,
                EntityStatus::ProtectedFromDeath,
                ActorEventID::InstantDeath,
            );
            return true;
        }

        false
    }

    /// Vanilla `LivingEntity.applyItemBlocking`: resolves data-driven `minecraft:blocks_attacks`
    /// damage reduction, item durability loss, and attacker weapon disable cooldown.
    ///
    /// `NeoForge`: `LivingShieldBlockEvent` decides the block, the blocked damage and the
    /// durability loss. Returns the blocked damage and the durability loss of the item.
    #[allow(clippy::too_many_lines)]
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn apply_item_blocking(
        &self,
        caller: &dyn EntityBase,
        world: &crate::world::World,
        damage_type: &DamageType,
        amount: f32,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> Option<(f32, i32)> {
        // A damage that is not a number blocks nothing: vanilla clamps it without a check, and
        // `f32::clamp` panics on it.
        if amount.is_nan() || !self.is_blocking() {
            return None;
        }
        if source.is_some_and(|src| {
            src.cast_any()
                .downcast_ref::<crate::entity::projectile::arrow::ArrowEntity>()
                .is_some_and(|arrow| arrow.pierce_level.load(Ordering::Relaxed) > 0)
        }) {
            return None;
        }

        let blocks_attacks = {
            let item_in_use = self
                .item_in_use
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            item_in_use
                .as_ref()
                .and_then(|stack| stack.get_data_component::<BlocksAttacksImpl>().cloned())
        }?;

        // `NeoForge` moves the bypass check into the event.
        let original_blocked = !blocks_attacks
            .bypassed_by
            .as_ref()
            .is_some_and(|bypassed| bypassed.contains(damage_type));

        let player_pos = self.entity.pos.load();
        let source_pos = position.or_else(|| source.map(|src| src.get_entity().pos.load()));
        let angle_rad = source_pos.map_or(std::f64::consts::PI, |pos| {
            let look_vec = Vector3::rotation_vector(0.0, f64::from(self.entity.head_yaw.load()));
            let mut to_source = pos - player_pos;
            to_source.y = 0.0;
            let len_sq = to_source.length_squared();
            if len_sq > 1.0e-12 {
                let dir = to_source * (1.0 / len_sq.sqrt());
                dir.dot(&look_vec).clamp(-1.0, 1.0).acos()
            } else {
                0.0
            }
        });

        let on_blocked = || {
            if let Some(ref block_sound) = blocks_attacks.block_sound {
                world.play_sound_event(block_sound, SoundCategory::Players, &player_pos);
            }
            world.play_bedrock_level_sound("item.shield.block", &player_pos, 0);
        };

        // `NeoForge` keeps this path before the event.
        if amount <= 0.0 {
            let knocks_back = source_weapon_item(source).is_some_and(|weapon| {
                weapon
                    .get_item()
                    .has_tag(&tag::Item::MINECRAFT_KNOCKS_BACK_PLAYERS_EVEN_WITH_ZERO_DAMAGE)
            });
            if !original_blocked
                || !knocks_back
                || blocks_attacks.resolve_blocked_damage(damage_type, 1.0, angle_rad) <= 0.0
            {
                return None;
            }
            on_blocked();
            return Some((0.0, 0));
        }

        let damage_blocked = blocks_attacks.resolve_blocked_damage(damage_type, amount, angle_rad);
        let (damage_blocked, shield_damage) = crate::plugin::living_events::shield_block(
            self,
            || {
                crate::plugin::living_events::damage_source(
                    self,
                    *damage_type,
                    position,
                    source,
                    cause,
                )
            },
            amount,
            damage_blocked,
            original_blocked,
        )?;
        if damage_blocked <= 0.0 {
            return None;
        }

        on_blocked();

        if let Some(player) = caller.get_player()
            && damage_blocked < f32::MAX
        {
            player.increment_stat(
                StatisticCategory::Custom,
                CustomStatistic::DamageBlockedByShield as i32,
                (damage_blocked * 10.0).round() as i32,
            );
        }

        let mut item_damage = 0;
        let active_hand = *self
            .active_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(hand) = active_hand {
            let slot = if hand == Hand::Left {
                EquipmentSlot::OFF_HAND
            } else {
                EquipmentSlot::MAIN_HAND
            };

            let mut blocking_item_key = None;
            let durability_damage = if shield_damage >= 0 {
                shield_damage
            } else {
                blocks_attacks.item_damage.apply(damage_blocked)
            };
            item_damage = durability_damage;
            if let Some(player) = caller.get_player() {
                let stack_before = player.inventory.get_stack_in_hand(hand);
                if !stack_before.is_empty() {
                    blocking_item_key = Some(stack_before.item.registry_key.to_string());
                    if durability_damage > 0 {
                        player.increment_stat(
                            StatisticCategory::Used,
                            i32::from(stack_before.item.id),
                            1,
                        );
                    }
                }
                if durability_damage > 0 {
                    let broke = player.damage_item_in_slot(&slot, durability_damage);
                    let empty = player.inventory.get_stack_in_hand(hand).is_empty();
                    if broke && empty {
                        self.clear_active_hand();
                    }
                }
            } else if durability_damage > 0 {
                // The unbreaking read of `damage_item` fires `GetEnchantmentLevelEvent`, so no
                // equipment lock is held while the stack takes the damage.
                let shield = self
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .equipment
                    .get(&slot)
                    .cloned();
                if let Some(before) = shield {
                    let mut stack = before.clone();
                    let break_sound = stack
                        .get_data_component::<pumpkin_data::data_component_impl::BreakSoundImpl>()
                        .map(|bs| bs.sound.clone());
                    let result = stack.damage_item(durability_damage);
                    let broken = result == DamageResult::Broken;
                    if broken {
                        if let Some(ref sound) = break_sound {
                            world.play_sound_event(sound, SoundCategory::Neutral, &player_pos);
                        }
                        world.send_entity_status(
                            &self.entity,
                            crate::entity::equipment_break_status(&slot),
                            ActorEventID::None,
                        );
                        self.note_equipment_mutation(&slot);
                        stack.clear();
                    }
                    if result != DamageResult::Untouched {
                        let mut equipment = self
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        // A handler of that event can have taken the shield.
                        if equipment.get(&slot).are_equal(&before) {
                            equipment.put(&slot, stack);
                        }
                    }
                    if broken {
                        self.clear_active_hand();
                    }
                }
            }

            if !damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_PROJECTILE)
                && let Some(direct_attacker) = source
                && direct_attacker.get_living_entity().is_some()
            {
                let disable_seconds =
                    if direct_attacker.get_entity().entity_type == &EntityType::WARDEN {
                        5.0
                    } else if let Some(attacker_player) = direct_attacker.get_player() {
                        attacker_player
                            .inventory()
                            .held_item()
                            .get_data_component::<pumpkin_data::data_component_impl::WeaponImpl>()
                            .map_or(0.0, |w| w.disable_blocking_for_seconds)
                    } else if let Some(attacker_living) = direct_attacker.get_living_entity() {
                        attacker_living
                            .entity_equipment
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(&EquipmentSlot::MAIN_HAND)
                            .get_data_component::<pumpkin_data::data_component_impl::WeaponImpl>()
                            .map_or(0.0, |w| w.disable_blocking_for_seconds)
                    } else {
                        0.0
                    };
                let cooldown_ticks = blocks_attacks.disable_blocking_for_ticks(disable_seconds);
                if cooldown_ticks > 0 {
                    if let Some(player) = caller.get_player()
                        && let Some(blocking_key) = blocking_item_key
                    {
                        player.start_cooldown(blocking_key, cooldown_ticks);
                    }
                    self.clear_active_hand();
                    if let Some(ref disabled_sound) = blocks_attacks.disabled_sound {
                        world.play_sound_event(disabled_sound, SoundCategory::Players, &player_pos);
                    }
                    world.play_bedrock_level_sound("item.shield.break", &player_pos, 0);
                }
                if let Some(attacker_mob) = direct_attacker.get_mob() {
                    attacker_mob.blocked_by_item(caller);
                }
            }
        }

        Some((damage_blocked, item_damage))
    }

    pub fn do_hurt_equipment(&self, damage_type: DamageType, damage: f32, slots: &[EquipmentSlot]) {
        if damage <= 0.0 {
            return;
        }
        let durability_damage = (damage / 4.0).max(1.0) as i32;
        let world = self.entity.world.load();
        for slot in slots {
            let stack = self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(slot);
            let damage_on_hurt = stack
                .get_data_component::<EquippableImpl>()
                .is_some_and(|equippable| equippable.damage_on_hurt);
            if !damage_on_hurt || !stack.is_damageable() || !stack.can_be_hurt_by(damage_type) {
                continue;
            }
            self.damage_equipped_item(&world, slot, durability_damage);
        }
    }

    /// Damages the item currently equipped in `slot`, or returns false when nothing changed.
    pub fn damage_equipped_item(
        &self,
        world: &crate::world::World,
        slot: &EquipmentSlot,
        amount: i32,
    ) -> bool {
        if amount <= 0 {
            return false;
        }
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            return player.damage_item_in_slot(slot, amount);
        }
        let mut equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stack = equipment.get(slot);
        let result = stack.damage_item(amount);
        if result == DamageResult::Untouched {
            return false;
        }
        equipment.put(slot, stack);
        drop(equipment);
        if result == DamageResult::Broken {
            world.send_entity_status(
                &self.entity,
                super::equipment_break_status(slot),
                ActorEventID::None,
            );
            self.note_equipment_mutation(slot);
        }
        true
    }

    /// Checks that `slot` still holds `expected` and damages it when `amount > 0`.
    /// Updates `expected` to the resulting stack and returns `false` if the slot no longer
    /// matches `expected`, broke, or is now empty.
    pub fn damage_equipped_item_matching(
        &self,
        world: &crate::world::World,
        slot: &EquipmentSlot,
        expected: &mut ItemStack,
        amount: i32,
    ) -> bool {
        let (matched, result, updated) = {
            let mut equipment = self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut stack = equipment.get(slot);
            if stack.is_empty() || !stack.are_items_and_components_equal(expected) {
                (false, DamageResult::Untouched, stack)
            } else if amount <= 0 {
                (true, DamageResult::Untouched, stack)
            } else {
                let result = stack.damage_item(amount);
                if result != DamageResult::Untouched {
                    equipment.put(slot, stack.clone());
                }
                (true, result, stack)
            }
        };
        if !matched {
            return false;
        }
        // The equipment diff of the tick sends the new stack after the break event, whose
        // handler on the client looks up the old stack.
        if result == DamageResult::Broken {
            world.send_entity_status(
                &self.entity,
                super::equipment_break_status(slot),
                ActorEventID::None,
            );
            self.note_equipment_mutation(slot);
        }
        *expected = updated;
        result != DamageResult::Broken && !expected.is_empty()
    }

    pub fn held_item(&self, caller: &dyn EntityBase) -> ItemStack {
        if let Some(player) = caller.get_player() {
            return player.inventory.held_item();
        }
        self.held_item_from_equipment()
    }

    /// Vanilla `LivingEntity.getItemBySlot`. The main hand of a player is the selected slot of its
    /// inventory, as `PlayerEquipment` has it; any other slot is the equipment map.
    pub fn get_item_by_slot(&self, caller: &dyn EntityBase, slot: &EquipmentSlot) -> ItemStack {
        if let (Some(player), EquipmentSlot::MainHand(_)) = (caller.get_player(), slot) {
            return player.inventory.held_item();
        }
        self.entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(slot)
    }

    /// Vanilla `LivingEntity.setItemSlot`, without the sound and the packet: the equipment diff of
    /// the living tick tells the clients and fires the events. The main hand of a player is the
    /// selected slot of its inventory, as `PlayerEquipment` has it.
    pub fn set_item_slot(&self, caller: &dyn EntityBase, slot: &EquipmentSlot, stack: ItemStack) {
        if let (Some(player), EquipmentSlot::MainHand(_)) = (caller.get_player(), slot) {
            player.inventory.set_held_item(stack);
            return;
        }
        self.entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(slot, stack);
    }

    /// Empties every equipment slot, the selected slot of a player included.
    pub fn clear_equipment(&self, caller: &dyn EntityBase) {
        if let Some(player) = caller.get_player() {
            player.inventory.set_held_item(ItemStack::EMPTY.clone());
        }
        self.entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .equipment
            .clear();
    }

    pub fn weapon_item(&self, caller: &dyn EntityBase) -> ItemStack {
        if caller.get_player().is_some()
            && self.is_auto_spin_attack()
            && let Some((stack, _)) = self
                .auto_spin_attack_item_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
        {
            return stack.clone();
        }
        self.held_item(caller)
    }

    pub fn held_item_from_equipment(&self) -> ItemStack {
        let equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        equipment
            .equipment
            .get(&EquipmentSlot::MAIN_HAND)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    pub fn get_stack_in_hand(&self, caller: &dyn EntityBase, hand: Hand) -> ItemStack {
        match hand {
            Hand::Left => self.off_hand_item(caller),
            Hand::Right => self.held_item(caller),
        }
    }

    /// getOffHandStack in source
    pub fn off_hand_item(&self, caller: &dyn EntityBase) -> ItemStack {
        if let Some(player) = caller.get_player() {
            return player.inventory.off_hand_item();
        }
        let Some(slot) = self.equipment_slots.get(&PlayerInventory::OFF_HAND_SLOT) else {
            return ItemStack::EMPTY.clone();
        };
        let equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        equipment
            .equipment
            .get(slot)
            .cloned()
            .unwrap_or_else(|| ItemStack::EMPTY.clone())
    }

    /// Forgotten after 40 ticks.
    pub fn get_last_damage_type(&self) -> Option<DamageType> {
        self.get_last_damage_source()
            .map(|(damage_type, _)| damage_type)
    }

    /// Vanilla `getLastDamageSource`: the last damage type and the entity id of its causing
    /// entity (0 when none), forgotten after 40 ticks.
    pub fn get_last_damage_source(&self) -> Option<(DamageType, i32)> {
        let stamp = self.last_damage_stamp.load(Ordering::Relaxed);
        let mut last = self
            .last_damage_type
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.entity.world.load().get_world_age() - stamp > 40 {
            *last = None;
        }
        last.map(|damage_type| (damage_type, self.last_damage_attacker.load(Relaxed)))
    }

    #[must_use]
    pub fn should_take_drowning_damage(&self) -> bool {
        self.entity.air_supply.load(Relaxed) <= -DROWNING_INTERVAL
    }

    pub(crate) fn tick_air_supply(&self, caller: &dyn crate::entity::mob::Mob) {
        if !self.is_alive() {
            return;
        }
        let entity = &self.entity;
        let current = entity.air_supply.load(Relaxed);
        let max_air = caller.get_max_air_supply();
        let water_breathing = self.has_effect(&StatusEffect::WATER_BREATHING)
            || self.has_effect(&StatusEffect::CONDUIT_POWER);
        let nautilus_breathing = self.has_effect(&StatusEffect::BREATH_OF_THE_NAUTILUS);
        if entity.is_submerged_in_water()
            && entity
                .world
                .load()
                .get_block(&entity.get_eye_pos().to_block_pos())
                != &Block::BUBBLE_COLUMN
        {
            if !caller.can_breathe_underwater() && !water_breathing && !nautilus_breathing {
                entity.set_air_supply(caller.mob_decrease_air_supply(current));
                if self.should_take_drowning_damage() {
                    entity.set_air_supply(0);
                    entity.world.load().send_entity_status(
                        entity,
                        EntityStatus::DrownParticles,
                        ActorEventID::None,
                    );
                    caller.damage(
                        caller,
                        crate::entity::breath::DROWNING_DAMAGE,
                        DamageType::DROWN,
                    );
                }
            } else if current < max_air && (!nautilus_breathing || water_breathing) {
                entity.set_air_supply(caller.increase_air_supply(current));
            }
        } else if current < max_air {
            entity.set_air_supply(caller.increase_air_supply(current));
        }
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.entity.is_removed() && self.health.load() > 0.0
    }

    pub fn can_attack(&self, target: &dyn EntityBase) -> bool {
        if target.get_player().is_some()
            && self.entity.world.load().level_info.load().difficulty == Difficulty::Peaceful
        {
            return false;
        }
        target.can_be_seen_as_enemy()
    }

    pub fn reset_state(&self) {
        // Restore to maximum health for this entity type
        let max_health = self.get_max_health();
        self.set_health(max_health);
        // Clear any absorption
        self.absorption.store(0.0);
        // Send health metadata
        self.entity
            .set_synced_data(tracked_data::living_entity::DATA_HEALTH_ID, max_health);

        self.reset_effects_and_attributes();
        self.clear_unread_attribute_modifiers();

        // If this LivingEntity corresponds to a Player, reset their hunger manager
        let world = self.entity.world.load();
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            player.hunger_manager.restart();
        }
        self.reset_state_of_the_living();
    }

    /// The part of [`Self::reset_state`] for a player that did not die: vanilla
    /// `ServerPlayer#restoreFrom` with `restoreAll` keeps the health, the food and the effects.
    pub(crate) fn reset_state_of_the_living(&self) {
        self.entity.reset_state();
        crate::enchantment::EnchantmentHelper::stop_location_based_effects(self);
        self.last_block_pos.store(None);

        // Fresh damage cooldown, as on a new vanilla player
        self.hurt_cooldown.store(0, Relaxed);
        self.last_damage_taken.store(0f32);

        self.entity.portal_cooldown.store(0, Relaxed);
        *self
            .entity
            .portal_manager
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;

        // Clear fall/fire state
        self.entity.fall_distance.store(0.0);
        self.reset_current_impulse_context();
        self.death_time.store(0, Relaxed);
        self.entity.extinguish();
        self.entity.fire_ticks.store(0, Relaxed);

        // Clear velocity and movement input to remove persisted momentum
        self.entity.velocity.store(Vector3::default());
        self.entity.velocity_dirty.store(true, SeqCst);
        self.movement_input.store(Vector3::default());
        self.jumping.store(false, Relaxed);

        let world = self.entity.world.load();
        if let Some(player) = world.get_player_by_id(self.entity.entity_id) {
            player
                .spawn_extra_particles_on_fall
                .store(false, Ordering::Relaxed);
        }

        self.experience_consumed.store(false, Relaxed);
        self.dead.store(false, Relaxed);
    }

    pub fn is_player(&self) -> bool {
        let world = self.entity.world.load();
        world.get_player_by_id(self.entity.entity_id).is_some()
    }

    pub fn get_movement(&self) -> Vector3<f64> {
        self.entity.movement.load()
    }

    fn death_sound(&self, entity: &dyn EntityBase) -> Sound {
        if let Some(sound_source) = entity.get_mob().and_then(|x| x.as_custom_sound())
            && let Some(audio) = sound_source.death_sound()
        {
            return audio;
        }

        Self::death_sound_for_entity(self.entity.entity_type)
    }

    fn hurt_sound(&self, entity: &dyn EntityBase, damage_type: DamageType) -> Sound {
        if let Some(sound_source) = entity.get_mob().and_then(|x| x.as_custom_sound())
            && let Some(audio) = sound_source.hurt_sound_for_damage(damage_type)
        {
            return audio;
        }

        Self::hurt_sound_for_entity(self.entity.entity_type)
    }
}

impl LivingEntity {
    pub fn write_living_nbt(&self, nbt: &mut NbtCompound) {
        // Avoid persisting a lethal fall distance when the entity is dead to prevent death loops
        if self.dead.load(Relaxed) {
            nbt.put_double("fall_distance", 0.0);
        }
        let invulnerable_time = self.hurt_cooldown.load(Relaxed);
        if invulnerable_time > 0 {
            nbt.put_int("invulnerable_time", invulnerable_time);
        }
        nbt.put("Health", NbtTag::Float(self.health.load()));
        nbt.put_short("DeathTime", i16::from(self.death_time.load(Relaxed)));
        nbt.put("AbsorptionAmount", NbtTag::Float(self.absorption.load()));
        nbt.put_list("attributes", pack_attributes(self));
        {
            let effects_vec: Vec<(Effect, Vec<Effect>)> = {
                let effects = self
                    .active_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let hidden_effects = self
                    .hidden_effects
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                effects
                    .values()
                    .map(|effect| {
                        let hidden = hidden_effects
                            .get(&effect.effect_type)
                            .cloned()
                            .unwrap_or_default();
                        (effect.clone(), hidden)
                    })
                    .collect()
            };
            if !effects_vec.is_empty() {
                let mut effects_list = Vec::with_capacity(effects_vec.len());
                for (effect, hidden) in effects_vec {
                    let mut effect_nbt = pumpkin_nbt::compound::NbtCompound::new();
                    effect.write_nbt(&mut effect_nbt);
                    crate::entity::effect::write_hidden_effects(&mut effect_nbt, &hidden);
                    effects_list.push(NbtTag::Compound(effect_nbt));
                }
                nbt.put("active_effects", NbtTag::List(effects_list));
            }
        }
        nbt.put_bool("FallFlying", self.entity.is_fall_flying());
        nbt.put_int(
            "current_impulse_context_reset_grace_time",
            self.current_impulse_context_reset_grace_time.load(Relaxed),
        );
        if let Some(impact_pos) = self.current_impulse_impact_pos.load() {
            nbt.put(
                "current_explosion_impact_pos",
                NbtTag::List(vec![
                    impact_pos.x.into(),
                    impact_pos.y.into(),
                    impact_pos.z.into(),
                ]),
            );
        }
        if let Some(player) = self.last_hurt_by_player.load() {
            nbt.put_uuid("last_hurt_by_player", player);
            nbt.put_int(
                "last_hurt_by_player_memory_time",
                self.last_hurt_by_player_memory_time.load(Relaxed),
            );
        }
        if let Some(reference) = self.last_hurt_by_mob.load() {
            nbt.put_uuid("last_hurt_by_mob", reference.uuid);
            nbt.put_int(
                "ticks_since_last_hurt_by_mob",
                self.entity.tick_count.load(Relaxed) - self.get_last_hurt_by_mob_timestamp(),
            );
        }
        let equipment = {
            let guard = self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut compound = NbtCompound::new();
            for (slot, stack) in &guard.equipment {
                if let Some(item_nbt) = stack.to_nbt() {
                    compound.put(slot.to_name(), NbtTag::Compound(item_nbt));
                }
            }
            compound
        };
        if !equipment.child_tags.is_empty() {
            nbt.put("equipment", NbtTag::Compound(equipment));
        }
    }

    fn read_effects_nbt(&self, nbt: &NbtCompound) {
        self.read_unread_effects(nbt, |id| StatusEffect::from_minecraft_name(id).is_some());
        let mut read_effects = Vec::new();
        for effect in nbt.get_list("active_effects").unwrap_or_default() {
            if let NbtTag::Compound(effect_nbt) = effect
                && let Some(effect) = Effect::create_from_nbt(&mut effect_nbt.clone())
            {
                let hidden =
                    crate::entity::effect::read_hidden_effects(effect.effect_type, effect_nbt);
                read_effects.push((effect, hidden));
            }
        }
        let mut active_effects = self
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hidden_effects = self
            .hidden_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.pairing_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        active_effects.clear();
        hidden_effects.clear();
        for (effect, hidden) in read_effects {
            if !hidden.is_empty() {
                hidden_effects.insert(effect.effect_type, hidden);
            }
            active_effects.insert(effect.effect_type, effect);
        }
        drop(hidden_effects);
        self.entity
            .set_glowing_from_effect(active_effects.contains_key(&StatusEffect::GLOWING));
        self.entity
            .set_invisible(active_effects.contains_key(&StatusEffect::INVISIBILITY));
        drop(active_effects);
        self.sync_effect_particles();
    }

    pub fn read_living_nbt_non_mut(&self, nbt: &NbtCompound) {
        // A dead entity must not restore a lethal fall distance that re-kills it on spawn.
        if self.dead.load(Relaxed) {
            self.entity.fall_distance.store(0.0);
        }
        self.hurt_cooldown
            .store(nbt.get_int("invulnerable_time").unwrap_or(0), Relaxed);

        self.absorption
            .store(nbt.get_numeric_float("AbsorptionAmount").unwrap_or(0.0));

        if let Some(packed) = nbt.get_list("attributes") {
            apply_attributes(self, packed);
        }
        self.read_unread_attributes(nbt, |id| {
            Attributes::from_name(id).is_some_and(|attribute| {
                self.attributes
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&attribute.id)
            })
        });

        self.read_effects_nbt(nbt);

        // Vanilla LivingEntity.readAdditionalSaveData defaults to the mob's own max health,
        // not a flat 20; a hoglin (40 max) or iron golem (100 max) with no saved Health would
        // otherwise be silently reset to 20 here.
        self.health.store(
            nbt.get_numeric_float("Health")
                .unwrap_or_else(|| self.get_max_health()),
        );
        if let Some(death_time) = nbt.get_short("DeathTime") {
            self.death_time.store(death_time as u8, Relaxed);
        }
        self.entity
            .fall_flying
            .store(nbt.get_bool("FallFlying").unwrap_or(false), Relaxed);
        self.current_impulse_context_reset_grace_time.store(
            nbt.get_int("current_impulse_context_reset_grace_time")
                .unwrap_or(0)
                .max(0),
            Relaxed,
        );
        let impact_pos = nbt
            .get_list("current_explosion_impact_pos")
            .and_then(|list| {
                if list.len() != 3 {
                    return None;
                }
                let x = list[0].extract_double()?;
                let y = list[1].extract_double()?;
                let z = list[2].extract_double()?;
                (x.is_finite() && y.is_finite() && z.is_finite()).then_some(Vector3::new(x, y, z))
            });
        self.current_impulse_impact_pos.store(impact_pos);
        self.last_hurt_by_player
            .store(nbt.get_uuid("last_hurt_by_player"));
        self.last_hurt_by_player_memory_time.store(
            nbt.get_int("last_hurt_by_player_memory_time").unwrap_or(0),
            Relaxed,
        );
        self.last_hurt_by_mob.store(
            nbt.get_uuid("last_hurt_by_mob")
                .map(|uuid| LastHurtByMob { uuid, entity_id: 0 }),
        );
        self.last_hurt_by_mob_timestamp.store(
            self.entity.tick_count.load(Relaxed)
                - nbt.get_int("ticks_since_last_hurt_by_mob").unwrap_or(0),
            Relaxed,
        );

        let previous = self.snapshot_equipped_stacks();
        let mut equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        equipment.clear();
        self.read_saved_equipment(nbt, |slot, stack| {
            equipment.put(slot, stack);
        });
        drop(equipment);
        let current = self.snapshot_equipped_stacks();
        for (slot, _) in previous.iter().chain(&current) {
            let find = |stacks: &[(EquipmentSlot, ItemStack)]| {
                stacks
                    .iter()
                    .find(|(other, _)| other == slot)
                    .map_or_else(|| ItemStack::EMPTY.clone(), |(_, stack)| stack.clone())
            };
            if !find(&previous).are_items_and_components_equal(&find(&current)) {
                crate::enchantment::EnchantmentHelper::stop_location_based_effects_in_slot(
                    self, slot,
                );
                self.last_block_pos.store(None);
            }
        }
    }

    /// Calculates damage after armor reduction, mirroring vanilla `LivingEntity.getDamageAfterArmorAbsorb`.
    pub fn get_damage_after_armor_absorb(
        &self,
        caller: &dyn EntityBase,
        damage: f32,
        damage_type: &DamageType,
        source: Option<&dyn EntityBase>,
    ) -> f32 {
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_ARMOR) {
            return damage;
        }

        self.do_hurt_equipment(
            *damage_type,
            damage,
            caller.hurt_gear_slots(GearDamage::Armor),
        );
        let armor = self.get_attribute_value(&Attributes::ARMOR).floor() as f32;
        let toughness = self.get_attribute_value(&Attributes::ARMOR_TOUGHNESS) as f32;

        let weapon = source_weapon_item(source);

        CombatRules::get_damage_after_absorb(damage, armor, toughness, weapon.as_ref())
    }

    /// Calculates damage after magic/resistance/enchantment reduction, mirroring vanilla `LivingEntity.getDamageAfterMagicAbsorb`.
    pub fn get_damage_after_magic_absorb(
        &self,
        container: &mut DamageContainer,
        mut damage: f32,
        damage_type: &DamageType,
        caller: &dyn EntityBase,
        cause: Option<&dyn EntityBase>,
    ) -> f32 {
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_EFFECTS) {
            return damage;
        }

        // 1. Resistance Effect (evaluated before enchantments)
        if !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_RESISTANCE)
            && let Some(effect) = self.get_effect(&StatusEffect::RESISTANCE)
        {
            let absorb_value = (i32::from(effect.amplifier) + 1) * 5;
            let absorb = 25 - absorb_value;
            let v = damage * absorb as f32;
            let old_damage = damage;
            damage = (v / 25.0).max(0.0);
            let damage_resisted = old_damage - damage;
            if container.set_effect_reduction(damage_resisted) {
                if let Some(victim_player) = caller.get_player() {
                    victim_player.increment_stat(
                        StatisticCategory::Custom,
                        CustomStatistic::DamageResisted as i32,
                        (damage_resisted * 10.0).round() as i32,
                    );
                } else if let Some(attacker_player) = cause.and_then(|c| c.get_player()) {
                    attacker_player.increment_stat(
                        StatisticCategory::Custom,
                        CustomStatistic::DamageDealtResisted as i32,
                        (damage_resisted * 10.0).round() as i32,
                    );
                }
            }
        }

        if damage <= 0.0 {
            return 0.0;
        }

        // 2. Enchantment Protection
        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_ENCHANTMENTS) {
            return damage;
        }

        let mut epf = 0.0f32;
        // `get_all_enchantments` fires `GetEnchantmentLevelEvent`: read it with no lock held.
        let armor: Vec<ItemStack> = {
            let equipment_lock = self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            [
                EquipmentSlot::HEAD,
                EquipmentSlot::CHEST,
                EquipmentSlot::LEGS,
                EquipmentSlot::FEET,
                EquipmentSlot::BODY,
            ]
            .iter()
            .filter_map(|slot| equipment_lock.equipment.get(slot))
            .filter(|stack| !stack.is_empty())
            .cloned()
            .collect()
        };
        for stack in &armor {
            if let Some(enchantments) = stack.get_all_enchantments() {
                for (enchantment, level) in enchantments.enchantment.iter() {
                    enchantment.modify_damage_protection_against(*level, damage_type, &mut epf);
                }
            }
        }

        if epf > 0.0 {
            damage = CombatRules::get_damage_after_magic_absorb(damage, epf);
            container.set_reduction(Reduction::Enchantments, container.new_damage() - damage);
        }

        damage
    }

    /// The damage events of a hit: `EntityDamageEvent`, which is `NeoForge`
    /// `LivingIncomingDamageEvent`, then the by-entity or the by-block event. Returns the damage,
    /// or `None` when a handler cancelled the hit or killed the entity. The incoming event hands
    /// `container` to its handlers and takes it back.
    fn fire_damage_events_with(
        &self,
        container: &mut DamageContainer,
        mut amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> Option<f32> {
        // `NeoForge` (`LivingEntity.java.patch`, "Avoid negative base damage") ends the hit here, so
        // no event fires for it. Vanilla clamps it to 0 and goes on. A damage that is not a number
        // stays so until the vanilla check of `damage_with_context`.
        if amount < 0.0 {
            return None;
        }

        let event_world = self.entity.world.load_full();
        let server = event_world.server.upgrade();
        // The container shows handlers a damage that is a number below the largest float. The
        // hit takes it back only from a handler that changed it, so that the outcome of a damage
        // that is not finite does not depend on whether a handler listens.
        let damage_at_start = container.new_damage();
        if let Some(server) = &server
            && let Some(damage_event) = server.plugin_manager.fire_blocking_with(server, || {
                // The source and the amount are for the handlers: no handler, no cost.
                container.set_source(crate::plugin::living_events::damage_source(
                    self,
                    damage_type,
                    position,
                    source,
                    cause,
                ));
                container.set_new_damage(amount);
                crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::with_container(
                    event_world.clone(),
                    self.entity.entity_id,
                    damage_type,
                    std::mem::take(container),
                )
            })
        {
            // `NeoForge` `CommonHooks.onEntityIncomingDamage`: a handler that killed the entity
            // stops the hit.
            if damage_event.cancelled || self.is_dead_or_dying() {
                return None;
            }
            *container = damage_event.damage;
            if container.new_damage().to_bits() != damage_at_start.to_bits() {
                amount = container.new_damage();
            }
        }

        if let Some(damager) = source.or(cause) {
            if let Some(server) = &server
                && let Some(by_entity_event) = server.plugin_manager.fire_blocking_with(server, || {
                    let shooter_uuid = cause
                        .filter(|c| {
                            source.is_some_and(|s| {
                                s.get_entity().entity_id != c.get_entity().entity_id
                            })
                        })
                        .map(|c| c.get_entity().entity_uuid);
                    crate::plugin::api::events::entity::entity_damage_by_entity::EntityDamageByEntityEvent {
                        world: event_world.clone(),
                        entity_id: self.entity.entity_id,
                        damager_id: damager.get_entity().entity_id,
                        shooter_uuid,
                        damage: amount,
                        cause: format!("{damage_type:?}"),
                        cancelled: false,
                    }
                })
            {
                // As after the incoming event: a handler that killed the entity stops the hit.
                if by_entity_event.cancelled || self.is_dead_or_dying() {
                    return None;
                }
                amount = by_entity_event.damage;
            }
        } else if position.is_some()
            || matches!(
                damage_type,
                DamageType::CACTUS
                    | DamageType::SWEET_BERRY_BUSH
                    | DamageType::CAMPFIRE
                    | DamageType::HOT_FLOOR
                    | DamageType::STALAGMITE
            )
        {
            let damager_pos = position.map(|p| {
                BlockPos(Vector3::new(
                    p.x.floor() as i32,
                    p.y.floor() as i32,
                    p.z.floor() as i32,
                ))
            });
            if let Some(server) = &server
                && let Some(by_block_event) = server.plugin_manager.fire_blocking_with(server, || {
                    crate::plugin::api::events::entity::entity_damage_by_block::EntityDamageByBlockEvent {
                        world: event_world.clone(),
                        entity_id: self.entity.entity_id,
                        damager_pos,
                        damage: amount,
                        cause: format!("{damage_type:?}"),
                        cancelled: false,
                    }
                })
            {
                // As after the incoming event: a handler that killed the entity stops the hit.
                if by_block_event.cancelled || self.is_dead_or_dying() {
                    return None;
                }
                amount = by_block_event.damage;
            }
        }

        // Vanilla `hurtServer` clamps a negative damage after the incoming event. The two events
        // above take the damage from their handlers as it is. A damage that is not a number stays
        // so until the vanilla check of `damage_with_context`.
        if amount < 0.0 {
            amount = 0.0;
        }
        Some(amount)
    }

    #[allow(clippy::too_many_lines)]
    pub fn damage_with_context(
        &self,
        caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        // `NeoForge` `DamageContainer`: the hit carries it through the events and the reductions.
        let mut container = DamageContainer::new(amount);
        container.position = position;

        // In vanilla the disconnect waits for the tick or the command with the hit, and a removed
        // player takes none.
        let action = caller
            .get_player()
            .map(crate::entity::player::Player::start_action);
        if matches!(action, Some(None)) {
            return false;
        }
        if caller.is_invulnerable_to(&damage_type, source, cause)
            || self.health.load() <= 0.0
            || self.dead.load(Relaxed)
        {
            return false;
        }
        // The overrides of `hurtServer` (`WitherBoss`, `Guardian`) act before
        // `LivingEntity.hurtServer`, so before its events.
        if let Some(mob) = caller.get_mob() {
            mob.on_damage_attempt_with_context(damage_type, source, cause);
        }

        let world = self.entity.world.load();
        let is_fire_damage = damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_FIRE);

        // `NeoForge` fires `LivingIncomingDamageEvent` after these two returns of `hurtServer`:
        // a hit that the fire game rule or the fire resistance ignores raises no event.
        if is_fire_damage {
            // Check game rule for fire damage (only for players)
            if self.entity.entity_type == &EntityType::PLAYER
                && !world.level_info.load().game_rules.fire_damage
            {
                return false;
            }

            // Check for fire resistance effect
            if self.has_effect(&StatusEffect::FIRE_RESISTANCE)
                && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_EFFECTS)
            {
                return false;
            }
        }

        let Some(mut amount) = self.fire_damage_events_with(
            &mut container,
            amount,
            damage_type,
            position,
            source,
            cause,
        ) else {
            return false;
        };

        // Vanilla `LivingEntity.hurtServer`, through the `Player.stopSleeping` override;
        // villagers wake in `on_damage_with_context`.
        if let Some(player) = caller.get_player()
            && player.is_sleeping()
        {
            player.stop_sleep_in_bed(true, true);
        }

        // Vanilla parity: entities in FREEZE_HURTS_EXTRA_TYPES take 5x freezing damage.
        if damage_type == DamageType::FREEZE
            && self
                .entity
                .entity_type
                .has_tag(&tag::EntityType::MINECRAFT_FREEZE_HURTS_EXTRA_TYPES)
        {
            amount *= 5.0;
        }

        // Check for item blocking (`LivingEntity.applyItemBlocking`) before armor/magic/cooldown
        let pre_block_amount = amount;
        let damage_blocked = self.apply_item_blocking(
            caller,
            &world,
            &damage_type,
            amount,
            position,
            source,
            cause,
        );
        let was_blocked = damage_blocked.is_some();
        if let Some((damage_blocked, shield_damage)) = damage_blocked {
            container.set_blocked_damage(damage_blocked, shield_damage as f32);
            // An infinite damage that the shield blocks whole leaves NaN, which becomes the
            // largest float below, as in vanilla.
            amount -= damage_blocked;
            if amount <= 0.0 {
                if let Some(attacker_player) = cause.or(source).and_then(EntityBase::get_player) {
                    attacker_player.trigger_advancement(
                        crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerHurtEntity {
                            is_blocked: true,
                            is_projectile: damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_PROJECTILE),
                            is_mace_smash: damage_type.has_tag(&tag::DamageType::MINECRAFT_MACE_SMASH),
                            damage: f64::from(pre_block_amount),
                            direct_entity_type: source
                                .map(|s| s.get_entity().entity_type.resource_name.to_string()),
                        },
                    );
                }
                return false;
            }
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_DAMAGES_HELMET)
            && !self
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .is_empty()
        {
            self.do_hurt_equipment(
                damage_type,
                amount,
                caller.hurt_gear_slots(GearDamage::Helmet),
            );
            amount *= 0.75;
        }

        // Vanilla `hurtServer` damage cooldown, on the damage before armor: within it only
        // the part above the last hit lands
        // Vanilla `hurtServer`: a damage that is not finite is the largest float, so the
        // reductions stay numbers.
        if !amount.is_finite() {
            amount = f32::MAX;
        }
        container.set_new_damage(amount);
        let last_damage = self.last_damage_taken.load();
        if self.hurt_cooldown.load(Relaxed) > 10
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_COOLDOWN)
        {
            if amount <= last_damage {
                return false;
            }
            container.set_should_cause_side_effects(false);
            container.set_post_attack_invulnerability_ticks(self.hurt_cooldown.load(Relaxed));
            container.set_reduction(Reduction::Invulnerability, last_damage);
        } else {
            self.hurt_cooldown.store(20, Relaxed);
        }
        self.last_damage_taken.store(amount);

        // Record the source once the hit is confirmed.
        *self
            .last_damage_type
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(damage_type);
        self.last_damage_attacker.store(
            cause
                .or(source)
                .map_or(0, |attacker| attacker.get_entity().entity_id),
            Relaxed,
        );
        self.last_damage_stamp.store(world.get_world_age(), Relaxed);

        let Some(server) = world.server.upgrade() else {
            return false;
        };

        // Vanilla `actuallyHurt`: armor, absorption and health come before the hurt animation,
        // the sound and the knockback.
        match caller.get_mob() {
            Some(mob) => mob.actually_hurt(caller, damage_type, source, cause, &mut container),
            None => self.actually_hurt(caller, damage_type, source, cause, &mut container),
        }
        // `NeoForge`: the handlers of the events set the invulnerability and the side effects.
        self.hurt_cooldown
            .store(container.post_attack_invulnerability_ticks(), Relaxed);
        let took_full_damage = container.should_cause_side_effects();
        let play_sound = took_full_damage && self.health.load() > 0.0;

        self.resolve_mob_responsible_for_damage(damage_type, cause.or(source));
        let config = &server.advanced_config.pvp;

        // Vanilla flashes only for a full hit, not the rest landing within the cooldown
        if config.hurt_animation && took_full_damage {
            let entity_id = self.entity.entity_id;
            let hurt_yaw = source.map_or(0.0, |source| {
                let src = source.get_entity().pos.load();
                let tgt = self.entity.pos.load();
                (src.z - tgt.z).atan2(src.x - tgt.x).to_degrees() as f32 - self.entity.yaw.load()
            });
            let hurt_event = SActorEvent {
                target_runtime_id: VarULong(entity_id as u64),
                event_id: ActorEventID::Hurt,
                data: VarInt(0),
                fire_at_position: None,
            };
            let hurt_animation = CHurtAnimation::new(entity_id.into(), hurt_yaw);
            world.send_to_tracking_players_and_self_editioned(
                &self.entity,
                &hurt_animation,
                &hurt_event,
            );
        }

        if took_full_damage {
            world.broadcast_damage_event(
                &self.entity,
                i32::from(damage_type.id),
                source.map(|e| e.get_entity().entity_id),
                cause.map(|e| e.get_entity().entity_id),
                position,
            );
        }

        self.no_action_time.store(0, Relaxed);
        if play_sound {
            if let Some(mob) = caller.get_mob() {
                mob.reset_ambient_sound_time();
            }
            if !damage_type.has_tag(&tag::DamageType::MINECRAFT_NO_HURT_SOUND) {
                self.make_voice_sound(caller, self.hurt_sound(caller, damage_type));
            }
            self.play_secondary_hurt_sound(caller, damage_type);
        }

        // Full blocks returned early, so `!blocked || damage > 0` always holds here
        if took_full_damage {
            if !damage_type.has_tag(&tag::DamageType::MINECRAFT_NO_IMPACT) {
                self.entity.mark_hurt();
            }
            // Vanilla knocks back lethal hits too -> `pvp.knockback` turns it off for player hits
            let knockback_allowed =
                config.knockback || cause.or(source).and_then(EntityBase::get_player).is_none();
            if knockback_allowed && !damage_type.has_tag(&tag::DamageType::MINECRAFT_NO_KNOCKBACK) {
                self.deal_default_knockback(caller, position, source, cause, amount);
            }
        }

        if self.health.load() <= 0.0 && !self.check_totem_death_protection(caller, &damage_type) {
            if let Some(player) = caller.get_player() {
                player.set_health(0.0);
            } else {
                self.set_health(0.0);
            }
            if let Some(server) = world.server.upgrade() {
                server.plugin_manager.fire_blocking_with(&server, || {
                    crate::plugin::api::events::entity::entity_death::EntityDeathEvent::new(
                        self.entity.entity_id,
                        0,
                    )
                });
            }
            if took_full_damage {
                self.play_secondary_hurt_sound(caller, damage_type);
            }
            self.on_death(damage_type, source, cause);
        }

        if let Some(attacker_player) = cause.or(source).and_then(EntityBase::get_player) {
            attacker_player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::PlayerHurtEntity {
                    is_blocked: was_blocked,
                    is_projectile: damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_PROJECTILE),
                    is_mace_smash: damage_type.has_tag(&tag::DamageType::MINECRAFT_MACE_SMASH),
                    damage: f64::from(amount),
                    direct_entity_type: source
                        .map(|s| s.get_entity().entity_type.resource_name.to_string()),
                },
            );
        }

        crate::plugin::living_events::damage_post(self, |entity| {
            crate::plugin::api::events::living::LivingDamageEventPost {
                entity,
                source: crate::plugin::living_events::damage_source(
                    self,
                    damage_type,
                    position,
                    source,
                    cause,
                ),
                original_damage: container.original_damage(),
                inflicted_damage: container.inflicted_damage(),
                health_damage: container.new_damage(),
                blocked_damage: container.blocked_damage(),
                shield_damage: container.shield_damage(),
                post_attack_invulnerability_ticks: container.post_attack_invulnerability_ticks(),
                should_cause_side_effects: took_full_damage,
                reductions: crate::plugin::api::events::living::DamageReductions {
                    invulnerability: container.reduction(Reduction::Invulnerability),
                    armor: container.reduction(Reduction::Armor),
                    magic: container.reduction(Reduction::Enchantments)
                        + container.reduction(Reduction::MobEffects),
                    absorption: container.reduction(Reduction::Absorption),
                    innate_resistance: container.reduction(Reduction::InnateResistance),
                },
                container,
            }
        });
        true
    }

    /// Vanilla `LivingEntity.actuallyHurt`: armor, enchantments and effects, then absorption and
    /// health. A mob that overrides it through `Mob::actually_hurt` calls this first. The
    /// `container` holds the damage of the hit, and `NeoForge` takes every reduction through it.
    #[expect(clippy::too_many_lines)]
    pub(crate) fn actually_hurt(
        &self,
        caller: &dyn EntityBase,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        container: &mut DamageContainer,
    ) {
        let world = self.entity.world.load();
        let damage = container.new_damage();
        let damage_after_armor =
            self.get_damage_after_armor_absorb(caller, damage, &damage_type, source);
        container.set_reduction(Reduction::Armor, damage - damage_after_armor);
        let damage_after_magic = self.get_damage_after_magic_absorb(
            container,
            container.new_damage(),
            &damage_type,
            caller,
            cause.or(source),
        );
        // `Witch.getDamageAfterMagicAbsorb` reduces the local value that the vanilla steps
        // returned, not the damage of the container.
        if let Some(resisted) = caller.get_mob().and_then(|mob| {
            mob.innate_damage_resistance(damage_type, damage_after_magic, cause.or(source))
        }) {
            container.set_reduction(Reduction::InnateResistance, resisted);
        }
        let effective_amount = container.new_damage();
        // `NeoForge` `actuallyHurt`: `LivingDamageEvent.Pre` sets the damage for the absorption
        // and the health.
        let position = container.position;
        crate::plugin::living_events::damage_pre(
            self,
            || {
                crate::plugin::living_events::damage_source(
                    self,
                    damage_type,
                    position,
                    source,
                    cause,
                )
            },
            container,
        );
        container.capture_inflicted_damage();
        // The functions of the absorption reduction can change the split between the absorption
        // and the health, so the reduction comes first.
        let damage_amount = container.new_damage();
        let current_abs = self.absorption.load();
        container.set_reduction(Reduction::Absorption, damage_amount.min(current_abs));
        let absorbed_damage = damage_amount.min(container.reduction(Reduction::Absorption));
        let dmg_to_health = container.new_damage();

        if absorbed_damage > 0.0 {
            let new_abs = (current_abs - absorbed_damage).max(0.0);
            self.set_absorption(new_abs);

            if let Some(player) = caller.get_player() {
                player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::DamageAbsorbed as i32,
                    (absorbed_damage * 10.0).round() as i32,
                );
            }

            if let Some(attacker_player) = cause.or(source).and_then(|c| c.get_player()) {
                attacker_player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::DamageDealtAbsorbed as i32,
                    (absorbed_damage * 10.0).round() as i32,
                );
            }
        }

        let max_h = self.get_max_health();
        let new_health = (self.health.load() - dmg_to_health).clamp(0.0, max_h);

        if dmg_to_health > 0.0 {
            if let Some(player) = caller.get_player() {
                if damage_type.exhaustion > 0.0 {
                    player.add_exhaustion(damage_type.exhaustion);
                }
                player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::DamageTaken as i32,
                    (dmg_to_health * 10.0).round() as i32,
                );
            }

            if new_health > 0.0 {
                self.set_health(new_health);
            } else {
                // Defer network sync of `0.0` until `check_totem_death_protection` runs, so a
                // Totem rescue sends `1.0` directly without a spurious `0.0` death packet.
                self.health.store(0.0);
            }

            if let Some(attacker_player) = cause.or(source).and_then(|c| c.get_player()) {
                attacker_player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::DamageDealt as i32,
                    (dmg_to_health * 10.0).round() as i32,
                );
                self.set_last_hurt_by_player(Some(attacker_player.gameprofile.id));
            }
        }

        if dmg_to_health > 0.0 || absorbed_damage > 0.0 {
            let current_tick = world.get_world_age();
            let fall_location = FallLocation::get_current_fall_location(self, &world);
            let fall_distance = self.entity.fall_distance.load();

            {
                let mut tracker = self
                    .combat_tracker
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                tracker.record_damage(
                    current_tick,
                    self.health.load() > 0.0 && !self.dead.load(Relaxed),
                    fall_distance,
                    fall_location,
                    damage_type,
                    effective_amount,
                    source,
                    cause,
                );
            }
        }
        if dmg_to_health > 0.0 {
            self.entity
                .emit_own_game_event(caller, GameEvent::EntityDamage);
        }
    }

    pub fn damage(&self, caller: &dyn EntityBase, amount: f32, damage_type: DamageType) -> bool {
        self.damage_with_context(caller, amount, damage_type, None, None, None)
    }

    /// Vanilla `LivingEntity.knockback`.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn knockback(
        &self,
        caller: &dyn EntityBase,
        strength: f64,
        x: f64,
        z: f64,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        damage: f32,
    ) {
        if caller.get_mob().is_some_and(|mob| {
            mob.mob_knockback(
                strength,
                x,
                z,
                cause.or(source).map(EntityBase::get_entity),
                damage,
                false,
            )
        }) {
            return;
        }
        // NeoForge fires `LivingKnockBackEvent` in `LivingEntity.knockback`, which a mob override
        // replaces.
        let Some((strength, x, z)) =
            crate::plugin::living_events::knockback(caller, strength, x, z)
        else {
            return;
        };
        let resistance = self.get_attribute_value(&Attributes::KNOCKBACK_RESISTANCE);
        self.entity.apply_knockback(
            knockback_after_resistance(strength, resistance),
            x,
            z,
            source.map(EntityBase::get_entity),
        );
    }

    /// Vanilla `LivingEntity.dealDefaultKnockback`.
    // Callers pass the hit point as `position` for projectiles, so the source entity goes first.
    pub(crate) fn deal_default_knockback(
        &self,
        caller: &dyn EntityBase,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
        damage: f32,
    ) {
        let target_pos = self.entity.pos.load();
        let (dx, dz) = if let Some((x, z)) =
            source.and_then(|source| source.hurt_knockback_direction(&self.entity))
        {
            (-x, -z)
        } else {
            source
                .map(|source| source.get_entity().pos.load())
                .or(position)
                .map_or((0.0, 0.0), |pos| {
                    (pos.x - target_pos.x, pos.z - target_pos.z)
                })
        };
        self.knockback(caller, 0.4, dx, dz, source, cause, damage);
    }
}

impl EntityBase for LivingEntity {
    fn damage_with_context(
        &self,
        caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        self.damage_with_context(caller, amount, damage_type, position, source, cause)
    }

    fn tick_in_void(&self, dyn_self: &dyn EntityBase) {
        dyn_self.damage(dyn_self, 4.0, DamageType::OUT_OF_WORLD);
    }

    fn get_gravity(&self) -> f64 {
        self.get_attribute_value(&Attributes::GRAVITY)
    }

    /// Advances the living entity by one tick: base entity tick, movement and
    /// physics while alive (still applied during the 20-tick death animation so
    /// knockback lands), velocity coalescing, status effects, void damage, and
    /// death-animation completion.
    #[allow(clippy::too_many_lines)]
    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let is_player = self.entity.entity_type == &EntityType::PLAYER;
        // Vanilla `ServerEntity.sendChanges` runs after this tick's travel. Leave
        // `velocity_dirty` / `sync_velocity` for the tracker so knockback sends
        // post-friction motion together with the new position.

        // Vanilla `LivingEntity.onAttributeUpdated(SCALE)`: resize when the attribute moves.
        self.update_scale();

        let pre_tick_pos = self.entity.last_pos.load();
        self.swing_state.tick();
        self.entity.tick(caller, server);
        self.tick_last_hurt_by_mob();
        if let Some(mob) = caller.get_mob() {
            mob.tick_ambient_sound();
            mob.base_tick();
        }
        let arrow_count = self.get_arrow_count();
        if Self::tick_stuck_count(arrow_count, &self.remove_arrow_time) {
            self.set_arrow_count(arrow_count - 1);
        }
        let stinger_count = self.get_stinger_count();
        if Self::tick_stuck_count(stinger_count, &self.remove_stinger_time) {
            self.set_stinger_count(stinger_count - 1);
        }
        self.detect_equipment_updates(caller);
        if let Some(player) = caller.get_player() {
            player.wake_when_the_bed_is_gone();
        }

        // Only tick movement if the entity is alive. This prevents a dead "corpse"
        // from continuing to be simulated (accumulating fall_distance/velocity).
        // Movement continues during the death animation so knockback is applied.
        let is_alive = !self.dead.load(Relaxed) && self.health.load() > 0.0;
        let in_death_animation = self.health.load() <= 0.0
            && self.death_time.load(Relaxed)
                < caller.get_mob().map_or(20, Mob::mob_death_animation_ticks);
        if is_alive || in_death_animation {
            let _ = self.current_impulse_context_reset_grace_time.fetch_update(
                Relaxed,
                Relaxed,
                |grace_time| (grace_time > 0).then_some(grace_time - 1),
            );
        }
        if (is_alive || in_death_animation) && !is_player {
            let before_travel_box = self.entity.bounding_box.load();
            if !caller.get_mob().is_some_and(Mob::override_ai_step) {
                self.tick_movement(caller);
            }
            if self.entity.is_removed() {
                return;
            }
            // Vanilla-like order: freeze logic runs after movement/collisions.
            self.entity.tick_frozen(caller);
            if self.auto_spin_attack_ticks.load(Relaxed) > 0 {
                self.auto_spin_attack_ticks.fetch_sub(1, Relaxed);
                self.check_auto_spin_attack(
                    caller,
                    before_travel_box,
                    self.entity.bounding_box.load(),
                );
            }
        } else if is_alive {
            // Vanilla `aiStep`: tiny leftovers stop before travel
            self.entity.check_zero_velo();
            // Vanilla server `travel` for a player, which has no input. Unsent knockback
            // goes out undecayed.
            if !self.entity.sync_velocity.load(Ordering::SeqCst) {
                let old_y = self.entity.velocity.load().y;
                let friction = self.travel(caller);
                let player = caller.get_player();
                if let Some(player) = player {
                    player.tick_push_residual(friction);
                }
                // Vanilla `Player.travel` while flying keeps 0.6 of the old vertical speed
                if player.is_some_and(super::player::Player::is_flying) {
                    let velo = self.entity.velocity.load();
                    self.entity
                        .velocity
                        .store(Vector3::new(velo.x, old_y * 0.6, velo.z));
                }
            }

            let suffocating = self.entity.apply_effects_from_blocks(caller);
            // Vanilla `LivingEntity.isInWall`: sleeping entities are never in a wall.
            if suffocating
                && !caller
                    .get_player()
                    .is_some_and(super::player::Player::is_sleeping)
            {
                caller.damage(caller, 1.0, DamageType::IN_WALL);
            }

            // Players push from `World::tick` once all players ticked
            self.entity.tick_frozen(caller);
            if self.auto_spin_attack_ticks.load(Relaxed) > 0 {
                self.auto_spin_attack_ticks.fetch_sub(1, Relaxed);
                let before_travel_box = BoundingBox::new_from_pos(
                    pre_tick_pos.x,
                    pre_tick_pos.y,
                    pre_tick_pos.z,
                    &self.entity.entity_dimension.load(),
                );
                self.check_auto_spin_attack(
                    caller,
                    before_travel_box,
                    self.entity.bounding_box.load(),
                );
            }
        } else if self.is_auto_spin_attack() {
            self.stop_auto_spin_attack();
        }

        crate::enchantment::EnchantmentHelper::tick_effects(caller, self);
        crate::enchantment::EnchantmentHelper::stop_stale_location_effects(caller, self);

        let current_block_pos = self.entity.block_pos.load();
        if is_alive && self.last_block_pos.load() != Some(current_block_pos) {
            self.last_block_pos.store(Some(current_block_pos));
            self.on_changed_block(caller, current_block_pos);
        }

        self.tick_effects();

        if self.item_use_time.load(Ordering::Relaxed) != 0 {
            self.refresh_item_in_use(caller);
        }
        let use_finishes = crate::plugin::living_events::use_item_tick(self);
        let remaining_use_ticks = self.item_use_time.load(Ordering::Relaxed);
        if remaining_use_ticks > 0 {
            let item_in_use = self
                .item_in_use
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(item) = item_in_use.as_ref() {
                server
                    .item_registry
                    .on_use_tick(item, caller, remaining_use_ticks);
            }
        }

        if caller.get_player().is_none() {
            let remaining_use_ticks = self.item_use_time.load(Ordering::Relaxed);
            if remaining_use_ticks > 0 {
                let item_in_use = self
                    .item_in_use
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(item) = item_in_use
                    && item
                        .get_data_component::<ConsumableImpl>()
                        .is_some_and(|consumable| {
                            consumable.should_emit_particles_and_sounds(remaining_use_ticks)
                        })
                {
                    self.play_consume_sound(caller, &item);
                }
            }
        }

        // Current active item
        if use_finishes
            || self.item_use_time.load(Ordering::Relaxed) > 0
                && self.item_use_time.fetch_sub(1, Ordering::Relaxed) <= 1
        {
            self.complete_using_item(caller);
        }

        if self.hurt_cooldown.load(Relaxed) > 0 {
            self.hurt_cooldown.fetch_sub(1, Relaxed);
        }

        if self.last_hurt_by_player_memory_time.load(Relaxed) > 0 {
            self.last_hurt_by_player_memory_time.fetch_sub(1, Relaxed);
        } else {
            self.last_hurt_by_player.store(None);
        }

        self.refresh_dirty_attributes(caller);

        if self.health.load() <= 0.0 && caller.get_mob().is_none_or(Mob::uses_default_death_timer) {
            let time = self
                .death_time
                .fetch_update(Relaxed, Relaxed, |time| Some(time.saturating_add(1)))
                .unwrap_or_else(|time| time)
                .saturating_add(1);
            if caller.get_mob().is_some_and(|mob| mob.mob_tick_death(time)) {
                return;
            }
            if self.entity.entity_type == &EntityType::PLAYER {
                // Bedrock keeps a dead remote player actor in its death pose.
                // Remove Java players after the animation so respawn can
                // recreate a live, interactable actor with the same identity.
                if time == 10 {
                    self.entity
                        .world
                        .load()
                        .despawn_dead_java_player_for_bedrock(&self.entity);
                }
                // Players remain part of the world until their client requests a
                // respawn. Removing one here breaks reconnecting while dead.
                return;
            }
            // Vanilla `LivingEntity.tickDeath` sends the POOF (60) particle event
            // once the death animation finished; the death event (3) was already
            // broadcast in `on_death`. Sending it again here would restart the
            // client-side death animation.
            if time >= 20 && !self.entity.removed.swap(true, Ordering::Relaxed) {
                self.entity.world.load().send_entity_status(
                    &self.entity,
                    EntityStatus::Poof,
                    ActorEventID::GroundDust,
                );
                self.entity.remove();
            }
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(self)
    }

    fn is_pushable(&self) -> bool {
        self.can_be_pushed(EntityBase::on_climbable(self))
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `NeoForgeMod.GLIDER_COMPONENT_FLIGHT_MODIFIER`.
pub const GLIDER_COMPONENT_FLIGHT_MODIFIER_ID: &str = "neoforge:glider_component_flight";
const LAST_HURT_BY_PLAYER_MEMORY_TIME: i32 = 100;
/// Ticks of the hurt animation; the damage cooldown runs twice as long.
const HURT_DURATION: i32 = 10;

/// The stack of `slot` in `stacks`, which has only the slots that hold an item.
pub(crate) fn stack_in(stacks: &[(i8, ItemStack)], slot: i8) -> &ItemStack {
    stacks
        .iter()
        .find(|(other, _)| *other == slot)
        .map_or(ItemStack::EMPTY, |(_, stack)| stack)
}

/// [`ItemStack::are_equal`], and also `true` for two stacks with a NaN in a component. Such a stack
/// does not equal itself, so the equipment diff sends it in each tick.
pub(crate) fn is_same_stack(first: &ItemStack, second: &ItemStack) -> bool {
    first.are_equal(second) || !first.are_equal(first) && !second.are_equal(second)
}

/// Vanilla `EquipmentSlot.VALUES`: the order of the equipment diff.
pub(crate) static EQUIPMENT_SLOTS: [EquipmentSlot; 8] = [
    EquipmentSlot::MAIN_HAND,
    EquipmentSlot::OFF_HAND,
    EquipmentSlot::FEET,
    EquipmentSlot::LEGS,
    EquipmentSlot::CHEST,
    EquipmentSlot::HEAD,
    EquipmentSlot::BODY,
    EquipmentSlot::SADDLE,
];

pub const SPEED_MODIFIER_SPRINTING_ID: &str = "minecraft:sprinting";
pub const SPEED_MODIFIER_SPRINTING_AMOUNT: f64 = 0.300_000_011_920_928_96;

impl LivingEntity {
    pub fn set_sprinting(&self, is_sprinting: bool) {
        self.entity.set_sprinting(is_sprinting);
        self.update_attribute(&Attributes::MOVEMENT_SPEED, |speed| {
            speed.remove_modifier(SPEED_MODIFIER_SPRINTING_ID);
            if is_sprinting {
                speed.add_or_replace_modifier(Modifier {
                    id: SPEED_MODIFIER_SPRINTING_ID.to_string(),
                    amount: SPEED_MODIFIER_SPRINTING_AMOUNT,
                    operation: ModifierOperation::MultiplyTotal,
                });
            }
        });
        crate::entity::attributes::send_attribute_updates_for_living(
            self,
            vec![Attributes::MOVEMENT_SPEED],
        );
    }

    #[must_use]
    pub fn get_block_speed_factor(&self) -> f32 {
        let efficiency = self.get_attribute_value(&Attributes::MOVEMENT_EFFICIENCY) as f32;
        let super_factor = self.entity.get_block_speed_factor();
        super_factor + efficiency * (1.0 - super_factor)
    }

    pub(crate) fn consume_food_and_effects(&self, caller: &dyn EntityBase, item: &ItemStack) {
        self.on_consume_food(caller, item);

        if caller.get_player().is_none() && item.get_data_component::<ConsumableImpl>().is_some() {
            self.play_consume_sound(caller, item);
        }
        self.apply_consumable_effects(caller, item);

        if item
            .get_data_component::<pumpkin_data::data_component_impl::PotionContentsImpl>()
            .is_some()
        {
            let effects = crate::item::potion::PotionContents::read_potion_effects(item);
            crate::item::potion::PotionContents::apply_effects_to(
                self,
                effects,
                1.0,
                crate::item::potion::PotionApplicationSource::Normal,
                None,
                None,
            );
        }

        if let Some(ominous) = item
            .get_data_component::<pumpkin_data::data_component_impl::OminousBottleAmplifierImpl>()
        {
            self.add_effect(Effect {
                effect_type: &StatusEffect::BAD_OMEN,
                duration: 120_000,
                amplifier: ominous.amplifier.clamp(0, 4) as u8,
                ambient: false,
                show_particles: false,
                show_icon: true,
                blend: false,
            });
        }

        if let Some(stew) = item
            .get_data_component::<pumpkin_data::data_component_impl::SuspiciousStewEffectsImpl>()
        {
            for entry in stew.effects.iter() {
                if let Some(effect_type) = StatusEffect::from_minecraft_name(&entry.effect) {
                    self.add_effect(Effect {
                        effect_type,
                        duration: entry.duration,
                        amplifier: 0,
                        ambient: false,
                        show_particles: true,
                        show_icon: true,
                        blend: false,
                    });
                }
            }
        }
        if let Some(consumable) = item.get_data_component::<ConsumableImpl>() {
            let event = if consumable.animation == ConsumeAnimation::Drink {
                GameEvent::Drink
            } else {
                GameEvent::Eat
            };
            self.entity.emit_own_game_event(caller, event);
        }
    }

    pub(crate) fn apply_use_remainder(
        consumed_template: &ItemStack,
        mut stack: ItemStack,
        is_creative: bool,
        on_extra: impl FnMut(ItemStack),
    ) -> ItemStack {
        let stack_count_before_using = stack.item_count;
        if !is_creative {
            stack.decrement(1);
        }
        match consumed_template.get_data_component::<UseRemainderImpl>() {
            Some(use_remainder) => use_remainder.convert_into_remainder(
                stack,
                stack_count_before_using,
                is_creative,
                on_extra,
            ),
            None => stack,
        }
    }

    fn play_consume_sound(&self, caller: &dyn EntityBase, item: &ItemStack) {
        let Some(consumable) = item.get_data_component::<ConsumableImpl>() else {
            return;
        };
        if self.entity.is_silent() {
            return;
        }
        let mut rng = rand::rng();
        let (volume, pitch) = if consumable.animation == ConsumeAnimation::Drink {
            (0.5, 0.9 + rng.random::<f32>() * 0.1)
        } else {
            (
                if rng.random::<bool>() { 0.5 } else { 1.0 },
                0.2f32.mul_add(rng.random::<f32>() - rng.random::<f32>(), 1.0),
            )
        };
        let world = self.entity.world.load();
        let pos = self.entity.pos.load();
        let category = caller.sound_source();
        match caller.get_mob().and_then(|mob| mob.mob_consume_sound(item)) {
            Some(sound) => world.play_sound_fine(sound, category, &pos, volume, pitch),
            None => {
                if let Some(sound_event) = &consumable.sound_event {
                    world.play_sound_event_fine(sound_event, category, &pos, volume, pitch);
                }
            }
        }
    }

    fn on_consume_food(&self, caller: &dyn EntityBase, item: &ItemStack) {
        let Some(food) = item.get_data_component::<FoodImpl>() else {
            return;
        };
        if let Some(player) = caller.get_player() {
            let world = self.entity.world.load();
            let pos = self.entity.pos.load();
            let mut rng = rand::rng();
            if let Some(sound_event) = item
                .get_data_component::<ConsumableImpl>()
                .and_then(|consumable| consumable.sound_event.as_ref())
            {
                world.play_sound_event_fine(
                    sound_event,
                    SoundCategory::Neutral,
                    &pos,
                    1.0,
                    rng.triangle(1.0, 0.4) as f32,
                );
            }
            player
                .hunger_manager
                .eat(player, food.nutrition as u8, food.saturation);
            world.play_sound_fine(
                Sound::EntityPlayerBurp,
                SoundCategory::Players,
                &pos,
                0.5,
                rng.random_range(0.9..1.0),
            );
            world.play_bedrock_level_sound("burp", &pos, -1);
        }
    }

    /// Applies data-driven `apply_effects` consume effects after an item completes use.
    /// Vanilla: `Consumable.onConsume` invokes every configured effect server-side.
    fn apply_consumable_effects(&self, caller: &dyn EntityBase, item: &ItemStack) {
        let Some(consumable) = item.get_data_component::<ConsumableImpl>() else {
            return;
        };
        self.apply_consume_effects_slice(caller, &consumable.effects);
    }

    /// Executes a slice of `ConsumeEffect`s on `self` (shared by `Consumable` and `DeathProtection`).
    fn apply_consume_effects_slice(&self, caller: &dyn EntityBase, effects: &[ConsumeEffect]) {
        for consume_effect in effects {
            match consume_effect {
                ConsumeEffect::ApplyEffects((effects, probability)) => {
                    if !consume_effect_probability_applies(*probability, rand::random()) {
                        continue;
                    }

                    for effect in effects.iter() {
                        let Some(effect_type) =
                            StatusEffect::from_minecraft_name(&effect.effect_id)
                        else {
                            continue;
                        };
                        let Ok(amplifier) = u8::try_from(effect.amplifier) else {
                            continue;
                        };

                        self.add_effect(Effect {
                            effect_type,
                            duration: effect.duration,
                            amplifier,
                            ambient: effect.ambient,
                            show_particles: effect.show_particles,
                            show_icon: effect.show_icon,
                            blend: false,
                        });
                    }
                }
                ConsumeEffect::ClearAllEffects => {
                    self.reset_effects_and_attributes();
                }
                ConsumeEffect::RemoveEffects(idset) => {
                    if let pumpkin_data::data_component_impl::IDSet::IDs(ids) = idset {
                        for effect_type in ids.iter() {
                            self.remove_effect(effect_type);
                        }
                    }
                }
                ConsumeEffect::TeleportRandomly { diameter, .. } => {
                    // Java Edition dismounts the consumer before random teleport attempts.
                    if let Some(vehicle) = caller.get_entity().get_vehicle() {
                        vehicle
                            .get_entity()
                            .remove_passenger_before_teleport(caller.get_entity().entity_id);
                        if caller.get_entity().has_vehicle() {
                            continue;
                        }
                    }

                    let center = self.entity.pos.load();
                    let Some(pos) = self.find_random_teleport_target(*diameter) else {
                        continue;
                    };
                    let (yaw, pitch) = (self.entity.yaw.load(), self.entity.pitch.load());
                    let world = self.entity.world.load_full();
                    let Some(destination) = caller.teleport_with_cause(
                        pos,
                        Some(yaw),
                        Some(pitch),
                        world.clone(),
                        TeleportCause::ConsumableEffect,
                    ) else {
                        continue;
                    };
                    if destination != center {
                        self.entity.fall_distance.store(0.0);
                        self.reset_current_impulse_context();
                        // Vanilla broadcasts entity event 46 (teleport particles) on success.
                        world.send_entity_status(
                            &self.entity,
                            EntityStatus::Teleport,
                            ActorEventID::None,
                        );
                        world.game_event(Some(caller), GameEvent::Teleport, center);
                        // Since 26.4 (MC-313358) a silent entity makes no teleport sound.
                        if !self.entity.is_silent() {
                            let (sound, category) =
                                if caller.get_entity().entity_type == &EntityType::FOX {
                                    (Sound::EntityFoxTeleport, SoundCategory::Neutral)
                                } else {
                                    (Sound::ItemChorusFruitTeleport, SoundCategory::Players)
                                };
                            world.play_sound(sound, category, &destination);
                        }
                    }
                }
                ConsumeEffect::PlaySound(sound) => {
                    if let pumpkin_data::data_component_impl::IdOr::Id(sound) = sound {
                        self.entity.world.load().play_sound(
                            *sound,
                            SoundCategory::Neutral,
                            &self.entity.pos.load(),
                        );
                    }
                }
            }
        }
    }

    /// Teleports to the first standable block at or below the target, when the spot is free.
    pub fn random_teleport(
        &self,
        caller: &dyn EntityBase,
        target: Vector3<f64>,
        show_particles: bool,
        is_invalid: impl Fn(&pumpkin_data::Block) -> bool,
    ) -> bool {
        let entity = &self.entity;
        let world = entity.world.load_full();
        let (x, z) = world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clamp_to_bound(target.x, target.z);
        let block_x = x.floor() as i32;
        let block_z = z.floor() as i32;
        let min_y = world.dimension.min_y;
        let mut block_y = target.y.floor() as i32;
        let column_pos = BlockPos::new(
            block_x,
            block_y.clamp(min_y, min_y + world.dimension.height - 1),
            block_z,
        );
        if !world.is_loaded(&column_pos) {
            return false;
        }

        // Walks down to the first block an entity can stand on, keeping the fractional Y.
        let mut y = target.y;
        let ground = loop {
            if block_y <= min_y {
                return false;
            }
            block_y -= 1;
            let block = world.get_block(&BlockPos::new(block_x, block_y, block_z));
            if block.has_tag(&tag::Block::MINECRAFT_ENTITIES_CAN_TELEPORT_TO) {
                break block;
            }
            y -= 1.0;
        };
        if is_invalid(ground) {
            return false;
        }
        let bounding_box = BoundingBox::new_from_pos(x, y, z, &entity.entity_dimension.load());
        if !world.is_space_empty(bounding_box)
            || !world.no_entity_collision(Some(caller), bounding_box)
            || world.contains_any_liquid(bounding_box)
            || BlockPos::iterate(bounding_box.min_block_pos(), bounding_box.max_block_pos())
                .any(|pos| is_invalid(world.get_block(&pos)))
        {
            return false;
        }
        if caller
            .get_mob()
            .is_some_and(|mob| !mob.can_randomly_teleport_to(x, y, z))
        {
            return false;
        }

        let new_pos = Vector3::new(x, y, z);
        if let Some(server) = world.server.upgrade() {
            let mut event =
                crate::plugin::api::events::entity::entity_teleport::EntityTeleportEvent::new(
                    entity.entity_id,
                    entity.pos.load(),
                    new_pos,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return false;
            }
        }
        entity.teleport(new_pos, None, None, &world);
        if show_particles {
            world.send_entity_status(entity, EntityStatus::Teleport, ActorEventID::None);
        }
        if let Some(mob) = caller.get_mob() {
            mob.get_mob_entity().steered().navigator().stop();
        }
        true
    }

    fn find_random_teleport_target(&self, diameter: f32) -> Option<Vector3<f64>> {
        let center = self.entity.pos.load();
        let world = self.entity.world.load();
        let bottom_y = world.get_bottom_y();
        let top_y = world.get_top_y();
        let dimensions = self.entity.entity_dimension.load();
        let mut rng = rand::rng();

        'attempts: for _ in 0..Self::RANDOM_TELEPORT_ATTEMPTS {
            let target_x = random_teleport_coordinate(center.x, diameter, rng.random());
            let target_z = random_teleport_coordinate(center.z, diameter, rng.random());
            let sampled_y = random_teleport_coordinate(center.y, diameter, rng.random())
                .clamp(f64::from(bottom_y + 1), f64::from(top_y));
            let mut block_y = sampled_y.floor() as i32;
            let block_x = target_x.floor() as i32;
            let block_z = target_z.floor() as i32;

            loop {
                if block_y <= bottom_y {
                    continue 'attempts;
                }

                let below = BlockPos::new(block_x, block_y - 1, block_z);
                let Some(below_state) = world.get_block_state_if_loaded(&below) else {
                    continue 'attempts;
                };
                if below_state.is_solid() {
                    break;
                }
                block_y -= 1;
            }

            let target = Vector3::new(target_x, f64::from(block_y), target_z);
            let bounding_box = BoundingBox::new_from_pos(target.x, target.y, target.z, &dimensions);

            for block_pos in
                BlockPos::iterate(bounding_box.min_block_pos(), bounding_box.max_block_pos())
            {
                if world.get_block_state_if_loaded(&block_pos).is_none()
                    || world.get_fluid(&block_pos).id != Fluid::EMPTY.id
                {
                    continue 'attempts;
                }
            }

            if world.is_space_empty(bounding_box) {
                return Some(target);
            }
        }

        None
    }

    /// Mirrors vanilla `LivingEntity.getVisibilityPercent`.
    #[must_use]
    pub fn visibility_percent(&self, targeting: Option<&dyn EntityBase>) -> f64 {
        use pumpkin_data::data_component_impl::{IDSet, MobVisibilityImpl};

        let targeting_entity_type = targeting.map(|entity| entity.get_entity().entity_type);
        let mut percent = 1.0;
        if self.entity.is_sneaking() {
            percent *= 0.8;
        }
        let equipment = self
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self
            .entity
            .invisible
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            let worn = [
                EquipmentSlot::HEAD,
                EquipmentSlot::CHEST,
                EquipmentSlot::LEGS,
                EquipmentSlot::FEET,
            ]
            .iter()
            .filter(|slot| !equipment.get(slot).is_empty())
            .count();
            // Clamped in f32 like vanilla's `0.1F`.
            let cover = (worn as f32 / 4.0).max(0.1);
            percent *= 0.7 * f64::from(cover);
        }
        if let Some(target_type) = targeting_entity_type {
            for slot in [
                EquipmentSlot::MAIN_HAND,
                EquipmentSlot::OFF_HAND,
                EquipmentSlot::FEET,
                EquipmentSlot::LEGS,
                EquipmentSlot::CHEST,
                EquipmentSlot::HEAD,
                EquipmentSlot::BODY,
                EquipmentSlot::SADDLE,
            ] {
                let stack = equipment.get(&slot);
                if let Some(mob_visibility) = stack.get_data_component::<MobVisibilityImpl>()
                    && let Some(equippable) = stack.get_data_component::<EquippableImpl>()
                    && *equippable.slot == slot
                {
                    let matches_target = match &mob_visibility.targeting_entity_types {
                        IDSet::Tag(tag) => target_type.is_tagged_with(tag).unwrap_or(false),
                        IDSet::IDs(ids) => ids.iter().any(|id| id.id == target_type.id),
                    };
                    if matches_target {
                        percent *= f64::from(mob_visibility.visibility);
                    }
                }
            }
        }
        drop(equipment);
        let percent = crate::plugin::living_events::visibility(self, targeting, percent);
        percent.clamp(0.0, 10.0)
    }
}

fn random_teleport_coordinate(center: f64, diameter: f32, random: f64) -> f64 {
    center + (random - 0.5) * f64::from(diameter)
}

pub(crate) fn attributes_by_id(id: u8) -> Option<&'static Attributes> {
    Attributes::from_id(id)
}

fn push_unique_attribute(touched: &mut Vec<Attributes>, attr: &Attributes) {
    if !touched.iter().any(|existing| existing.id == attr.id) {
        touched.push(attr.clone());
    }
}

pub(crate) const fn attribute_modifier_slot_matches(
    modifier_slot: &AttributeModifierSlot,
    equipment_slot: &EquipmentSlot,
) -> bool {
    match modifier_slot {
        AttributeModifierSlot::Any => true,
        AttributeModifierSlot::MainHand => matches!(equipment_slot, EquipmentSlot::MainHand(_)),
        AttributeModifierSlot::OffHand => matches!(equipment_slot, EquipmentSlot::OffHand(_)),
        AttributeModifierSlot::Hand => {
            matches!(
                equipment_slot,
                EquipmentSlot::MainHand(_) | EquipmentSlot::OffHand(_)
            )
        }
        AttributeModifierSlot::Feet => matches!(equipment_slot, EquipmentSlot::Feet(_)),
        AttributeModifierSlot::Legs => matches!(equipment_slot, EquipmentSlot::Legs(_)),
        AttributeModifierSlot::Chest => matches!(equipment_slot, EquipmentSlot::Chest(_)),
        AttributeModifierSlot::Head => matches!(equipment_slot, EquipmentSlot::Head(_)),
        AttributeModifierSlot::Armor => matches!(
            equipment_slot,
            EquipmentSlot::Feet(_)
                | EquipmentSlot::Legs(_)
                | EquipmentSlot::Chest(_)
                | EquipmentSlot::Head(_)
                | EquipmentSlot::Body(_)
        ),
        AttributeModifierSlot::Body => matches!(equipment_slot, EquipmentSlot::Body(_)),
        AttributeModifierSlot::Saddle => matches!(equipment_slot, EquipmentSlot::Saddle(_)),
    }
}

pub const INFINITE_DURATION: i32 = -1;
const EFFECT_RESEND_INTERVAL: i32 = 600;

struct MergedEffect {
    active: Effect,
    changed: bool,
    added: bool,
}

const fn is_shorter_duration_than(effect: &Effect, other: &Effect) -> bool {
    effect.duration != INFINITE_DURATION
        && (effect.duration < other.duration || other.duration == INFINITE_DURATION)
}

/// `chain` holds the active effect followed by its hidden effects.
fn update_effect(chain: &mut Vec<Effect>, index: usize, take_over: &Effect) -> bool {
    let mut changed = false;
    if take_over.amplifier > chain[index].amplifier {
        if is_shorter_duration_than(take_over, &chain[index]) {
            let hidden = chain[index].clone();
            chain.insert(index + 1, hidden);
        }
        chain[index].amplifier = take_over.amplifier;
        chain[index].duration = take_over.duration;
        changed = true;
    } else if is_shorter_duration_than(&chain[index], take_over) {
        if take_over.amplifier == chain[index].amplifier {
            chain[index].duration = take_over.duration;
            changed = true;
        } else if index + 1 == chain.len() {
            chain.push(take_over.clone());
        } else {
            update_effect(chain, index + 1, take_over);
        }
    }

    let effect = &mut chain[index];
    if (!take_over.ambient && effect.ambient) || changed {
        effect.ambient = take_over.ambient;
        changed = true;
    }
    if take_over.show_particles != effect.show_particles {
        effect.show_particles = take_over.show_particles;
        changed = true;
    }
    if take_over.show_icon != effect.show_icon {
        effect.show_icon = take_over.show_icon;
        changed = true;
    }
    changed
}

/// Vanilla `MobEffectInstance.endsWithin`.
#[must_use]
pub(crate) const fn ends_within(duration: i32, ticks: i32) -> bool {
    duration != INFINITE_DURATION && duration <= ticks
}

const fn has_remaining_duration(effect: &Effect) -> bool {
    effect.duration == INFINITE_DURATION || effect.duration > 0
}

const fn tick_down_duration(effect: &mut Effect) {
    if effect.duration > 0 {
        effect.duration -= 1;
    }
}

/// Mirrors vanilla's strict `random < probability` consume-effect gate.
const fn consume_effect_probability_applies(probability: f32, random: f32) -> bool {
    random < probability
}

#[cfg(test)]
mod consumable_effect_tests {
    use super::{consume_effect_probability_applies, random_teleport_coordinate};

    #[test]
    fn consumable_effect_probability_matches_vanilla_strict_threshold() {
        assert!(!consume_effect_probability_applies(0.0, 0.0));
        assert!(consume_effect_probability_applies(1.0, 0.999));
        assert!(consume_effect_probability_applies(0.5, 0.499));
        assert!(!consume_effect_probability_applies(0.5, 0.5));
    }

    #[test]
    fn random_teleport_coordinate_uses_full_diameter() {
        assert_eq!(random_teleport_coordinate(10.0, 16.0, 0.0), 2.0);
        assert_eq!(random_teleport_coordinate(10.0, 16.0, 0.5), 10.0);
        assert_eq!(random_teleport_coordinate(10.0, 16.0, 1.0), 18.0);
    }
}
pub(crate) fn prevents_armor_change(stack: &ItemStack) -> bool {
    stack.get_all_enchantments().is_some_and(|enchantments| {
        enchantments
            .enchantment
            .iter()
            .any(|(enchantment, level)| *level > 0 && enchantment.effects.prevent_armor_change)
    })
}

pub(crate) fn prevents_equipment_drop(stack: &ItemStack) -> bool {
    stack.get_all_enchantments().is_some_and(|enchantments| {
        enchantments
            .enchantment
            .iter()
            .any(|(enchantment, level)| *level > 0 && enchantment.effects.prevent_equipment_drop)
    })
}

#[must_use]
pub fn source_weapon_item(source: Option<&dyn EntityBase>) -> Option<ItemStack> {
    let source = source?;
    if let Some(arrow) = source
        .cast_any()
        .downcast_ref::<crate::entity::projectile::arrow::ArrowEntity>()
    {
        return arrow.get_weapon_item();
    }
    if let Some(trident) = source
        .cast_any()
        .downcast_ref::<crate::entity::projectile::trident::TridentEntity>()
    {
        return Some(
            trident
                .item_stack
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        );
    }
    if let Some(snowball) = source
        .cast_any()
        .downcast_ref::<crate::entity::projectile::snowball::SnowballEntity>()
    {
        return Some(snowball.item());
    }
    if let Some(ice_ball) = source
        .cast_any()
        .downcast_ref::<crate::entity::projectile::ice_ball::IceBallEntity>()
    {
        return Some(ice_ball.item());
    }
    source
        .get_living_entity()
        .map(|living| living.weapon_item(source))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn mounted_shulker_scale_relocates_until_rider_position_is_restored()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world;
        use crate::entity::mob::shulker::ShulkerEntity;
        use crate::entity::passive::cow::CowEntity;
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let seat = Vector3::new(0.5, 64.25, 0.5);
        let shulker = ShulkerEntity::new(Entity::new(world.clone(), seat, &EntityType::SHULKER));
        world.spawn_entity(shulker.clone());
        let vehicle = Arc::new(Entity::new(world.clone(), seat, &EntityType::COW));
        world.spawn_entity(vehicle.clone());
        vehicle.add_passenger_silently(vehicle.clone(), shulker.clone());
        let living = shulker.get_living_entity().ok_or("missing living entity")?;
        living.entity.set_pos(seat);
        living.entity.first_tick.store(false, Relaxed);
        living.update_attribute(&Attributes::SCALE, |attribute| {
            attribute.base_value = 2.0;
            attribute.mark_dirty();
        });
        living.update_scale();
        assert!(living.entity.pos.load().y < seat.y);
        crate::entity::position_rider(vehicle.as_ref(), shulker.as_ref());
        let restored = living.entity.pos.load();
        crate::entity::position_rider(vehicle.as_ref(), shulker.as_ref());
        assert_eq!(living.entity.pos.load(), restored);
        assert_eq!(living.entity.entity_dimension.load().width, 2.0);
        assert_eq!(living.entity.bounding_box.load().max.y, restored.y + 2.0);

        living.update_attribute(&Attributes::SCALE, |attribute| {
            attribute.base_value = 10.0;
            attribute.mark_dirty();
        });
        living.update_scale();
        assert_eq!(living.entity.entity_dimension.load().width, 3.0);
        assert_eq!(
            living.entity.bounding_box.load().max.x - living.entity.bounding_box.load().min.x,
            3.0
        );

        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(10.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        world.spawn_entity(cow.clone());
        let living = cow.get_living_entity().ok_or("missing living entity")?;
        living.entity.first_tick.store(false, Relaxed);
        living.update_attribute(&Attributes::SCALE, |attribute| {
            attribute.base_value = 2.0;
            attribute.mark_dirty();
        });
        living.update_scale();
        assert!(living.entity.pos.load().y < 64.0);
        world.level.shutdown().await;
        Ok(())
    }

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_blowback_reward_runs_on_the_players_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support, r#type::from_type};
        use pumpkin_data::{Advancement, dimension::Dimension};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Blowback")?;
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);
        let remote_folder = tempfile::tempdir()?;
        let remote =
            test_support::world_in_dimension(&remote_folder, Dimension::THE_NETHER.clone());
        let spawn = |kind| {
            from_type(
                kind,
                Vector3::new(0.5, 64.0, 0.5),
                &remote,
                uuid::Uuid::new_v4(),
            )
        };
        let breeze = spawn(&EntityType::BREEZE);
        let charge = spawn(&EntityType::BREEZE_WIND_CHARGE);
        breeze
            .get_living_entity()
            .ok_or("missing Breeze")?
            .update_death_stats(
                breeze.as_ref(),
                Some(player.as_ref()),
                DamageType::WIND_CHARGE,
                Some(charge.as_ref()),
            );
        let blowback = Advancement::ADVENTURE_BLOWBACK;
        assert!(!player.has_advancement(blowback));
        player.add_experience_points(3);
        player.tick(&server);
        assert!(player.has_advancement(blowback));
        assert_eq!(
            (player.get_experience_level(), player.get_total_experience()),
            pumpkin_util::math::experience::total_to_level_and_points(
                blowback.reward.experience + 3
            )
        );
        remote.level.shutdown().await;
        server.stop();
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn hurt_sound_for_entity_uses_zombie_family_sounds() {
        let cases = [
            (&EntityType::ZOMBIE, Sound::EntityZombieHurt),
            (&EntityType::DROWNED, Sound::EntityDrownedHurt),
            (&EntityType::HUSK, Sound::EntityHuskHurt),
            (
                &EntityType::ZOMBIE_VILLAGER,
                Sound::EntityZombieVillagerHurt,
            ),
        ];

        for (entity_type, expected) in cases {
            assert_eq!(LivingEntity::hurt_sound_for_entity(entity_type), expected);
        }
    }

    #[test]
    fn hurt_sound_for_entity_uses_enderman_hurt_sound() {
        assert_eq!(
            LivingEntity::hurt_sound_for_entity(&EntityType::ENDERMAN),
            Sound::EntityEndermanHurt
        );
    }

    #[test]
    fn hurt_sound_for_entity_uses_skeleton_family_sounds() {
        let cases = [
            (&EntityType::SKELETON, Sound::EntitySkeletonHurt),
            (&EntityType::BOGGED, Sound::EntityBoggedHurt),
            (&EntityType::PARCHED, Sound::EntityParchedHurt),
            (
                &EntityType::WITHER_SKELETON,
                Sound::EntityWitherSkeletonHurt,
            ),
            (&EntityType::STRAY, Sound::EntityStrayHurt),
        ];

        for (entity_type, expected) in cases {
            assert_eq!(LivingEntity::hurt_sound_for_entity(entity_type), expected);
        }
    }

    #[test]
    fn hurt_sound_for_entity_defaults_to_generic_hurt() {
        assert_eq!(
            LivingEntity::hurt_sound_for_entity(&EntityType::ITEM),
            Sound::EntityGenericHurt
        );
    }

    #[test]
    fn regeneration_particle_metadata_uses_vanilla_argb_color() {
        let effect = Effect {
            effect_type: &StatusEffect::REGENERATION,
            duration: 200,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        };
        let metadata = pumpkin_protocol::java::client::play::Metadata::new(
            tracked_data::living_entity::EFFECT_PARTICLES,
            EffectParticles(vec![EffectParticle::from_effect(&effect)]),
        );
        let mut bytes = Vec::new();

        metadata
            .write(
                &mut bytes,
                &pumpkin_util::version::JavaMinecraftVersion::V_26_4.into(),
            )
            .unwrap();

        assert_eq!(bytes, [10, 17, 1, 28, 0xff, 0xcd, 0x5c, 0xab]);
    }
}

#[cfg(test)]
mod ai_step_tests {
    use std::error::Error;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::entity::ai::control::move_control::MoveControl;
    use crate::entity::ai::control::{Control, MoveControlTrait};
    use crate::entity::ai::goal::Goal;
    use crate::entity::ai::pathfinder::node::Node;
    use crate::entity::ai::pathfinder::path::Path;
    use crate::entity::ai::pathfinder::{NavigationTarget, Navigator, NavigatorGoal};
    use crate::entity::ai::test_support::world;
    use crate::entity::mob::{Mob, MobEntity};
    use crate::entity::{Entity, EntityBase};
    use crate::world::World;
    use pumpkin_data::{attributes::Attributes, entity::EntityType};
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;

    type TestResult = Result<(), Box<dyn Error>>;

    struct ProbeMob {
        mob: MobEntity,
        immobile: bool,
    }

    impl Mob for ProbeMob {
        fn get_mob_entity(&self) -> &MobEntity {
            &self.mob
        }

        fn is_mob_immobile(&self) -> bool {
            self.immobile || self.mob.living_entity.is_dead_or_dying()
        }
    }

    #[tokio::test]
    async fn water_sensitive_mobs_take_damage_in_the_shared_ai_step() -> TestResult {
        struct SensitiveMob(MobEntity);
        impl Mob for SensitiveMob {
            fn get_mob_entity(&self) -> &MobEntity {
                &self.0
            }
            fn is_sensitive_to_water(&self) -> bool {
                true
            }
        }
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        for y in 63..=65 {
            world.set_block_state(
                &BlockPos::new(0, y, 0),
                pumpkin_data::Block::WATER.default_state.id,
                pumpkin_world::world::BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
                    | pumpkin_world::world::BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        }
        let mob = SensitiveMob(MobEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        )));
        let living = &mob.0.living_entity;
        living.entity.touching_water.store(true, Ordering::Relaxed);
        living.tick_movement(&mob);
        assert_eq!(living.last_damage_taken.load(), 1.0);
        assert_eq!(
            living.get_last_damage_source().map(|(kind, _)| kind),
            Some(pumpkin_data::damage::DamageType::DROWN)
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[derive(Default)]
    struct Observation {
        velocity: Vector3<f64>,
        input: Vector3<f64>,
    }

    struct ObserveGoal(Arc<Mutex<Observation>>);

    impl Goal for ObserveGoal {
        fn can_start(&mut self, mob: &dyn Mob) -> bool {
            let living = &mob.get_mob_entity().living_entity;
            *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Observation {
                velocity: living.entity.velocity.load(),
                input: living.movement_input.load(),
            };
            false
        }
    }

    struct ProbeControl(Arc<AtomicUsize>);

    struct TargetControl(Arc<Mutex<Option<NavigationTarget>>>);

    impl Control for TargetControl {}

    impl MoveControlTrait for TargetControl {
        fn tick(&mut self, _mob: &dyn Mob) {}

        fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed_modifier: f64) {
            *self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(NavigationTarget {
                position: Vector3::new(x, y, z),
                speed_modifier,
            });
        }
    }

    struct JumpOnceGoal(bool);

    impl Goal for JumpOnceGoal {
        fn can_start(&mut self, _mob: &dyn Mob) -> bool {
            self.0
        }

        fn start(&mut self, mob: &dyn Mob) {
            self.0 = false;
            mob.get_mob_entity()
                .jump_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .jump();
        }
    }

    impl Control for ProbeControl {}

    impl MoveControlTrait for ProbeControl {
        fn tick(&mut self, mob: &dyn Mob) {
            self.0.fetch_add(1, Ordering::Relaxed);
            let living = &mob.get_mob_entity().living_entity;
            living.entity.velocity.store(Vector3::new(0.002, 0.0, 0.0));
            living.movement_input.store(Vector3::new(0.0, 0.0, 0.5));
        }
    }

    fn probe(world: Arc<World>, calls: Arc<AtomicUsize>) -> ProbeMob {
        probe_of(&EntityType::COW, world, calls)
    }

    fn probe_of(
        entity_type: &'static EntityType,
        world: Arc<World>,
        calls: Arc<AtomicUsize>,
    ) -> ProbeMob {
        let mob = MobEntity::new(Entity::new(
            world,
            Vector3::new(0.0, 64.0, 0.0),
            entity_type,
        ));
        *mob.move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(ProbeControl(calls));
        ProbeMob {
            mob,
            immobile: false,
        }
    }

    #[tokio::test]
    async fn bat_does_not_push_overlapping_mobs() -> TestResult {
        use crate::entity::mob::bat::BatEntity;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let bat = BatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::BAT,
        ));
        let other = Arc::new(probe(world.clone(), Arc::new(AtomicUsize::new(0))));
        other.get_entity().set_pos(Vector3::new(0.1, 64.0, 0.0));
        world.add_entity_silent(bat.clone());
        world.add_entity_silent(other.clone());

        bat.mob_entity.living_entity.push_entities(bat.as_ref());
        let other_velocity = other.get_entity().velocity.load();
        other.mob.living_entity.push_entities(other.as_ref());
        let bat_velocity = bat.get_entity().velocity.load();
        world.level.shutdown().await;

        assert!(!bat.is_pushable());
        assert_eq!(other_velocity, Vector3::new(0.0, 0.0, 0.0));
        assert_eq!(bat_velocity, Vector3::new(0.0, 0.0, 0.0));
        Ok(())
    }

    #[tokio::test]
    async fn follow_range_updates_resize_the_search_budget_even_when_reverted() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let living = &mob.mob.living_entity;
        *mob.mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Navigator::flying();
        let reaches_target = || {
            mob.mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .create_path(living, Vector3::new(8.0, 64.0, 0.0), 0)
                .is_some_and(|path| path.can_reach())
        };
        living.set_attribute_base(&Attributes::FOLLOW_RANGE, 0.0);
        let initial = reaches_target();
        living.set_attribute_base(&Attributes::FOLLOW_RANGE, 16.0);
        living.set_attribute_base(&Attributes::FOLLOW_RANGE, 0.0);
        living.refresh_dirty_attributes(&mob);
        let updated = reaches_target();
        world.level.shutdown().await;
        assert!(!initial);
        assert!(updated);
        Ok(())
    }

    #[tokio::test]
    async fn ai_step_preserves_controller_motion_after_input_preparation() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let calls = Arc::new(AtomicUsize::new(0));
        let mob = probe(world.clone(), calls.clone());
        let observation = Arc::new(Mutex::new(Observation::default()));
        mob.mob
            .goals_selector
            .add_goal(0, Box::new(ObserveGoal(observation.clone())));
        let living = &mob.mob.living_entity;
        living.entity.velocity.store(Vector3::new(0.001, 0.0, 0.0));
        living.movement_input.store(Vector3::new(0.0, 0.25, 0.5));

        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let observed = observation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(observed.velocity.x, 0.0);
        assert_eq!(observed.input.y, 0.25);
        assert!((observed.input.z - 0.49).abs() < f64::EPSILON);
        assert!((living.entity.pos.load().x - 0.002).abs() < f64::EPSILON);
        assert_eq!(living.movement_input.load().z, 0.5);
        Ok(())
    }

    #[tokio::test]
    async fn no_ai_skips_controller_and_travel() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let calls = Arc::new(AtomicUsize::new(0));
        let mob = probe(world.clone(), calls.clone());
        mob.mob.set_no_ai(true);
        let living = &mob.mob.living_entity;
        let position = living.entity.pos.load();
        living.entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));

        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(living.entity.pos.load(), position);
        Ok(())
    }

    #[tokio::test]
    async fn goal_jump_survives_navigation_finish_and_expires_next_step() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        mob.mob
            .goals_selector
            .add_goal(0, Box::new(JumpOnceGoal(true)));
        let living = &mob.mob.living_entity;
        let position = living.entity.pos.load();
        mob.mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_progress(NavigatorGoal::new(position, position, 1.0));
        living.entity.on_ground.store(true, Ordering::Relaxed);

        living.tick_movement(&mob);
        let first_jumping = living.jumping.load(Ordering::Relaxed);
        let first_position = living.entity.pos.load();
        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert!(first_jumping);
        assert!(first_position.y > position.y);
        assert!(!living.jumping.load(Ordering::Relaxed));
        assert_eq!(living.jumping_cooldown.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[tokio::test]
    async fn move_control_jump_is_applied_in_the_same_step() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let living = &mob.mob.living_entity;
        let position = living.entity.pos.load();
        let mut control = MoveControl::default();
        control.set_wanted_position(position.x, position.y + 2.0, position.z, 1.0);
        *mob.mob
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(control);
        living.entity.on_ground.store(true, Ordering::Relaxed);

        living.tick_movement(&mob);
        let first_jumping = living.jumping.load(Ordering::Relaxed);
        let first_position = living.entity.pos.load();
        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert!(first_jumping);
        assert!(first_position.y > position.y);
        assert!(!living.jumping.load(Ordering::Relaxed));
        Ok(())
    }

    #[tokio::test]
    async fn navigation_hands_the_next_waypoint_to_the_installed_control() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let target = Arc::new(Mutex::new(None));
        *mob.mob
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(TargetControl(target.clone()));
        let living = &mob.mob.living_entity;
        living.entity.pos.store(Vector3::new(0.5, 64.0, 0.5));
        living.entity.last_pos.store(living.entity.pos.load());
        living.entity.on_ground.store(true, Ordering::Relaxed);
        let destination = Vector3::new(2.5, 64.0, 0.5);
        {
            let mut navigator = mob
                .mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.set_progress(NavigatorGoal::new(
                living.entity.pos.load(),
                destination,
                1.5,
            ));
            navigator.move_to_path(
                Some(Path::new(
                    vec![
                        Node::new(BlockPos::new(0, 64, 0)),
                        Node::new(BlockPos::new(2, 64, 0)),
                    ],
                    BlockPos::new(2, 64, 0),
                    true,
                )),
                1.5,
                living,
            );
        };

        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert_eq!(
            target
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                .map(|target| (target.position, target.speed_modifier)),
            Some((destination, 1.5))
        );
        assert_eq!(living.entity.yaw.load(), 0.0);
        assert_eq!(living.movement_input.load().z, 0.0);
        Ok(())
    }

    #[tokio::test]
    async fn finishing_navigation_stops_the_default_controller() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        *mob.mob
            .move_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(MoveControl::default());
        let living = &mob.mob.living_entity;
        living.entity.pos.store(Vector3::new(0.5, 64.0, 0.5));
        living.entity.last_pos.store(living.entity.pos.load());
        living.entity.on_ground.store(true, Ordering::Relaxed);
        {
            let mut navigator = mob
                .mob
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.set_progress(NavigatorGoal::new(
                living.entity.pos.load(),
                Vector3::new(2.5, 64.0, 0.5),
                1.0,
            ));
            navigator.move_to_path(
                Some(Path::new(
                    vec![Node::new(BlockPos::new(2, 64, 0))],
                    BlockPos::new(2, 64, 0),
                    true,
                )),
                1.0,
                living,
            );
        };

        living.tick_movement(&mob);
        let moving_input = living.movement_input.load().z;
        mob.mob
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop();
        living.tick_movement(&mob);
        world.level.shutdown().await;

        assert!(moving_input > 0.0);
        assert_eq!(living.movement_input.load().z, 0.0);
        Ok(())
    }

    #[tokio::test]
    async fn dead_ai_step_clears_input_without_discarding_knockback() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut results = Vec::new();
        for dead_flag in [false, true] {
            let calls = Arc::new(AtomicUsize::new(0));
            let mob = probe(world.clone(), calls.clone());
            let living = &mob.mob.living_entity;
            if dead_flag {
                living.dead.store(true, Ordering::Relaxed);
            } else {
                living.health.store(0.0);
            }
            living.entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));
            living.movement_input.store(Vector3::new(0.5, 0.25, 0.5));
            living.jumping.store(true, Ordering::Relaxed);

            living.tick_movement(&mob);
            results.push((
                calls.load(Ordering::Relaxed),
                living.movement_input.load(),
                living.jumping.load(Ordering::Relaxed),
                living.entity.pos.load().x,
            ));
        }
        world.level.shutdown().await;

        for (calls, input, jumping, position_x) in results {
            assert_eq!(calls, 0);
            assert_eq!(input, Vector3::new(0.0, 0.25, 0.0));
            assert!(!jumping);
            assert!(position_x > 0.05);
        }
        Ok(())
    }

    #[tokio::test]
    async fn flying_applies_air_physics_before_bat_vertical_damping() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        let bat = crate::entity::mob::bat::BatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::BAT,
        ));
        bat.set_roosting(false);
        let entity = bat.get_entity();
        entity.velocity.store(Vector3::new(0.0, 0.5, 0.0));
        bat.mob_entity.living_entity.travel_in_air(bat.as_ref());
        let moved_y = entity.pos.load().y;
        bat.post_tick();
        let velocity_y = entity.velocity.load().y;
        world.level.shutdown().await;

        assert!((moved_y - 64.5).abs() < 1.0e-7);
        assert!((velocity_y - 0.24696).abs() < 1.0e-7);
        Ok(())
    }

    #[tokio::test]
    async fn ground_control_speed_reaches_travel_without_losing_its_modifier() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let living = &mob.mob.living_entity;
        living.set_attribute_base(&Attributes::MOVEMENT_SPEED, 0.4);
        living.entity.on_ground.store(true, Ordering::Relaxed);
        living.entity.set_has_no_gravity(true);
        living.movement_input.store(Vector3::new(0.3, 0.25, 0.0));
        let mut control = MoveControl::default();
        control.set_wanted_position(0.0, 64.0, 8.0, 0.5);
        control.tick(&mob);
        assert_eq!(living.movement_input.load().x, 0.3);
        assert_eq!(living.movement_input.load().y, 0.25);
        living
            .movement_input
            .store(Vector3::new(0.0, 0.0, living.movement_input.load().z));
        living.travel_in_air(&mob);
        let moved = living.entity.pos.load().z;
        world.level.shutdown().await;
        assert!((moved - 0.04).abs() < 1.0e-8);
        Ok(())
    }

    #[tokio::test]
    async fn strafe_checks_live_collision_before_publishing_original_inputs() -> TestResult {
        use pumpkin_data::Block;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let living = &mob.mob.living_entity;
        living.entity.set_pos(Vector3::new(0.5, 64.0, 0.5));
        living.set_attribute_base(&Attributes::MOVEMENT_SPEED, 1.0);
        living.movement_input.store(Vector3::new(0.0, 0.25, 0.0));
        let flags = BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE;
        world.set_block_state(
            &BlockPos::new(0, 63, 0),
            Block::STONE.default_state.id,
            flags,
        );
        let mut control = MoveControl::default();
        control.strafe(0.5, 0.5);
        control.tick(&mob);
        assert_eq!(living.movement_input.load(), Vector3::new(0.5, 0.25, 0.5));
        world.set_block_state(
            &BlockPos::new(0, 64, 0),
            Block::STONE.default_state.id,
            flags,
        );
        control.strafe(0.5, 0.5);
        control.tick(&mob);
        let input = living.movement_input.load();
        world.level.shutdown().await;
        assert_eq!(input, Vector3::new(0.0, 0.25, 1.0));
        Ok(())
    }

    #[tokio::test]
    async fn flying_control_preserves_strafe_and_clears_only_its_owned_axes() -> TestResult {
        use crate::entity::ai::control::flying_move_control::FlyingMoveControl;
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        // A cow has no flying speed.
        let calls = Arc::new(AtomicUsize::new(0));
        let mob = probe_of(&EntityType::PARROT, world.clone(), calls);
        let living = &mob.mob.living_entity;
        living.set_attribute_base(&Attributes::FLYING_SPEED, 0.8);
        living.movement_input.store(Vector3::new(0.3, 0.25, 0.0));
        let mut control = FlyingMoveControl::new(20, true);
        control.set_wanted_position(0.0, 65.0, 8.0, 0.5);
        control.tick(&mob);
        let moving = living.movement_input.load();
        assert_eq!(moving.x, 0.3);
        assert!((moving.y - 0.4).abs() < 1.0e-7);
        assert_eq!(moving.y, moving.z);
        control.tick(&mob);
        let idle = living.movement_input.load();
        world.level.shutdown().await;
        assert_eq!(idle, Vector3::new(0.3, 0.0, 0.0));
        Ok(())
    }

    #[tokio::test]
    async fn dolphin_water_travel_consumes_control_speed_and_unscaled_direction() -> TestResult {
        use crate::entity::passive::dolphin::DolphinEntity;
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let dolphin = DolphinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::DOLPHIN,
        ));
        let living = &dolphin.mob_entity.living_entity;
        living.set_attribute_base(&Attributes::MOVEMENT_SPEED, 0.4);
        living.entity.touching_water.store(true, Ordering::Relaxed);
        {
            let mut navigator = dolphin
                .mob_entity
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            navigator.move_to_path(
                Some(Path::new(
                    vec![Node::new(BlockPos::new(0, 64, 8))],
                    BlockPos::new(0, 64, 8),
                    true,
                )),
                0.5,
                living,
            )
        };
        let input = {
            let mut control = dolphin
                .mob_entity
                .move_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            control.set_wanted_position(0.0, 64.0, 8.0, 0.5);
            control.tick(&*dolphin);
            living.movement_input.load()
        };
        living.travel_in_fluid(&*dolphin, true);
        let position = living.entity.pos.load();
        let velocity = living.entity.velocity.load();
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &BlockPos::new(0, 64, 1),
            pumpkin_data::Block::STONE.default_state.id,
            pumpkin_world::world::BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
                | pumpkin_world::world::BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        living.entity.set_pos(Vector3::new(0.5, 64.0, 0.5));
        living.entity.velocity.store(Vector3::new(0.0, 0.0, 1.0));
        living.travel_in_fluid(&*dolphin, true);
        let wall_velocity = living.entity.velocity.load();
        let wall_collision = living.entity.horizontal_collision.load(Ordering::Relaxed);
        world.level.shutdown().await;
        assert!(wall_collision);
        assert!(wall_velocity.y < 0.0);
        assert!((input.z - 0.2).abs() < 1.0e-7);
        assert!((position.z - 0.0008).abs() < 1.0e-9);
        assert!((velocity.z - 0.00072).abs() < 1.0e-9);
        assert!((velocity.y + 0.0005).abs() < 1.0e-9);
        Ok(())
    }
    #[tokio::test]
    async fn zero_air_drag_preserves_controller_velocity_in_travel() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mob = probe(world.clone(), Arc::new(AtomicUsize::new(0)));
        let living = &mob.mob.living_entity;
        living.set_attribute_base(&Attributes::AIR_DRAG_MODIFIER, 0.0);
        living.entity.set_has_no_gravity(true);
        living.entity.velocity.store(Vector3::new(1.0, 1.0, 1.0));
        living.travel_in_air(&mob);
        let velocity = living.entity.velocity.load();
        world.level.shutdown().await;
        assert_eq!(velocity, Vector3::new(1.0, 1.0, 1.0));
        Ok(())
    }

    #[tokio::test]
    async fn installed_bee_look_control_pauses_while_angry() -> TestResult {
        use crate::entity::passive::bee::BeeEntity;
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::BEE,
        ));
        let entity = &bee.mob_entity.living_entity.entity;
        entity.pitch.store(30.0);
        bee.neutral_data
            .anger_end_time
            .store(100, Ordering::Relaxed);
        let angry_pitch = {
            let mut look = bee
                .mob_entity
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            look.tick(&*bee);
            entity.pitch.load()
        };
        assert_eq!(angry_pitch, 30.0);
        bee.neutral_data.anger_end_time.store(-1, Ordering::Relaxed);
        let pitch = {
            let mut look = bee
                .mob_entity
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            look.tick(&*bee);
            entity.pitch.load()
        };
        world.level.shutdown().await;
        assert_eq!(pitch, 0.0);
        Ok(())
    }
    #[tokio::test]
    async fn immobile_living_mobs_skip_ai_without_discarding_knockback() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let calls = Arc::new(AtomicUsize::new(0));
        let mut mob = probe(world.clone(), calls.clone());
        mob.immobile = true;
        let living = &mob.mob.living_entity;
        living.movement_input.store(Vector3::new(0.5, 0.25, 0.5));
        living.jumping.store(true, Ordering::Relaxed);
        living.entity.velocity.store(Vector3::new(0.1, 0.0, 0.0));
        living.tick_movement(&mob);
        world.level.shutdown().await;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(!living.is_dead_or_dying());
        assert!(!living.jumping.load(Ordering::Relaxed));
        assert_eq!(living.movement_input.load(), Vector3::new(0.0, 0.25, 0.0));
        assert!(living.entity.pos.load().x > 0.05);
        Ok(())
    }

    #[tokio::test]
    async fn no_ai_pauses_species_decisions_while_age_still_advances() -> TestResult {
        use crate::entity::{ageable::AgeableMob, passive::bee::BeeEntity};
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let bee = BeeEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::BEE,
        ));
        bee.set_age(-20);
        bee.set_has_stung(true);
        bee.time_since_sting.store(100, Ordering::Relaxed);
        bee.mob_entity.set_no_ai(true);
        bee.mob_tick(&*bee);
        bee.mob_entity.living_entity.tick_movement(&*bee);
        assert_eq!(bee.get_age(), -19);
        assert_eq!(bee.time_since_sting.load(Ordering::Relaxed), 100);
        bee.mob_entity.set_no_ai(false);
        bee.mob_tick(&*bee);
        bee.mob_entity.living_entity.tick_movement(&*bee);
        let age = bee.get_age();
        let sting = bee.time_since_sting.load(Ordering::Relaxed);
        world.level.shutdown().await;
        assert_eq!(age, -18);
        assert_eq!(sting, 101);
        Ok(())
    }

    #[tokio::test]
    async fn ageable_mobs_grow_once_per_ai_step_without_tick_count() -> TestResult {
        use crate::entity::{ageable::AgeableMob, passive::cow::CowEntity};
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        cow.set_age(-20);
        let entity = &cow.mob_entity.living_entity.entity;
        entity.tick_count.store(7, Ordering::Relaxed);
        cow.mob_entity.living_entity.tick_movement(&*cow);
        let age = cow.get_age();
        let tick_count = entity.tick_count.load(Ordering::Relaxed);
        world.level.shutdown().await;
        assert_eq!(age, -19);
        assert_eq!(tick_count, 7);
        Ok(())
    }
}

#[cfg(test)]
mod fall_damage_tests {
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::world::BlockFlags;

    use super::LivingEntity;
    use crate::entity::Entity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fall_damage_includes_the_landing_move() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &BlockPos::new(0, 63, 0),
            pumpkin_data::Block::STONE.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        for (height, expected_health) in [(22.0, 1.0), (23.0, 0.0)] {
            let living = LivingEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0 + height, 0.5),
                &EntityType::ZOMBIE,
            ));
            living.entity.set_pos(Vector3::new(0.5, 65.5, 0.5));
            living.fall(&living, 1.5 - height, false);
            assert_eq!(living.entity.fall_distance.load(), height - 1.5);
            living.entity.set_pos(Vector3::new(0.5, 64.0, 0.5));
            living.fall(&living, -1.5, true);
            assert_eq!(living.health.load(), expected_health, "{height}");
            assert_eq!(living.entity.fall_distance.load(), 0.0);
        }
        world.level.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod attribute_reset_tests {
    use pumpkin_data::{
        attributes::Attributes, data_component_impl::EquipmentSlot, effect::StatusEffect,
        entity::EntityType, item::Item, item_stack::ItemStack,
    };
    use pumpkin_util::math::vector3::Vector3;

    use super::{Effect, LivingEntity};
    use crate::entity::{
        Entity,
        ai::test_support::world,
        attributes::{Modifier, ModifierOperation},
    };

    /// Vanilla `AttributeMap#getInstance` is null for an attribute that the entity type lacks, so
    /// `addTransientAttributeModifiers` drops it. A client warns when it receives one.
    #[tokio::test]
    async fn a_held_sword_gives_a_skeleton_no_attack_speed()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let skeleton = Entity::new(world, Vector3::default(), &EntityType::SKELETON);
        let skeleton = LivingEntity::new(skeleton);
        let sword = ItemStack::new(1, &Item::IRON_SWORD);

        skeleton.apply_and_send_equipment_attribute_modifiers(&[(
            EquipmentSlot::MAIN_HAND,
            sword.clone(),
        )]);
        skeleton.update_weapon_attributes(&sword);
        skeleton.add_effect(Effect {
            effect_type: &StatusEffect::HASTE,
            duration: 200,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        });

        let attributes = skeleton
            .attributes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(!attributes.contains_key(&Attributes::ATTACK_SPEED.id));
        assert_eq!(attributes[&Attributes::ATTACK_DAMAGE.id].modifiers.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_reset_of_one_attribute_gives_the_base_of_the_entity_type()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = LivingEntity::new(Entity::new(world, Vector3::default(), &EntityType::COW));
        let speed = cow.get_attribute_base(&Attributes::MOVEMENT_SPEED);
        cow.set_attribute_base(&Attributes::MAX_HEALTH, 34.0);
        cow.set_attribute_base(&Attributes::MOVEMENT_SPEED, speed * 2.0);

        cow.reset_attribute(&Attributes::MAX_HEALTH);

        let base = |attribute| cow.get_attribute_base(attribute);
        assert!((base(&Attributes::MAX_HEALTH) - 10.0).abs() < 1e-9);
        assert!((base(&Attributes::MOVEMENT_SPEED) - speed * 2.0).abs() < 1e-9);
        Ok(())
    }

    #[tokio::test]
    async fn a_reset_of_all_attributes_leaves_the_effects_and_their_modifiers()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = LivingEntity::new(Entity::new(world, Vector3::default(), &EntityType::COW));
        let speed = living.get_attribute_value(&Attributes::MOVEMENT_SPEED);
        living.add_effect(Effect {
            effect_type: &StatusEffect::SPEED,
            duration: 200,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        });
        let fast = living.get_attribute_value(&Attributes::MOVEMENT_SPEED);
        assert!(fast > speed);
        living.set_attribute_base(&Attributes::MAX_HEALTH, 34.0);
        living.update_attribute(&Attributes::MOVEMENT_SPEED, |instance| {
            instance.add_or_replace_permanent_modifier(Modifier {
                id: "plugin:slow".to_owned(),
                amount: -0.1,
                operation: ModifierOperation::Add,
            });
        });

        living.reset_attributes();

        assert!(living.has_effect(&StatusEffect::SPEED));
        let close = |value: f64, expected: f64| (value - expected).abs() < 1e-9;
        assert!(close(
            living.get_attribute_value(&Attributes::MOVEMENT_SPEED),
            fast
        ));
        assert!(close(
            living.get_attribute_value(&Attributes::MAX_HEALTH),
            10.0
        ));
        living.remove_effect(&StatusEffect::SPEED);
        assert!(close(
            living.get_attribute_value(&Attributes::MOVEMENT_SPEED),
            speed
        ));
        Ok(())
    }
}

#[cfg(test)]
mod player_wall_tests {
    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::world::BlockFlags;

    use super::LivingEntity;
    use crate::entity::Entity;
    use crate::entity::ai::test_support::world;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn pushed_player_stops_at_a_wall() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
        );
        world.set_block_state(
            &BlockPos::new(1, 64, 0),
            pumpkin_data::Block::STONE.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PLAYER,
        ));
        let position = living.entity.pos.load();

        // Into the wall on x: that axis stops, z keeps going, the position stays the client's
        living.entity.velocity.store(Vector3::new(0.5, 0.0, 0.1));
        living.make_move(&living);
        assert_eq!(living.entity.velocity.load(), Vector3::new(0.0, 0.0, 0.1));
        assert_eq!(living.entity.pos.load(), position);

        // Bounciness 0.5 sends half of it back, sneaking suppresses that
        living.set_attribute_base(&Attributes::BOUNCINESS, 0.5);
        living.entity.velocity.store(Vector3::new(0.5, 0.0, 0.0));
        living.make_move(&living);
        assert_eq!(living.entity.velocity.load().x, -0.25);
        living
            .entity
            .sneaking
            .store(true, std::sync::atomic::Ordering::Relaxed);
        living.entity.velocity.store(Vector3::new(0.5, 0.0, 0.0));
        living.make_move(&living);
        assert_eq!(living.entity.velocity.load().x, 0.0);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn impulse_context_ignores_fall_damage_above_impact_and_persists_nbt() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ZOMBIE,
        ));

        let initial_impact = living.calculate_impact_position();
        assert_eq!(initial_impact, Vector3::new(0.5, 64.0, 0.5));
        living.set_ignore_fall_damage_from_current_impulse(true, initial_impact);
        assert!(living.is_ignoring_fall_damage_from_current_impulse());
        assert!(living.is_in_post_impulse_grace_time());

        // Chaining a smash higher up preserves the original lower impact position.
        living.entity.set_pos(Vector3::new(0.5, 70.0, 0.5));
        assert_eq!(
            living.calculate_impact_position(),
            Vector3::new(0.5, 64.0, 0.5)
        );

        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        living.write_living_nbt(&mut nbt);
        let restored = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ZOMBIE,
        ));
        restored.read_living_nbt_non_mut(&nbt);
        assert_eq!(
            restored.current_impulse_impact_pos.load(),
            Some(Vector3::new(0.5, 64.0, 0.5))
        );
        assert_eq!(
            restored
                .current_impulse_context_reset_grace_time
                .load(std::sync::atomic::Ordering::Relaxed),
            40
        );

        // Landing at the impact height deals no fall damage and clears the impulse context.
        assert!(!restored.cause_fall_damage(
            &restored,
            12.0,
            1.0,
            pumpkin_data::damage::DamageType::FALL
        ));
        assert!(!restored.is_ignoring_fall_damage_from_current_impulse());
        assert!(!restored.is_in_post_impulse_grace_time());

        // Landing 6 blocks below the impact height only counts the 6 blocks below impact (3 damage).
        restored.set_ignore_fall_damage_from_current_impulse(true, Vector3::new(0.5, 64.0, 0.5));
        restored.entity.set_pos(Vector3::new(0.5, 58.0, 0.5));
        assert!(restored.cause_fall_damage(
            &restored,
            20.0,
            1.0,
            pumpkin_data::damage::DamageType::FALL
        ));
        assert!(!restored.is_ignoring_fall_damage_from_current_impulse());
        assert_eq!(restored.last_damage_taken.load(), 3.0);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn weaker_longer_effect_takes_over_when_the_stronger_one_runs_out() -> TestResult {
        use pumpkin_data::{effect::StatusEffect, potion::Effect};
        use pumpkin_nbt::compound::NbtCompound;

        let regeneration = |duration, amplifier| Effect {
            effect_type: &StatusEffect::REGENERATION,
            duration,
            amplifier,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        };
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));

        assert!(living.add_effect(regeneration(200, 1)));
        // The weaker effect only queues behind the active one, so nothing visibly changes.
        assert!(!living.add_effect(regeneration(300, 0)));
        let active = living.get_effect(&StatusEffect::REGENERATION);
        assert_eq!(
            active.map(|effect| (effect.amplifier, effect.duration)),
            Some((1, 200))
        );

        let mut nbt = NbtCompound::new();
        living.write_living_nbt(&mut nbt);
        let restored = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        restored.read_living_nbt_non_mut(&nbt);

        let mut states = Vec::new();
        for entity in [&living, &restored] {
            for _ in 0..200 {
                entity.tick_effects();
            }
            states.push(
                entity
                    .get_effect(&StatusEffect::REGENERATION)
                    .map(|effect| (effect.amplifier, effect.duration)),
            );
        }
        for _ in 0..100 {
            living.tick_effects();
        }
        let expired = !living.has_effect(&StatusEffect::REGENERATION);
        world.level.shutdown().await;

        assert_eq!(states, [Some((0, 100)), Some((0, 100))]);
        assert!(expired);
        Ok(())
    }

    #[tokio::test]
    async fn absorption_fills_up_to_its_own_new_max() -> TestResult {
        use pumpkin_data::{effect::StatusEffect, potion::Effect};

        let absorption = |amplifier| Effect {
            effect_type: &StatusEffect::ABSORPTION,
            duration: 2400,
            amplifier,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        };
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));

        living.add_effect(absorption(0));
        let first = living.get_absorption();
        living.add_effect(absorption(3));
        let upgraded = living.get_absorption();
        living.absorption.store(2.0);
        living.add_effect(absorption(0));
        let topped_up = living.get_absorption();
        world.level.shutdown().await;

        assert_eq!((first, upgraded, topped_up), (4.0, 16.0, 4.0));
        Ok(())
    }

    #[tokio::test]
    async fn instant_and_absorption_effects_end_on_their_own_tick() -> TestResult {
        use pumpkin_data::{effect::StatusEffect, potion::Effect};

        let effect = |effect_type, duration| Effect {
            effect_type,
            duration,
            amplifier: 0,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        };
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let living = LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::PIG,
        ));
        living.health.store(5.0);

        living.add_effect(effect(&StatusEffect::INSTANT_HEALTH, 1));
        let before_tick = (
            living.health.load(),
            living.has_effect(&StatusEffect::INSTANT_HEALTH),
        );
        living.tick_effects();
        let after_tick = (
            living.health.load(),
            living.has_effect(&StatusEffect::INSTANT_HEALTH),
        );

        living.add_effect(effect(&StatusEffect::ABSORPTION, 2400));
        living.set_absorption(0.0);
        living.tick_effects();
        let absorption_left = living.has_effect(&StatusEffect::ABSORPTION);
        world.level.shutdown().await;

        assert_eq!(before_tick, (5.0, true));
        assert_eq!(after_tick, (9.0, false));
        assert!(!absorption_left);
        Ok(())
    }

    #[tokio::test]
    async fn resistance_caps_at_level_five_instead_of_overflowing() -> TestResult {
        use crate::entity::mob::bat::BatEntity;
        use pumpkin_data::{damage::DamageType, effect::StatusEffect, potion::Effect};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let bat = BatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::BAT,
        ));
        let living = &bat.mob_entity.living_entity;

        // Each level is stronger than the last, so every `add_effect` replaces the previous one.
        let mut after_resistance = Vec::new();
        for amplifier in [0, 1, 3, 4, 5, 50, 255] {
            living.add_effect(Effect {
                effect_type: &StatusEffect::RESISTANCE,
                duration: 600,
                amplifier,
                ambient: false,
                show_particles: false,
                show_icon: false,
                blend: false,
            });
            after_resistance.push(living.get_damage_after_magic_absorb(
                &mut crate::plugin::api::events::living::DamageContainer::new(10.0),
                10.0,
                &DamageType::MOB_ATTACK,
                bat.as_ref(),
                None,
            ));
        }
        world.level.shutdown().await;

        assert_eq!(after_resistance, [8.0, 6.0, 2.0, 0.0, 0.0, 0.0, 0.0]);
        Ok(())
    }
}

#[cfg(test)]
mod equipment_enchantment_tests {
    use pumpkin_data::{
        Enchantment, attributes::Attributes, data_component_impl::EquipmentSlot,
        dimension::Dimension, item::Item, item_stack::ItemStack,
    };

    use crate::enchantment::EnchantmentHelper;
    use crate::entity::EntityBase;
    use crate::entity::ai::test_support::java_sound_recipient;
    use crate::test_support::TestServer;
    use pumpkin_inventory::Inventory;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreported_armor_change_updates_enchantment_effects() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "EquipmentSwapTest")?;
        let living = &player.living_entity;
        let slot = player
            .inventory
            .equipment_slot_index(&EquipmentSlot::CHEST)
            .ok_or("no chest slot")?;

        let mut chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
        chestplate.enchant(&Enchantment::FIRE_PROTECTION, 4);
        player.inventory.set_stack(slot, chestplate);
        living.detect_equipment_updates(player.as_ref());
        assert!(living.get_attribute_value(&Attributes::BURNING_TIME) < 0.5);

        player.set_on_fire_for_ticks(300);
        assert_eq!(
            player
                .get_entity()
                .fire_ticks
                .load(std::sync::atomic::Ordering::Relaxed),
            120
        );

        let mut broken = player.inventory.get_stack(slot);
        broken.set_damage(broken.get_max_damage().ok_or("missing durability")?);
        player.inventory.set_stack(slot, broken);
        living.detect_equipment_updates(player.as_ref());
        assert!((living.get_attribute_value(&Attributes::BURNING_TIME) - 1.0).abs() < 1.0e-6);

        player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
        living.detect_equipment_updates(player.as_ref());
        assert!((living.get_attribute_value(&Attributes::BURNING_TIME) - 1.0).abs() < 1.0e-6);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mending_skips_damaged_unbreakable_items() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "MendingTest")?;
        let mut sword = ItemStack::new(1, &Item::IRON_SWORD);
        sword.enchant(&Enchantment::MENDING, 1);
        sword.set_damage(4);
        sword.set_data_component(pumpkin_data::data_component_impl::UnbreakableImpl);
        player.inventory.set_stack(0, sword);
        assert_eq!(player.apply_mending_from_xp(2), 2);
        assert_eq!(player.inventory.get_stack(0).get_damage(), 4);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sprint_knockback_stops_sprinting() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "SprintTest")?;
        let target = crate::entity::r#type::from_type(
            &pumpkin_data::entity::EntityType::COW,
            player.position(),
            &world,
            uuid::Uuid::new_v4(),
        );
        player
            .last_attacked_ticks
            .store(40, std::sync::atomic::Ordering::Relaxed);
        player.set_sprinting(true);
        player.attack(&target);
        assert!(!player.get_entity().is_sprinting());
        Ok(())
    }

    #[test]
    fn punch_does_not_add_melee_knockback() {
        let mut bow = ItemStack::new(1, &Item::BOW);
        bow.enchant(&Enchantment::PUNCH, 2);
        assert_eq!(EnchantmentHelper::modify_melee_knockback(&bow, 0.0), 0.0);
        assert!(EnchantmentHelper::modify_knockback(&bow, 0.0) > 0.0);
    }
}
