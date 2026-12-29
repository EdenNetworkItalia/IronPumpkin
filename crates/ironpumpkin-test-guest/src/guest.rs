// The guest of both build targets. The including file defines `PLUGIN_NAME`, because the v0.2
// host reads the name once, from `get-metadata`, before any call that could configure it.

#[allow(
    clippy::collection_is_never_read,
    clippy::large_stack_frames,
    clippy::same_length_and_capacity,
    clippy::too_many_arguments,
    reason = "the code of wit-bindgen"
)]
mod bindings {
    wit_bindgen::generate!({
        path: "../pumpkin-plugin-wit/v0.2",
        world: "plugin",
    });
}

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
};

use bindings::{
    ChunkBuffer, CommandError, CommandSender, CommandSuggestions, ConsumedArgs, Context, Entity,
    Event, GenerationPhase, Guest, ServerInstance, SuggestionRequest,
    exports::pumpkin::plugin::{gametest_callbacks, metadata},
};
use bindings::pumpkin::plugin::{
    common::{BlockPos, Hand},
    entity_types::EntityType,
    event::{EventPriority, EventType, RawPacket},
    item_stack::ItemStack,
    gametest::{
        AsyncTestCallbackId, BlockPermutation, BlockPredicateCallbackId, EntityPredicateCallbackId,
        Test, TestCallbackId, VoidCallbackId,
    },
    game_rules::{GameRule, GameRuleValue},
    neoforge_events::{self, LivingDrop, MobEffectEventApplicableResult},
    player::{
        BanPlayerOptions, JavaKickOptions, KnownServerLink, ServerLink, ServerLinkLabel,
        SocketTeardownPolicy,
    },
    sounds::{Sound, SoundCategory},
    statistics::{CustomStatistic, StatisticCategory},
    status_effect::{StatusEffectInstance, StatusEffectType},
    uuid,
    world::{BlockDirection, EquipmentSlot, MobData, ShulkerData},
};
use bindings::pumpkin::plugin::{
    block_entity::BlockEntityType, command::Command, text::TextComponent,
};

/// The events of the table "Mutators and their events" of
/// `openspec/changes/archive/2026-12-29-neoforge-shaped-plugin-api/design.md`, with the name that the log shows. An
/// event without an event type registers with that name on `neoforge-events`.

const EVENTS: [(Option<EventType>, &str); 33] = [
    (Some(EventType::BlockBreak), "BlockBreakEvent"),
    (None, "CommandEvent"),
    (Some(EventType::BlockPlace), "BlockPlaceEvent"),
    (None, "BlockEventEntityPlaceEvent"),
    (Some(EventType::EntitySpawn), "EntitySpawnEvent"),
    (Some(EventType::CreatureSpawn), "CreatureSpawnEvent"),
    (Some(EventType::ItemSpawn), "ItemSpawnEvent"),
    (Some(EventType::LightningStrike), "LightningStrikeEvent"),
    (None, "ExplosionEventStart"),
    (None, "ExplosionEventDetonate"),
    (None, "ExplosionKnockbackEvent"),
    (None, "EntityInvulnerabilityCheckEvent"),
    (Some(EventType::EntityDamage), "EntityDamageEvent"),
    (Some(EventType::EntityDamageByEntity), "EntityDamageByEntityEvent"),
    (Some(EventType::EntityDamageByBlock), "EntityDamageByBlockEvent"),
    (None, "LivingShieldBlockEvent"),
    (None, "LivingKnockBackEvent"),
    (None, "LivingDamageEventPre"),
    (None, "LivingDamageEventPost"),
    (Some(EventType::EntityDeath), "EntityDeathEvent"),
    (Some(EventType::PlayerDeath), "PlayerDeathEvent"),
    (None, "LivingExperienceDropEvent"),
    (None, "LivingDropsEvent"),
    (Some(EventType::EntityRegainHealth), "EntityRegainHealthEvent"),
    (None, "EntityLeaveLevelEvent"),
    (None, "LivingEntityUseItemEventStart"),
    (None, "LivingEntityUseItemEventStop"),
    (None, "ArrowLooseEvent"),
    (None, "MobEffectEventApplicable"),
    (Some(EventType::EntityPotionEffect), "EntityPotionEffectEvent"),
    (None, "PlayLevelSoundEventAtPosition"),
    (None, "ItemAttributeModifierEvent"),
    (None, "GetEnchantmentLevelEvent"),
];

/// The events that synchronous imports fire, through the queue of the host. Only the first
/// handler listens, and it logs only while the test arms it: other tests also fire these events.
/// `PlayerEventClone` is here because `respawn_player` fires it, not an import.

const IMPORT_EVENTS: [(Option<EventType>, &str); 16] = [
    (Some(EventType::PlayerOpenSign), "PlayerOpenSignEvent"),
    (Some(EventType::PlayerVelocity), "PlayerVelocityEvent"),
    (Some(EventType::EntityKnockback), "EntityKnockbackEvent"),
    (Some(EventType::PlayerLinksSend), "PlayerLinksSendEvent"),
    (Some(EventType::PlayerStatisticIncrement), "PlayerStatisticIncrementEvent"),
    (None, "GameRuleChangedEvent"),
    (Some(EventType::GenericGame), "GenericGameEvent"),
    (Some(EventType::ChunkLoad), "ChunkLoadEvent"),
    (None, "EffectParticleModificationEvent"),
    (Some(EventType::PacketSent), "PacketSentEvent"),
    (None, "PlayerEventHarvestCheck"),
    (None, "PlayerEventTabListNameFormat"),
    (Some(EventType::PlayerPermissionCheck), "PlayerPermissionCheckEvent"),
    (None, "PlayerEventClone"),
    (Some(EventType::ServerBroadcast), "ServerBroadcastEvent"),
    (None, "EntityEventEntityConstructing"),
];

/// The entries of [`IMPORT_EVENTS`] before the lazy ones. A guest registers the lazy entries on
/// `listen`: every test would otherwise pay a Wasm handler for each broadcast and each entity.
const EAGER_IMPORT_EVENTS: usize = 14;

/// A field that the test reads and sets as text, the same text as the native side.
trait Field {
    fn show(&self) -> String;
    fn assign(&mut self, value: &str) -> Result<(), String>;
}

macro_rules! parsed_field {
    ($($ty:ty),*) => {$(
        impl Field for $ty {
            fn show(&self) -> String {
                self.to_string()
            }

            fn assign(&mut self, value: &str) -> Result<(), String> {
                *self = value.parse().map_err(|_| format!("not a value: {value}"))?;
                Ok(())
            }
        }
    )*};
}

parsed_field!(bool, u8, u32, i32, f32);

/// A sound event name, or `none`.
impl Field for Option<String> {
    fn show(&self) -> String {
        self.clone().unwrap_or_else(|| "none".to_owned())
    }

    fn assign(&mut self, value: &str) -> Result<(), String> {
        *self = (value != "none").then(|| value.to_owned());
        Ok(())
    }
}

/// The affected blocks of an explosion: the length, and a truncation.
impl Field for Vec<BlockPos> {
    fn show(&self) -> String {
        self.len().to_string()
    }

    fn assign(&mut self, value: &str) -> Result<(), String> {
        self.truncate(value.parse().map_err(|_| format!("not a length: {value}"))?);
        Ok(())
    }
}

/// The drops of a death: the length, and a truncation.
impl Field for Vec<LivingDrop> {
    fn show(&self) -> String {
        self.len().to_string()
    }

    fn assign(&mut self, value: &str) -> Result<(), String> {
        self.truncate(value.parse().map_err(|_| format!("not a length: {value}"))?);
        Ok(())
    }
}

/// What a handler of `PlayerEventClone` reads from `player-event-clone-original-state`. It only
/// shows.
struct CloneState(String);

impl Field for CloneState {
    fn show(&self) -> String {
        self.0.clone()
    }

    fn assign(&mut self, _value: &str) -> Result<(), String> {
        Err("the old state of a clone is read only".to_owned())
    }
}

/// A knockback: the vertical part, and a push straight up.
impl Field for (f64, f64, f64) {
    fn show(&self) -> String {
        self.1.to_string()
    }

    fn assign(&mut self, value: &str) -> Result<(), String> {
        *self = (
            0.0,
            value.parse().map_err(|_| format!("not a value: {value}"))?,
            0.0,
        );
        Ok(())
    }
}

impl Field for MobEffectEventApplicableResult {
    fn show(&self) -> String {
        match self {
            Self::Apply => "apply",
            Self::Default => "default",
            Self::DoNotApply => "do-not-apply",
        }
        .to_owned()
    }

    fn assign(&mut self, value: &str) -> Result<(), String> {
        *self = match value {
            "apply" => Self::Apply,
            "default" => Self::Default,
            "do-not-apply" => Self::DoNotApply,
            _ => return Err(format!("not a result: {value}")),
        };
        Ok(())
    }
}

/// A field that the test changes, and the cancel flag.
type View<'a> = (Option<&'a mut dyn Field>, Option<&'a mut bool>);

/// Reads the record of `event`, runs `run` on the view of it and hands the record back. `None`
/// when the event has no arm or the host has no record of that type.
#[expect(clippy::too_many_lines, reason = "one arm for each event of the tables")]
fn with_view<R>(
    kind: Option<EventType>,
    name: &str,
    event: &Event,
    run: impl FnOnce(View<'_>) -> R,
) -> Option<R> {
    macro_rules! arm {
        ($get:ident, $set:ident, ref, |$data:ident| ($field:expr, $cancel:expr)) => {{
            #[allow(unused_mut)]
            let mut $data = event.$get().ok()?;
            let result = run(($field, $cancel));
            let _ = event.$set(&$data);
            Some(result)
        }};
        ($get:ident, $set:ident, val, |$data:ident| ($field:expr, $cancel:expr)) => {{
            #[allow(unused_mut)]
            let mut $data = event.$get().ok()?;
            let result = run(($field, $cancel));
            let _ = event.$set($data);
            Some(result)
        }};
    }
    macro_rules! named_arm {
        ($get:ident, $set:ident, ref, |$data:ident| ($field:expr, $cancel:expr)) => {{
            #[allow(unused_mut)]
            let mut $data = neoforge_events::$get(event).ok()?;
            let result = run(($field, $cancel));
            let _ = neoforge_events::$set(event, &$data);
            Some(result)
        }};
        ($get:ident, $set:ident, val, |$data:ident| ($field:expr, $cancel:expr)) => {{
            #[allow(unused_mut)]
            let mut $data = neoforge_events::$get(event).ok()?;
            let result = run(($field, $cancel));
            let _ = neoforge_events::$set(event, $data);
            Some(result)
        }};
    }
    match kind {
        Some(EventType::BlockBreak) => arm!(get_block_break, set_block_break, val, |data| (Some(&mut data.exp), Some(&mut data.cancelled))),
        Some(EventType::BlockPlace) => arm!(get_block_place, set_block_place, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::EntitySpawn) => arm!(get_entity_spawn, set_entity_spawn, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::CreatureSpawn) => arm!(get_creature_spawn, set_creature_spawn, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::ItemSpawn) => arm!(get_item_spawn, set_item_spawn, ref, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::LightningStrike) => arm!(get_lightning_strike, set_lightning_strike, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::EntityDamage) => arm!(get_entity_damage, set_entity_damage, val, |data| (Some(&mut data.damage), Some(&mut data.cancelled))),
        Some(EventType::EntityDamageByEntity) => arm!(get_entity_damage_by_entity, set_entity_damage_by_entity, val, |data| (Some(&mut data.damage), Some(&mut data.cancelled))),
        Some(EventType::EntityDamageByBlock) => arm!(get_entity_damage_by_block, set_entity_damage_by_block, val, |data| (Some(&mut data.damage), Some(&mut data.cancelled))),
        Some(EventType::EntityDeath) => arm!(get_entity_death, set_entity_death, val, |data| (Some(&mut data.dropped_exp), None)),
        Some(EventType::PlayerDeath) => arm!(get_player_death, set_player_death, val, |data| (Some(&mut data.dropped_exp), Some(&mut data.cancelled))),
        Some(EventType::EntityRegainHealth) => arm!(get_entity_regain_health, set_entity_regain_health, val, |data| (Some(&mut data.amount), Some(&mut data.cancelled))),
        Some(EventType::EntityPotionEffect) => arm!(get_entity_potion_effect, set_entity_potion_effect, ref, |data| (Some(&mut data.amplifier), Some(&mut data.cancelled))),
        Some(EventType::PlayerOpenSign) => arm!(get_player_open_sign, set_player_open_sign, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::PlayerVelocity) => arm!(get_player_velocity, set_player_velocity, val, |data| (Some(&mut data.velocity), Some(&mut data.cancelled))),
        Some(EventType::EntityKnockback) => arm!(get_entity_knockback, set_entity_knockback, val, |data| (Some(&mut data.knockback), Some(&mut data.cancelled))),
        Some(EventType::PlayerLinksSend) => arm!(get_player_links_send, set_player_links_send, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::PlayerStatisticIncrement) => arm!(get_player_statistic_increment, set_player_statistic_increment, val, |data| (Some(&mut data.amount), Some(&mut data.cancelled))),
        Some(EventType::GenericGame) => arm!(get_generic_game, set_generic_game, ref, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::ChunkLoad) => arm!(get_chunk_load, set_chunk_load, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::PacketSent) => arm!(get_packet_sent, set_packet_sent, val, |data| (Some(&mut data.packet_id), Some(&mut data.cancelled))),
        Some(EventType::ServerBroadcast) => arm!(get_server_broadcast, set_server_broadcast, val, |data| (None, Some(&mut data.cancelled))),
        Some(EventType::PlayerPermissionCheck) => arm!(get_player_permission_check, set_player_permission_check, val, |data| (None, None)),
        Some(_) => None,
        None => match name {
            "CommandEvent" => named_arm!(get_command, set_command, val, |data| (None, Some(&mut data.cancelled))),
            "BlockEventEntityPlaceEvent" => named_arm!(get_block_event_entity_place, set_block_event_entity_place, val, |data| (None, Some(&mut data.cancelled))),
            "ExplosionEventStart" => named_arm!(get_explosion_event_start, set_explosion_event_start, val, |data| (None, Some(&mut data.cancelled))),
            "ExplosionEventDetonate" => named_arm!(get_explosion_event_detonate, set_explosion_event_detonate, val, |data| (Some(&mut data.affected_blocks), None)),
            "ExplosionKnockbackEvent" => named_arm!(get_explosion_knockback, set_explosion_knockback, val, |data| (Some(&mut data.knockback), None)),
            "EntityInvulnerabilityCheckEvent" => named_arm!(get_entity_invulnerability_check, set_entity_invulnerability_check, val, |data| (Some(&mut data.invulnerable), None)),
            "LivingShieldBlockEvent" => named_arm!(get_living_shield_block, set_living_shield_block, val, |data| (Some(&mut data.blocked_damage), None)),
            "LivingKnockBackEvent" => named_arm!(get_living_knock_back, set_living_knock_back, val, |data| (Some(&mut data.strength), Some(&mut data.cancelled))),
            "LivingDamageEventPre" => named_arm!(get_living_damage_event_pre, set_living_damage_event_pre, val, |data| (Some(&mut data.new_damage), None)),
            "LivingDamageEventPost" => named_arm!(get_living_damage_event_post, set_living_damage_event_post, val, |data| (None, None)),
            "LivingExperienceDropEvent" => named_arm!(get_living_experience_drop, set_living_experience_drop, val, |data| (Some(&mut data.dropped_experience), Some(&mut data.cancelled))),
            "LivingDropsEvent" => named_arm!(get_living_drops, set_living_drops, val, |data| (Some(&mut data.drops), Some(&mut data.cancelled))),
            "EntityLeaveLevelEvent" => named_arm!(get_entity_leave_level, set_entity_leave_level, val, |data| (None, None)),
            "LivingEntityUseItemEventStart" => named_arm!(get_living_entity_use_item_event_start, set_living_entity_use_item_event_start, val, |data| (Some(&mut data.duration), Some(&mut data.cancelled))),
            "LivingEntityUseItemEventStop" => named_arm!(get_living_entity_use_item_event_stop, set_living_entity_use_item_event_stop, val, |data| (None, Some(&mut data.cancelled))),
            "ArrowLooseEvent" => named_arm!(get_arrow_loose, set_arrow_loose, val, |data| (Some(&mut data.charge), Some(&mut data.cancelled))),
            "MobEffectEventApplicable" => named_arm!(get_mob_effect_event_applicable, set_mob_effect_event_applicable, val, |data| (Some(&mut data.result), None)),
            "PlayLevelSoundEventAtPosition" => named_arm!(get_play_level_sound_event_at_position, set_play_level_sound_event_at_position, val, |data| (Some(&mut data.sound), Some(&mut data.cancelled))),
            "ItemAttributeModifierEvent" => named_arm!(get_item_attribute_modifier, set_item_attribute_modifier, val, |data| (None, None)),
            "GetEnchantmentLevelEvent" => named_arm!(get_get_enchantment_level, set_get_enchantment_level, val, |data| (None, None)),
            "GameRuleChangedEvent" => named_arm!(get_game_rule_changed, set_game_rule_changed, val, |data| (None, None)),
            "EffectParticleModificationEvent" => named_arm!(get_effect_particle_modification, set_effect_particle_modification, val, |data| (None, None)),
            "PlayerEventHarvestCheck" => named_arm!(get_player_event_harvest_check, set_player_event_harvest_check, val, |data| (Some(&mut data.can_harvest), None)),
            "PlayerEventTabListNameFormat" => named_arm!(get_player_event_tab_list_name_format, set_player_event_tab_list_name_format, val, |data| (None, None)),
            "PlayerEventClone" => {
                let old = neoforge_events::player_event_clone_original_state(event).ok()?;
                let slots: Vec<String> = old.inventory.iter().map(|slot| slot.slot.to_string()).collect();
                let mut shown = CloneState(format!(
                    "level={} progress={} points={} slots={}",
                    old.experience_level,
                    old.experience_progress,
                    old.total_experience,
                    slots.join(","),
                ));
                Some(run((Some(&mut shown), None)))
            }
            "EntityEventEntityConstructing" => named_arm!(get_entity_event_entity_constructing, set_entity_event_entity_constructing, ref, |data| (None, None)),
            _ => None,
        },
    }
}

/// Reads the record of a packet sent event, runs `run` on it and hands it back.
fn with_packet(event: &Event, run: impl FnOnce(&mut bindings::pumpkin::plugin::event::PacketSentEvent)) {
    if let Ok(mut data) = event.get_packet_sent() {
        run(&mut data);
        let _ = event.set_packet_sent(data);
    }
}

/// The table entry of handler index `index`: the type, the log name and whether it is an import
/// event. The handler id of slot `slot` of an entry is `2 * index + slot`.
fn entry(index: usize) -> Option<(Option<EventType>, &'static str, bool)> {
    EVENTS
        .get(index)
        .map(|(kind, name)| (*kind, *name, false))
        .or_else(|| {
            IMPORT_EVENTS
                .get(index.checked_sub(EVENTS.len())?)
                .map(|(kind, name)| (*kind, *name, true))
        })
}

/// Registers a blocking handler for the event type, or by name for an event of `neoforge-events`.
fn register(
    context: &Context,
    id: u32,
    kind: Option<EventType>,
    name: &str,
    priority: EventPriority,
) -> Result<(), String> {
    match kind {
        Some(kind) => context.register_event(id, kind, priority, true),
        None => neoforge_events::register_event(context, id, name, priority, true)?,
    }
    Ok(())
}

fn handler_id(index: usize, slot: u32) -> u32 {
    u32::try_from(index).map_or(u32::MAX, |index| index * 2 + slot)
}

/// What one handler does with one event: on its fire number `nth` only, or on every fire.
#[derive(Default)]
struct Action {
    nth: Option<u32>,
    value: Option<String>,
    cancel: Option<bool>,
    /// Damages a golden sword through the v0.2 `damage-item` import, which reads its enchantment
    /// levels on the server.
    damage: bool,
    /// Plays a stone sound and an anvil sound through the v0.2 world import, which defers them.
    sounds: bool,
}

#[derive(Default)]
struct State {
    context: Option<Context>,
    actions: HashMap<(String, u32), Action>,
    /// Whether a handler of the sound event plays one more sound.
    replay: bool,
    /// Whether the handler of [`IMPORT_EVENTS`] logs.
    armed: bool,
    /// `(id, extra)`: the handler of `PacketSentEvent` cancels the packets with the id `id` and
    /// adds a packet with the id `extra` after each.
    packet_rule: Option<(i32, i32)>,
    /// Whether the handler of `PacketSentEvent` answers a packet with the text `reply-me` with a
    /// title.
    packet_reply: bool,
    /// `(on, reply)`: the handler of `PacketSentEvent` answers a packet with the text `on` with a
    /// message `reply`.
    relay: Option<(String, String)>,
    /// `(event, player and command)`: the first handler of `event` performs the command, once.
    perform_on: Option<(String, String)>,
    fires: HashMap<(String, u32), u32>,
    log: Vec<String>,
}

/// The state of the plugin. A `wasm32-wasip3` component runs each call as its own task, and a
/// `thread_local!` is not shared between tasks, so the state is a global.
struct Global(Mutex<State>);

// SAFETY: a Wasm component instance runs on one thread, so nothing shares the handles of `State`.
unsafe impl Send for Global {}
unsafe impl Sync for Global {}

impl Global {
    fn with_borrow<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        f(&self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn with_borrow_mut<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

static STATE: LazyLock<Global> = LazyLock::new(|| Global(Mutex::default()));

/// Logs what handler `slot` sees, then runs its action.
fn handle(
    kind: Option<EventType>,
    name: &str,
    import: bool,
    slot: u32,
    event: &Event,
) -> Result<(bool, bool), String> {
    let (armed, packet_rule, packet_reply, relay) = STATE.with_borrow(|state| {
        (
            state.armed,
            state.packet_rule,
            state.packet_reply,
            state.relay.clone(),
        )
    });
    if kind == Some(EventType::PacketSent)
        && let Some((on, reply)) = &relay
    {
        with_packet(event, |data| {
            if data
                .raw_payload
                .windows(on.len())
                .any(|window| window == on.as_bytes())
            {
                data.player
                    .send_system_message(TextComponent::text(reply), false);
            }
        });
    }
    if !armed && import {
        return Ok((false, false));
    }
    if kind == Some(EventType::PacketSent) {
        with_packet(event, |data| {
            if packet_reply && data.raw_payload.windows(8).any(|window| window == b"reply-me") {
                data.player.show_title(TextComponent::text("replied"));
            }
            if let Some((id, extra)) = packet_rule
                && data.packet_id == id
            {
                data.cancelled = true;
                data.extra_packets.push(RawPacket {
                    packet_id: extra,
                    payload: vec![7],
                });
            }
        });
    }
    let Some(action) = with_view(kind, name, event, |(mut field, mut cancelled)| {
        STATE.with_borrow_mut(|state| {
            let key = (name.to_owned(), slot);
            let fire = state.fires.entry(key.clone()).or_default();
            *fire += 1;
            let fire = *fire;
            state.log.push(format!(
                "{name} W{} {} {}",
                slot + 1,
                field.as_ref().map_or_else(|| "-".to_owned(), |field| field.show()),
                cancelled
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), ToString::to_string),
            ));
            let Some(action) = state.actions.get(&key) else {
                return Ok((false, false));
            };
            if action.nth.is_some_and(|nth| nth != fire) {
                return Ok((false, false));
            }
            if let (Some(value), Some(field)) = (&action.value, field.as_mut()) {
                field.assign(value)?;
            }
            if let (Some(cancel), Some(cancelled)) = (action.cancel, cancelled.as_mut()) {
                **cancelled = cancel;
            }
            Ok((action.damage, action.sounds))
        })
    }) else {
        return Ok((false, false));
    };
    action
}

/// `on <event> <slot> [nth=<n>] [value=<v>] [cancel=<bool>]`: the action of handler `slot`.
fn configure(words: &[&str]) -> Result<(), String> {
    let [event, slot, settings @ ..] = words else {
        return Err("on <event> <slot> [nth=<n>] [value=<v>] [cancel=<bool>]".to_owned());
    };
    let slot: u32 = slot.parse().map_err(|_| format!("not a slot: {slot}"))?;
    let mut action = Action::default();
    for setting in settings {
        match setting.split_once('=') {
            Some(("nth", nth)) => action.nth = Some(nth.parse().map_err(|_| nth.to_owned())?),
            Some(("value", value)) => action.value = Some(value.to_owned()),
            Some(("cancel", cancel)) => {
                action.cancel = Some(cancel.parse().map_err(|_| cancel.to_owned())?);
            }
            Some(("damage", damage)) => {
                action.damage = damage.parse().map_err(|_| damage.to_owned())?;
            }
            Some(("sounds", sounds)) => {
                action.sounds = sounds.parse().map_err(|_| sounds.to_owned())?;
            }
            _ => return Err(format!("not a setting: {setting}")),
        }
    }
    let slot = slot.checked_sub(1).ok_or("the slots start at 1")?;
    STATE.with_borrow_mut(|state| state.actions.insert(((*event).to_owned(), slot), action));
    Ok(())
}

/// `perform <player> <command...>`: the player performs a command through the v0.2 player
/// import, and the reply is what the import returns.
async fn perform(words: &[&str]) -> Result<String, String> {
    let [name, command @ ..] = words else {
        return Err("perform <player> <command...>".to_owned());
    };
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let player = server
        .get_player_by_name(name)
        .ok_or_else(|| format!("no player {name}"))?;
    Ok(player.perform_command(command.join(" ")).await.to_string())
}

/// `spawn <x> <y> <z>`: spawns a pig through the v0.2 world import, and returns its entity id.
async fn spawn(words: &[&str]) -> Result<String, String> {
    let [x, y, z] = words else {
        return Err("spawn <x> <y> <z>".to_owned());
    };
    let coordinate = |text: &str| text.parse::<f64>().map_err(|_| format!("not a number: {text}"));
    let position = (coordinate(x)?, coordinate(y)?, coordinate(z)?);
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    let pig = world.spawn_entity(EntityType::Pig, position).await;
    Ok(pig.get_id().to_string())
}

/// `sound <x> <y> <z>`: plays a stone sound through the v0.2 world import.
async fn sound(words: &[&str]) -> Result<String, String> {
    let [x, y, z] = words else {
        return Err("sound <x> <y> <z>".to_owned());
    };
    let coordinate = |text: &str| text.parse::<f64>().map_err(|_| format!("not a number: {text}"));
    let position = (coordinate(x)?, coordinate(y)?, coordinate(z)?);
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    world.play_sound(Sound::BlockStoneBreak, SoundCategory::Players, position, 1.0, 1.0);
    Ok(String::new())
}

/// `order <player> <x> <y> <z>`: in one call, plays a stone sound and an anvil sound through the
/// world, stops the stone sound for the player, and plays a pig sound to the player.
async fn order(words: &[&str]) -> Result<String, String> {
    let [name, x, y, z] = words else {
        return Err("order <player> <x> <y> <z>".to_owned());
    };
    let coordinate = |text: &str| text.parse::<f64>().map_err(|_| format!("not a number: {text}"));
    let position = (coordinate(x)?, coordinate(y)?, coordinate(z)?);
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    let player = server
        .get_player_by_name(name)
        .ok_or_else(|| format!("no player {name}"))?;
    world.play_sound(Sound::BlockStoneBreak, SoundCategory::Players, position, 1.0, 1.0);
    world.play_sound(Sound::BlockAnvilLand, SoundCategory::Players, position, 1.0, 1.0);
    player.stop_sound(Some(Sound::BlockStoneBreak), None);
    player.play_sound(Sound::EntityPigAmbient, SoundCategory::Players, 1.0, 1.0);
    Ok(String::new())
}

/// `equip <x> <y> <z>`: spawns a pig and sets a golden sword in its main hand through the v0.2
/// `set-equipment` import, which reads the attribute modifiers of the sword and so fires
/// `ItemAttributeModifierEvent` at the handlers of this plugin. Returns the entity id.
async fn equip(words: &[&str]) -> Result<String, String> {
    let [x, y, z] = words else {
        return Err("equip <x> <y> <z>".to_owned());
    };
    let coordinate = |text: &str| text.parse::<f64>().map_err(|_| format!("not a number: {text}"));
    let position = (coordinate(x)?, coordinate(y)?, coordinate(z)?);
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    let pig = world.spawn_entity(EntityType::Pig, position).await;
    let living = pig.as_living().ok_or("a pig is not living")?;
    living
        .set_equipment(
            EquipmentSlot::MainHand,
            Some(ItemStack::new("minecraft:golden_sword", 1)),
        )
        .await;
    Ok(pig.get_id().to_string())
}

/// `ordered <case> <name>`: synchronous and asynchronous imports that send packets to player
/// `name` in one guest call. The packets must reach the client in call order.
async fn ordered(words: &[&str]) -> Result<String, String> {
    let [case, name, ..] = words else {
        return Err("ordered <case> <name>".to_owned());
    };
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let player = server
        .get_player_by_name(name)
        .ok_or_else(|| format!("no player {name}"))?;
    let say = |text: &str| player.send_system_message(TextComponent::text(text), false);
    match *case {
        // A message, then a ban that kicks the player: the message arrives before the kick.
        "ban" => {
            say("ordered-banned");
            player
                .ban(BanPlayerOptions {
                    reason: Some(TextComponent::text("ordered-ban-reason")),
                    source: None,
                    expires_at_utc: None,
                    duration_seconds: None,
                    kick_if_online: true,
                    log_to_console: false,
                })
                .await;
        }
        // A synchronous message, an asynchronous broadcast, a synchronous message.
        "broadcast" => {
            say("ordered-one");
            server
                .broadcast_message(
                    TextComponent::text("ordered-two"),
                    TextComponent::text("Server"),
                )
                .await;
            say("ordered-three");
        }
        // A kick of the player, then a game rule change `value`: the change does not wait for
        // the flush of the disconnect packet.
        "kick" => {
            let value = words.get(2) == Some(&"true");
            let java = player.as_java().ok_or("not a java player")?;
            java.kick(JavaKickOptions {
                reason: TextComponent::text("ordered-kick"),
                log_to_console: false,
                teardown_policy: SocketTeardownPolicy::Graceful,
            })
            .await;
            let world = server
                .get_all_worlds()
                .into_iter()
                .next()
                .ok_or("no world")?;
            world.set_game_rule(GameRule::SpawnPhantoms, GameRuleValue::Bool(value));
        }
        // `count` messages `bulk-0` to `bulk-<count - 1>`.
        "bulk" => {
            let count: u32 = words
                .get(2)
                .and_then(|count| count.parse().ok())
                .ok_or("bulk <name> <count>")?;
            for index in 0..count {
                say(&format!("bulk-{index};"));
            }
        }
        // The message `text`.
        "say" => say(words.get(2).ok_or("say <name> <text>")?),
        // A message, then a kick that drops the connection without a disconnect packet.
        "drop-kick" => {
            say("drop-kick-message");
            let java = player.as_java().ok_or("not a java player")?;
            java.kick(JavaKickOptions {
                reason: TextComponent::text("drop-kick"),
                log_to_console: false,
                teardown_policy: SocketTeardownPolicy::DropConnection,
            })
            .await;
        }
        // A message that the handler of `PacketSentEvent` answers with a title, after `packet-reply`.
        "reply" => say("reply-me"),
        // `container <x> <y> <z>`: a clear, then a stack in slot 0, of the container at the
        // position.
        "container" => {
            let number = |index: usize| {
                words
                    .get(index)
                    .and_then(|text| text.parse::<i32>().ok())
                    .ok_or("container <name> <x> <y> <z>")
            };
            let pos = BlockPos {
                x: number(2)?,
                y: number(3)?,
                z: number(4)?,
            };
            let world = server
                .get_all_worlds()
                .into_iter()
                .next()
                .ok_or("no world")?;
            let container = match world.get_block_entity(pos) {
                Some(BlockEntityType::ChestBlockEntity(chest)) => chest.get_container(),
                Some(BlockEntityType::JukeboxBlockEntity(jukebox)) => {
                    // A stop, then a start: the jukebox plays at the end.
                    jukebox.stop_playing();
                    jukebox.start_playing(1000);
                    return Ok(String::new());
                }
                _ => return Err("no container".to_owned()),
            };
            container.clear();
            container
                .set_stack(0, Some(ItemStack::new("minecraft:stone", 1)))
                .await;
        }
        // `jukebox-record <name> <x> <y> <z>` and `jukebox-record-inventory ...`: a clear, then a
        // record in slot 0 of the jukebox, through the container and through its inventory.
        "jukebox-record" | "jukebox-record-inventory" => {
            let coordinate = |index: usize| {
                words
                    .get(index)
                    .and_then(|text| text.parse::<i32>().ok())
                    .ok_or("jukebox-record <name> <x> <y> <z>")
            };
            let pos = BlockPos {
                x: coordinate(2)?,
                y: coordinate(3)?,
                z: coordinate(4)?,
            };
            let world = server
                .get_all_worlds()
                .into_iter()
                .next()
                .ok_or("no world")?;
            let Some(BlockEntityType::JukeboxBlockEntity(jukebox)) = world.get_block_entity(pos)
            else {
                return Err("no jukebox".to_owned());
            };
            let container = jukebox.get_container();
            let record = Some(ItemStack::new("minecraft:music_disc_cat", 1));
            if *case == "jukebox-record" {
                container.clear();
                container.set_stack(0, record).await;
            } else {
                let inventory = container.get_inventory();
                inventory.clear().await;
                inventory.set_item(0, record).await;
            }
        }
        _ => return Err(format!("not an ordered case: {case}")),
    }
    Ok(String::new())
}

/// `import <name> <args...>`: calls one group of synchronous imports in one guest call. Each
/// import fires an event that a Wasm handler listens to, so the call hangs unless the host defers
/// the work until the guest call ends.
async fn import(words: &[&str]) -> Result<String, String> {
    let number = |text: &str| text.parse::<i32>().map_err(|_| format!("not a number: {text}"));
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    let player = |name: &str| {
        server
            .get_player_by_name(name)
            .ok_or_else(|| format!("no player {name}"))
    };
    let links = || {
        vec![ServerLink {
            label: ServerLinkLabel::Known(KnownServerLink::Support),
            url: "https://example.org".to_owned(),
        }]
    };
    match words {
        ["sign", name, x, y, z] => player(name)?.open_sign_editor(
            BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            },
            true,
        ),
        // One guest call sends three packets: a message, a title and a message.
        ["messages", name] => {
            let player = player(name)?;
            player.send_system_message(TextComponent::text("one"), false);
            player.show_title(TextComponent::text("two"));
            player.send_system_message(TextComponent::text("three"), false);
        }
        // A raw packet with the id `id` between two messages, in one guest call.
        ["raw-between", name, id] => {
            let player = player(name)?;
            let java = player.as_java().ok_or("not a java player")?;
            player.send_system_message(TextComponent::text("one"), false);
            java.send_raw_packet(number(id)?, &[9]);
            player.send_system_message(TextComponent::text("three"), false);
        }
        ["harvest", name, x, y, z] => {
            let pos = BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            };
            return Ok(player(name)?.can_harvest_block(pos).to_string());
        }
        ["tab-name", name] => {
            return Ok(player(name)?
                .get_tab_list_name()
                .map_or_else(|| "none".to_owned(), |name| name.get_text()));
        }
        ["remove-effect", name] => {
            let living = player(name)?.as_entity().as_living().ok_or("not living")?;
            return Ok(living.remove_effect(StatusEffectType::Speed).to_string());
        }
        ["remove-stack", x, y, z] => {
            let pos = BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            };
            let Some(BlockEntityType::JukeboxBlockEntity(jukebox)) = world.get_block_entity(pos)
            else {
                return Err("no jukebox".to_owned());
            };
            let removed = jukebox.get_container().remove_stack(0);
            return Ok(if removed.is_some() { "some" } else { "none" }.to_owned());
        }
        // A peek of a shulker from 0 plays the open sound.
        ["mob-data", id] => {
            let mob = world
                .get_entity_by_id(number(id)?)
                .ok_or("no entity")?
                .as_mob()
                .ok_or("not a mob")?;
            return Ok(mob
                .set_mob_data(MobData::Shulker(ShulkerData {
                    attached_face: BlockDirection::Down,
                    peek_amount: 100,
                    color: None,
                }))
                .to_string());
        }
        ["remove", id] => world
            .get_entity_by_id(number(id)?)
            .ok_or("no entity")?
            .remove(),
        ["clear", x, y, z] => {
            let pos = BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            };
            let Some(BlockEntityType::JukeboxBlockEntity(jukebox)) = world.get_block_entity(pos)
            else {
                return Err("no jukebox".to_owned());
            };
            jukebox.get_container().clear();
        }
        ["mining", name, x, y, z] => {
            let pos = BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            };
            return Ok(player(name)?.get_mining_speed(pos).to_string());
        }
        // A command that needs a permission, registered while a player is online.
        ["register-command", name] => {
            let command = Command::new(&[(*name).to_owned()], "a test command");
            command.execute_with_handler_id(1);
            // The import is asynchronous: the context leaves the state while the call runs.
            let context = STATE
                .with_borrow_mut(|state| state.context.take())
                .ok_or("no context")?;
            context
                .register_command(command, "test.command".to_owned())
                .await;
            STATE.with_borrow_mut(|state| state.context = Some(context));
        }
        // The resend of the commands runs the permission check of each command for the player.
        ["reload-commands"] => {
            let context = STATE
                .with_borrow_mut(|state| state.context.take())
                .ok_or("no context")?;
            context.reload_commands_for_everyone().await;
            STATE.with_borrow_mut(|state| state.context = Some(context));
        }
        ["clear-equipment", id] => world
            .get_entity_by_id(number(id)?)
            .ok_or("no entity")?
            .as_living()
            .ok_or("not living")?
            .clear_equipment(),
        ["velocity", name] => player(name)?.set_velocity((0.0, 0.5, 0.0)),
        ["knockback", name] => player(name)?.apply_knockback(0.4, 1.0, 0.0),
        ["links", name] => player(name)?.set_server_links(links()),
        // The set and the increment of each statistic fire in call order: 5, then 2.
        ["statistics", name] => {
            let player = player(name)?;
            player.set_statistic(StatisticCategory::Mined, 1, 5);
            player.increment_statistic(StatisticCategory::Mined, 1, 2);
            player.set_custom_statistic(CustomStatistic::Jump, 5);
            player.increment_custom_statistic(CustomStatistic::Jump, 2);
        }
        // The sleep sets the pose and the `TimeSinceRest` statistic.
        ["sleep", name, x, y, z] => player(name)?.sleep(BlockPos {
            x: number(x)?,
            y: number(y)?,
            z: number(z)?,
        }),
        ["game-rule", value] => {
            let value = *value == "true";
            world.set_game_rule(GameRule::SpawnPhantoms, GameRuleValue::Bool(value));
            if !matches!(world.get_game_rule(GameRule::SpawnPhantoms), GameRuleValue::Bool(set) if set == value)
            {
                return Err("the guest reads the old value".to_owned());
            }
        }
        ["jukebox", x, y, z] => {
            let pos = BlockPos {
                x: number(x)?,
                y: number(y)?,
                z: number(z)?,
            };
            let Some(BlockEntityType::JukeboxBlockEntity(jukebox)) = world.get_block_entity(pos)
            else {
                return Err("no jukebox".to_owned());
            };
            jukebox.stop_playing();
        }
        ["force", x, z] => world.set_chunk_force_loaded(number(x)?, number(z)?, true),
        ["effects", name] => {
            let player = player(name)?;
            player.remove_effect(StatusEffectType::Speed);
            player.clear_effects();
        }
        ["reset-attributes", name] => player(name)?
            .as_entity()
            .as_living()
            .ok_or("not living")?
            .reset_all_attributes(),
        _ => return Err(format!("not an import: {words:?}")),
    }
    Ok(String::new())
}

/// `async-import <group> ...`: calls one group of async imports in one guest call. The imports
/// fire events that a Wasm handler listens to, so the call hangs unless the host runs the work in
/// `run_blocking`. The groups: `inventory <name>`, `effects <x> <y> <z>`, `chat <name>` and
/// `spawn <x> <y> <z>`.
async fn async_import(words: &[&str]) -> Result<String, String> {
    let server = STATE
        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
        .ok_or("no context")?;
    let world = server
        .get_all_worlds()
        .into_iter()
        .next()
        .ok_or("no world")?;
    let position = |x: &str, y: &str, z: &str| -> Result<(f64, f64, f64), String> {
        let coordinate = |text: &str| text.parse::<f64>().map_err(|_| format!("not a number: {text}"));
        Ok((coordinate(x)?, coordinate(y)?, coordinate(z)?))
    };
    let stone = |count: u8| Some(ItemStack::new("minecraft:stone", count));
    match words {
        // The player inventory arms: they sync the slot to the client.
        ["inventory", name] => {
            let player = server
                .get_player_by_name(name)
                .ok_or_else(|| format!("no player {name}"))?;
            let hotbar = player.get_inventory();
            hotbar.set_item_in_hand(Hand::Right, stone(1)).await;
            hotbar.set_storage_contents(vec![stone(2), stone(3)]).await;
            player.set_inventory_item(4, stone(4)).await;
            player.set_item_in_hand(Hand::Left, stone(5)).await;
            let inventory = hotbar.as_inventory();
            inventory.set_item(5, stone(6)).await;
            inventory.add_item(ItemStack::new("minecraft:stone", 7)).await;
            inventory.add_items(vec![ItemStack::new("minecraft:stone", 8)]).await;
            inventory.remove_item(5).await;
            inventory.remove_item_stack(ItemStack::new("minecraft:stone", 1)).await;
            inventory.remove_matching(ItemStack::new("minecraft:stone", 1)).await;
            inventory.remove_by_id("minecraft:stone".to_owned(), 1).await;
            inventory.remove_all_by_id("minecraft:stone".to_owned()).await;
            inventory.clear().await;
        }
        // An effect on a pig.
        ["effects", x, y, z] => {
            let pig = world.spawn_entity(EntityType::Pig, position(x, y, z)?).await;
            let living = pig.as_living().ok_or("a pig is not living")?;
            living
                .add_effect(StatusEffectInstance {
                    effect_type: StatusEffectType::Speed,
                    duration: 200,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                })
                .await;
            living.clear_effects().await;
        }
        ["chat", name] => {
            let player = server
                .get_player_by_name(name)
                .ok_or_else(|| format!("no player {name}"))?;
            player.chat("a message of the async import group".to_owned()).await;
        }
        // Each import builds an entity, and the constructor fires its event.
        ["spawn", x, y, z] => {
            let at = position(x, y, z)?;
            world.spawn_entity(EntityType::Pig, at).await;
            world
                .spawn_entity_with_uuid(EntityType::Pig, at, uuid::generate(), 0.0, 0.0)
                .await;
            world
                .spawn_item_with_uuid(
                    at,
                    ItemStack::new("minecraft:stone", 1),
                    uuid::generate(),
                    0.0,
                    0.0,
                )
                .await;
            world
                .spawn_experience_orb_with_uuid(at, 3, uuid::generate(), 0.0, 0.0)
                .await;
            world.drop_item(at, ItemStack::new("minecraft:stone", 1)).await;
            world
                .drop_item_naturally(at, ItemStack::new("minecraft:stone", 1))
                .await;
        }
        _ => return Err(format!("not an async import group: {words:?}")),
    }
    Ok(String::new())
}

struct Component;

impl Guest for Component {
    fn init_plugin() {}

    async fn on_load(context: Context) -> Result<(), String> {
        for (index, (kind, name)) in EVENTS.iter().enumerate() {
            register(&context, handler_id(index, 0), *kind, name, EventPriority::High)?;
            register(&context, handler_id(index, 1), *kind, name, EventPriority::Normal)?;
        }
        for (index, (kind, name)) in IMPORT_EVENTS
            .iter()
            .enumerate()
            .take(EAGER_IMPORT_EVENTS)
        {
            let id = handler_id(EVENTS.len() + index, 0);
            register(&context, id, *kind, name, EventPriority::High)?;
        }
        STATE.with_borrow_mut(|state| state.context = Some(context));
        Ok(())
    }

    async fn on_unload(_context: Context) -> Result<(), String> {
        Ok(())
    }

    async fn handle_event(event_id: u32, _server: ServerInstance, event: &Event) {
        let slot = event_id % 2;
        let Some((kind, name, import)) = entry((event_id / 2) as usize) else {
            STATE.with_borrow_mut(|state| state.log.push(format!("error no handler {event_id}")));
            return;
        };
        match handle(kind, name, import, slot, event) {
            Ok((damage, sounds)) => {
                if damage {
                    ItemStack::new("minecraft:golden_sword", 1).damage_item(1).await;
                }
                if sounds
                    && let Some(server) = STATE
                        .with_borrow(|state| state.context.as_ref().map(Context::get_server))
                    && let Some(world) = server.get_all_worlds().into_iter().next()
                {
                    let position = (9000.5, 100.0, 9000.5);
                    world.play_sound(Sound::BlockStoneBreak, SoundCategory::Players, position, 1.0, 1.0);
                    world.play_sound(Sound::BlockAnvilLand, SoundCategory::Players, position, 1.0, 1.0);
                }
            }
            Err(error) => STATE.with_borrow_mut(|state| state.log.push(format!("error {error}"))),
        }
        let call = STATE.with_borrow_mut(|state| {
            state
                .perform_on
                .take_if(|(event, _)| slot == 0 && event.as_str() == name)
        });
        if let Some((_, words)) = call {
            let words: Vec<&str> = words.split(' ').collect();
            let line = match perform(&words).await {
                Ok(reply) => format!("performed {reply}"),
                Err(error) => format!("error {error}"),
            };
            STATE.with_borrow_mut(|state| state.log.push(line));
        }
        // Only the first handler replays, so each sound causes one more sound.
        if slot == 0
            && name == "PlayLevelSoundEventAtPosition"
            && STATE.with_borrow(|state| state.replay)
            && let Some(server) = STATE
                .with_borrow(|state| state.context.as_ref().map(Context::get_server))
            && let Some(world) = server.get_all_worlds().into_iter().next()
            && let Ok(data) = neoforge_events::get_play_level_sound_event_at_position(event)
        {
            let position = data.position;
            let _ = neoforge_events::set_play_level_sound_event_at_position(event, data);
            world.play_sound(Sound::BlockStoneBreak, SoundCategory::Players, position, 1.0, 1.0);
        }
    }

    async fn handle_command(
        command_id: u32,
        _sender: CommandSender,
        _server: ServerInstance,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        Ok(command_id as i32)
    }

    async fn handle_command_suggestion(
        _handler_id: u32,
        _sender: CommandSender,
        _server: ServerInstance,
        _request: SuggestionRequest,
    ) -> CommandSuggestions {
        CommandSuggestions {
            start: 0,
            length: 0,
            values: Vec::new(),
        }
    }

    async fn handle_task(_handler_id: u32, _server: ServerInstance) {}

    /// The test protocol: `reset`, `on ...` (see [`configure`]), `log` (returns and clears the
    /// log), `spawn ...` (see [`spawn`]), `equip ...` (see [`equip`]) and `perform ...` (see
    /// [`perform`]).
    async fn handle_ipc_message(_sender: String, message: Vec<u8>) -> Result<Vec<u8>, String> {
        let message = String::from_utf8(message).map_err(|error| error.to_string())?;
        let words: Vec<&str> = message.split_whitespace().collect();
        let reply = match words.as_slice() {
            ["reset"] => {
                STATE.with_borrow_mut(|state| {
                    state.actions.clear();
                    state.fires.clear();
                    state.log.clear();
                    state.armed = false;
                    state.packet_rule = None;
                    state.packet_reply = false;
                    state.relay = None;
                    state.perform_on = None;
                });
                String::new()
            }
            ["on", rest @ ..] => {
                configure(rest)?;
                String::new()
            }
            ["log"] => STATE.with_borrow_mut(|state| std::mem::take(&mut state.log).join("\n")),
            ["spawn", rest @ ..] => spawn(rest).await?,
            ["perform", rest @ ..] => perform(rest).await?,
            ["perform-on", event, rest @ ..] => {
                let call = ((*event).to_owned(), rest.join(" "));
                STATE.with_borrow_mut(|state| state.perform_on = Some(call));
                String::new()
            }
            ["sound", rest @ ..] => sound(rest).await?,
            ["order", rest @ ..] => order(rest).await?,
            ["import", rest @ ..] => import(rest).await?,
            ["listen"] => {
                STATE.with_borrow(|state| {
                    let context = state.context.as_ref().ok_or("no context")?;
                    for (index, (kind, name)) in IMPORT_EVENTS
                        .iter()
                        .enumerate()
                        .skip(EAGER_IMPORT_EVENTS)
                    {
                        let id = handler_id(EVENTS.len() + index, 0);
                        register(context, id, *kind, name, EventPriority::High)?;
                    }
                    Ok::<(), String>(())
                })?;
                String::new()
            }
            ["async-import", rest @ ..] => async_import(rest).await?,
            ["arm"] => {
                STATE.with_borrow_mut(|state| state.armed = true);
                String::new()
            }
            ["packet-rule", id, extra] => {
                let parse = |text: &str| text.parse::<i32>().map_err(|_| format!("not a number: {text}"));
                let rule = (parse(id)?, parse(extra)?);
                STATE.with_borrow_mut(|state| state.packet_rule = Some(rule));
                String::new()
            }
            ["replay", flag] => {
                STATE.with_borrow_mut(|state| state.replay = *flag == "on");
                String::new()
            }
            ["equip", rest @ ..] => equip(rest).await?,
            ["ordered", rest @ ..] => ordered(rest).await?,
            ["relay", on, reply] => {
                let relay = Some(((*on).to_owned(), (*reply).to_owned()));
                STATE.with_borrow_mut(|state| state.relay = relay);
                String::new()
            }
            ["relay-off"] => {
                STATE.with_borrow_mut(|state| state.relay = None);
                String::new()
            }
            ["packet-reply"] => {
                STATE.with_borrow_mut(|state| state.packet_reply = true);
                String::new()
            }
            _ => return Err(format!("unknown message: {message}")),
        };
        Ok(reply.into_bytes())
    }

    async fn handle_ai_goal_can_start(
        _goal_id: u32,
        _server: ServerInstance,
        _entity: Entity,
    ) -> bool {
        false
    }

    async fn handle_ai_goal_should_continue(
        _goal_id: u32,
        _server: ServerInstance,
        _entity: Entity,
    ) -> bool {
        false
    }

    async fn handle_ai_goal_start(_goal_id: u32, _server: ServerInstance, _entity: Entity) {}

    async fn handle_ai_goal_tick(_goal_id: u32, _server: ServerInstance, _entity: Entity) {}

    async fn handle_ai_goal_stop(_goal_id: u32, _server: ServerInstance, _entity: Entity) {}

    async fn handle_generate_phase(
        _generator_id: u32,
        _phase: GenerationPhase,
        _chunk: ChunkBuffer,
    ) {
    }
}

impl metadata::Guest for Component {
    fn get_metadata() -> metadata::PluginMetadata {
        metadata::PluginMetadata {
            name: PLUGIN_NAME.to_owned(),
            version: "1.0.0".to_owned(),
            authors: Vec::new(),
            description: "Test guest of the cross-channel dispatch tests".to_owned(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        }
    }
}

impl gametest_callbacks::Guest for Component {
    fn invoke_void(_callback: VoidCallbackId) {}

    fn invoke_test(_callback: TestCallbackId, _test: Test) {}

    async fn invoke_async_test(_callback: AsyncTestCallbackId, _test: Test) {}

    fn invoke_block_predicate(
        _callback: BlockPredicateCallbackId,
        _permutation: BlockPermutation,
    ) -> bool {
        false
    }

    fn invoke_entity_predicate(_callback: EntityPredicateCallbackId, _entity: &Entity) -> bool {
        false
    }
}

bindings::export!(Component with_types_in bindings);
