//! The packet phase of one world tick, with the players one after another as `World::tick` runs
//! it and with all of them in parallel. 200 players move, look and swing, once all in one place
//! and once in groups of ten that do not see each other, and once they move without a swing.
//! 50 players break and place a torch.
//!
//! `cargo bench -p pumpkin-core --bench player_packets` prints the times of each phase. With
//! `-- moves`, `-- near`, `-- far`, `-- builders` or `-- leavers` only that group runs.
#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "a bench stops on a setup failure and prints its result"
)]

#[path = "../tests/support/mod.rs"]
mod support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use pumpkin_core::{
    entity::{EntityBase, item::ItemEntity, player::Player},
    net::java::neoforge::NegotiatedState,
};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION};
use pumpkin_inventory::Inventory;
use pumpkin_protocol::{
    RawPacket,
    java::server::play::{SPlayerAction, SPlayerPositionRotation, SSwingArm, SUseItemOn},
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use tokio::io::AsyncReadExt;

const WARM_UP: usize = 20;
const TICKS: usize = 80;
const FLOOR: i32 = 100;

fn load_chunk(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Joins a player who stands on a stone floor at `pos`. A task reads what the server sends.
fn join(name: &str, pos: BlockPos) -> Arc<Player> {
    let (player, mut peer) = support::player_with_peer(name, NegotiatedState::default());
    support::server().runtime.spawn(async move {
        let mut buffer = vec![0; 64 * 1024];
        while peer.read(&mut buffer).await.is_ok_and(|read| read > 0) {}
    });
    let world = support::world();
    for x in -1..=2 {
        for z in -1..=1 {
            let floor = pos.add(x, -1, z);
            load_chunk(floor);
            world.set_block_state(&floor, Block::STONE.default_state.id, BlockFlags::empty());
        }
    }
    player.set_client_loaded(true);
    player.get_entity().set_pos(pos.to_f64());
    player
}

fn queue(player: &Player, id: i32, payload: Vec<u8>) {
    player.inbound_packets.push(RawPacket {
        id,
        payload: payload.into(),
    });
}

fn position(pos: BlockPos) -> [u8; 8] {
    let [x, y, z] = [pos.0.x, pos.0.y, pos.0.z].map(i64::from);
    (((x & 0x3FF_FFFF) << 38) | ((z & 0x3FF_FFFF) << 12) | (y & 0xFFF)).to_be_bytes()
}

fn queue_move(player: &Player, home: BlockPos, tick: usize) {
    let step = if tick.is_multiple_of(2) { 0.1 } else { -0.1 };
    let pos = home.to_f64();
    let mut payload = Vec::new();
    for value in [pos.x + 0.5 + step, pos.y, pos.z + 0.5] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    let yaw = (tick % 36) as f32 * 10.0;
    payload.extend_from_slice(&yaw.to_be_bytes());
    payload.extend_from_slice(&0.0f32.to_be_bytes());
    payload.push(1);
    queue(
        player,
        SPlayerPositionRotation::to_id(CURRENT_MC_VERSION),
        payload,
    );
}

fn queue_move_and_swing(player: &Player, home: BlockPos, tick: usize) {
    queue_move(player, home, tick);
    queue(player, SSwingArm::to_id(CURRENT_MC_VERSION), vec![0]);
}

/// Breaks the torch beside the player and places it again.
fn queue_break_and_place(player: &Player, home: BlockPos) {
    let torch = home.add(1, 0, 0);
    let mut dig = vec![0];
    dig.extend_from_slice(&position(torch));
    dig.extend_from_slice(&[1, 1]);
    queue(player, SPlayerAction::to_id(CURRENT_MC_VERSION), dig);
    let mut place = vec![0];
    place.extend_from_slice(&position(torch.down()));
    place.push(1);
    for value in [0.5f32, 1.0, 0.5] {
        place.extend_from_slice(&value.to_be_bytes());
    }
    place.extend_from_slice(&[0, 0, 2]);
    queue(player, SUseItemOn::to_id(CURRENT_MC_VERSION), place);
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let mean = times.iter().sum::<Duration>() / times.len() as u32;
    println!(
        "{name:<44} mean {mean:>10.1?}  p50 {:>10.1?}  p99 {:>10.1?}",
        times[times.len() / 2],
        times[times.len() * 99 / 100],
    );
}

/// Lets the players of one place see each other. The clients of this bench confirm no chunks, and
/// without a confirmed chunk nobody tracks a player who stands in it.
fn track(players: &[(Arc<Player>, BlockPos)]) {
    let world = support::world();
    let mut chunks: Vec<_> = players
        .iter()
        .map(|(_, home)| home.chunk_position())
        .collect();
    chunks.dedup();
    for (player, _) in players {
        let entity: Arc<dyn EntityBase> = player.clone();
        world.entity_tracker.add_entity(&entity, &world);
    }
    let sees = |(viewer, from): &(Arc<Player>, BlockPos),
                (player, home): &(Arc<Player>, BlockPos)| {
        viewer.entity_id() == player.entity_id()
            || from.0.x.abs_diff(home.0.x) > 60
            || world
                .entity_tracker
                .get_tracked_entity(player.entity_id())
                .is_some_and(|tracked| tracked.is_seen_by(&viewer.gameprofile.id))
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    let mut tick = 0;
    while !players
        .iter()
        .all(|viewer| players.iter().all(|player| sees(viewer, player)))
    {
        assert!(
            Instant::now() < deadline,
            "the players do not see each other"
        );
        for (player, home) in players {
            queue_move(player, *home, tick);
            let mut sender = player.chunk_sender.lock().unwrap();
            for chunk in &chunks {
                sender.mark_sent_out_of_band(*chunk);
            }
        }
        world.tick(support::server());
        tick += 1;
    }
    println!("the players see each other after {tick} ticks");
}

/// Times the packets and the mining tick of `players`, in parallel and one after another, and the
/// two ticks of the entity tracker that send the moves of all players once.
fn measure(
    name: &str,
    players: &[(Arc<Player>, BlockPos)],
    work: impl Fn(&Player, BlockPos, usize),
) {
    let server = support::server();
    let world = support::world();
    track(players);
    for parallel in [true, false] {
        let (mut packets, mut mining) = (Vec::new(), Vec::new());
        let (mut sends, mut idle) = (Vec::new(), Vec::new());
        for tick in 0..WARM_UP + TICKS {
            for (player, home) in players {
                work(player, *home, tick);
            }
            let (packet_time, mining_time, tracker_times) = server.simulation_pool.install(|| {
                let start = Instant::now();
                if parallel {
                    players
                        .par_iter()
                        .for_each(|(player, _)| player.process_inbound_packets(&world));
                } else {
                    for (player, _) in players {
                        player.process_inbound_packets(&world);
                    }
                }
                let packet_time = start.elapsed();
                let start = Instant::now();
                if parallel {
                    players
                        .par_iter()
                        .for_each(|(player, _)| player.tick_game_mode());
                } else {
                    for (player, _) in players {
                        player.tick_game_mode();
                    }
                }
                let mining_time = start.elapsed();
                // A player has an update interval of two ticks.
                let mut tracker_times = [(); 2].map(|()| {
                    let start = Instant::now();
                    world.entity_tracker.update_all(&world);
                    start.elapsed()
                });
                tracker_times.sort_unstable();
                (packet_time, mining_time, tracker_times)
            });
            assert!(
                players.iter().all(|(player, _)| !player.client.closed()),
                "a player left"
            );
            for entity in world.entities.load().iter() {
                if entity.cast_any().is::<ItemEntity>() {
                    entity.get_entity().remove();
                }
            }
            // Sends the block updates and moves the trackers, outside the measured time.
            world.tick(server);
            if tick >= WARM_UP {
                packets.push(packet_time);
                mining.push(mining_time);
                idle.push(tracker_times[0]);
                sends.push(tracker_times[1]);
            }
        }
        let mode = if parallel { "parallel" } else { "serial" };
        report(&format!("{name}, packets, {mode}"), packets);
        report(&format!("{name}, mining tick, {mode}"), mining);
        report(&format!("{name}, tracker with the moves"), sends);
        report(&format!("{name}, tracker without"), idle);
    }
    leave(players);
}

/// The players leave as on a disconnect, which gives their chunk tickets back.
fn leave(players: &[(Arc<Player>, BlockPos)]) {
    for (player, _) in players {
        support::RUNTIME.block_on(player.remove(false));
    }
}

fn join_in_one_place(name: &str) -> Vec<(Arc<Player>, BlockPos)> {
    (0..200)
        .map(|index| {
            let home = BlockPos::new(8 + index % 20 * 4, FLOOR, 8 + index / 20 * 4);
            (join(&format!("{name}{index}"), home), home)
        })
        .collect()
}

fn moves() {
    let players = join_in_one_place("Mover");
    measure("200 movers in one place, no swing", &players, queue_move);
}

fn near() {
    let players = join_in_one_place("Near");
    measure("200 movers in one place", &players, queue_move_and_swing);
}

fn join_in_groups() -> Vec<(Arc<Player>, BlockPos)> {
    (0..200)
        .map(|index| {
            let home = BlockPos::new(2_000 + index / 10 * 400 + index % 10 * 4, FLOOR, 8);
            (join(&format!("Far{index}"), home), home)
        })
        .collect()
}

fn far() {
    let far = join_in_groups();
    measure("200 movers in groups of 10", &far, queue_move_and_swing);
}

/// The builders after 400 other players joined and left. What a player who left leaves behind
/// slows a server that runs for long.
fn leavers() {
    let world = support::world();
    let state = |when: &str| {
        println!(
            "{when:<28} players {}, entities {}, chunks {}",
            world.players.load().len(),
            world.entities.load().len(),
            world.level.loaded_chunks.len(),
        );
    };
    let mut gone = Vec::new();
    for join in [|| join_in_one_place("Leaver"), join_in_groups] {
        let players = join();
        // Their moves load the chunks around them.
        track(&players);
        for _ in 0..10 {
            world.tick(support::server());
        }
        state("joined");
        gone.extend(players.iter().map(|(player, _)| Arc::downgrade(player)));
        leave(&players);
    }
    state("left");
    let deadline = Instant::now() + Duration::from_secs(20);
    let held = || {
        gone.iter()
            .filter(|player| player.strong_count() > 0)
            .count()
    };
    while held() > 0 && Instant::now() < deadline {
        world.tick(support::server());
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("players who left and stay in memory: {}", held());
    state("before the builders");
    builders();
    state("after the builders");
    for _ in 0..200 {
        world.tick(support::server());
        std::thread::sleep(Duration::from_millis(50));
    }
    state("10 s later");
}

fn builders() {
    let builders: Vec<_> = (0..50)
        .map(|index| {
            let home = BlockPos::new(20_008 + index % 10 * 6, FLOOR, 8 + index / 10 * 6);
            let player = join(&format!("Builder{index}"), home);
            support::world().set_block_state(
                &home.add(1, 0, 0),
                Block::TORCH.default_state.id,
                BlockFlags::empty(),
            );
            (player, home)
        })
        .collect();
    measure("50 who break and place", &builders, |player, home, _| {
        player
            .inventory()
            .set_stack(0, ItemStack::new(64, &Item::TORCH));
        queue_break_and_place(player, home);
    });
}

fn main() {
    let chosen: Vec<String> = std::env::args().skip(1).collect();
    let groups: [(&str, fn()); 5] = [
        ("moves", moves),
        ("near", near),
        ("far", far),
        ("builders", builders),
        ("leavers", leavers),
    ];
    let any = groups
        .iter()
        .any(|(name, _)| chosen.iter().any(|arg| arg == name));
    for (name, run) in groups {
        if !any || chosen.iter().any(|arg| arg == name) {
            run();
        }
    }
}
