//! `/fillbiome` sets the biome of every block of the box, as vanilla 26.4
//! `FillBiomeCommand.fill` does: the box is not rounded to the 4x4x4 noise biome cells.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use pumpkin_core::command::CommandSender;
use pumpkin_data::biome::Biome;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

fn run(command: &str) -> Result<i32, String> {
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server
        .command_dispatcher
        .load()
        .execute_input(command, &source)
        .map_err(|error| format!("{:?}", error.error_type))
}

#[test]
fn fillbiome_changes_exactly_the_blocks_of_the_box() {
    let _serial = support::serial();
    let world = support::world();
    // Chunks 90,90 and 91,90.
    for x in 90..=91 {
        let chunk = Vector2::new(x, 90);
        world.set_chunk_forced(chunk, true);
        let deadline = Instant::now() + support::SLOW_RUNNER;
        while !world.level.is_chunk_loaded(&chunk) {
            assert!(Instant::now() < deadline, "the forced chunk did not load");
            sleep(Duration::from_millis(10));
        }
    }
    let biome = |x: i32, y: i32, z: i32| world.level.get_biome(&BlockPos::new(x, y, z)).id;

    // The same box size as the vanilla 26.4.1 run that answered 240.
    let from = (1453, 70, 1441);
    let to = (1458, 77, 1445);
    let fill = |biome: &str, filter: &str| {
        run(&format!(
            "fillbiome {} {} {} {} {} {} {biome}{filter}",
            from.0, from.1, from.2, to.0, to.1, to.2
        ))
    };
    assert_eq!(fill("minecraft:deep_dark", ""), Ok(240));
    for x in from.0 - 5..=to.0 + 5 {
        for y in from.1 - 5..=to.1 + 5 {
            for z in from.2 - 1..=to.2 + 5 {
                let inside = (from.0..=to.0).contains(&x)
                    && (from.1..=to.1).contains(&y)
                    && (from.2..=to.2).contains(&z);
                assert_eq!(
                    biome(x, y, z) == Biome::DEEP_DARK.id,
                    inside,
                    "block {x} {y} {z}"
                );
            }
        }
    }

    let again = fill("minecraft:deep_dark", "").unwrap_err();
    assert!(again.contains("commands.fillbiome.no_changes"), "{again}");
    let filtered = fill("minecraft:desert", " replace minecraft:ocean").unwrap_err();
    assert!(
        filtered.contains("commands.fillbiome.no_changes"),
        "{filtered}"
    );
    assert_eq!(
        fill("minecraft:desert", " replace minecraft:deep_dark"),
        Ok(240)
    );
    let unloaded = run("fillbiome 9000 70 9000 9001 71 9001 minecraft:desert").unwrap_err();
    assert!(unloaded.contains("argument.pos.unloaded"), "{unloaded}");
    let huge = run("fillbiome 1440 0 1440 1471 200 1455 minecraft:desert").unwrap_err();
    assert!(huge.contains("commands.fillbiome.toobig"), "{huge}");

    for x in 90..=91 {
        world.set_chunk_forced(Vector2::new(x, 90), false);
    }
}
