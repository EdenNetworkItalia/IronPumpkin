#[allow(clippy::wildcard_imports)]
use super::*;
use crate::item::registry::should_try_block_placement;
use pumpkin_data::item::Item;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_protocol::bedrock::server::inventory_transaction::HandSlot;

impl BedrockClient {
    fn correct_rejected_food_use(&self, player: &Player) {
        // Holding use can repeat rejected transactions. Limit prediction corrections
        // to every 20 ticks, without indefinitely trusting a previously sent snapshot.
        const CORRECTION_INTERVAL_TICKS: i32 = 20;
        let tick = player.tick_counter.load(Ordering::Relaxed);
        let recently_corrected = self.last_food_rejection_tick.load().is_some_and(|last| {
            tick >= last && tick.saturating_sub(last) < CORRECTION_INTERVAL_TICKS
        });
        let has_active_use = player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if recently_corrected && !has_active_use {
            return;
        }
        if player.has_client_loaded() {
            self.last_food_rejection_tick.store(Some(tick));
        }
        player.living_entity.clear_active_hand();
        player.send_health();
    }

    #[allow(clippy::too_many_lines, clippy::collapsible_if, clippy::unreachable)]
    pub fn handle_inventory_action(&self, player: &Arc<Player>, packet: SInventoryTransaction) {
        tracing::debug!("handle_inventory_action: packet={:?}", packet);
        // The equip sound of a slot change waits for the screen handler lock.
        let _deferral = crate::plugin::player_events::Deferral::start();
        let mut inventory_updated = false;
        let mut updates = Vec::new();
        let result = 0u8;

        if packet.actions.is_empty() && packet.legacy_request_id.0 != 0 {
            let mut player_screen_handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // The data of a player that leaves holds the stacks.
            let is_leaving = player.is_leaving();
            for legacy_slot in packet.legacy_set_item_slots.iter().filter(|_| !is_leaving) {
                // Legacy slots may name the container instead of its id
                let mapped_window_id = match i32::from(legacy_slot.container_id) {
                    28 | 29 => WINDOW_ID_INVENTORY, // HotBar or Inventory
                    6 | WINDOW_ID_ARMOUR => WINDOW_ID_ARMOUR,
                    34 | WINDOW_ID_OFF_HAND => WINDOW_ID_OFF_HAND,
                    other => other,
                };
                for &slot_id in &legacy_slot.slots {
                    if let Some(screen_slot) =
                        map_bedrock_slot_to_screen_handler(mapped_window_id, slot_id as u32)
                    {
                        let current_stack = player_screen_handler
                            .get_slot(screen_slot)
                            .get_cloned_stack();
                        // The items leave the slot before they lie on the ground.
                        let dropped = player_screen_handler
                            .get_slot(screen_slot)
                            .take_matching(&current_stack, u8::MAX);
                        if !dropped.is_empty() {
                            player.throw_item(dropped);
                            player_screen_handler
                                .set_received_stack(screen_slot, ItemStack::EMPTY.clone());

                            record_update(
                                &mut updates,
                                FullContainerName {
                                    container_name: match legacy_slot.container_id {
                                        28 => ContainerName::HotBar,
                                        _ => ContainerName::Inventory,
                                    },
                                    dynamic_id: None,
                                },
                                slot_id,
                                ItemStack::EMPTY,
                            );
                            inventory_updated = true;
                        }
                    }
                }
            }
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        }

        // Item descriptors in legacy actions are client claims; survival inventory changes go
        // through the validated `ItemStackRequest` path.
        let trust_client_items = player.gamemode.load() == GameMode::Creative;
        for action in packet.actions.iter().filter(|_| trust_client_items) {
            use pumpkin_protocol::bedrock::server::inventory_transaction::InventoryActionSource;
            let source_type = InventoryActionSource::from(action.source_type);
            if source_type == InventoryActionSource::World {
                let old_stack = descriptor_to_stack(&action.old_item);
                let new_stack = descriptor_to_stack(&action.new_item);
                if old_stack.is_empty() && !new_stack.is_empty() {
                    player.throw_item(new_stack);
                }
            } else if let Some(window_id) = action.window_id {
                if let Some(screen_slot) =
                    map_bedrock_slot_to_screen_handler(window_id, action.inventory_slot)
                {
                    let item_stack = descriptor_to_stack(&action.new_item);

                    let mut player_screen_handler = player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);

                    let is_armor_equipped = player_screen_handler
                        .get_slot(screen_slot)
                        .get_stack()
                        .are_equal(&item_stack);

                    if !is_armor_equipped {
                        player.sync_screen_slot_equipment(screen_slot, &item_stack);
                    }

                    player_screen_handler
                        .get_slot(screen_slot)
                        .set_stack(item_stack.clone());
                    player_screen_handler.set_received_stack(screen_slot, item_stack);
                    player_screen_handler.send_content_updates();
                    drop(player_screen_handler);

                    inventory_updated = true;
                }
            }
        }

        if inventory_updated {
            let slots = player
                .inventory()
                .main_inventory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .map(NetworkItemStackDescriptor::from)
                .collect();
            self.try_enqueue_client_packet(&CInventoryContent {
                container_id: VarUInt(0),
                slots,
                full_container_name: FullContainerName {
                    container_name: ContainerName::Inventory,
                    dynamic_id: None,
                },
                storage_item: NetworkItemStackDescriptor::default(),
            });
        }

        match packet.transaction_data {
            TransactionData::Normal(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::Mismatch(_data) => {
                // Actions are already applied to the inventory screen handler above.
            }
            TransactionData::UseItem(data) => {
                let face = match data.block_face {
                    0 => BlockDirection::Down,
                    2 => BlockDirection::North,
                    3 => BlockDirection::South,
                    4 => BlockDirection::West,
                    5 => BlockDirection::East,
                    _ => BlockDirection::Up,
                };
                let world = player.world();
                let block = world.get_block(&data.block_position);
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                if player.gamemode.load() == GameMode::Spectator {
                    if let Some(factory) = server.block_registry.get_screen_handler_factory(
                        block,
                        player,
                        &data.block_position,
                        &server,
                        &world,
                    ) {
                        player.open_handled_screen(factory.as_ref(), Some(data.block_position));
                    }
                    return;
                }

                if data.action_type.0 == 0 {
                    // Click block
                    // The client can name an item that the player does not hold.
                    let mut held_item = player.inventory().held_item();

                    let before_use = held_item.clone();
                    let result = server.block_registry.use_with_item(
                        block,
                        player,
                        &data.block_position,
                        &BlockHitResult {
                            face: &face,
                            cursor_pos: &data.click_position,
                        },
                        &mut held_item,
                        &EquipmentSlot::MAIN_HAND,
                        &server,
                        &world,
                    );

                    if result.consumes_action() {
                        let inventory = player.inventory();
                        let selected = inventory.get_selected_slot() as usize;
                        let used = || {
                            Player::used_hand_stack(
                                &inventory.get_stack(selected),
                                &before_use,
                                &held_item,
                            )
                        };
                        if let Some(used_stack) = used() {
                            if before_use.is_damageable()
                                && used_stack.is_empty()
                                && held_item.item == &Item::AIR
                            {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    i32::from(before_use.item.id),
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &EquipmentSlot::MAIN_HAND,
                                    ),
                                    ActorEventID::None,
                                );
                            }
                            // the Broken statistic event may change the slot
                            if let Some(used_stack) =
                                player.commit_used_slot(selected, &before_use, &held_item)
                            {
                                player.sync_hand_slot(selected, used_stack);
                            }
                        }
                        return;
                    }

                    if matches!(result, BlockActionResult::PassToDefaultBlockAction) {
                        if !player.can_act_in(&world) {
                            return;
                        }
                        let result = server.block_registry.on_use(
                            block,
                            player,
                            &data.block_position,
                            &BlockHitResult {
                                face: &face,
                                cursor_pos: &data.click_position,
                            },
                            &server,
                            &world,
                        );

                        if result.consumes_action() {
                            return;
                        }
                    }

                    let server_held = player.inventory().held_item();
                    if !server_held.is_empty()
                        && server_held
                            .item
                            .has_built_in_tag(&tag::Item::MINECRAFT_BOATS)
                    {
                        // Bedrock sends ClickBlock (not ClickAir) when placing a boat on a block.
                        if player.can_act_in(&world) {
                            server
                                .item_registry
                                .on_use(&server_held, player, Hand::Right);
                        }
                    } else {
                        let mut stack = held_item;
                        // TODO: vanilla ItemStack.useOn awards ITEM_USED after Item.useOn, only on a successful item interaction
                        if !stack.is_empty()
                            && server
                                .item_registry
                                .should_record_use_on(stack.item, || block)
                        {
                            crate::item::record_item_use(player, stack.item);
                            stack = player.inventory().held_item();
                        }
                        // A statistic handler may have moved the player to another world.
                        if !stack.is_empty() && player.can_act_in(&world) {
                            let item_id = stack.item.id;
                            let mut before = stack.clone();
                            let slot_index = player.inventory().get_selected_slot() as usize;
                            // TODO: reject unloaded target (get_block_state_id_if_loaded), teleport may unload it
                            // block handlers may change it
                            let block = world.get_block(&data.block_position);
                            let item_result = server.item_registry.use_on_block(
                                &mut stack,
                                player,
                                data.block_position,
                                face,
                                data.click_position,
                                block,
                                &server,
                            );

                            if !stack.is_empty()
                                && should_try_block_placement(&item_result)
                                && player.can_act_in(&world)
                            {
                                let item_id = stack.item.id;
                                if let Some(placed_block) =
                                    pumpkin_data::Block::from_item_id(item_id)
                                {
                                    let place_context = crate::block::BlockPlaceContext {
                                        clicked_pos: data.block_position,
                                        clicked_face: face,
                                        cursor_pos: data.click_position,
                                    };

                                    if let Ok(Some(_)) =
                                        server.block_registry.place_block_from_slot(
                                            player,
                                            placed_block,
                                            &server,
                                            &place_context,
                                            &stack,
                                            Some(slot_index),
                                        )
                                        && player.gamemode.load() != GameMode::Creative
                                    {
                                        stack.decrement(1);
                                        before.decrement(1);
                                    }
                                }
                            }
                            let inventory = player.inventory();
                            let used = || {
                                Player::used_hand_stack(
                                    &inventory.get_stack(slot_index),
                                    &before,
                                    &stack,
                                )
                            };
                            if let Some(used_stack) = used() {
                                if before.is_damageable() && used_stack.is_empty() {
                                    player.increment_stat(
                                        pumpkin_data::statistic::StatisticCategory::Broken,
                                        item_id as i32,
                                        1,
                                    );
                                    player.world().send_entity_status(
                                        player.get_entity(),
                                        crate::entity::equipment_break_status(
                                            &EquipmentSlot::MAIN_HAND,
                                        ),
                                        ActorEventID::None,
                                    );
                                }
                                // the Broken statistic event may change the slot
                                player.commit_used_slot(slot_index, &before, &stack);
                            }
                        }
                    }
                } else if data.action_type.0 == 1 {
                    // Click air / Use item
                    let hand = match data.hand {
                        HandSlot::Mainhand => Hand::Right,
                        HandSlot::Offhand => Hand::Left,
                    };
                    let mut held = player.inventory().get_stack_in_hand(hand);
                    if !held.is_empty() {
                        crate::item::record_item_use(player, held.item);
                    }

                    let event = PlayerInteractEvent::right_click_item(player, hand);

                    let stack_for_use = held.clone();

                    {
                        let mut cooldown_active = false;
                        if let Some(cooldown) = held.get_use_cooldown() {
                            let group = cooldown
                                .cooldown_group
                                .clone()
                                .unwrap_or_else(|| held.item.registry_key.to_string());
                            if player.is_on_cooldown(&group) {
                                cooldown_active = true;
                            }
                        }

                        if !cooldown_active {
                            // Bedrock can repeat click-air while using an item. Do not
                            // restart its server-side use timer on these timed inputs.
                            let already_using =
                                player.living_entity.item_use_time.load(Ordering::Relaxed) > 0
                                    && player
                                        .living_entity
                                        .item_in_use
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .as_ref()
                                        .is_some_and(|item| {
                                            item.are_items_and_components_equal(&held)
                                        });
                            if !already_using
                                && held.get_data_component::<ConsumableImpl>().is_some()
                            {
                                if held
                                    .get_data_component::<FoodImpl>()
                                    .is_none_or(|food| player.can_eat(food.can_always_eat))
                                {
                                    player.living_entity.set_active_hand(
                                        hand,
                                        held.clone(),
                                        held.get_max_use_time(),
                                    );
                                } else {
                                    // Correct predicted eating when the server's food
                                    // level is already full, even if it has not changed.
                                    self.correct_rejected_food_use(player);
                                }
                            }
                            crate::net::java::JavaClient::equip_from_hand(player, hand, &mut held);
                        }
                    }

                    send_cancellable_blocking! {{
                        &server;
                        event;
                        'after: {
                            // A handler can have moved the stack, and the saved data of a player
                            // that left holds it.
                            if !player.is_leaving()
                                && player.inventory().get_stack_in_hand(hand).are_equal(&held)
                            {
                                server.item_registry.on_use(&stack_for_use, player, hand);
                            }
                        }
                    }}
                }
            }
            TransactionData::UseItemOnEntity(data) => {
                let action = match data.action_type.0 {
                    // Bedrock does not distinguish an entity hit position here. ItemInteract is
                    // therefore exposed as the general Interact action rather than InteractAt.
                    0 | 2 => ActionType::Interact,
                    1 => ActionType::Attack,
                    action => {
                        tracing::warn!("invalid UseItemOnEntity action type {action}");
                        return;
                    }
                };
                let Ok(target_runtime_id) = i32::try_from(data.target_entity_runtime_id.0) else {
                    tracing::warn!(
                        "invalid UseItemOnEntity target runtime ID {}",
                        data.target_entity_runtime_id.0
                    );
                    return;
                };

                let world = player.world();
                let Some(target) = world.get_entity_by_id(target_runtime_id) else {
                    return;
                };
                if !player.can_interact_with_entity(target.as_ref(), 1.0) {
                    return;
                }
                let Some(server) = world.server.upgrade() else {
                    return;
                };

                let mut event = PlayerInteractEntityEvent::new(
                    player,
                    target.clone(),
                    action,
                    None,
                    player.get_entity().is_sneaking(),
                );
                event = server.plugin_manager.fire_action(&server, player, event);
                if event.cancelled || event.target.get_entity().is_removed() {
                    return;
                }

                match event.action {
                    ActionType::Interact | ActionType::InteractAt => {
                        let slot = player.hand_slot(Hand::Right);
                        let mut stack = player.inventory().get_slot(slot);
                        let item_id = stack.item.id;
                        let before = stack.clone();
                        let native_interaction = event.target.interact_with_hand(
                            player,
                            &mut stack,
                            pumpkin_util::Hand::Right,
                        );
                        if !native_interaction
                            .unwrap_or_else(|| event.target.interact(player, &mut stack))
                        {
                            server
                                .item_registry
                                .use_on_entity(&mut stack, player, &event.target);
                        }
                        if native_interaction.is_none() && !stack.are_equal(&before) {
                            player.increment_stat(
                                pumpkin_data::statistic::StatisticCategory::Used,
                                item_id as i32,
                                1,
                            );
                            if before.is_damageable() && stack.is_empty() {
                                player.increment_stat(
                                    pumpkin_data::statistic::StatisticCategory::Broken,
                                    item_id as i32,
                                    1,
                                );
                                player.world().send_entity_status(
                                    player.get_entity(),
                                    crate::entity::equipment_break_status(
                                        &EquipmentSlot::MAIN_HAND,
                                    ),
                                    ActorEventID::None,
                                );
                            }
                        }
                        player.commit_used_slot(slot, &before, &stack);
                    }
                    ActionType::Attack => player.attack(&event.target),
                }
            }
            TransactionData::ReleaseItem(_data) => {
                player.release_using_item();
            }
        }

        if packet.legacy_request_id.0 != 0 {
            use pumpkin_protocol::bedrock::client::item_stack_response::{
                CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
                ItemStackResponseSlotInfo,
            };

            let mut container_infos = Vec::new();
            if result == 0 {
                for update in updates {
                    let container_info = container_infos.iter_mut().find(
                        |info: &&mut ItemStackResponseContainerInfo| {
                            info.full_container_name == update.container_name
                        },
                    );

                    let slot_info = ItemStackResponseSlotInfo {
                        requested_slot: update.slot_id,
                        slot: update.slot_id,
                        amount: update.count,
                        item_stack_net_id: update.stack_id,
                        custom_name: String::new(),
                        filtered_custom_name: String::new(),
                        durability_correction: VarInt(0),
                    };

                    if let Some(info) = container_info {
                        info.slots.push(slot_info);
                    } else {
                        container_infos.push(ItemStackResponseContainerInfo {
                            full_container_name: update.container_name.clone(),
                            slots: vec![slot_info],
                        });
                    }
                }
            }

            self.try_enqueue_client_packet(&CItemStackResponse {
                responses: vec![ItemStackResponseInfo {
                    result,
                    client_request_id: packet.legacy_request_id,
                    containers: container_infos,
                }],
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{dimension::Dimension, entity::EntityType, item::Item};
    use pumpkin_protocol::bedrock::server::inventory_transaction::{
        UseItemOnEntityTransactionData, UseItemTransactionData,
    };
    use pumpkin_util::math::vector3::Vector3;
    use uuid::Uuid;

    use super::*;
    use crate::{
        entity::{ai::test_support, r#type::from_type},
        net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
        plugin::{
            BoxFuture, EventHandler, EventPriority,
            player::player_item_damage::PlayerItemDamageEvent,
        },
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn joined_player(
        server: &Arc<Server>,
    ) -> Result<(Arc<BedrockClient>, Arc<Player>), Box<dyn std::error::Error>> {
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let client = test_client(server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: Uuid::new_v4(),
                name: "Bedrock".into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        client.set_player(player.clone());
        assert!(server.admit_player(&world, &player));
        player.set_client_loaded(true);
        player.inventory().set_selected_slot(0);
        Ok((client, player))
    }

    fn packet(transaction_type: u32, transaction_data: TransactionData) -> SInventoryTransaction {
        SInventoryTransaction {
            legacy_request_id: VarInt(0),
            legacy_set_item_slots: Vec::new(),
            has_value: false,
            actions: Vec::new(),
            transaction_type: VarUInt(transaction_type),
            transaction_data,
        }
    }

    /// `Equippable.swapWithEquipmentSlot`: one item of a stack goes on, and the old one comes back.
    /// A head and a carved pumpkin are not swappable and stay in the hand.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_equipped_stack_keeps_its_count() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let (client, player) = joined_player(&server).await?;
        let inventory = player.inventory();
        let mut counts = Vec::new();
        for (item, count) in [
            (&Item::IRON_HELMET, 3),
            (&Item::CARVED_PUMPKIN, 64),
            (&Item::SKELETON_SKULL, 64),
        ] {
            for slot in 0..PlayerInventory::MAIN_SIZE {
                inventory.set_stack(slot, ItemStack::EMPTY.clone());
            }
            inventory.set_stack(0, ItemStack::new(count, item));
            inventory.entity_equipment.lock().unwrap().put(
                &EquipmentSlot::HEAD,
                ItemStack::new(1, &Item::DIAMOND_HELMET),
            );
            client.handle_inventory_action(
                &player,
                packet(
                    2,
                    TransactionData::UseItem(UseItemTransactionData {
                        action_type: VarInt(1),
                        trigger_type: 0,
                        block_position: BlockPos::new(0, 0, 0),
                        block_face: 0,
                        hot_bar_slot: VarInt(0),
                        hand: HandSlot::Mainhand,
                        item_in_hand: NetworkItemDescriptor::default(),
                        player_position: Vector3::default(),
                        click_position: Vector3::default(),
                        block_runtime_id: VarUInt(0),
                        client_prediction: 0,
                        client_cooldown_state: 0,
                    }),
                ),
            );
            let head = inventory
                .entity_equipment
                .lock()
                .unwrap()
                .get(&EquipmentSlot::HEAD);
            let carried = |wanted: &Item| -> u8 {
                (0..PlayerInventory::MAIN_SIZE)
                    .map(|slot| inventory.get_stack(slot))
                    .chain([head.clone()])
                    .filter(|stack| stack.item.id == wanted.id)
                    .map(|stack| stack.item_count)
                    .sum()
            };
            counts.push((
                head.item.id == item.id,
                head.item_count,
                carried(item),
                carried(&Item::DIAMOND_HELMET),
            ));
        }
        server.shutdown().await;
        assert_eq!(
            counts,
            [(true, 1, 3, 1), (false, 1, 64, 1), (false, 1, 64, 1)],
            "(new item on the head, items on the head, new items, old helmets)"
        );
        Ok(())
    }

    /// Moves the tool that takes the damage out of the hand.
    struct MovesTheTool;

    impl EventHandler<PlayerItemDamageEvent> for MovesTheTool {
        fn handle_blocking<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerItemDamageEvent,
        ) -> BoxFuture<'a, ()> {
            let inventory = event.player.inventory();
            let tool = inventory.remove_stack(0);
            if !tool.is_empty() {
                inventory.set_stack(20, tool);
            }
            Box::pin(async {})
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tool_that_leaves_the_hand_during_an_interaction_does_not_come_back() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let (client, player) = joined_player(&server).await?;
        server
            .plugin_manager
            .register_with::<PlayerItemDamageEvent, _>(
                Arc::new(MovesTheTool),
                EventPriority::Normal,
                true,
                false,
            );
        let inventory = player.inventory();
        inventory.set_stack(0, ItemStack::new(1, &Item::SHEARS));
        let world = player.world();
        let sheep = from_type(
            &EntityType::SHEEP,
            player.position(),
            &world,
            Uuid::new_v4(),
        );
        assert!(world.spawn_entity(sheep.clone()));
        client.handle_inventory_action(
            &player,
            packet(
                3,
                TransactionData::UseItemOnEntity(UseItemOnEntityTransactionData {
                    target_entity_runtime_id: VarULong(sheep.get_entity().entity_id as u64),
                    action_type: VarInt(0),
                    hot_bar_slot: VarInt(0),
                    hand: HandSlot::Mainhand,
                    item_in_hand: NetworkItemDescriptor::default(),
                    player_position: Vector3::default(),
                    click_position: Vector3::default(),
                }),
            ),
        );
        let counts = [0, 20].map(|slot| inventory.get_stack(slot).item_count);
        server.shutdown().await;
        assert_eq!(
            counts,
            [0, 1],
            "shears in the hand and where the handler put them"
        );
        Ok(())
    }
}
