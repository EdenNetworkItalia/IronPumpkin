//! Who sees the arm swing of a player, as `LivingEntity.swing` and `ServerPlayer.swing` decide.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    num::NonZeroU8,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    command::CommandSender,
    entity::{EntityBase, item::ItemEntity, player::Player},
    net::java::neoforge::NegotiatedState,
};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION};
use pumpkin_inventory::Inventory;
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::{
        client::play::{CSwingArm, CSystemChatMessage},
        packet_decoder::TCPNetworkDecoder,
        server::play::SSwingArm,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::{math::position::BlockPos, text::TextComponent};
use pumpkin_world::{cylindrical_chunk_iterator::Cylindrical, world::BlockFlags};

/// The tracking that the server starts when a client enters the world and moves.
fn track(player: &Arc<Player>) {
    let world = support::world();
    let entity: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&entity, &world);
    player.watched_section.store(Cylindrical::new(
        player.get_entity().chunk_pos.load(),
        NonZeroU8::new(8).unwrap(),
    ));
}

/// A player whose client counts the swings of one entity.
struct Watcher {
    player: Arc<Player>,
    swings: Arc<AtomicUsize>,
    markers: Arc<AtomicUsize>,
}

impl Watcher {
    fn join(name: &str, pos: BlockPos, swinger: Option<i32>) -> Self {
        let (player, peer) = support::player_with_peer(name, NegotiatedState::default());
        load_floor(pos);
        player.set_client_loaded(true);
        player.get_entity().set_pos(pos.to_f64());
        track(&player);
        let swinger = swinger.unwrap_or_else(|| player.entity_id());
        let (swings, markers) = (Arc::default(), Arc::default());
        let (seen, marked): (Arc<AtomicUsize>, Arc<AtomicUsize>) =
            (Arc::clone(&swings), Arc::clone(&markers));
        support::RUNTIME.spawn(async move {
            let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
            while let Ok(packet) = peer.get_raw_packet().await {
                if packet.id == CSystemChatMessage::to_id(CURRENT_MC_VERSION) {
                    marked.fetch_add(1, Ordering::Release);
                } else if packet.id == CSwingArm::to_id(CURRENT_MC_VERSION)
                    && (&packet.payload[..]).get_var_int().unwrap().0 == swinger
                {
                    seen.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        Self {
            player,
            swings,
            markers,
        }
    }

    /// The swings since the last call, up to a message that the server sends now.
    fn swings(&self) -> usize {
        let before = self.markers.load(Ordering::Acquire);
        self.player
            .send_system_message(&TextComponent::text("marker"));
        wait_until("the client got the message", || {
            self.markers.load(Ordering::Acquire) > before
        });
        self.swings.swap(0, Ordering::Relaxed)
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn load_floor(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    wait_until("the chunk loads", || world.level.is_chunk_loaded(&chunk));
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
}

fn punch(player: &Arc<Player>) {
    player.client.java().unwrap().handle_swing_arm(
        support::server(),
        player,
        &SSwingArm { hand: VarInt(0) },
    );
}

/// A player, a player who tracks it and one who is too far away.
fn watched(name: &str, pos: BlockPos) -> [Watcher; 3] {
    let puncher = Watcher::join(name, pos, None);
    let id = puncher.player.entity_id();
    let near = Watcher::join(&format!("{name}Near"), pos.add(3, 0, 0), Some(id));
    let far = Watcher::join(&format!("{name}Far"), pos.add(3_000, 0, 0), Some(id));
    let world = support::world();
    wait_until("the near player sees the puncher", || {
        // The test clients confirm no chunks. Only the distance must tell them apart.
        for watcher in [&near, &far] {
            let mut sender = watcher.player.chunk_sender.lock().unwrap();
            sender.mark_sent_out_of_band(pos.chunk_position());
            drop(sender);
            world
                .entity_tracker
                .update_player_position(&watcher.player, &world);
        }
        world.tick(support::server());
        world.entity_tracker.is_tracked_by_any_player(id)
    });
    [puncher, near, far]
}

#[test]
fn a_swing_goes_once_to_the_players_who_track_the_player() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 8);
    let [puncher, near, far] = watched("Puncher", pos);
    let world = support::world();
    let all = [&puncher, &near, &far];
    assert_eq!(all.map(Watcher::swings), [0; 3], "no swing yet");

    for _ in 0..20 {
        punch(&puncher.player);
    }
    assert_eq!(
        all.map(Watcher::swings),
        [0, 1, 0],
        "20 punches in one tick"
    );

    // `SwingState.startIfAble`: no new swing from the first tick to half of the 6 ticks.
    let mut started = Vec::new();
    for tick in 1..=8 {
        world.tick(support::server());
        punch(&puncher.player);
        if near.swings() == 1 {
            started.push(tick);
        }
    }
    assert_eq!(started, [4, 8], "the ticks with a new swing");

    // A swing that the client did not predict goes to the player itself too.
    for _ in 0..4 {
        world.tick(support::server());
    }
    puncher.player.swing_hand(pumpkin_util::Hand::Right, true);
    assert_eq!(all.map(Watcher::swings), [1, 1, 0], "a swing of the server");
}

/// `ServerPlayer.swingAndResetAttackStrength` resets the attack strength for a swing that starts.
#[test]
fn a_refused_swing_keeps_the_attack_strength() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 8);
    let user = Watcher::join("Swinger", pos, None).player;
    let strength = |ticks| {
        user.last_attacked_ticks.store(ticks, Ordering::Relaxed);
        user.swing_and_reset_attack_strength(pumpkin_util::Hand::Right, false);
        user.last_attacked_ticks.load(Ordering::Relaxed)
    };

    assert_eq!(strength(30), 0);
    user.tick(support::server());
    assert_eq!(strength(30), 30);
}

/// `ServerGamePacketListenerImpl.handlePunch` resets the attack strength also when the swing is
/// refused.
#[test]
fn a_punch_always_resets_the_attack_strength() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 8);
    let user = Watcher::join("Boxer", pos, None).player;
    let strength = || {
        user.last_attacked_ticks.store(30, Ordering::Relaxed);
        punch(&user);
        user.last_attacked_ticks.load(Ordering::Relaxed)
    };

    assert_eq!(strength(), 0, "a swing that starts");
    user.tick(support::server());
    assert_eq!(strength(), 0, "a swing that is refused");
}

/// `LivingEntity.drop` swings the main hand. The player gets the swing when its client did not
/// drop the item itself. `/give` creates its item without `drop`.
#[test]
fn a_drop_swings_the_arm() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 8);
    let watchers = watched("Dropper", pos);
    let world = support::world();
    let player = &watchers[0].player;
    let swings = || watchers.each_ref().map(Watcher::swings);
    let rest = || {
        for _ in 0..8 {
            world.tick(support::server());
        }
        assert_eq!(swings(), [0; 3], "without a drop");
    };
    let stone = |count| ItemStack::new(count, &Item::STONE);
    player.inventory().set_selected_slot(0);

    rest();
    player.last_attacked_ticks.store(30, Ordering::Relaxed);
    player.drop_held_item(false);
    assert_eq!(swings(), [0; 3], "an empty hand");
    assert_eq!(player.last_attacked_ticks.load(Ordering::Relaxed), 0);

    player.inventory().set_stack(0, stone(2));
    player.last_attacked_ticks.store(30, Ordering::Relaxed);
    player.drop_held_item(false);
    assert_eq!(swings(), [0, 1, 0], "the drop key");
    assert_eq!(player.last_attacked_ticks.load(Ordering::Relaxed), 0);

    rest();
    player.drop_item(stone(1));
    assert_eq!(swings(), [1, 1, 0], "a drop of the server");

    rest();
    for slot in 0..36 {
        player.inventory().set_stack(slot, stone(64));
    }
    let source = CommandSender::Console
        .into_source(support::server())
        .with_silent();
    support::server()
        .command_dispatcher
        .load()
        .handle_command(&source, "give Dropper dirt 1");
    let given = world.entities.load().iter().any(|entity| {
        entity
            .cast_any()
            .downcast_ref::<ItemEntity>()
            .is_some_and(|item| item.get_item_stack().lock().unwrap().item == &Item::DIRT)
    });
    assert!(given, "the item is on the ground");
    assert_eq!(swings(), [0; 3], "/give");
}
