//! The `stillValid` rule of the screen of a block: `ServerPlayer.doTick` closes a menu that fails it.

use std::sync::{Arc, PoisonError, Weak};

use pumpkin_data::Block;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;

use crate::block::entities::BlockEntity;
use crate::entity::player::Player;

/// The `distanceBuffer` of `Container.stillValidBlockEntity` and of
/// `AbstractContainerMenu.stillValid(ContainerLevelAccess, Player, Block)`.
const BLOCK_SCREEN_RANGE_BUFFER: f64 = 4.0;

type Rule = Arc<dyn Fn(&Player) -> bool + Send + Sync>;

/// A factory whose screens carry a validity rule.
struct ValidatedFactory {
    inner: Box<dyn ScreenHandlerFactory>,
    rule: Rule,
}

impl ScreenHandlerFactory for ValidatedFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let handler = self
            .inner
            .create_screen_handler(sync_id, player_inventory, player)?;
        let rule = self.rule.clone();
        handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_behaviour_mut()
            .validity_check = Some(Box::new(move |player| {
            player
                .as_any()
                .downcast_ref::<Player>()
                .is_some_and(|player| rule(player))
        }));
        Some(handler)
    }

    fn on_opened(&self) {
        self.inner.on_opened();
    }

    fn get_display_name(&self) -> TextComponent {
        self.inner.get_display_name()
    }
}

/// Vanilla `Container.stillValidBlockEntity`: the block entity at the position is still this one,
/// and the player is within the block interaction range plus 4 blocks.
pub fn block_entity_still_valid(player: &Player, entity: &Arc<dyn BlockEntity>) -> bool {
    let position = entity.get_position();
    player
        .world()
        .get_block_entity(&position)
        .is_some_and(|current| Arc::ptr_eq(&current, entity))
        && player.can_interact_with_block_at(&position, BLOCK_SCREEN_RANGE_BUFFER)
}

/// The screen of a block container: `BaseContainerBlockEntity.stillValid` of every block entity
/// that holds the container (both halves of a double chest, as `CompoundContainer.stillValid`).
pub fn with_block_entities(
    factory: Box<dyn ScreenHandlerFactory>,
    entities: &[Arc<dyn BlockEntity>],
) -> Box<dyn ScreenHandlerFactory> {
    let entities: Vec<Weak<dyn BlockEntity>> = entities.iter().map(Arc::downgrade).collect();
    with_rule(factory, move |player| {
        entities.iter().all(|entity| {
            entity
                .upgrade()
                .is_some_and(|entity| block_entity_still_valid(player, &entity))
        })
    })
}

/// A block entity screen with an extra condition, such as the book of a lectern.
pub fn with_block_entity_and(
    factory: Box<dyn ScreenHandlerFactory>,
    entity: &Arc<dyn BlockEntity>,
    condition: impl Fn() -> bool + Send + Sync + 'static,
) -> Box<dyn ScreenHandlerFactory> {
    let entity = Arc::downgrade(entity);
    with_rule(factory, move |player| {
        condition()
            && entity
                .upgrade()
                .is_some_and(|entity| block_entity_still_valid(player, &entity))
    })
}

/// Vanilla `AbstractContainerMenu.stillValid(ContainerLevelAccess, Player, Block)`: the block at
/// the position is still a valid one, and the player is within the block interaction range plus
/// 4 blocks.
pub fn with_block(
    factory: Box<dyn ScreenHandlerFactory>,
    position: BlockPos,
    is_valid: impl Fn(&Block) -> bool + Send + Sync + 'static,
) -> Box<dyn ScreenHandlerFactory> {
    with_rule(factory, move |player| {
        is_valid(player.world().get_block(&position))
            && player.can_interact_with_block_at(&position, BLOCK_SCREEN_RANGE_BUFFER)
    })
}

fn with_rule(
    factory: Box<dyn ScreenHandlerFactory>,
    rule: impl Fn(&Player) -> bool + Send + Sync + 'static,
) -> Box<dyn ScreenHandlerFactory> {
    Box::new(ValidatedFactory {
        inner: factory,
        rule: Arc::new(rule),
    })
}
