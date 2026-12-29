//! The sounds of a chest that opens and closes: vanilla `ChestBlockEntity.playSound` asks the
//! chest block. The content registry freezes once at the server start, so this file is its own
//! test binary.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pumpkin_core::block::entities::chest::ChestBlockEntity;
use pumpkin_core::block::viewer::ViewerCountListener;
use pumpkin_core::plugin::{
    BoxFuture, EventHandler, EventPriority, world::PlayLevelSoundEventAtPosition,
};
use pumpkin_core::server::Server;
use pumpkin_core::world::sound::sound_holder_name;
use pumpkin_data::dynamic::BlockDefinition;
use pumpkin_data::{Block, dynamic_types};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

struct Record(Arc<Mutex<Vec<String>>>);

impl EventHandler<PlayLevelSoundEventAtPosition> for Record {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayLevelSoundEventAtPosition,
    ) -> BoxFuture<'a, ()> {
        let name = sound_holder_name(event.sound.as_ref().unwrap());
        if name.contains("chest") {
            self.0.lock().unwrap().push(name);
        }
        Box::pin(async {})
    }
}

#[test]
fn every_chest_plays_the_sounds_of_its_block() {
    dynamic_types::register_block(
        BlockDefinition {
            name: "test:chest".to_owned(),
            display: Block::STONE.default_state.id,
            properties: Vec::new(),
            tags: Vec::new(),
        },
        "minecraft:weathered_copper_chest",
    )
    .unwrap();
    let world = support::world();
    let pos = BlockPos::new(8, 120, 8);
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }

    let heard = Arc::new(Mutex::new(Vec::new()));
    support::server()
        .plugin_manager
        .register_with::<PlayLevelSoundEventAtPosition, _>(
            Arc::new(Record(heard.clone())),
            EventPriority::Normal,
            true,
            false,
        );
    let chest = ChestBlockEntity::new(pos);
    for (block, sounds) in [
        (&Block::CHEST, "block.chest"),
        (&Block::TRAPPED_CHEST, "block.chest"),
        (&Block::COPPER_CHEST, "block.copper_chest"),
        (
            &Block::WAXED_WEATHERED_COPPER_CHEST,
            "block.copper_chest_weathered",
        ),
        (&Block::OXIDIZED_COPPER_CHEST, "block.copper_chest_oxidized"),
        (
            Block::from_name("test:chest").unwrap(),
            "block.copper_chest_weathered",
        ),
    ] {
        world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
        chest.on_container_open(&world, &pos);
        chest.on_container_close(&world, &pos);
        assert_eq!(
            std::mem::take(&mut *heard.lock().unwrap()),
            [format!("{sounds}.open"), format!("{sounds}.close")],
            "{}",
            block.name
        );
    }

    world.set_block_state(&pos, Block::STONE.default_state.id, BlockFlags::empty());
    chest.on_container_close(&world, &pos);
    assert!(heard.lock().unwrap().is_empty());
}
