use super::{
    Arc, Block, BlockActionResult, BlockDirection, BlockPos, Hand, ItemStack, JavaClient, Player,
    PlayerInteractEvent, Server, Vector3, World, interact_events,
};
use crate::plugin::api::events::block::{
    block_multi_place::BlockMultiPlaceEvent, block_place::BlockPlaceEvent,
};
use crate::world::BlockCapture;

impl JavaClient {
    /// Ends a right click on a block that a handler of `RightClickBlock` cancelled, as
    /// `handleUseItemOn` ends a use with the cancellation result: the client gets the block, its
    /// block entity and the block next to it back, and a successful result swings the arm.
    pub(super) fn cancel_right_click_block(
        player: &Player,
        hand: Hand,
        world: &Arc<World>,
        position: BlockPos,
        face: BlockDirection,
        event: &PlayerInteractEvent,
    ) {
        super::resend_use_item_on(player, world, position, face, hand);
        interact_events::swing_for(player, hand, event.cancellation_result);
    }
}

impl JavaClient {
    /// Uses `item` on `block` as `ItemStack.useOn` does in `NeoForge` through
    /// `CommonHooks.onPlaceItemIntoWorld`: when the use consumed the action and set blocks,
    /// `BlockPlaceEvent` (one block) or `BlockMultiPlaceEvent` (more) fires. While the use runs,
    /// `onPlace` and the neighbour updates of the blocks wait: they run after the event, and a
    /// cancel never runs them. A cancel restores the blocks in reverse order and the stack as it
    /// was before the use, re-sends the slot and fails the use.
    ///
    /// The buckets that `NeoForge` excludes (`BucketItem`) have no `use_on_block`: they place
    /// through `normal_use`, and the powder snow bucket, a `BlockItem` in vanilla, takes the
    /// capture there.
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
        let manager = &server.plugin_manager;
        if !(manager.has_handlers::<BlockPlaceEvent>()
            || manager.has_handlers::<BlockMultiPlaceEvent>())
        {
            return server.item_registry.use_on_block_with_hand(
                item, player, position, face, cursor_pos, block, server, hand,
            );
        }

        let capture = BlockCapture::start();
        let result = server.item_registry.use_on_block_with_hand(
            item, player, position, face, cursor_pos, block, server, hand,
        );
        let snapshots = capture.finish();
        if !result.consumes_action() || snapshots.is_empty() {
            return result;
        }

        let world = player.world();
        if crate::plugin::level_events::finish_item_use_capture(
            &world, player, face, &snapshots, false,
        ) {
            return result;
        }
        *item = before.clone();
        player.resync_hand_slot(hand);
        BlockActionResult::Fail
    }
}
