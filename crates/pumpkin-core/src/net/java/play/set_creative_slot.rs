use super::hidden_stacks::Place;
#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::dynamic_registries;
use pumpkin_inventory::player::player_screen_handler::PlayerScreenHandler;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;

/// Vanilla `new TickThrottler(20, 1480)` for creative drops.
const DROP_SPAM_INCREMENT_STEP: i32 = 20;
const DROP_SPAM_THRESHOLD: i32 = 1480;

impl JavaClient {
    pub fn handle_set_creative_slot(
        &self,
        player: &Arc<Player>,
        packet: SSetCreativeSlot,
    ) -> Result<(), InventoryError> {
        if player.gamemode.load() != GameMode::Creative {
            return Err(InventoryError::PermissionError);
        }
        let is_negative = packet.slot < 0;
        let valid_slot = packet.slot >= 1 && packet.slot as usize <= 45;
        let mut item_stack = packet
            .clicked_item
            .to_stack_for_version(&pumpkin_data::packet::CURRENT_MC_VERSION);
        let components_valid =
            accept_custom_components(&mut item_stack, player.negotiated_state().content_ids);
        let mut creative_event =
            crate::plugin::api::events::inventory::inventory_creative::InventoryCreativeEvent::new(
                player.clone(),
                packet.slot,
                item_stack.item.registry_key.to_string(),
                item_stack.item_count,
            );
        if let Some(server) = player.world().server.upgrade() {
            creative_event = server.plugin_manager.fire_blocking(&server, creative_event);
        }
        if creative_event.cancelled {
            return Ok(());
        }

        let is_legal = components_valid
            && (item_stack.is_empty() || item_stack.item_count <= item_stack.get_max_stack_size());

        if valid_slot && is_legal {
            // The equip sound waits for the screen handler lock.
            let _deferral = crate::plugin::player_events::Deferral::start();
            let mut player_screen_handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);

            let slot_index = packet.slot as usize;
            let current = player_screen_handler.get_slot(slot_index).get_stack();
            let ids = player.negotiated_state().content_ids;
            if current.is_displayed_as(&item_stack, ids) {
                return Ok(());
            }
            item_stack = self.with_hidden_data(
                &mut player_screen_handler,
                slot_index,
                &current,
                item_stack,
                ids,
            );

            let is_armor_equipped = current.are_equal(&item_stack);
            if !is_armor_equipped {
                player.sync_screen_slot_equipment(slot_index, &item_stack);
            }

            player_screen_handler
                .get_slot(slot_index)
                .set_stack(item_stack.clone());
            player_screen_handler.set_received_stack(slot_index, item_stack);
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        } else if is_negative && is_legal {
            if self.drop_spam_count.load(Ordering::Relaxed) < DROP_SPAM_THRESHOLD {
                self.drop_spam_count
                    .fetch_add(DROP_SPAM_INCREMENT_STEP, Ordering::Relaxed);
                let hidden_stacks = || {
                    self.hidden_stacks
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                };
                let hidden = hidden_stacks().take(&item_stack);
                if let Some(stack) = hidden {
                    player.throw_item(stack);
                } else {
                    let entity = player.spawn_dropped_item(item_stack.clone(), true);
                    hidden_stacks().arrive(item_stack, Place::Drop(Arc::downgrade(&entity)));
                }
            } else {
                warn!(
                    "Player {} was dropping items too fast in creative mode, ignoring.",
                    player.gameprofile.name
                );
            }
        }
        Ok(())
    }

    /// The stack for the slot `slot_index` with `current`, into which a creative client puts
    /// `incoming`: with the data that the client does not see, when it moves such a stack. The
    /// hidden data that leaves the slot goes to [`Self::hidden_stacks`].
    fn with_hidden_data(
        &self,
        screen_handler: &mut PlayerScreenHandler,
        slot_index: usize,
        current: &ItemStack,
        incoming: ItemStack,
        ids: ContentIds,
    ) -> ItemStack {
        let mut hidden_stacks = self
            .hidden_stacks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hidden =
            ItemStackSerializer::shown_to(current, ids).filter(|shown| !shown.are_equal(current));
        let restored = hidden
            .as_ref()
            .and_then(|_| ItemStackSerializer::restore_from_client(current, &incoming, ids));
        // The items of `current` that leave the slot.
        let left = current.item_count - restored.as_ref().map_or(0, |stack| stack.item_count);
        let is_new = restored.is_none() && !current.are_equal(&incoming);
        let known = restored.or_else(|| is_new.then(|| hidden_stacks.take(&incoming)).flatten());

        if let Some(shown) = hidden.filter(|_| left > 0) {
            hidden_stacks.remove(
                shown.copy_with_count(left),
                current.copy_with_count(left),
                |place, old, new| match place {
                    Place::Slot(index) => {
                        let slot = screen_handler.get_slot(*index);
                        let is_there = *index != slot_index && slot.get_stack().are_equal(old);
                        if is_there {
                            slot.set_stack(new.clone());
                            screen_handler.set_received_stack(*index, new.clone());
                        }
                        is_there
                    }
                    Place::Drop(entity) => entity
                        .upgrade()
                        .is_some_and(|entity| entity.exchange_stack(old, new)),
                },
            );
        }
        if let Some(stack) = known {
            return stack;
        }
        if is_new {
            hidden_stacks.arrive(incoming.clone(), Place::Slot(slot_index));
        }
        incoming
    }
}

/// Removes the mod components of a stack from a client that does not know their types, and checks
/// those of a client that does through the codecs of their types. A value that does not decode
/// makes the stack illegal, so the server keeps its own: a `NeoForge` client would fail to decode
/// it when the server sends the stack back.
fn accept_custom_components(stack: &mut ItemStack, ids: ContentIds) -> bool {
    match ids {
        ContentIds::Display => {
            stack.custom_components.clear();
            true
        }
        ContentIds::Real => stack.custom_components.iter().all(|(id, value)| {
            dynamic_registries::data_component_type(*id)
                .is_some_and(|entry| (entry.validate)(value))
        }),
    }
}
