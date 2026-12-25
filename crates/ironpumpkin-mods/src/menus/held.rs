//! The player of a menu action. What the click code gives away waits until the action commits: a
//! refused action puts the items back into their slots, so a drop that already lies in the world
//! would be a second copy.

use std::{any::Any, sync::Arc};

use pumpkin_core::entity::player::Player;
use pumpkin_data::{
    data_component_impl::EquipmentSlot, dynamic::ContentIds, item_stack::ItemStack,
    screen::WindowType, sound::Sound, statistic::StatisticCategory, world::WorldEvent,
};
use pumpkin_inventory::{
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, offer_or_drop_stack},
};
use pumpkin_protocol::java::client::play::{
    CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
    CSetPlayerInventory, CSetSelectedSlot,
};

use super::scope;

pub(super) struct HeldPlayer(pub(super) Arc<Player>);

impl HeldPlayer {
    fn player(&self) -> &dyn InventoryPlayer {
        self.0.as_ref()
    }

    fn hold(&self, effect: impl FnOnce(&dyn InventoryPlayer) + 'static) {
        let player = self.0.clone();
        scope::hold(move || effect(player.as_ref()));
    }
}

impl InventoryPlayer for HeldPlayer {
    fn drop_item(&self, item: ItemStack, retain_ownership: bool) {
        self.hold(move |player| player.drop_item(item, retain_ownership));
    }

    fn hold_item(&self, stack: ItemStack) -> Option<ItemStack> {
        self.hold(move |player| offer_or_drop_stack(player, stack));
        None
    }

    fn add_experience_levels(&self, levels: i32) {
        self.hold(move |player| player.add_experience_levels(levels));
    }

    fn award_experience(&self, amount: i32) {
        self.hold(move |player| player.award_experience(amount));
    }

    fn increment_stat(&self, category: StatisticCategory, stat_id: i32, amount: i32) {
        self.hold(move |player| player.increment_stat(category, stat_id, amount));
    }

    fn as_any(&self) -> &dyn Any {
        self.player().as_any()
    }

    fn entity_id(&self) -> Option<i32> {
        self.player().entity_id()
    }

    fn get_inventory(&self) -> Arc<PlayerInventory> {
        self.player().get_inventory()
    }

    fn has_infinite_materials(&self) -> bool {
        self.player().has_infinite_materials()
    }

    fn is_creative(&self) -> bool {
        self.player().is_creative()
    }

    fn is_spectator(&self) -> bool {
        self.player().is_spectator()
    }

    fn is_leaving(&self) -> bool {
        self.player().is_leaving()
    }

    fn content_ids(&self) -> ContentIds {
        self.player().content_ids()
    }

    fn experience_level(&self) -> i32 {
        self.player().experience_level()
    }

    fn enchantment_seed(&self) -> i32 {
        self.player().enchantment_seed()
    }

    fn set_enchantment_seed(&self, seed: i32) {
        self.player().set_enchantment_seed(seed);
    }

    fn enqueue_inventory_packet(
        &self,
        packet: &CSetContainerContent,
        window_type: Option<WindowType>,
    ) {
        self.player().enqueue_inventory_packet(packet, window_type);
    }

    fn enqueue_slot_packet(
        &self,
        packet: &CSetContainerSlot,
        window_type: Option<WindowType>,
        total_slots: usize,
    ) {
        self.player()
            .enqueue_slot_packet(packet, window_type, total_slots);
    }

    fn enqueue_cursor_packet(&self, packet: &CSetCursorItem) {
        self.player().enqueue_cursor_packet(packet);
    }

    fn enqueue_property_packet(
        &self,
        packet: &CSetContainerProperty,
        window_type: Option<WindowType>,
    ) {
        self.player().enqueue_property_packet(packet, window_type);
    }

    fn enqueue_slot_set_packet(&self, packet: &CSetPlayerInventory) {
        self.player().enqueue_slot_set_packet(packet);
    }

    fn enqueue_set_held_item_packet(&self, packet: &CSetSelectedSlot) {
        self.player().enqueue_set_held_item_packet(packet);
    }

    fn enqueue_equipment_change(&self, slot: &EquipmentSlot, stack: &ItemStack) {
        self.player().enqueue_equipment_change(slot, stack);
    }

    fn play_block_sound(&self, sound: Sound, pitch: f32) {
        self.player().play_block_sound(sound, pitch);
    }

    fn close_screen_handler(&self) {
        self.player().close_screen_handler();
    }

    fn use_anvil(&self) {
        self.player().use_anvil();
    }

    fn listens_to_anvil_craft(&self) -> bool {
        self.player().listens_to_anvil_craft()
    }

    fn prevents_armor_change(&self, stack: &ItemStack) -> bool {
        self.player().prevents_armor_change(stack)
    }

    fn use_grindstone(&self, xp_amount: i32) {
        self.player().use_grindstone(xp_amount);
    }

    fn listens_to_grindstone_take(&self) -> bool {
        self.player().listens_to_grindstone_take()
    }

    fn on_enchanted_item(&self, levels: i32) {
        self.player().on_enchanted_item(levels);
    }

    fn on_recipe_crafted(&self, item: &ItemStack) {
        self.player().on_recipe_crafted(item);
    }

    fn on_brewed_potion(&self, stack: &ItemStack) {
        self.player().on_brewed_potion(stack);
    }

    fn game_time(&self) -> i64 {
        self.player().game_time()
    }

    fn sync_container_world_event(&self, event: WorldEvent) {
        self.player().sync_container_world_event(event);
    }

    fn on_crafted_post_process(&self, stack: &mut ItemStack) {
        self.player().on_crafted_post_process(stack);
    }

    fn map_state(&self, map_id: i32) -> Option<(bool, i8)> {
        self.player().map_state(map_id)
    }
}
