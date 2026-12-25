use super::hidden_stacks::Place;
#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::dynamic_registries;
use pumpkin_inventory::player::player_screen_handler::PlayerScreenHandler;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use std::time::Instant;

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
            creative_event = server
                .plugin_manager
                .fire_action(&server, player, creative_event);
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

            if player.is_leaving() {
                return Ok(());
            }
            let slot_index = packet.slot as usize;
            let Some((current, stack)) = self.put_creative_stack(
                &mut player_screen_handler,
                slot_index,
                &item_stack,
                player.negotiated_state().content_ids,
            ) else {
                return Ok(());
            };
            if !current.are_equal(&stack) {
                player.sync_screen_slot_equipment(slot_index, &stack);
            }
            player_screen_handler.set_received_stack(slot_index, stack);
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
                } else if let Some(entity) = player.spawn_dropped_item(item_stack.clone(), true) {
                    let place = Place::Drop(Arc::downgrade(&entity));
                    hidden_stacks().arrive(item_stack, place, Instant::now());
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

    /// Puts `incoming`, which a creative client sends for the slot `slot_index`, into that slot,
    /// with the data that the client does not see when it moves such a stack. The hidden data that
    /// leaves the slot goes to [`Self::hidden_stacks`]. Returns the stacks of the slot before and
    /// after, and `None` when the client sent back what it sees.
    fn put_creative_stack(
        &self,
        screen_handler: &mut PlayerScreenHandler,
        slot_index: usize,
        incoming: &ItemStack,
        ids: ContentIds,
    ) -> Option<(ItemStack, ItemStack)> {
        let mut hidden_stacks = self
            .hidden_stacks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = screen_handler.get_slot(slot_index);
        loop {
            let current = slot.get_stack();
            if current.is_displayed_as(incoming, ids) {
                return None;
            }
            let hidden = ItemStackSerializer::shown_to(&current, ids)
                .filter(|shown| !shown.are_equal(&current));
            let restored = hidden
                .as_ref()
                .and_then(|_| ItemStackSerializer::restore_from_client(&current, incoming, ids));
            // The items of `current` that leave the slot.
            let left = current.item_count - restored.as_ref().map_or(0, |stack| stack.item_count);
            let is_new = restored.is_none() && !current.are_equal(incoming);
            let taken = is_new.then(|| hidden_stacks.take(incoming)).flatten();
            let is_unknown_arrival = is_new && taken.is_none();
            let stack = restored
                .or_else(|| taken.clone())
                .unwrap_or_else(|| incoming.clone());

            // Another thread can take the stack out of the slot, as the drop of a death does. Then
            // `current` is not here any more and must not go into the memory. The id and the count
            // tell it: a value from a client can be a NaN, which equals nothing.
            let is_current = |stack: &ItemStack| {
                stack.uid == current.uid && stack.item_count == current.item_count
            };
            if !slot.exchange_stack(&is_current, &stack) {
                if let Some(taken) = taken {
                    hidden_stacks.put_back(incoming.clone(), taken);
                }
                continue;
            }

            let now = Instant::now();
            if let Some(shown) = hidden.filter(|_| left > 0) {
                hidden_stacks.remove(
                    shown.copy_with_count(left),
                    current.copy_with_count(left),
                    now,
                    |place, old, new| match place {
                        Place::Slot(index) => {
                            let is_there = *index != slot_index
                                && screen_handler
                                    .get_slot(*index)
                                    .exchange_stack(&|stack| stack.are_equal(old), new);
                            if is_there {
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
            if is_unknown_arrival {
                hidden_stacks.arrive(incoming.clone(), Place::Slot(slot_index), now);
            }
            return Some((current, stack));
        }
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
