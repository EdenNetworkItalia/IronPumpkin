use bytes::Bytes;
use pumpkin_protocol::RawPacket;

use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_util::Hand;

use super::{Attributes, ItemStack, Player};

/// A task that a payload handler hands to the tick of the player.
pub type SyncedTask = Box<dyn FnOnce() + Send>;

/// The id of the marker packet that stands for one synced task in `Player::inbound_packets`.
/// The read loop of the connection disconnects a client that sends a negative packet id, so no
/// client can send it.
pub(super) const SYNCED_TASK_PACKET_ID: i32 = -1;

impl Player {
    /// Sends the stack of `hand` to the client again, as `CommonHooks.onPlaceItemIntoWorld` does
    /// for a cancelled placement: the client predicted that the stack shrinks.
    pub fn resync_hand_slot(&self, hand: Hand) {
        let inventory = self.inventory();
        let slot_index = match hand {
            Hand::Right => inventory.get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        self.sync_hand_slot(slot_index, inventory.get_stack_in_hand(hand));
    }

    /// Whether the cooldown group of `stack` is on cooldown (`ItemCooldowns.isOnCooldown`): the
    /// group of its `use_cooldown` component, else its item.
    pub fn is_item_on_cooldown(&self, stack: &ItemStack) -> bool {
        let group = stack
            .get_use_cooldown()
            .and_then(|cooldown| cooldown.cooldown_group.clone())
            .unwrap_or_else(|| stack.item.registry_key.to_string());
        self.is_on_cooldown(&group)
    }

    /// Vanilla `LivingEntity.releaseUsingItem`: the client released the item in use. The item
    /// reacts, such as a bow that shoots, unless a handler cancels `LivingEntityUseItemEventStop`,
    /// and the use stops.
    pub fn release_using_item(&self) {
        let item_in_use = self
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(stack) = item_in_use
            && let Some(server) = self.world().server.upgrade()
            && crate::plugin::living_events::use_item_stop(self, &stack)
        {
            server.item_registry.on_stopped_using(&stack, self);
        }
        self.living_entity.clear_active_hand();
    }

    /// Whether the player may fly: the ability, or the `neoforge:creative_flight` attribute.
    ///
    /// `NeoForge`: `IPlayerExtension#mayFly`.
    pub fn may_fly(&self) -> bool {
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allow_flying
            || self.has_creative_flight()
    }

    /// A client asks to start or stop flying. The player flies only if it [may fly](Self::may_fly).
    pub fn request_flying(&self, flying: bool) {
        let may_fly = self.may_fly();
        self.abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .flying = flying && may_fly;
    }

    /// `NeoForge` `ServerPlayer.doTick`: a player who may no longer fly stops flying.
    pub(super) fn stop_flying_unless_may_fly(&self) {
        let creative_flight = self.has_creative_flight();
        let stopped = {
            let mut abilities = self
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let stop = abilities.flying && !abilities.allow_flying && !creative_flight;
            if stop {
                abilities.flying = false;
            }
            stop
        };
        if stopped {
            self.send_abilities_update();
        }
    }

    pub(super) fn has_creative_flight(&self) -> bool {
        self.living_entity
            .get_attribute_value(&Attributes::NEOFORGE_CREATIVE_FLIGHT)
            > 0.0
    }

    /// Queues `task` in the inbound packets of the player, where the tick runs it in order with
    /// the packets that arrived before and after it, as `PacketProcessor.scheduleIfPossible`
    /// queues a `NeoForge` task in the packet queue of the connection.
    ///
    /// A task for a player who left is dropped, and so is its result: the work gives `None`.
    pub(crate) fn schedule_synced_task(&self, task: SyncedTask) {
        if self.client.closed() {
            return;
        }
        self.synced_tasks.push(task);
        self.inbound_packets.push(RawPacket {
            id: SYNCED_TASK_PACKET_ID,
            payload: Bytes::new(),
        });
    }

    /// Drops the synced tasks that the tick did not run, when the player leaves the server. Each
    /// pending work gives `None`, and a task that holds the player no longer keeps it alive.
    pub(super) fn drop_synced_tasks(&self) {
        while self.synced_tasks.pop().is_some() {}
    }

    /// Runs the oldest synced task, which its marker packet reached.
    pub(super) fn run_synced_task(&self) {
        if let Some(task) = self.synced_tasks.pop() {
            task();
        }
    }

    /// What the client negotiated in the configuration phase: the `NeoForge` connection type,
    /// channels and content ids. The default for any other Java client and every Bedrock client.
    #[must_use]
    pub fn negotiated_state(&self) -> &crate::net::java::neoforge::NegotiatedState {
        self.client.negotiated_state()
    }
}
