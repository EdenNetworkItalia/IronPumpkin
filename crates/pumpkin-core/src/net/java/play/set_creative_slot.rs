#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::dynamic_registries;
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

            let current = player_screen_handler
                .get_slot(packet.slot as usize)
                .get_stack();
            if current.is_displayed_as(&item_stack, player.negotiated_state().content_ids) {
                return Ok(());
            }
            if let Some(stack) = ItemStackSerializer::restore_from_client(
                &current,
                &item_stack,
                player.negotiated_state().content_ids,
            ) {
                item_stack = stack;
            }

            let is_armor_equipped = current.are_equal(&item_stack);
            if !is_armor_equipped {
                player.sync_screen_slot_equipment(packet.slot as usize, &item_stack);
            }

            player_screen_handler
                .get_slot(packet.slot as usize)
                .set_stack(item_stack.clone());
            player_screen_handler.set_received_stack(packet.slot as usize, item_stack);
            player_screen_handler.send_content_updates();
            drop(player_screen_handler);
        } else if is_negative && is_legal {
            if self.drop_spam_count.load(Ordering::Relaxed) < DROP_SPAM_THRESHOLD {
                self.drop_spam_count
                    .fetch_add(DROP_SPAM_INCREMENT_STEP, Ordering::Relaxed);
                player.throw_item(item_stack);
            } else {
                warn!(
                    "Player {} was dropping items too fast in creative mode, ignoring.",
                    player.gameprofile.name
                );
            }
        }
        Ok(())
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
