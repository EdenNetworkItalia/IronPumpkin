mod award_stats;
pub use award_stats::*;
mod acknowledge_block;
mod actionbar;
mod add_entity_motion;
mod add_resource_pack;
pub use add_resource_pack::*;
mod remove_resource_pack;
pub use remove_resource_pack::*;
mod block_destroy_stage;
mod block_entity_data;
mod block_event;
mod block_update;
mod boss_event;
mod bossevent_action;
mod center_chunk;
mod change_difficulty;
mod chunk_batch_end;
mod chunk_batch_start;
pub mod chunk_data;
mod clear_dialog;
mod clear_title;
mod close_container;
mod combat_death;
mod command_suggestions;
mod commands;
mod cookie_request;
mod custom_payload;
mod damage_event;
mod disconnect;
mod disguised_chat_message;
mod display_objective;
mod entity_animation;
mod entity_metadata;
mod entity_position_sync;
mod entity_sound_effect;
mod entity_status;
mod entity_velocity;
mod explode;
mod game_event;
mod head_rot;
mod hurt_animation;
mod initialize_world_border;
mod item_cooldown;
mod keep_alive;
mod level_event;
mod light_update;
mod login;
mod map_item_data;
mod merchant_offers;
mod multi_block_update;
mod open_book;
mod open_screen;
mod open_sign_editor;
mod particle;
mod ping_response;
mod player_abilities;
mod player_action;
mod player_chat_message;
mod player_info_update;
mod player_position;
mod player_remove;
mod player_spawn_data;
mod player_spawn_position;
mod recipe_book_add;
mod recipe_book_settings;
mod remove_entities;
mod remove_mob_effect;
mod reset_score;
mod respawn;
mod select_advancements_tab;
mod server_links;
mod set_border_center;
mod set_border_lerp_size;
mod set_border_size;
mod set_border_warning_delay;
mod set_border_warning_distance;
mod set_camera;
mod set_container_content;
mod set_container_property;
mod set_container_slot;
mod set_cursor_slot;
mod set_equipment;
mod set_experience;
mod set_health;
mod set_held_item;
mod set_passengers;
mod set_player_inventory;
mod set_player_team;
mod set_time;
mod set_title;
mod set_title_animation;
mod show_dialog;
mod sound_effect;
mod spawn_entity;
mod stop_sound;
mod store_cookie;
mod subtitle;
mod system_chat_message;
mod tab_list;
mod take_item;
mod teleport_entity;
mod ticking_state;
mod ticking_step;
mod transfer;
mod unload_chunk;
mod update_advancement;
mod update_attributes;
mod update_entity_pos;
mod update_entity_pos_rot;
mod update_entity_rot;
mod update_mob_effect;
mod update_objectives;
mod update_score;
mod worldevent;

pub use acknowledge_block::*;
pub use actionbar::*;
pub use add_entity_motion::*;
pub use block_destroy_stage::*;
pub use block_entity_data::*;
pub use block_event::*;
pub use block_update::*;
pub use boss_event::*;
pub use bossevent_action::*;
pub use center_chunk::*;
pub use change_difficulty::*;
pub use chunk_batch_end::*;
pub use chunk_batch_start::*;
pub use chunk_data::*;
pub use clear_dialog::*;
pub use clear_title::*;
pub use close_container::*;
pub use combat_death::*;
pub use command_suggestions::*;
pub use commands::*;
pub use cookie_request::*;
pub use custom_payload::*;
pub use damage_event::*;
pub use disconnect::*;
pub use disguised_chat_message::*;
pub use display_objective::*;
pub use entity_animation::*;
pub use entity_metadata::*;
pub use entity_position_sync::*;
pub use entity_sound_effect::*;
pub use entity_status::*;
pub use entity_velocity::*;
pub use explode::*;
pub use game_event::*;
pub use head_rot::*;
pub use hurt_animation::*;
pub use initialize_world_border::*;
pub use item_cooldown::*;
pub use keep_alive::*;
pub use level_event::*;
pub use light_update::*;
pub use login::*;
pub use map_item_data::*;
pub use merchant_offers::*;
pub use multi_block_update::*;
pub use open_book::*;
pub use open_screen::*;
pub use open_sign_editor::*;
pub use particle::*;
pub use ping_response::*;
pub use player_abilities::*;
pub use player_action::*;
pub use player_chat_message::*;
pub use player_info_update::*;
pub use player_position::*;
pub use player_remove::*;
pub use player_spawn_data::*;
pub use player_spawn_position::*;
pub use recipe_book_add::*;
pub use recipe_book_settings::*;
pub use remove_entities::*;
pub use remove_mob_effect::*;
pub use reset_score::*;
pub use respawn::*;
pub use select_advancements_tab::*;
pub use server_links::*;
pub use set_border_center::*;
pub use set_border_lerp_size::*;
pub use set_border_size::*;
pub use set_border_warning_delay::*;
pub use set_border_warning_distance::*;
pub use set_camera::*;
pub use set_container_content::*;
pub use set_container_property::*;
pub use set_container_slot::*;
pub use set_cursor_slot::*;
mod set_entity_link;
pub use set_entity_link::*;
pub use set_equipment::*;

pub use set_experience::*;
pub use set_health::*;
pub use set_held_item::*;
pub use set_passengers::*;
pub use set_player_inventory::*;
pub use set_player_team::*;
pub use set_time::*;
pub use set_title::*;
pub use set_title_animation::*;
pub use show_dialog::*;
pub use sound_effect::*;
pub use spawn_entity::*;
pub use stop_sound::*;
pub use store_cookie::*;
pub use subtitle::*;
pub use system_chat_message::*;
pub use tab_list::*;
pub use take_item::*;
pub use teleport_entity::*;
pub use ticking_state::*;
pub use ticking_step::*;
pub use transfer::*;
pub use unload_chunk::*;
pub use update_advancement::*;
pub use update_attributes::*;
pub use update_entity_pos::*;
pub use update_entity_pos_rot::*;
pub use update_entity_rot::*;
pub use update_mob_effect::*;
pub use update_objectives::*;
pub use update_score::*;
pub use worldevent::*;

mod waypoint;
pub use waypoint::*;

mod debug_sample;
pub use debug_sample::*;

mod bundle_delimiter;
pub use bundle_delimiter::*;

mod chunks_biomes;
pub use chunks_biomes::*;

mod combat_event;
pub use combat_event::*;

mod custom_chat_completions;
pub use custom_chat_completions::*;

mod custom_report_details;
pub use custom_report_details::*;

mod delete_chat;
pub use delete_chat::*;

mod game_rule_values;
pub use game_rule_values::*;

mod low_disk_space_warning;
pub use low_disk_space_warning::*;

mod move_minecart_along_track;
pub use move_minecart_along_track::*;

mod open_mount_screen;
pub use open_mount_screen::*;

mod ping;
pub use ping::*;

mod place_ghost_recipe;
pub use place_ghost_recipe::*;

mod player_look_at;
pub use player_look_at::*;

mod player_rotation;
pub use player_rotation::*;

mod projectile_power;
pub use projectile_power::*;

mod server_data;
pub use server_data::*;

mod start_configuration;
pub use start_configuration::*;

mod tag_query;
pub use tag_query::*;

mod update_tags;
pub use update_tags::*;

mod set_chunk_cache_radius;
pub use set_chunk_cache_radius::*;

mod set_simulation_distance;
pub use set_simulation_distance::*;

mod move_vehicle;
pub use move_vehicle::*;

mod recipe_book_remove;
pub use recipe_book_remove::*;

mod update_recipes;
pub use update_recipes::*;

mod debug_block_value;
pub use debug_block_value::*;

mod debug_chunk_value;
pub use debug_chunk_value::*;

mod debug_entity_value;
pub use debug_entity_value::*;

mod debug_event;
pub use debug_event::*;

mod game_test_highlight_pos;
pub use game_test_highlight_pos::*;

mod test_instance_block_status;
pub use test_instance_block_status::*;

mod post_effects;
pub use post_effects::*;

use pumpkin_data::dynamic::ContentIds;

/// The block state id a client in this mode knows, for a raw id in a packet field. A value that
/// names no block state passes through.
pub(crate) fn java_block_state_id(raw: i32, ids: ContentIds) -> i32 {
    u16::try_from(raw)
        .ok()
        .and_then(pumpkin_data::BlockStateId::new)
        .map_or(raw, |id| i32::from(id.to_java_network_id(ids)))
}

/// The block id a client in this mode knows, for a raw id in a packet field. A value that names
/// no block passes through.
pub(crate) fn java_block_id(raw: i32, ids: ContentIds) -> i32 {
    u16::try_from(raw)
        .ok()
        .and_then(pumpkin_data::BlockId::new)
        .map_or(raw, |id| {
            i32::from(pumpkin_data::Block::from_id(id).to_java_network_id(ids))
        })
}

/// The entity type id a client in this mode knows, for a raw id in a packet field. A value that
/// names no entity type passes through.
pub(crate) fn java_entity_type_id(raw: i32, ids: ContentIds) -> i32 {
    u16::try_from(raw)
        .ok()
        .and_then(pumpkin_data::entity::EntityType::from_raw)
        .map_or(raw, |ty| i32::from(ty.to_java_network_id(ids)))
}

/// The data of a level event as a client in this mode knows it. Of the events with a block state
/// in their data, only that state changes.
pub(crate) fn java_level_event_data(event: i32, data: i32, ids: ContentIds) -> i32 {
    use pumpkin_data::world::WorldEvent;
    const BLOCK_STATE_EVENTS: [i32; 3] = [
        WorldEvent::ParticlesAndSoundDestroyBlock as i32,
        WorldEvent::ParticlesDestroyBlock as i32,
        WorldEvent::ParticlesAndSoundBrushBlockComplete as i32,
    ];
    if BLOCK_STATE_EVENTS.contains(&event) {
        java_block_state_id(data, ids)
    } else {
        data
    }
}

/// Writes the options of a particle. The options of a block particle start with a block state
/// id, which goes through the block state egress.
pub(crate) fn write_particle_data(
    write: &mut impl std::io::Write,
    particle_id: i32,
    data: &[u8],
    ids: ContentIds,
) -> Result<(), crate::ser::WritingError> {
    use crate::VarInt;
    use crate::ser::{NetworkReadExt, NetworkWriteExt};
    use pumpkin_data::particle::Particle;

    let is_block_particle = u16::try_from(particle_id)
        .ok()
        .and_then(Particle::from_id)
        .is_some_and(|particle| {
            matches!(
                particle,
                Particle::Block
                    | Particle::BlockMarker
                    | Particle::FallingDust
                    | Particle::DustPillar
                    | Particle::BlockCrumble
            )
        });
    let mut rest = data;
    if is_block_particle && let Ok(state) = rest.get_var_int() {
        write.write_var_int(&VarInt(java_block_state_id(state.0, ids)))?;
        return write.write_slice(rest);
    }
    write.write_slice(data)
}
