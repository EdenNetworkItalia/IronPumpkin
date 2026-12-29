use super::item_stack_moves::{Moves, has_recipe_result};
#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::screen::WindowType;
use pumpkin_inventory::mount_screen_handler::MountScreenHandler;
use pumpkin_inventory::{
    anvil::anvil_screen_handler::AnvilScreenHandler, beacon_screen_handler::BeaconScreenHandler,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    grindstone_screen_handler::GrindstoneScreenHandler, loom_screen_handler::LoomScreenHandler,
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
};
use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo;

/// Takes the output once per repetition, stopping when the ingredients no longer produce it or the
/// whole output is no stack count any more. Returns how many crafts happened.
fn take_crafted_output(
    player: &Player,
    output_slot: &Arc<dyn pumpkin_inventory::slot::Slot>,
    output_stack: &ItemStack,
    repetitions: u8,
) -> u8 {
    let mut crafted = 0;
    for _ in 0..repetitions {
        if output_stack.item_count.checked_mul(crafted + 1).is_none() {
            break;
        }
        // A crafting slot matches the recipe again.
        let current = output_slot.take_stack(u8::MAX);
        if current.is_empty() || !current.are_equal(output_stack) {
            break;
        }
        output_slot.on_take_item(player, output_stack);
        crafted += 1;
    }
    crafted
}

impl BedrockClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_item_stack_request(
        &self,
        player: &Arc<Player>,
        packet: pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest,
    ) {
        use pumpkin_protocol::bedrock::client::item_stack_response::{
            CItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponseInfo,
            ItemStackResponseSlotInfo,
        };
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction;

        let _deferral = crate::plugin::player_events::Deferral::start();
        let (responses, inventory_updated) = {
            // The power select sound of a beacon runs handlers, which must not run under the screen
            // handler lock.
            let _fires = crate::world::fire_deferral::FireDeferral::start();
            let current_screen_handler = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Player::unpack_menu_loot(&current_screen_handler);
            let mut screen_handler = current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _menu = pumpkin_inventory::screen_handler::MenuScope::enter();

            let mut responses = Vec::with_capacity(packet.requests.len());
            // The client undoes a refused request, also the actions that the server did before.
            let mut is_out_of_sync = false;
            let is_usable = !player.is_leaving()
                && !screen_handler.get_behaviour().is_closed()
                && !player.is_spectator()
                && screen_handler.can_use(player.as_ref());

            for mut request in packet.requests {
                let filter_strings = std::mem::take(&mut request.filter_strings);
                let mut moves = Moves::new(player, &filter_strings);
                let is_craft = request.actions.iter().any(is_craft_action);
                let mut result = 0u8; // 0 = Success, 1 = Error

                if !is_usable
                    || request
                        .actions
                        .iter()
                        .any(|action| touches_unroutable_slot(&*screen_handler, action))
                {
                    tracing::debug!("Item stack request targets a slot outside the open screen");
                    result = 1;
                    request.actions.clear();
                }

                for action in request.actions {
                    match action {
                        ItemStackRequestAction::CraftCreative {
                            creative_item_id,
                            repetitions,
                        } => {
                            if player.gamemode.load() != GameMode::Creative {
                                tracing::debug!(
                                    "Non-creative player attempted CraftCreative item stack request"
                                );
                                result = 1;
                                break;
                            }
                            let index = (creative_item_id.0.saturating_sub(1)) as usize;
                            if index < pumpkin_data::bedrock_creative::CREATIVE_ENTRIES.len() {
                                let entry = pumpkin_data::bedrock_creative::CREATIVE_ENTRIES[index];
                                if let Some(mapping) =
                                    pumpkin_data::item::JavaToBedrockItemMapping::from_bedrock(
                                        entry.item_id,
                                        entry.item_aux_value,
                                    )
                                {
                                    // Bedrock `repetitions` represents how many stacks to create; use the item's max stack size
                                    let max_stack =
                                        ItemStack::static_new_java(1, mapping.java_item)
                                            .get_max_stack_size();
                                    let count = ((max_stack as u16) * (repetitions as u16))
                                        .min(u8::MAX as u16)
                                        as u8;
                                    moves.create(ItemStack::new(count, mapping.java_item));
                                } else {
                                    tracing::warn!(
                                        "Failed to map bedrock item id {} and data {} to Java item",
                                        entry.item_id,
                                        entry.item_aux_value
                                    );
                                    result = 1;
                                    break;
                                }
                            } else {
                                tracing::warn!(
                                    "Creative item index {} out of bounds (len: {})",
                                    index,
                                    pumpkin_data::bedrock_creative::CREATIVE_ENTRIES.len()
                                );
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::Take {
                            count,
                            source,
                            destination,
                        }
                        | ItemStackRequestAction::Place {
                            count,
                            source,
                            destination,
                        } => {
                            if !moves.transfer(&mut *screen_handler, count, &source, &destination) {
                                tracing::debug!("Refused a Take/Place item stack request");
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::Swap { slot1, slot2 } => {
                            if !moves.swap(&mut *screen_handler, &slot1, &slot2) {
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::Drop {
                            count,
                            source,
                            randomly: _,
                        } => {
                            let Some(dropped) =
                                moves.remove(&mut *screen_handler, count, &source, true)
                            else {
                                result = 1;
                                break;
                            };
                            player.throw_item(dropped);
                        }
                        ItemStackRequestAction::Consume { source, .. } if is_craft => {
                            moves.record_ingredient(&*screen_handler, &source);
                        }
                        ItemStackRequestAction::Destroy { count, source }
                        | ItemStackRequestAction::Consume { count, source } => {
                            if moves
                                .remove(&mut *screen_handler, count, &source, false)
                                .is_none()
                            {
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::CraftRecipe {
                            recipe_id,
                            repetitions,
                        }
                        | ItemStackRequestAction::CraftRecipeAuto {
                            recipe_id,
                            repetitions,
                        } => {
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Merchant)
                            {
                                let Some(handler) = screen_handler
                                .as_any_mut()
                                .downcast_mut::<pumpkin_inventory::merchant::merchant_screen_handler::MerchantScreenHandler>()
                            else {
                                result = 1;
                                break;
                            };
                                let trade = recipe_id.0.saturating_sub(1) as usize;
                                if trade >= handler.offers.len() {
                                    result = 1;
                                    break;
                                }
                                handler.set_selected_offer(trade);
                                for (container_name, slot_id, screen_slot) in [
                                    (ContainerName::Trade2Ingredient1, 4, 0),
                                    (ContainerName::Trade2Ingredient2, 5, 1),
                                    (ContainerName::Trade2ResultPreview, 50, 2),
                                ] {
                                    let stack = handler.get_behaviour().slots[screen_slot]
                                        .get_cloned_stack();
                                    record_update(
                                        &mut moves.updates,
                                        FullContainerName {
                                            container_name,
                                            dynamic_id: None,
                                        },
                                        slot_id,
                                        &stack,
                                    );
                                }
                                continue;
                            }

                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Stonecutter)
                            {
                                let Some(handler) = screen_handler
                                    .as_any_mut()
                                    .downcast_mut::<StonecutterScreenHandler>()
                                else {
                                    result = 1;
                                    break;
                                };
                                let input_stack = handler.input_inventory.get_stack(0);
                                if input_stack.is_empty() {
                                    result = 1;
                                    break;
                                }
                                let available = handler.get_available_recipes(&input_stack);
                                let server = player.world().server.upgrade();
                                let recipe_idx =
                                    crate::net::bedrock::recipe::stonecutter_output_for_recipe_id(
                                        server.as_deref().map(|s| s.recipe_manager.as_ref()),
                                        recipe_id.0,
                                    )
                                    .and_then(|(out_id, out_aux)| {
                                        available.iter().position(|r| {
                                            r.item()
                                                .and_then(|item| {
                                                    pumpkin_data::item::JavaToBedrockItemMapping::from_java_item_id(
                                                        item.id,
                                                    )
                                                })
                                                .is_some_and(|m| {
                                                    m.bedrock_item.id == out_id
                                                        && m.bedrock_data == out_aux
                                                })
                                        })
                                    })
                                    .or_else(|| {
                                        ((recipe_id.0 as usize) < available.len())
                                            .then_some(recipe_id.0 as usize)
                                    });

                                let Some(idx) = recipe_idx else {
                                    result = 1;
                                    break;
                                };

                                handler.set_selected_recipe(idx as u8);
                                handler.update_output();

                                let output_slot = handler.get_behaviour().slots[1].clone();
                                let output_stack = output_slot.get_cloned_stack();
                                if output_stack.is_empty() {
                                    result = 1;
                                    break;
                                }

                                let crafted = take_crafted_output(
                                    player.as_ref(),
                                    &output_slot,
                                    &output_stack,
                                    repetitions.max(1),
                                );
                                if crafted == 0 {
                                    result = 1;
                                    break;
                                }
                                moves.craft(output_stack.copy_with_count(
                                    output_stack.item_count.saturating_mul(crafted),
                                ));

                                record_specialized_container_input_updates(
                                    &*screen_handler,
                                    &mut moves.updates,
                                );
                                record_preview_update(
                                    &mut moves.updates,
                                    ContainerName::StonecutterResultPreview,
                                    1,
                                    &output_stack,
                                );
                                continue;
                            }

                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Enchantment)
                            {
                                let button_id = if recipe_id.0 < 3 {
                                    recipe_id.0 as i32
                                } else {
                                    recipe_id.0.saturating_sub(1) as i32
                                };
                                if (0..3).contains(&button_id)
                                    && screen_handler.on_button_click(player.as_ref(), button_id)
                                {
                                    let enchanted_item =
                                        screen_handler.get_behaviour().slots[0].get_cloned_stack();
                                    let lapis_item =
                                        screen_handler.get_behaviour().slots[1].get_cloned_stack();
                                    record_update(
                                        &mut moves.updates,
                                        FullContainerName {
                                            container_name: ContainerName::EnchantingInput,
                                            dynamic_id: None,
                                        },
                                        0,
                                        &enchanted_item,
                                    );
                                    record_update(
                                        &mut moves.updates,
                                        FullContainerName {
                                            container_name: ContainerName::EnchantingMaterial,
                                            dynamic_id: None,
                                        },
                                        1,
                                        &lapis_item,
                                    );
                                } else {
                                    result = 1;
                                    break;
                                }
                                continue;
                            }

                            if matches!(
                                screen_handler.window_type(),
                                Some(WindowType::Smithing | WindowType::CartographyTable)
                            ) {
                                // The take of the result uses the inputs up.
                                continue;
                            }

                            if !has_recipe_result(&*screen_handler) {
                                tracing::debug!("Craft request on a screen without a recipe");
                                result = 1;
                                break;
                            }

                            if repetitions > 0 {
                                screen_handler.update_to_client();

                                let is_player = screen_handler.window_type().is_none();
                                let grid_size = if is_player { 4 } else { 9 };
                                let bedrock_grid_start = if is_player { 28 } else { 32 };
                                for i in 0..grid_size {
                                    let grid_slot_index = 1 + i;
                                    let grid_slot = screen_handler.get_behaviour().slots
                                        [grid_slot_index]
                                        .clone();
                                    let grid_stack = grid_slot.get_cloned_stack();
                                    tracing::info!(
                                        "Crafting Grid slot {i} (slot index {grid_slot_index}): Item ID: {}, Count: {}",
                                        grid_stack.item.id,
                                        grid_stack.item_count
                                    );
                                }

                                let output_slot = screen_handler.get_behaviour().slots[0].clone();
                                let output_stack = output_slot.get_cloned_stack();

                                if output_stack.is_empty()
                                    || repetitions > output_slot.get_max_item_count()
                                {
                                    tracing::warn!("Client sent an invalid crafting request");
                                    result = 1;
                                    break;
                                }

                                let crafted = take_crafted_output(
                                    player.as_ref(),
                                    &output_slot,
                                    &output_stack,
                                    repetitions,
                                );
                                if crafted == 0 {
                                    result = 1;
                                    break;
                                }
                                moves.craft(output_stack.copy_with_count(
                                    output_stack.item_count.saturating_mul(crafted),
                                ));

                                // Record updates for all grid slots so Bedrock client is notified of consumed ingredients!
                                let is_player = screen_handler.window_type().is_none();
                                let grid_size = if is_player { 4 } else { 9 };
                                for i in 0..grid_size {
                                    let grid_slot_index = 1 + i;
                                    let grid_slot = screen_handler.get_behaviour().slots
                                        [grid_slot_index]
                                        .clone();
                                    let grid_stack = grid_slot.get_cloned_stack();
                                    record_update(
                                        &mut moves.updates,
                                        FullContainerName {
                                            container_name: ContainerName::CraftingInput,
                                            dynamic_id: None,
                                        },
                                        (bedrock_grid_start + i) as u8,
                                        &grid_stack,
                                    );
                                }
                            }
                        }
                        ItemStackRequestAction::BeaconPayment {
                            primary_effect_id,
                            secondary_effect_id,
                        } => {
                            let Some(beacon_handler) = screen_handler
                                .as_any_mut()
                                .downcast_mut::<BeaconScreenHandler>()
                            else {
                                result = 1;
                                break;
                            };
                            if beacon_handler.can_use(player.as_ref())
                                && beacon_handler.update_effects(
                                    player.as_ref(),
                                    (primary_effect_id.0 > 0).then(|| primary_effect_id.0 - 1),
                                    (secondary_effect_id.0 > 0).then(|| secondary_effect_id.0 - 1),
                                )
                            {
                                let payment_stack =
                                    beacon_handler.get_behaviour().slots[0].get_stack();
                                record_update(
                                    &mut moves.updates,
                                    FullContainerName {
                                        container_name: ContainerName::BeaconPayment,
                                        dynamic_id: None,
                                    },
                                    0,
                                    &payment_stack,
                                );
                            } else {
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::MineBlock {
                            hotbar_slot,
                            predicted_durability: _,
                            stack_id: _,
                        } => {
                            if (0..9).contains(&hotbar_slot.0)
                                && let Some(screen_slot) = map_bedrock_container_slot(
                                    &*screen_handler,
                                    ContainerName::HotBar,
                                    hotbar_slot.0 as u8,
                                )
                            {
                                let current_stack = screen_handler.get_behaviour().slots
                                    [screen_slot]
                                    .get_cloned_stack();
                                record_update(
                                    &mut moves.updates,
                                    FullContainerName {
                                        container_name: ContainerName::HotBar,
                                        dynamic_id: None,
                                    },
                                    hotbar_slot.0 as u8,
                                    &current_stack,
                                );
                            }
                        }
                        ItemStackRequestAction::Optional {
                            recipe_id: _,
                            filter_string_index,
                        } => {
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Anvil)
                                && let Some(anvil) = screen_handler
                                    .as_any_mut()
                                    .downcast_mut::<AnvilScreenHandler>()
                            {
                                let name = if filter_string_index >= 0
                                    && (filter_string_index as usize) < filter_strings.len()
                                {
                                    &filter_strings[filter_string_index as usize]
                                } else if let Some(first) = filter_strings.first() {
                                    first
                                } else {
                                    ""
                                };
                                anvil.set_item_name(name, player.has_infinite_materials());
                                let result_stack = anvil.inventory.get_stack(2);
                                record_preview_update(
                                    &mut moves.updates,
                                    ContainerName::AnvilResultPreview,
                                    2,
                                    &result_stack,
                                );
                            }
                        }
                        ItemStackRequestAction::Grindstone {
                            recipe_id: _,
                            repair_cost: _,
                            repetitions: _,
                        } => {
                            if screen_handler.window_type()
                                == Some(pumpkin_data::screen::WindowType::Grindstone)
                                && let Some(grindstone) = screen_handler
                                    .as_any_mut()
                                    .downcast_mut::<GrindstoneScreenHandler>()
                            {
                                grindstone.create_result();
                                let result_stack = grindstone.inventory.get_stack(2);
                                record_preview_update(
                                    &mut moves.updates,
                                    ContainerName::GrindstoneResultPreview,
                                    2,
                                    &result_stack,
                                );
                            }
                        }
                        ItemStackRequestAction::Loom {
                            pattern_id,
                            repetitions: _,
                        } => {
                            if !moves.craft_banner(&mut *screen_handler, &pattern_id) {
                                result = 1;
                                break;
                            }
                        }
                        ItemStackRequestAction::CraftResultsDeprecated { .. }
                        | ItemStackRequestAction::CraftDiscPress { .. }
                        | ItemStackRequestAction::Create { .. }
                        | ItemStackRequestAction::LabTableCombine
                        | ItemStackRequestAction::CraftNonImplemented => {
                            // Successful no-ops to prevent client-side transaction rollbacks
                        }
                    }
                }

                is_out_of_sync |= result != 0 && !moves.updates.is_empty();
                is_out_of_sync |= moves.give_rest();

                if result == 0 {
                    refresh_specialized_screen_results(
                        player.as_ref(),
                        &mut *screen_handler,
                        &filter_strings,
                        &mut moves.updates,
                    );
                }

                let mut container_infos = Vec::new();
                if result == 0 {
                    for update in std::mem::take(&mut moves.updates) {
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
                                full_container_name: update.container_name,
                                slots: vec![slot_info],
                            });
                        }
                    }
                }

                responses.push(ItemStackResponseInfo {
                    result,
                    client_request_id: request.request_id,
                    containers: container_infos,
                });
            }

            if is_out_of_sync {
                screen_handler.update_to_client();
            } else {
                screen_handler.send_content_updates();
            }

            // Collect inventory updates if we modified player inventory
            let mut inventory_updated = is_out_of_sync;
            for response in &responses {
                if response.result == 0 {
                    for info in &response.containers {
                        if info.full_container_name.container_name == ContainerName::Inventory
                            || info.full_container_name.container_name
                                == ContainerName::CombinedHotBarAndInventory
                            || info.full_container_name.container_name == ContainerName::HotBar
                        {
                            inventory_updated = true;
                        }
                    }
                }
            }

            (responses, inventory_updated)
        };

        // Send Bedrock specific responses and updates
        self.try_enqueue_client_packet(&CItemStackResponse { responses });

        if inventory_updated {
            player.update_bedrock_shield_sneaking();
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
    }
}

/// Whether the action makes the result of the screen. Such a request uses the ingredients up itself,
/// and its consume actions name them only.
const fn is_craft_action(
    action: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
) -> bool {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;
    matches!(
        action,
        A::CraftRecipe { .. }
            | A::CraftRecipeAuto { .. }
            | A::Optional { .. }
            | A::Grindstone { .. }
            | A::Loom { .. }
            | A::BeaconPayment { .. }
            | A::CraftNonImplemented
            | A::CraftResultsDeprecated { .. }
    )
}

/// Whether the action names a slot that the open screen does not have. Such a request is refused
/// whole, before any stack changes.
fn touches_unroutable_slot(
    screen_handler: &dyn ScreenHandler,
    action: &pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
) -> bool {
    use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction as A;
    let slots = match action {
        A::Take {
            source,
            destination,
            ..
        }
        | A::Place {
            source,
            destination,
            ..
        } => [Some(source), Some(destination)],
        A::Swap { slot1, slot2 } => [Some(slot1), Some(slot2)],
        A::Drop { source, .. } | A::Destroy { source, .. } | A::Consume { source, .. } => {
            [Some(source), None]
        }
        _ => [None, None],
    };
    slots.into_iter().flatten().any(|slot| {
        let name = slot.container_name.container_name;
        // The output of a craft exists only after the craft action.
        !matches!(name, ContainerName::Cursor | ContainerName::CreatedOutput)
            && map_bedrock_container_slot(screen_handler, name, slot.slot_id).is_none()
    })
}

#[allow(clippy::too_many_lines)]
pub(crate) fn map_bedrock_container_slot(
    screen_handler: &dyn ScreenHandler,
    container_name: ContainerName,
    slot_id: u8,
) -> Option<usize> {
    let mount_equip_slot = screen_handler
        .as_any()
        .downcast_ref::<MountScreenHandler>()
        .and_then(|mount| mount.bedrock_equip_slot);
    let is_player_screen = screen_handler.window_type().is_none() && mount_equip_slot.is_none();
    let container_slots = screen_handler
        .get_behaviour()
        .slots
        .len()
        .saturating_sub(PlayerInventory::MAIN_SIZE);

    if let Some(equip_slot) = mount_equip_slot {
        match container_name {
            ContainerName::HorseEquip => return Some(equip_slot),
            ContainerName::LevelEntity => {
                let slot = slot_id as usize + 1;
                return (slot >= MountScreenHandler::SLOT_INVENTORY_START
                    && slot < container_slots)
                    .then_some(slot);
            }
            _ => {}
        }
    }

    match container_name {
        ContainerName::HotBar => {
            if slot_id >= 9 {
                None
            } else if is_player_screen {
                Some(36 + slot_id as usize)
            } else {
                Some(container_slots + 27 + slot_id as usize)
            }
        }
        ContainerName::Inventory | ContainerName::CombinedHotBarAndInventory => {
            if slot_id < 9 {
                if is_player_screen {
                    Some(36 + slot_id as usize)
                } else {
                    Some(container_slots + 27 + slot_id as usize)
                }
            } else if slot_id < 36 {
                if is_player_screen {
                    Some(slot_id as usize)
                } else {
                    Some(container_slots + (slot_id - 9) as usize)
                }
            } else {
                None
            }
        }
        // Armor and offhand live only on the player's own screen.
        ContainerName::Armor => (is_player_screen && slot_id < 4).then(|| 5 + slot_id as usize),
        ContainerName::Offhand => {
            (is_player_screen && u32::from(slot_id) <= super::OFF_HAND_BEDROCK_SLOT).then_some(45)
        }
        ContainerName::CraftingInput => {
            if is_player_screen {
                if slot_id < 4 {
                    Some(1 + slot_id as usize)
                } else if (28..32).contains(&slot_id) {
                    Some(1 + (slot_id - 28) as usize)
                } else {
                    None
                }
            } else if screen_handler.window_type()
                == Some(pumpkin_data::screen::WindowType::Crafting)
            {
                if slot_id < 9 {
                    Some(1 + slot_id as usize)
                } else if (32..41).contains(&slot_id) {
                    Some(1 + (slot_id - 32) as usize)
                } else {
                    None
                }
            } else {
                None
            }
        }
        ContainerName::CraftingOutputPreview | ContainerName::CreatedOutput => {
            if is_player_screen {
                Some(0)
            } else if let Some(window_type) = screen_handler.window_type() {
                match window_type {
                    pumpkin_data::screen::WindowType::Crafting => Some(0),
                    pumpkin_data::screen::WindowType::Stonecutter => Some(1),
                    pumpkin_data::screen::WindowType::Anvil
                    | pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
                    | pumpkin_data::screen::WindowType::Grindstone
                    | pumpkin_data::screen::WindowType::Merchant
                    | pumpkin_data::screen::WindowType::CartographyTable => Some(2),
                    pumpkin_data::screen::WindowType::Loom
                    | pumpkin_data::screen::WindowType::Smithing => Some(3),
                    _ => None,
                }
            } else {
                None
            }
        }
        ContainerName::AnvilInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(0),
        ContainerName::AnvilMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(1),
        ContainerName::AnvilResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Anvil)
        )
        .then_some(2),
        ContainerName::BeaconPayment => (slot_id == 0
            && matches!(
                screen_handler.window_type(),
                Some(pumpkin_data::screen::WindowType::Beacon)
            ))
        .then_some(0),
        ContainerName::BrewingStandResult => (matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        ) && slot_id < 3)
            .then_some(slot_id as usize),
        ContainerName::BrewingStandInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        )
        .then_some(3),
        ContainerName::BrewingStandFuel => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::BrewingStand)
        )
        .then_some(4),
        ContainerName::FurnaceIngredient
        | ContainerName::BlastFurnaceIngredient
        | ContainerName::SmokerIngredient => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(0),
        ContainerName::FurnaceFuel => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(1),
        ContainerName::FurnaceResult => matches!(
            screen_handler.window_type(),
            Some(
                pumpkin_data::screen::WindowType::Furnace
                    | pumpkin_data::screen::WindowType::BlastFurnace
                    | pumpkin_data::screen::WindowType::Smoker
            )
        )
        .then_some(2),
        ContainerName::EnchantingInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Enchantment)
        )
        .then_some(0),
        ContainerName::EnchantingMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Enchantment)
        )
        .then_some(1),
        ContainerName::GrindstoneInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(0),
        ContainerName::GrindstoneAdditional => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(1),
        ContainerName::GrindstoneResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Grindstone)
        )
        .then_some(2),
        ContainerName::LoomInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(0),
        ContainerName::LoomDye => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(1),
        ContainerName::LoomMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(2),
        ContainerName::LoomResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Loom)
        )
        .then_some(3),
        ContainerName::StonecutterInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Stonecutter)
        )
        .then_some(0),
        ContainerName::StonecutterResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Stonecutter)
        )
        .then_some(1),
        ContainerName::CartographyInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(0),
        ContainerName::CartographyAdditional => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(1),
        ContainerName::CartographyResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::CartographyTable)
        )
        .then_some(2),
        ContainerName::SmithingTableTemplate => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(0),
        ContainerName::SmithingTableInput => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(1),
        ContainerName::SmithingTableMaterial => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(2),
        ContainerName::SmithingTableResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Smithing)
        )
        .then_some(3),
        ContainerName::TradeIngredient1 | ContainerName::Trade2Ingredient1 => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(0),
        ContainerName::TradeIngredient2 | ContainerName::Trade2Ingredient2 => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(1),
        ContainerName::TradeResultPreview | ContainerName::Trade2ResultPreview => matches!(
            screen_handler.window_type(),
            Some(pumpkin_data::screen::WindowType::Merchant)
        )
        .then_some(2),
        ContainerName::LevelEntity
        | ContainerName::Barrel
        | ContainerName::ShulkerBox
        | ContainerName::CrafterLevelEntity => {
            let is_storage = !is_player_screen
                && !matches!(
                    screen_handler.window_type(),
                    Some(
                        WindowType::Anvil
                            | WindowType::Beacon
                            | WindowType::BlastFurnace
                            | WindowType::BrewingStand
                            | WindowType::CartographyTable
                            | WindowType::Crafting
                            | WindowType::Enchantment
                            | WindowType::Furnace
                            | WindowType::Grindstone
                            | WindowType::Lectern
                            | WindowType::Loom
                            | WindowType::Merchant
                            | WindowType::Smithing
                            | WindowType::Smoker
                            | WindowType::Stonecutter
                    )
                );
            (is_storage && usize::from(slot_id) < container_slots).then_some(slot_id as usize)
        }
        _ => None,
    }
}

pub(crate) struct SlotUpdate {
    pub(crate) container_name: FullContainerName,
    pub(crate) slot_id: u8,
    pub(crate) count: u8,
    pub(crate) stack_id: VarInt,
}

pub(crate) fn record_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: FullContainerName,
    slot_id: u8,
    stack: &ItemStack,
) {
    let count = stack.item_count;
    let stack_id = if stack.is_empty() {
        VarInt(0)
    } else {
        VarInt(stack.uid.get())
    };
    if let Some(existing) = updates
        .iter_mut()
        .find(|u| u.container_name == container_name && u.slot_id == slot_id)
    {
        existing.count = count;
        existing.stack_id = stack_id;
    } else {
        updates.push(SlotUpdate {
            container_name,
            slot_id,
            count,
            stack_id,
        });
    }
}

pub(super) fn get_output_screen_slot(
    screen_handler: &dyn ScreenHandler,
    source: &ItemStackRequestSlotInfo,
) -> Option<usize> {
    match source.container_name.container_name {
        ContainerName::CreatedOutput | ContainerName::CraftingOutputPreview => {
            map_bedrock_container_slot(
                screen_handler,
                source.container_name.container_name,
                source.slot_id,
            )
        }
        ContainerName::AnvilResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Anvil)).then_some(2)
        }
        ContainerName::GrindstoneResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Grindstone)).then_some(2)
        }
        ContainerName::StonecutterResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Stonecutter)).then_some(1)
        }
        ContainerName::LoomResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Loom)).then_some(3)
        }
        ContainerName::SmithingTableResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Smithing)).then_some(3)
        }
        ContainerName::CartographyResultPreview => {
            (screen_handler.window_type() == Some(WindowType::CartographyTable)).then_some(2)
        }
        ContainerName::FurnaceResult => matches!(
            screen_handler.window_type(),
            Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker)
        )
        .then_some(2),
        ContainerName::TradeResultPreview | ContainerName::Trade2ResultPreview => {
            (screen_handler.window_type() == Some(WindowType::Merchant)).then_some(2)
        }
        ContainerName::BrewingStandResult => {
            (matches!(screen_handler.window_type(), Some(WindowType::BrewingStand))
                && source.slot_id < 3)
                .then_some(source.slot_id as usize)
        }
        _ => None,
    }
}

fn record_preview_update(
    updates: &mut Vec<SlotUpdate>,
    container_name: ContainerName,
    screen_slot: u8,
    stack: &ItemStack,
) {
    for slot_id in [0, screen_slot, 50] {
        record_update(
            updates,
            FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack,
        );
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn record_specialized_container_input_updates(
    screen_handler: &dyn ScreenHandler,
    updates: &mut Vec<SlotUpdate>,
) {
    let Some(window_type) = screen_handler.window_type() else {
        return;
    };
    match window_type {
        WindowType::Anvil => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::AnvilInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::AnvilMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Grindstone => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::GrindstoneInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::GrindstoneAdditional,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Stonecutter => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::StonecutterInput,
                    dynamic_id: None,
                },
                0,
                &slot0,
            );
        }
        WindowType::Loom => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            let slot2 = screen_handler.get_behaviour().slots[2].get_cloned_stack();
            for slot_id in [0, 1, 2] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomDye,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::LoomMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot2,
                );
            }
        }
        WindowType::Smithing => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            let slot2 = screen_handler.get_behaviour().slots[2].get_cloned_stack();
            for slot_id in [0, 1, 2] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableTemplate,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::SmithingTableMaterial,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot2,
                );
            }
        }
        WindowType::CartographyTable => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            for slot_id in [0, 1] {
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::CartographyInput,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot0,
                );
                record_update(
                    updates,
                    FullContainerName {
                        container_name: ContainerName::CartographyAdditional,
                        dynamic_id: None,
                    },
                    slot_id,
                    &slot1,
                );
            }
        }
        WindowType::Merchant => {
            let slot0 = screen_handler.get_behaviour().slots[0].get_cloned_stack();
            let slot1 = screen_handler.get_behaviour().slots[1].get_cloned_stack();
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::Trade2Ingredient1,
                    dynamic_id: None,
                },
                4,
                &slot0,
            );
            record_update(
                updates,
                FullContainerName {
                    container_name: ContainerName::Trade2Ingredient2,
                    dynamic_id: None,
                },
                5,
                &slot1,
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn refresh_specialized_screen_results(
    player: &Player,
    screen_handler: &mut dyn ScreenHandler,
    filter_strings: &[String],
    updates: &mut Vec<SlotUpdate>,
) {
    let Some(window_type) = screen_handler.window_type() else {
        return;
    };
    match window_type {
        WindowType::Anvil => {
            if let Some(anvil) = screen_handler
                .as_any_mut()
                .downcast_mut::<AnvilScreenHandler>()
            {
                let has_infinite = player.has_infinite_materials();
                if let Some(name) = filter_strings.first() {
                    anvil.set_item_name(name, has_infinite);
                } else {
                    anvil.create_result(has_infinite);
                }
                let result_stack = anvil.inventory.get_stack(2);
                record_preview_update(updates, ContainerName::AnvilResultPreview, 2, &result_stack);
            }
        }
        WindowType::Grindstone => {
            if let Some(grindstone) = screen_handler
                .as_any_mut()
                .downcast_mut::<GrindstoneScreenHandler>()
            {
                grindstone.create_result();
                let result_stack = grindstone.inventory.get_stack(2);
                record_preview_update(
                    updates,
                    ContainerName::GrindstoneResultPreview,
                    2,
                    &result_stack,
                );
            }
        }
        WindowType::Stonecutter => {
            if let Some(stonecutter) = screen_handler
                .as_any_mut()
                .downcast_mut::<StonecutterScreenHandler>()
            {
                stonecutter.update_output();
                let result_stack = stonecutter.output_inventory.get_stack(0);
                record_preview_update(
                    updates,
                    ContainerName::StonecutterResultPreview,
                    1,
                    &result_stack,
                );
            }
        }
        WindowType::Loom => {
            if let Some(loom) = screen_handler
                .as_any_mut()
                .downcast_mut::<LoomScreenHandler>()
            {
                loom.slots_changed();
                let result_stack = loom.output_inventory.get_stack(0);
                record_preview_update(updates, ContainerName::LoomResultPreview, 3, &result_stack);
            }
        }
        WindowType::Smithing => {
            if let Some(smithing) = screen_handler
                .as_any_mut()
                .downcast_mut::<SmithingTableScreenHandler>()
            {
                smithing.update_output();
                let result_stack = smithing.output_inventory.get_stack(0);
                record_preview_update(
                    updates,
                    ContainerName::SmithingTableResultPreview,
                    3,
                    &result_stack,
                );
            }
        }
        WindowType::CartographyTable => {
            if let Some(cartography) = screen_handler
                .as_any_mut()
                .downcast_mut::<CartographyTableScreenHandler>()
            {
                cartography.slots_changed();
                let result_stack = cartography.output_inventory.get_stack(0);
                record_preview_update(
                    updates,
                    ContainerName::CartographyResultPreview,
                    2,
                    &result_stack,
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_inventory::{
        SimpleInventory, build_equipment_slots,
        crafting::crafting_screen_handler::CraftingTableScreenHandler,
        entity_equipment::EntityEquipment,
    };
    use std::sync::Mutex;

    #[tokio::test]
    async fn crafting_table_maps_bedrock_player_inventory_after_its_ten_slots() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));
        let handler = CraftingTableScreenHandler::new(1, &inventory, None);

        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::Inventory, 26),
            Some(27)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::HotBar, 0),
            Some(37)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::CraftingInput, 32),
            Some(1)
        );
        assert_eq!(
            map_bedrock_container_slot(&handler, ContainerName::CraftingInput, 40),
            Some(9)
        );
    }

    #[test]
    fn item_stack_response_uses_the_authoritative_stack_id() {
        let stack = ItemStack::new(3, &Item::SPRUCE_DOOR);
        let container = FullContainerName {
            container_name: ContainerName::Cursor,
            dynamic_id: None,
        };
        let mut updates = Vec::new();

        record_update(&mut updates, container.clone(), 0, &stack);
        assert_eq!(updates[0].count, 3);
        assert_eq!(updates[0].stack_id, VarInt(stack.uid.get()));

        record_update(&mut updates, container, 0, ItemStack::EMPTY);
        assert_eq!(updates[0].count, 0);
        assert_eq!(updates[0].stack_id, VarInt(0));
    }

    #[tokio::test]
    async fn specialized_containers_map_output_slots_correctly() {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(build_equipment_slots()),
        ));

        let make_slot = |container_name: ContainerName, slot_id: u8| ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        };

        // Stonecutter
        let stonecutter =
            StonecutterScreenHandler::new(1, &inventory, pumpkin_data::dynamic::ContentIds::Real);
        assert_eq!(
            get_output_screen_slot(
                &stonecutter,
                &make_slot(ContainerName::StonecutterResultPreview, 0)
            ),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(1)
        );
        assert_eq!(
            get_output_screen_slot(&stonecutter, &make_slot(ContainerName::StonecutterInput, 0)),
            None
        );

        // Anvil
        let anvil_inv = Arc::new(SimpleInventory::new(3));
        let anvil = AnvilScreenHandler::new(1, &inventory, anvil_inv);
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::AnvilResultPreview, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&anvil, &make_slot(ContainerName::AnvilInput, 0)),
            None
        );

        // Grindstone
        let grindstone_inv = Arc::new(SimpleInventory::new(3));
        let grindstone = GrindstoneScreenHandler::new(1, &inventory, grindstone_inv);
        assert_eq!(
            get_output_screen_slot(
                &grindstone,
                &make_slot(ContainerName::GrindstoneResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&grindstone, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );

        // Loom
        let loom = LoomScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(&loom, &make_slot(ContainerName::LoomResultPreview, 0)),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&loom, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Smithing Table
        let smithing = SmithingTableScreenHandler::new(1, &inventory, None);
        assert_eq!(
            get_output_screen_slot(
                &smithing,
                &make_slot(ContainerName::SmithingTableResultPreview, 0)
            ),
            Some(3)
        );
        assert_eq!(
            get_output_screen_slot(&smithing, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(3)
        );

        // Cartography Table
        let cartography = CartographyTableScreenHandler::new(1, &inventory);
        assert_eq!(
            get_output_screen_slot(
                &cartography,
                &make_slot(ContainerName::CartographyResultPreview, 0)
            ),
            Some(2)
        );
        assert_eq!(
            get_output_screen_slot(&cartography, &make_slot(ContainerName::CreatedOutput, 0)),
            Some(2)
        );
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Runs `check` with a Bedrock player in survival.
    async fn with_bedrock_player(
        check: impl FnOnce(&Arc<BedrockClient>, &Arc<Player>),
    ) -> TestResult {
        use crate::{
            data::VanillaData,
            net::{ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client},
            server::Server,
        };
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};

        let folder = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: folder.path().to_string_lossy().into_owned(),
            allow_nether: false,
            allow_end: false,
            ..Default::default()
        };
        let server = Server::new(
            basic,
            AdvancedConfiguration::default(),
            TelemetryConfig::default(),
            VanillaData::default(),
            Vec::new(),
        )
        .await?;
        let world = server.worlds.load().first().cloned().ok_or("a world")?;
        let client = test_client(&server).await?;
        let profile = GameProfile {
            id: uuid::Uuid::from_u128(7),
            name: "bedrock".to_owned(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        };
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        check(&client, &player);
        client.session.close().await;
        world.level.shutdown().await;
        Ok(())
    }

    fn at(container_name: ContainerName, slot_id: u8) -> ItemStackRequestSlotInfo {
        ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: 0,
        }
    }

    fn request(
        client: &BedrockClient,
        player: &Arc<Player>,
        actions: Vec<pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction>,
    ) {
        use pumpkin_protocol::bedrock::server::item_stack_request::{
            ItemStackRequest, SItemStackRequest,
        };
        client.handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: VarInt(-1),
                    actions,
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
    }

    /// The items named `item` in the main slots and on the cursor of the player.
    fn owned(player: &Player, item: &Item) -> u32 {
        let slots: u32 = (0..PlayerInventory::MAIN_SIZE)
            .map(|slot| player.inventory.get_stack(slot))
            .filter(|stack| stack.item.id == item.id)
            .map(|stack| u32::from(stack.item_count))
            .sum();
        let menu = player.player_screen_handler.lock().unwrap();
        let cursor = menu.get_behaviour().cursor_stack.lock().unwrap().clone();
        slots
            + if cursor.item.id == item.id {
                u32::from(cursor.item_count)
            } else {
                0
            }
    }

    #[tokio::test]
    async fn a_take_from_a_slot_to_itself_makes_no_items() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Take;
        with_bedrock_player(|client, player| {
            player
                .inventory
                .set_stack(0, ItemStack::new(8, &Item::DIAMOND));
            // The same slot has more than one name.
            request(
                client,
                player,
                vec![Take {
                    count: 8,
                    source: at(ContainerName::HotBar, 0),
                    destination: at(ContainerName::CombinedHotBarAndInventory, 0),
                }],
            );
            assert_eq!(owned(player, &Item::DIAMOND), 8);
        })
        .await
    }

    #[tokio::test]
    async fn a_take_from_the_cursor_to_itself_makes_no_items() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Take;
        with_bedrock_player(|client, player| {
            *player
                .player_screen_handler
                .lock()
                .unwrap()
                .get_behaviour()
                .cursor_stack
                .lock()
                .unwrap() = ItemStack::new(8, &Item::DIAMOND);
            // The cursor ignores the slot id.
            request(
                client,
                player,
                vec![Take {
                    count: 8,
                    source: at(ContainerName::Cursor, 0),
                    destination: at(ContainerName::Cursor, 1),
                }],
            );
            assert_eq!(owned(player, &Item::DIAMOND), 8);
        })
        .await
    }

    /// Puts `count` logs in the crafting grid of the player and empties its inventory.
    fn fill_grid(player: &Player, count: u8) {
        for slot in 0..PlayerInventory::MAIN_SIZE {
            player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
        }
        let mut menu = player.player_screen_handler.lock().unwrap();
        menu.get_behaviour().slots[1].set_stack(ItemStack::new(count, &Item::OAK_LOG));
        menu.send_content_updates();
    }

    /// The planks of the player, with four for each log that is still in the grid.
    fn planks(player: &Player) -> u32 {
        let logs = {
            let menu = player.player_screen_handler.lock().unwrap();
            menu.get_behaviour().slots[1].get_cloned_stack().item_count
        };
        owned(player, &Item::OAK_PLANKS) + 4 * u32::from(logs)
    }

    #[tokio::test]
    async fn a_take_of_the_result_slot_under_a_chest_name_uses_the_ingredients() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Take;
        with_bedrock_player(|client, player| {
            fill_grid(player, 2);
            request(
                client,
                player,
                vec![Take {
                    count: 4,
                    source: at(ContainerName::LevelEntity, 0),
                    destination: at(ContainerName::HotBar, 0),
                }],
            );
            assert_eq!(planks(player), 8);
        })
        .await
    }

    #[tokio::test]
    async fn a_take_of_the_next_result_after_a_craft_uses_the_ingredients() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::{
            CraftRecipe, Take,
        };
        with_bedrock_player(|client, player| {
            fill_grid(player, 2);
            request(
                client,
                player,
                vec![
                    CraftRecipe {
                        recipe_id: VarUInt(1),
                        repetitions: 1,
                    },
                    Take {
                        count: 4,
                        source: at(ContainerName::CraftingOutputPreview, 0),
                        destination: at(ContainerName::HotBar, 0),
                    },
                    Take {
                        count: 4,
                        source: at(ContainerName::CreatedOutput, 0),
                        destination: at(ContainerName::HotBar, 1),
                    },
                ],
            );
            assert_eq!(planks(player), 8);
        })
        .await
    }

    /// The craft of an honest client: one log for four planks, and the rest of an output that the
    /// client does not take goes to the player.
    #[tokio::test]
    async fn a_craft_gives_its_whole_output_once() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::{
            Consume, CraftRecipe, Take,
        };
        with_bedrock_player(|client, player| {
            for taken in [4, 1] {
                fill_grid(player, 2);
                request(
                    client,
                    player,
                    vec![
                        CraftRecipe {
                            recipe_id: VarUInt(1),
                            repetitions: 1,
                        },
                        Consume {
                            count: 1,
                            source: at(ContainerName::CraftingInput, 28),
                        },
                        Take {
                            count: taken,
                            source: at(ContainerName::CreatedOutput, 50),
                            destination: at(ContainerName::HotBar, 0),
                        },
                    ],
                );
                assert_eq!(owned(player, &Item::OAK_PLANKS), 4, "{taken} taken");
                assert_eq!(planks(player), 8, "{taken} taken");
            }
        })
        .await
    }

    /// A chest has no result, and its first slot is no output of a recipe.
    #[tokio::test]
    async fn a_craft_with_a_chest_open_makes_no_copy_of_its_first_slot() -> TestResult {
        use pumpkin_inventory::generic_container_screen_handler::create_generic_9x3;
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::{
            CraftRecipe, Take,
        };
        with_bedrock_player(|client, player| {
            let chest = Arc::new(SimpleInventory::new(27));
            chest.set_stack(0, ItemStack::new(8, &Item::DIAMOND));
            let menu = create_generic_9x3(1, &player.inventory, chest.clone(), player.as_ref());
            *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
            request(
                client,
                player,
                vec![
                    CraftRecipe {
                        recipe_id: VarUInt(1),
                        repetitions: 4,
                    },
                    Take {
                        count: 32,
                        source: at(ContainerName::CreatedOutput, 50),
                        destination: at(ContainerName::HotBar, 0),
                    },
                ],
            );
            assert_eq!(chest.get_stack(0).item_count, 8);
            assert_eq!(owned(player, &Item::DIAMOND), 0);
        })
        .await
    }

    /// The consume actions of the client name the inputs that the take of the result uses up.
    #[tokio::test]
    async fn a_loom_uses_each_input_once() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::{
            Consume, Loom, Take,
        };
        with_bedrock_player(|client, player| {
            let menu = LoomScreenHandler::new(1, &player.inventory);
            let inputs = menu.input_inventory.clone();
            inputs.set_stack(0, ItemStack::new(2, &Item::WHITE_BANNER));
            inputs.set_stack(1, ItemStack::new(2, &Item::RED_DYE));
            *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
            let consume = |container_name| Consume {
                count: 1,
                source: at(container_name, 0),
            };
            request(
                client,
                player,
                vec![
                    Loom {
                        pattern_id: "stripe_bottom".to_owned(),
                        repetitions: 1,
                    },
                    consume(ContainerName::LoomInput),
                    consume(ContainerName::LoomDye),
                    Take {
                        count: 1,
                        source: at(ContainerName::CreatedOutput, 50),
                        destination: at(ContainerName::HotBar, 0),
                    },
                ],
            );
            assert_eq!(owned(player, &Item::WHITE_BANNER), 1);
            let left = [0, 1].map(|slot| inputs.get_stack(slot).item_count);
            assert_eq!(left, [1, 1]);
        })
        .await
    }

    /// The request chooses the pattern, swaps the banner for a plain one and takes the result.
    #[tokio::test]
    async fn a_loom_makes_no_copy_of_a_banner_that_left_it() -> TestResult {
        use pumpkin_data::data_component_impl::MapIdImpl;
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::{
            Loom, Swap, Take,
        };
        with_bedrock_player(|client, player| {
            let menu = LoomScreenHandler::new(1, &player.inventory);
            let inputs = menu.input_inventory.clone();
            // Any component marks the banner that the result copies.
            let mut marked = ItemStack::new(1, &Item::WHITE_BANNER);
            marked.set_data_component(MapIdImpl { id: 7 });
            inputs.set_stack(0, marked);
            inputs.set_stack(1, ItemStack::new(1, &Item::RED_DYE));
            player
                .inventory
                .set_stack(1, ItemStack::new(1, &Item::WHITE_BANNER));
            *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
            request(
                client,
                player,
                vec![
                    Loom {
                        pattern_id: "stripe_bottom".to_owned(),
                        repetitions: 1,
                    },
                    Swap {
                        slot1: at(ContainerName::LoomInput, 0),
                        slot2: at(ContainerName::HotBar, 1),
                    },
                    Take {
                        count: 1,
                        source: at(ContainerName::CreatedOutput, 50),
                        destination: at(ContainerName::HotBar, 0),
                    },
                ],
            );
            let marked = (0..PlayerInventory::MAIN_SIZE)
                .map(|slot| player.inventory.get_stack(slot))
                .chain([inputs.get_stack(0)])
                .filter(|stack| stack.get_data_component::<MapIdImpl>().is_some())
                .count();
            assert_eq!(marked, 1);
        })
        .await
    }

    #[tokio::test]
    async fn beacon_payment_slot_rejects_stacked_transfers() -> TestResult {
        use pumpkin_inventory::beacon_screen_handler::{BeaconAccess, create_beacon_handler};
        use pumpkin_inventory::{
            screen_handler::InventoryPlayer, window_property::PropertyDelegate,
        };
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Place;

        struct Beacon;
        impl PropertyDelegate for Beacon {
            fn get_property(&self, _index: i32) -> i32 {
                0
            }
            fn set_property(&self, _index: i32, _value: i32) {}
            fn get_properties_size(&self) -> i32 {
                3
            }
        }
        impl BeaconAccess for Beacon {
            fn still_valid(&self, _player: &dyn InventoryPlayer) -> bool {
                true
            }
            fn select_effects(
                &self,
                _player: &dyn InventoryPlayer,
                _primary: Option<i32>,
                _secondary: Option<i32>,
            ) -> bool {
                false
            }
        }

        with_bedrock_player(|client, player| {
            let menu = create_beacon_handler(1, &player.inventory, Arc::new(Beacon));
            let payment = menu.get_behaviour().slots[0].clone();
            *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
            player
                .inventory
                .set_stack(0, ItemStack::new(2, &Item::EMERALD));
            for (count, paid) in [(2, 0), (1, 1)] {
                request(
                    client,
                    player,
                    vec![Place {
                        count,
                        source: at(ContainerName::HotBar, 0),
                        destination: at(ContainerName::BeaconPayment, 0),
                    }],
                );
                assert_eq!(payment.get_stack().item_count, paid);
                assert_eq!(owned(player, &Item::EMERALD), 2 - u32::from(paid));
            }
        })
        .await
    }

    /// The whole request is refused before its first action.
    #[tokio::test]
    async fn a_request_with_an_unknown_place_changes_nothing() -> TestResult {
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Place;
        with_bedrock_player(|client, player| {
            for (name, slot) in [
                (ContainerName::AnvilInput, 0),
                (ContainerName::RecipeBook, 0),
                (ContainerName::LevelEntity, 3),
                (ContainerName::HotBar, 200),
                (ContainerName::Inventory, 36),
            ] {
                player
                    .inventory
                    .set_stack(0, ItemStack::new(8, &Item::DIAMOND));
                let place = |source, destination| Place {
                    count: 8,
                    source,
                    destination,
                };
                let hotbar = |slot| at(ContainerName::HotBar, slot);
                request(
                    client,
                    player,
                    vec![
                        place(hotbar(0), hotbar(1)),
                        place(hotbar(1), at(name, slot)),
                    ],
                );
                let left = player.inventory.get_stack(0).item_count;
                assert_eq!(left, 8, "{name:?} {slot}");
            }
        })
        .await
    }

    #[tokio::test]
    async fn a_locked_plugin_screen_keeps_its_items() -> TestResult {
        use crate::plugin::api::gui::{PluginInventory, PluginScreenHandler};
        use pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction::Take;
        with_bedrock_player(|client, player| {
            let shop = Arc::new(PluginInventory::new(27));
            shop.set_stack(0, ItemStack::new(8, &Item::DIAMOND));
            let menu = PluginScreenHandler::new(
                1,
                WindowType::Generic9x3,
                &player.inventory,
                &shop,
                false,
                false,
            );
            *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
            request(
                client,
                player,
                vec![Take {
                    count: 8,
                    source: at(ContainerName::LevelEntity, 0),
                    destination: at(ContainerName::HotBar, 0),
                }],
            );
            assert_eq!(shop.get_stack(0).item_count, 8);
            assert_eq!(owned(player, &Item::DIAMOND), 0);
        })
        .await
    }

    /// A skull stacks, and one of them goes on the head.
    #[tokio::test]
    async fn a_use_of_a_stack_of_armor_puts_one_item_on() -> TestResult {
        use pumpkin_protocol::bedrock::{
            network_item::NetworkItemDescriptor,
            server::inventory_transaction::{HandSlot, UseItemTransactionData},
        };
        use pumpkin_util::math::vector3::Vector3;
        with_bedrock_player(|client, player| {
            player.set_client_loaded(true);
            for item in [
                &Item::ZOMBIE_HEAD,
                &Item::CARVED_PUMPKIN,
                &Item::IRON_HELMET,
            ] {
                let max = ItemStack::new(1, item).get_max_stack_size();
                player.inventory.set_stack(0, ItemStack::new(max, item));
                let position = Vector3::new(0.0, 0.0, 0.0);
                client.handle_inventory_action(
                    player,
                    SInventoryTransaction {
                        legacy_request_id: VarInt(0),
                        legacy_set_item_slots: Vec::new(),
                        has_value: true,
                        actions: Vec::new(),
                        transaction_type: VarUInt(2),
                        transaction_data: TransactionData::UseItem(UseItemTransactionData {
                            action_type: VarInt(1),
                            trigger_type: 1,
                            block_position: BlockPos::new(0, 0, 0),
                            block_face: 1,
                            hot_bar_slot: VarInt(0),
                            hand: HandSlot::Mainhand,
                            item_in_hand: NetworkItemDescriptor::from(&ItemStack::new(max, item)),
                            player_position: position,
                            click_position: position,
                            block_runtime_id: VarUInt(0),
                            client_prediction: 1,
                            client_cooldown_state: 0,
                        }),
                    },
                );
                let mut equipment = player.inventory.entity_equipment.lock().unwrap();
                let worn = equipment.get(&EquipmentSlot::HEAD);
                equipment.put(&EquipmentSlot::HEAD, ItemStack::EMPTY.clone());
                drop(equipment);
                let worn = if worn.item.id == item.id {
                    u32::from(worn.item_count)
                } else {
                    0
                };
                assert!(worn <= 1, "{} on the head", item.registry_key);
                assert_eq!(
                    owned(player, item) + worn,
                    u32::from(max),
                    "{}",
                    item.registry_key
                );
            }
        })
        .await
    }

    /// Clicks the top of `clicked` at (8, 63, 8). The player holds dirt, and the transaction of the
    /// client names a diamond block in the hand.
    fn click_with_a_named_block(
        client: &BedrockClient,
        player: &Arc<Player>,
        clicked: &pumpkin_data::Block,
    ) -> BlockPos {
        use pumpkin_protocol::bedrock::{
            network_item::NetworkItemDescriptor,
            server::inventory_transaction::{HandSlot, UseItemTransactionData},
        };
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

        let world = player.world();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_block_state(
            &pos.down(),
            clicked.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        player.set_client_loaded(true);
        player.get_entity().set_pos(Vector3::new(8.5, 64.0, 10.5));
        player
            .inventory
            .set_stack(0, ItemStack::new(1, &Item::DIRT));
        client.handle_inventory_action(
            player,
            SInventoryTransaction {
                legacy_request_id: VarInt(0),
                legacy_set_item_slots: Vec::new(),
                has_value: true,
                actions: Vec::new(),
                transaction_type: VarUInt(2),
                transaction_data: TransactionData::UseItem(UseItemTransactionData {
                    action_type: VarInt(0),
                    trigger_type: 1,
                    block_position: pos.down(),
                    block_face: 1,
                    hot_bar_slot: VarInt(0),
                    hand: HandSlot::Mainhand,
                    item_in_hand: NetworkItemDescriptor::from(&ItemStack::new(
                        1,
                        &Item::DIAMOND_BLOCK,
                    )),
                    player_position: Vector3::new(8.5, 65.6, 10.5),
                    click_position: Vector3::new(0.5, 1.0, 0.5),
                    block_runtime_id: VarUInt(0),
                    client_prediction: 1,
                    client_cooldown_state: 0,
                }),
            },
        );
        pos.down()
    }

    #[tokio::test]
    async fn a_transaction_puts_only_an_item_that_the_player_holds_in_a_pot() -> TestResult {
        use crate::block::entities::decorated_pot::DecoratedPotBlockEntity;
        use pumpkin_data::Block;
        with_bedrock_player(|client, player| {
            let clicked = click_with_a_named_block(client, player, &Block::DECORATED_POT);
            let entity = player.world().get_block_entity(&clicked).unwrap();
            let pot = Arc::downcast::<DecoratedPotBlockEntity>(entity)
                .ok()
                .unwrap();
            let content = pumpkin_inventory::Inventory::get_stack(pot.as_ref(), 0);
            assert_ne!(content.item, &Item::DIAMOND_BLOCK);
        })
        .await
    }
}
