#[allow(clippy::wildcard_imports)]
use super::*;
use crate::plugin::interact_events;
use crate::plugin::player::player_interact_event::LeftClickBlockAction;
use crate::plugin::results::TriState;
#[path = "player_action_ironpumpkin.rs"]
mod ironpumpkin;

/// Vanilla `ServerPlayerGameMode.handleBlockBreakAction` accepts a finished dig once the
/// break progress reaches 0.7, so a client finish that arrives a little early still counts.
const FINISHED_DIGGING_PROGRESS_THRESHOLD: f32 = 0.7;

impl JavaClient {
    #[expect(clippy::too_many_lines)]
    pub fn handle_player_action(
        &self,
        player: &Arc<Player>,
        player_action: &SPlayerAction,
        server: &Server,
    ) {
        if !player.has_client_loaded() {
            return;
        }
        player.update_last_action_time();
        player.touch_reach();
        match Status::try_from(player_action.status.0) {
            Ok(status) => match status {
                Status::StartedDigging => {
                    let Some(use_block) = Self::fire_left_click_block(
                        player,
                        player_action,
                        LeftClickBlockAction::Start,
                    ) else {
                        self.update_sequence(player_action.sequence.0);
                        return;
                    };
                    if !player.can_interact_with_block_at(&player_action.position, 1.0) {
                        warn!(
                            "Player {0} tried to interact with block out of reach at {1}",
                            player.gameprofile.name, player_action.position
                        );
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    let position = player_action.position;
                    let entity = &player.get_entity();
                    let world = entity.world.load_full();
                    let block = world.get_block(&position);

                    if let Some(server_arc) = world.server.upgrade() {
                        // `LeftClickBlock` fired first, in `fire_left_click_block`.
                        let mut event =
                            crate::plugin::api::events::block::block_damage::BlockDamageEvent::new(
                                player.clone(),
                                block,
                                position,
                                false,
                            );
                        event = server_arc
                            .plugin_manager
                            .fire_action(&server_arc, player, event);
                        if event.cancelled {
                            self.update_sequence(player_action.sequence.0);
                            return;
                        }
                    }
                    // interact and damage events may move the player or change it
                    if !player.can_act_in(&world) {
                        player.stop_mining_in(&world);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    let (block, state) = world.get_block_and_state(&position);

                    let gamemode = player.gamemode.load();
                    if player.block_action_restricted(block) {
                        player.sync_block_state(&world, position);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }

                    // TODO: do validation
                    // TODO: Config
                    if gamemode == GameMode::Creative {
                        player.break_block(&world, &position);
                        player.sync_block_state(&world, position);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    player.start_mining_time.store(
                        player.tick_counter.load(Ordering::Relaxed),
                        Ordering::Relaxed,
                    );
                    if !state.is_air() {
                        if use_block != TriState::False {
                            server
                                .block_registry
                                .attack(&world, block, state, &position, player);
                            // the attack callback may have moved the player
                            if !player.can_act_in(&world) {
                                self.update_sequence(player_action.sequence.0);
                                return;
                            }
                        }
                        let speed = block::calc_block_breaking(player, state, block, &position);
                        // Instant break
                        if speed >= 1.0 {
                            player.break_block(&world, &position);
                            player.sync_block_state(&world, position);
                        } else {
                            player.mining.store(true, Ordering::Relaxed);
                            player
                                .mining_face
                                .store(player_action.face, Ordering::Relaxed);
                            *player
                                .mining_pos
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = position;
                            let progress = (speed * 10.0) as i32;
                            player
                                .current_block_breaking_speed
                                .store(speed.to_bits(), Ordering::Relaxed);
                            world.set_block_breaking(
                                entity,
                                position,
                                BlockBreakingProgress::Start {
                                    stage: progress,
                                    speed,
                                },
                            );
                            player
                                .current_block_destroy_stage
                                .store(progress, Ordering::Relaxed);
                        }
                    }
                    self.update_sequence(player_action.sequence.0);
                }
                Status::CancelledDigging => {
                    if Self::fire_left_click_block(
                        player,
                        player_action,
                        LeftClickBlockAction::Abort,
                    )
                    .is_none()
                    {
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    if !player.can_interact_with_block_at(&player_action.position, 1.0) {
                        warn!(
                            "Player {0} tried to interact with block out of reach at {1}",
                            player.gameprofile.name, player_action.position
                        );
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    let entity = &player.get_entity();
                    let world = entity.world.load_full();
                    if let Some(server_arc) = world.server.upgrade() {
                        let abort_event = crate::plugin::api::events::block::block_damage_abort::BlockDamageAbortEvent::new(
                            player.clone(),
                            player_action.position,
                            world.clone(),
                            player.inventory().held_item(),
                        );
                        server_arc
                            .plugin_manager
                            .fire_blocking(&server_arc, abort_event);
                    }

                    player.mining.store(false, Ordering::Relaxed);
                    world.set_block_breaking(
                        entity,
                        player_action.position,
                        BlockBreakingProgress::Stop,
                    );
                    self.update_sequence(player_action.sequence.0);
                }
                Status::FinishedDigging => {
                    if Self::fire_left_click_block(
                        player,
                        player_action,
                        LeftClickBlockAction::Stop,
                    )
                    .is_none()
                    {
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }
                    let location = player_action.position;
                    if !player.can_interact_with_block_at(&location, 1.0) {
                        warn!(
                            "Player {0} tried to interact with block out of reach at {1}",
                            player.gameprofile.name, player_action.position
                        );
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }

                    let entity = &player.get_entity();
                    let world = entity.world.load_full();
                    let gamemode = player.gamemode.load();
                    // Vanilla STOP_DESTROY_BLOCK only applies to the last started target. `mining`
                    // may be off: a client whose target left its reach and came back aborts,
                    // then resumes the dig without a new start.
                    let is_mining_target = *player
                        .mining_pos
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        == location;
                    if gamemode != GameMode::Creative && !is_mining_target {
                        // A finish after a cancelled dig start gets the block back.
                        player.sync_block_state(&world, location);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }

                    let Some(state) = world.get_block_state_if_loaded(&location) else {
                        self.update_sequence(player_action.sequence.0);
                        return;
                    };
                    let block = Block::from_state_id(state.id);
                    // Vanilla `getDestroyProgress`, which returns 0 for unbreakable blocks.
                    let speed = block::calc_block_breaking(player, state, block, &location);
                    if state.is_air() || speed <= 0.0 {
                        player.stop_mining();
                        player.sync_block_state(&world, location);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }

                    if gamemode == GameMode::Creative {
                        player.stop_mining();
                        player.break_block(&world, &location);
                        player.sync_block_state(&world, location);
                        self.update_sequence(player_action.sequence.0);
                        return;
                    }

                    let progress = speed
                        * (player.tick_counter.load(Ordering::Relaxed)
                            - player.start_mining_time.load(Ordering::Relaxed)
                            + 1) as f32;
                    if progress >= FINISHED_DIGGING_PROGRESS_THRESHOLD {
                        player.stop_mining();
                        player.break_block(&world, &location);
                        player.sync_block_state(&world, location);
                    } else {
                        // Vanilla `hasDelayedDestroy`: a finish can arrive before the server
                        // tick has caught up, so keep mining until progress reaches 1.0.
                        player.start_delayed_destroy(location);
                    }

                    self.update_sequence(player_action.sequence.0);
                }
                Status::DropItem => {
                    player.drop_held_item(false);
                }
                Status::DropItemStack => {
                    player.drop_held_item(true);
                }
                Status::ReleaseItemInUse => {
                    player.release_using_item();
                }
                Status::CancelUseItem => {
                    player.living_entity.clear_active_hand();
                }
                Status::SwapItem => {
                    player.swap_item();
                }
                Status::SpearJab => {
                    if player.gamemode.load() == GameMode::Spectator {
                        return;
                    }

                    let stack = player.inventory().held_item();
                    server.item_registry.on_spear_jab(&stack, player);
                }
                // `handleBlockBreakAction` also takes this action: `NeoForge` posts `LeftClickBlock`
                // as `START` for it, before it changes the face. The face is the data of the mining
                // world events, so a cancel leaves the stored face as it was.
                Status::ChangeDestroyDirection => {
                    if Self::fire_left_click_block(
                        player,
                        player_action,
                        LeftClickBlockAction::Start,
                    )
                    .is_some()
                    {
                        player
                            .mining_face
                            .store(player_action.face, Ordering::Relaxed);
                    }
                    self.update_sequence(player_action.sequence.0);
                }
            },
            Err(_) => self.try_kick(&TextComponent::text("Invalid status")),
        }
    }

    pub fn update_sequence(&self, sequence: i32) {
        if sequence < 0 {
            error!("Expected packet sequence >= 0");
        }
        self.packet_sequence.store(
            self.packet_sequence.load(Ordering::Relaxed).max(sequence),
            Ordering::Relaxed,
        );
    }
}
