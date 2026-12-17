use std::sync::Arc;

use crate::block::entities::jukebox::JukeboxBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, EmitsRedstonePowerArgs, GetComparatorOutputArgs, GetRedstonePowerArgs,
    GetStateForNeighborUpdateArgs, NormalUseArgs, OnNeighborUpdateArgs, OnPlaceArgs,
    OnStateReplacedArgs, PlacedArgs, PlayerPlacedArgs, UseWithItemArgs,
};
use crate::world::World;
use pumpkin_data::data_component_impl::JukeboxPlayableImpl;
<<<<<<< HEAD
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::jukebox_song::JukeboxSong;
use pumpkin_data::{Block, BlockStateId, block_properties::JukeboxLikeProperties};
use pumpkin_inventory::Inventory;
=======
use pumpkin_data::{BlockStateId, block_properties::JukeboxLikeProperties};
>>>>>>> upstream/master
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

#[pumpkin_block("minecraft:jukebox")]
pub struct JukeboxBlock;

impl JukeboxBlock {
    fn jukebox_entity<R>(
        world: &World,
        position: &BlockPos,
        f: impl FnOnce(&JukeboxBlockEntity) -> R,
    ) -> Option<R> {
        let block_entity = world.get_block_entity(position)?;
        let jukebox = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()?;
        Some(f(jukebox))
    }

<<<<<<< HEAD
    fn set_record_state(has_record: bool, block: &Block, position: &BlockPos, world: &Arc<World>) {
        let new_state = JukeboxLikeProperties { has_record };
        world.set_block_state(
            position,
            new_state.to_state_id(block),
            BlockFlags::NOTIFY_ALL,
        );
    }

    /// Drops the record from the jukebox - matches vanilla's `JukeboxBlockEntity.dropRecord()`
    /// Spawns item at (pos + 0.5, pos + 1.01, pos + 0.5) with horizontal random offset
    fn drop_record(position: &BlockPos, world: &Arc<World>) {
        if let Some(block_entity) = world.get_block_entity(position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
        {
            let record = jukebox_entity.clear_record();
            if !record.is_empty() {
                // Vanilla: Vec3d.add(pos, 0.5, 1.01, 0.5).addHorizontalRandom(random, 0.7F)
                // addHorizontalRandom adds random in range [-0.35, 0.35] to x and z
                let spawn_pos = Vector3::new(
                    f64::from(position.0.x) + 0.5 + rng().random_range(-0.35..0.35),
                    f64::from(position.0.y) + 1.01,
                    f64::from(position.0.z) + 0.5 + rng().random_range(-0.35..0.35),
                );

                let entity = Entity::new(world.clone(), spawn_pos, &EntityType::ITEM);
                // Vanilla: setToDefaultPickupDelay() = 10 ticks
                let item_entity = Arc::new(ItemEntity::new(entity, record));
                world.spawn_entity(item_entity);
                // Vanilla `popOutTheItem` ends with `onSongChanged`.
                world.update_neighbors(position, None);
            }
        }
=======
    fn with_updated_playlist_mode(
        state_id: BlockStateId,
        world: &World,
        position: &BlockPos,
    ) -> BlockStateId {
        let mut props = JukeboxLikeProperties::from_state_id(state_id);
        let should_be_in_playlist_mode = JukeboxBlockEntity::is_in_playlist_mode(world, position);
        if props.playlist_mode == should_be_in_playlist_mode {
            return state_id;
        }
        props.playlist_mode = should_be_in_playlist_mode;
        props.to_state_id(&pumpkin_data::Block::JUKEBOX)
>>>>>>> upstream/master
    }
}

impl BlockBehaviour for JukeboxBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = JukeboxLikeProperties::default(args.block);
        props.playlist_mode = JukeboxBlockEntity::is_in_playlist_mode(args.world, args.position);
        props.to_state_id(args.block)
    }

    /// Called when the jukebox is placed - creates the block entity
    fn placed(&self, args: PlacedArgs<'_>) {
        let block_entity = JukeboxBlockEntity::new_in(args.world, *args.position);
        args.world.add_block_entity(Arc::new(block_entity));
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        if Self::jukebox_entity(args.world, args.position, |jukebox| {
            !jukebox.get_the_item().is_empty()
        })
        .unwrap_or(false)
        {
            let mut props = JukeboxLikeProperties::from_state_id(args.state_id);
            props.has_record = true;
            args.world.set_block_state(
                args.position,
                props.to_state_id(args.block),
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let updated =
            Self::with_updated_playlist_mode(state_id, args.world.as_ref(), args.position);
        if updated != state_id {
            args.world
                .set_block_state(args.position, updated, BlockFlags::NOTIFY_LISTENERS);
        }
    }

<<<<<<< HEAD
        // Vanilla: if (state.get(HAS_RECORD) && world.getBlockEntity(pos) instanceof JukeboxBlockEntity lv)
        if Self::has_record_state(args.block, state_id) {
            // The block entity clears `has_record` and stops the song, as `popOutTheItem`.
            Self::drop_record(args.position, args.world);
=======
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        Self::with_updated_playlist_mode(args.state_id, args.world, args.position)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        if JukeboxLikeProperties::from_state_id(state_id).has_record
            && Self::jukebox_entity(args.world, args.position, |jukebox| {
                jukebox.pop_out_the_item(args.world);
            })
            .is_some()
        {
>>>>>>> upstream/master
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let world = args.world;
        let state_id = world.get_block_state_id(args.position);
        if JukeboxLikeProperties::from_state_id(state_id).has_record {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let item_stack = &mut *args.item_stack;
        if item_stack
            .get_data_component::<JukeboxPlayableImpl>()
<<<<<<< HEAD
            .map(|i| i.song);

        // Vanilla: if (lv == null) return PASS_TO_DEFAULT_BLOCK_ACTION
        let Some(jukebox_playable) = jukebox_playable else {
            return BlockActionResult::PassToDefaultBlockAction;
        };

        let Some(song_name) = jukebox_playable.rsplit(':').next() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };

        if JukeboxSong::from_name(song_name).is_none() {
            error!("Jukebox playable song not registered: {song_name}");
            return BlockActionResult::PassToDefaultBlockAction;
        }

        // Vanilla: ItemStack lv3 = stack.splitUnlessCreative(1, player)
        let record = item_stack.split_unless_creative(args.player.gamemode.load(), 1);

        // Vanilla `JukeboxPlayable.tryInsertIntoJukebox` reads the state before the insert.
        let old_state = world.get_block_state_id(args.position);

        // Vanilla: `setTheItem`: `has_record`, `block_change`, then the song.
        if let Some(block_entity) = world.get_block_entity(args.position)
            && let Some(jukebox_entity) = block_entity.as_any().downcast_ref::<JukeboxBlockEntity>()
        {
            jukebox_entity.set_world(Arc::downgrade(world));
            jukebox_entity.set_stack(0, record);
            world.emit_game_event_with_context(
                GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
                &crate::world::game_event::GameEventContext::of_entity_state(
                    Some(args.player.as_ref() as &dyn crate::entity::EntityBase),
                    old_state,
                ),
            );
        }

=======
            .is_none()
        {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let inserted = item_stack.split_unless_creative(args.player.gamemode.load(), 1);
        if Self::jukebox_entity(world, args.position, |jukebox| {
            jukebox.set_the_item(world, inserted);
        })
        .is_some()
        {
            world.emit_game_event(
                pumpkin_data::game_event::GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
            );
        }

>>>>>>> upstream/master
        args.player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Custom,
            pumpkin_data::statistic::CustomStatistic::PlayRecord as i32,
            1,
        );

        BlockActionResult::Success
    }

    /// Vanilla: `JukeboxBlock.affectNeighborsAfterRemoval()` -> `Containers.updateNeighboursAfterDestroy()`
    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    /// Vanilla: `JukeboxBlock.emitsRedstonePower()` returns true
    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if Self::jukebox_entity(args.world, args.position, JukeboxBlockEntity::is_playing)
            .unwrap_or(false)
        {
            15
        } else {
            0
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(
            Self::jukebox_entity(
                args.world,
                args.position,
                JukeboxBlockEntity::get_comparator_output,
            )
            .unwrap_or(0),
        )
    }
}
