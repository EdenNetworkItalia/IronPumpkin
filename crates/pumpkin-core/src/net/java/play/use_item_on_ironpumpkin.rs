use super::{
    Arc, Block, BlockActionResult, BlockDirection, BlockPos, CBlockUpdate, Hand, ItemStack,
    JavaClient, Player, PlayerInteractEvent, Server, VarInt, Vector3, World, interact_events,
};
use crate::item::items::bucket::{EmptyBucketItem, FilledBucketItem};
use crate::plugin::api::events::block::{
    block_multi_place::BlockMultiPlaceEvent, block_place::BlockPlaceEvent,
};
use crate::world::BlockCapture;
use pumpkin_world::world::BlockFlags;

impl JavaClient {
    /// Ends a right click on a block that a handler of `RightClickBlock` cancelled, as
    /// `handleUseItemOn` ends a use with the cancellation result: the client gets the block back,
    /// and a successful result swings the arm.
    pub(super) fn cancel_right_click_block(
        player: &Player,
        hand: Hand,
        world: &World,
        position: BlockPos,
        event: &PlayerInteractEvent,
    ) {
        let state_id = world.get_block_state_id(&position);
        player.try_send_client_packet(&CBlockUpdate::new(
            position,
            VarInt(i32::from(state_id.as_u16())),
        ));
        interact_events::swing_for(player, hand, event.cancellation_result);
    }
}

impl JavaClient {
    /// Uses `item` on `block` as `ItemStack.useOn` does in `NeoForge` through
    /// `CommonHooks.onPlaceItemIntoWorld`, for any item but a bucket: when the use consumed the
    /// action and set blocks, `BlockPlaceEvent` (one block) or `BlockMultiPlaceEvent` (more)
    /// fires. A cancel restores the blocks in reverse order and the stack as it was before the
    /// use, re-sends the slot and fails the use.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn use_on_block_with_place_events(
        server: &Arc<Server>,
        player: &Arc<Player>,
        hand: Hand,
        before: &ItemStack,
        item: &mut ItemStack,
        position: BlockPos,
        face: BlockDirection,
        cursor_pos: Vector3<f32>,
        block: &Block,
    ) -> BlockActionResult {
        let is_bucket = server
            .item_registry
            .get_pumpkin_item(item.item.id)
            .is_some_and(|behaviour| {
                let behaviour = behaviour.as_any();
                behaviour.is::<EmptyBucketItem>() || behaviour.is::<FilledBucketItem>()
            });
        let manager = &server.plugin_manager;
        if is_bucket
            || !(manager.has_handlers::<BlockPlaceEvent>()
                || manager.has_handlers::<BlockMultiPlaceEvent>())
        {
            return server
                .item_registry
                .use_on_block(item, player, position, face, cursor_pos, block, server);
        }

        let capture = BlockCapture::start();
        let result = server
            .item_registry
            .use_on_block(item, player, position, face, cursor_pos, block, server);
        let snapshots = capture.finish();
        if !result.consumes_action() || snapshots.is_empty() {
            return result;
        }

        let world = player.world();
        if crate::plugin::level_events::item_use_place(&world, player, face, &snapshots) {
            return result;
        }
        for snapshot in snapshots.iter().rev() {
            world.set_block_state(
                &snapshot.pos,
                snapshot.state,
                snapshot.flags | BlockFlags::NOTIFY_LISTENERS,
            );
        }
        *item = before.clone();
        player.resync_hand_slot(hand);
        BlockActionResult::Fail
    }
}
