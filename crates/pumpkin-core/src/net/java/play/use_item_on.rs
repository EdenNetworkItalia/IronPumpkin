#[allow(clippy::wildcard_imports)]
use super::*;
use crate::item::registry::should_try_block_placement;
use crate::plugin::interact_events;
use crate::plugin::player::use_item_on_block::UsePhase;
use crate::plugin::results::{InteractionResult, TriState};
use pumpkin_data::block_properties::BlockProperties;
<<<<<<< HEAD
#[path = "use_item_on_ironpumpkin.rs"]
mod ironpumpkin;
=======
use pumpkin_inventory::Inventory;
>>>>>>> upstream/master

impl JavaClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_use_item_on(
        &self,
        player: &Arc<Player>,
        use_item_on: &SUseItemOn,
        server: &Arc<Server>,
    ) -> Result<(), BlockPlacingError> {
        if !player.has_client_loaded() {
            return Ok(());
        }
        player.update_last_action_time();
        self.update_sequence(use_item_on.sequence.0);

        let position = use_item_on.position;
        let cursor_pos = use_item_on.cursor_pos;

        let mut should_try_decrement = false;

        if !player.can_interact_with_block_at(&position, 1.0) {
            // TODO: maybe log?
            return Err(BlockPlacingError::BlockOutOfReach);
        }

        let Ok(face) = BlockDirection::try_from(use_item_on.face.0) else {
            return Err(BlockPlacingError::InvalidBlockFace);
        };

        let Ok(hand) = Hand::from_packet_id(use_item_on.hand.0) else {
            return Err(BlockPlacingError::InvalidHand);
        };

        if player.gamemode.load() == GameMode::Spectator {
            let entity = &player.get_entity();
            let world = entity.world.load_full();
            let block = world.get_block(&position);

<<<<<<< HEAD
            if let Some(event) =
                interact_events::right_click_block(player, hand, block, position, face, cursor_pos)
                && event.cancelled
            {
                Self::cancel_right_click_block(player, hand, &world, position, &event);
                return Ok(());
            }
=======
            let event = PlayerInteractEvent::new(
                player,
                InteractAction::RightClickBlock,
                block,
                Some(position),
                Some(face),
                hand,
            );

            send_cancellable_blocking! {{
                server;
                event;
                'cancelled: {
                    player.sync_block_state(&world, position);
                    return Ok(());
                }
            }}
>>>>>>> upstream/master

            // event may move the player or change it
            if !Arc::ptr_eq(&player.world(), &world) {
                return Ok(());
            }
            let block = world.get_block(&position);
            if let Some(factory) = server
                .block_registry
                .get_screen_handler_factory(block, player, &position, server, &world)
            {
                player.open_handled_screen(factory.as_ref(), Some(position));
            }
            return Ok(());
        }

<<<<<<< HEAD
        let inventory = player.inventory();
        let held_item = inventory.held_item();
        let off_hand_item = inventory.off_hand_item();
        let held_item_empty = held_item.is_empty();
        let off_hand_item_empty = off_hand_item.is_empty();

        let mut item = inventory.get_stack_in_hand(hand);
        let before = item.clone();
        let item_id = item.item.id;

=======
>>>>>>> upstream/master
        let entity = &player.get_entity();
        let world = entity.world.load_full();
        let block = world.get_block(&position);

        let event =
            interact_events::right_click_block(player, hand, block, position, face, cursor_pos);
        if let Some(event) = &event
            && event.cancelled
        {
            Self::cancel_right_click_block(player, hand, &world, position, event);
            return Ok(());
        }
        let (use_block, use_item) = event.map_or((TriState::Default, TriState::Default), |event| {
            (event.use_block, event.use_item)
        });

<<<<<<< HEAD
        // `ServerPlayerGameMode.useItemOn` of NeoForge: the item use before the block use
        // (`onItemUseFirst`) ends the use with any result but `PASS`. Pumpkin items have none.
        if use_item != TriState::False
            && let Some(result) = interact_events::use_item_on_block(
                player,
                hand,
                &item,
                position,
                face,
                cursor_pos,
                UsePhase::ItemBeforeBlock,
            )
            && result != InteractionResult::Pass
        {
            interact_events::swing_for(player, hand, result);
            return Ok(());
        }
=======
        send_cancellable_blocking! {{
            server;
            event;
            'cancelled: {
                player.sync_block_state(&world, position);
                return Ok(());
            }
        }}
>>>>>>> upstream/master

        // event may move the player or change the block and hand
        if !Arc::ptr_eq(&player.world(), &world) {
            return Ok(());
        }

        let inventory = player.inventory();
        let mut item = inventory.get_stack_in_hand(hand);
        // TODO: vanilla ItemStack.useOn awards ITEM_USED after Item.useOn, only on a successful item interaction
        if !item.is_empty() {
            player.increment_stat(StatisticCategory::Used, item.item.id as i32, 1);
        }
        if !Arc::ptr_eq(&player.world(), &world) {
            return Ok(());
        }
        // statistic event may change the block and hand stack
        let block = world.get_block(&position);
        item = inventory.get_stack_in_hand(hand);
        let before = item.clone();
        let held_item_empty = inventory.held_item().is_empty();
        let off_hand_item_empty = inventory.off_hand_item().is_empty();

        let equipment_slot = if matches!(hand, Hand::Right) {
            EquipmentSlot::MAIN_HAND
        } else {
            EquipmentSlot::OFF_HAND
        };

        let slot_index = if matches!(hand, Hand::Right) {
            inventory.get_selected_slot() as usize
        } else {
            PlayerInventory::OFF_HAND_SLOT
        };

        let sneaking = player.get_entity().is_sneaking();

        // Code based on the java class ServerPlayerInteractionManager
        let suppress_using_block = sneaking && (!held_item_empty || !off_hand_item_empty);
        if use_block == TriState::True || (use_block == TriState::Default && !suppress_using_block)
        {
            let result = Self::call_use_item_on(
                player,
                hand,
                &position,
                &cursor_pos,
                face,
                &mut item,
                &equipment_slot,
                &world,
                block,
                server,
            );
            // `useItemOn` awards no `Stats.ITEM_USED` for a consumed block use: the block does.
            if result.consumes_action() {
                // a block event may have moved the player; advancement reads the result
                if Arc::ptr_eq(&player.world(), &world) {
                    let block = world.get_block(&position);
                    trigger_item_used_on_block_advancement(
                        player, &world, &position, block, &before,
                    );
                }
                sync_used_hand_item(player, hand, slot_index, &before, &item);

                if matches!(result, BlockActionResult::SuccessServer) {
                    player.swing_and_reset_attack_strength(hand, true);
                }
                return Ok(());
            }
            // a block event may have moved the player
            if !Arc::ptr_eq(&player.world(), &world) {
                return Ok(());
            }
        }

        // TODO item cool down
        // `use_item` of NeoForge: `False` skips the item use, `True` runs it for an empty hand.
        if use_item == TriState::False || (use_item == TriState::Default && item.is_empty()) {
            return Ok(());
        }
        // A cancel skips the item use and its block placement.
        if let Some(result) = interact_events::use_item_on_block(
            player,
            hand,
            &item,
            position,
            face,
            cursor_pos,
            UsePhase::ItemAfterBlock,
        ) {
            interact_events::swing_for(player, hand, result);
            return Ok(());
        }
        // An empty hand uses nothing, as the air item does in vanilla.
        if item.is_empty() {
            return Ok(());
        }

<<<<<<< HEAD
        let item_result = Self::use_on_block_with_place_events(
            server, player, hand, &before, &mut item, position, face, cursor_pos, block,
        );
=======
        // TODO: reject unloaded target (get_block_state_id_if_loaded), teleport may unload it
        // fresh block: event and block handlers may change it
        let block = world.get_block(&position);
        let item_result = server
            .item_registry
            .use_on_block(&mut item, player, position, face, cursor_pos, block, server);
>>>>>>> upstream/master

        // use_on_block may have moved the player, skip placement and old-world reads
        let still_in_world = Arc::ptr_eq(&player.world(), &world);

        if still_in_world && should_try_block_placement(&item_result) {
            // Check if the item is a block, because not every item can be placed :D
            let item_id = item.item.id;
            if let Some(block) = Block::from_item_id(item_id) {
                should_try_decrement = Self::run_is_block_place(
                    player,
                    block,
                    server,
                    use_item_on,
                    position,
                    face,
                    &item,
                )?;
            }
        }

        if should_try_decrement {
            // TODO: Config
            // Decrease block count
            if player.gamemode.load() != GameMode::Creative {
                item.decrement(1);
            }
        }

<<<<<<< HEAD
        // `onPlaceItemIntoWorld` awards `Stats.ITEM_USED` when the use consumed the action and no
        // handler cancelled the placement, and `ItemStack.useOn` only for a consumed action.
        if item_result.consumes_action() || should_try_decrement {
            player.increment_stat(StatisticCategory::Used, item_id as i32, 1);
        }

        if item_result.consumes_action() || !item.are_equal(&before) {
=======
        // placement events may also have moved the player
        if Arc::ptr_eq(&player.world(), &world)
            && (item_result.consumes_action() || !item.are_equal(&before))
        {
            // fresh block: advancement reads the result
            let block = world.get_block(&position);
>>>>>>> upstream/master
            trigger_item_used_on_block_advancement(player, &world, &position, block, &before);
        }

        if matches!(item_result, BlockActionResult::SuccessServer) {
            player.swing_and_reset_attack_strength(hand, true);
        }

        sync_used_hand_item(player, hand, slot_index, &before, &item);

        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn call_use_item_on(
        player: &Arc<Player>,
        hand: Hand,
        position: &BlockPos,
        cursor_pos: &Vector3<f32>,
        face: BlockDirection,
        held_item: &mut ItemStack,
        equipment_slot: &EquipmentSlot,
        world: &Arc<World>,
        block: &Block,
        server: &Arc<Server>,
    ) -> BlockActionResult {
        let cancelled_result = interact_events::use_item_on_block(
            player,
            hand,
            held_item,
            *position,
            face,
            *cursor_pos,
            UsePhase::Block,
        );
        let result = cancelled_result.map_or_else(
            || {
                server.block_registry.use_with_item(
                    block,
                    player,
                    position,
                    &BlockHitResult {
                        face: &face,
                        cursor_pos,
                    },
                    held_item,
                    equipment_slot,
                    server,
                    world,
                )
            },
            BlockActionResult::from,
        );

        if result.consumes_action() {
            return result;
        }

        if matches!(result, BlockActionResult::PassToDefaultBlockAction)
            && equipment_slot == &EquipmentSlot::MAIN_HAND
        {
            // use_with_item may have moved the player; skip default action in the old world
            if !Arc::ptr_eq(&player.world(), world) {
                return BlockActionResult::Pass;
            }
            let result = server.block_registry.on_use(
                block,
                player,
                position,
                &BlockHitResult {
                    face: &face,
                    cursor_pos,
                },
                server,
                world,
            );

            if result.consumes_action() {
                return result;
            }
        }

        BlockActionResult::Pass
    }

    fn run_is_block_place(
        player: &Arc<Player>,
        block: &'static Block,
        server: &Arc<Server>,
        use_item_on: &SUseItemOn,
        location: BlockPos,
        face: BlockDirection,
        held_stack: &ItemStack,
    ) -> Result<bool, BlockPlacingError> {
        match server.block_registry.place_block(
            player,
            block,
            server,
            use_item_on,
            location,
            face,
            held_stack,
        ) {
            Ok(Some((final_block_pos, new_state))) => {
                player.try_send_client_packet(&CBlockUpdate::new(
                    final_block_pos,
                    VarInt(i32::from(new_state.as_u16())),
                ));
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(crate::block::registry::BlockPlacingError::InvalidGamemode) => {
                Err(BlockPlacingError::InvalidGamemode)
            }
            Err(crate::block::registry::BlockPlacingError::BlockOutOfWorld) => {
                Err(BlockPlacingError::BlockOutOfWorld)
            }
        }
    }
}

fn trigger_item_used_on_block_advancement(
    player: &Player,
    world: &World,
    position: &BlockPos,
    block: &Block,
    used_item: &ItemStack,
) {
    let state = pumpkin_data::block_properties::CopperBulbLikeProperties::handles_block_id(
        block.id,
    )
    .then(|| {
        let props = pumpkin_data::block_properties::CopperBulbLikeProperties::from_state_id(
            world.get_block_state(position).id,
        );
        ("lit".to_string(), props.r#lit.to_string())
    });
    let is_smokey = crate::block::blocks::campfire::CampfireBlock::is_smokey_pos(world, position);
    let biome = Some(world.get_biome(position).registry_id.to_string());

    player.trigger_advancement(
        crate::entity::player::advancement::trigger::AdvancementTrigger::ItemUsedOnBlock {
            block_id: format!("minecraft:{}", block.name),
            item_id: used_item.item.registry_key.to_string(),
            state,
            smokey: Some(is_smokey),
            biome,
        },
    );
}

fn sync_used_hand_item(
    player: &Player,
    hand: Hand,
    slot_index: usize,
    before: &ItemStack,
    after: &ItemStack,
) {
    let inventory = player.inventory();
    let Some(stack) = Player::used_hand_stack(&inventory.get_stack(slot_index), before, after)
    else {
        return;
    };

    // Broadcast the break entity status before the slot sync; the client
    // needs the old item texture in the slot for break particles.
    if before.is_damageable() && stack.is_empty() {
        let slot = if matches!(hand, Hand::Right) {
            &EquipmentSlot::MAIN_HAND
        } else {
            &EquipmentSlot::OFF_HAND
        };
        player.increment_stat(StatisticCategory::Broken, i32::from(before.item.id), 1);
        player.world().send_entity_status(
            player.get_entity(),
            equipment_break_status(slot),
            ActorEventID::None,
        );
    }

    // the Broken statistic event may change the slot
    let Some(stack) = Player::used_hand_stack(&inventory.get_stack(slot_index), before, after)
    else {
        return;
    };
    inventory.set_stack(slot_index, stack.clone());
    player.sync_hand_slot(slot_index, stack);
}
