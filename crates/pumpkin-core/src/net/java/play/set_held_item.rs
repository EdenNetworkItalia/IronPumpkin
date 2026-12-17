#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_set_held_item(&self, server: &Arc<Server>, player: &Player, held: &SSetHeldItem) {
        player.update_last_action_time();
        let slot = held.slot;
        if !(0..=8).contains(&slot) {
            self.try_kick(&TextComponent::text("Invalid held slot"));
            return;
        }
        let slot = slot as u8;
        let previous_slot = player.inventory.get_selected_slot();
        let Some(player_arc) = player.world().get_player_by_uuid(player.gameprofile.id) else {
            return;
        };
<<<<<<< HEAD
        // `NeoForge` fires `PlayerSwitchHotbarSlotEvent.Pre` only when the slot changes.
        if previous_slot != slot {
            let mut event = PlayerItemHeldEvent::new(player_arc, previous_slot, slot);
            event = server.plugin_manager.fire_blocking(server, event);
            if event.cancelled {
                player.try_send_client_packet(&CSetSelectedSlot::new(previous_slot as i8));
                return;
            }
        }

        let inv = player.inventory();
        inv.set_selected_slot(slot);
        crate::plugin::player_events::hotbar_post(player, previous_slot, slot);
=======
        if !player_arc.change_selected_slot(server, slot) {
            player.try_send_client_packet(&CSetSelectedSlot::new(previous_slot as i8));
        }
>>>>>>> upstream/master
    }
}
