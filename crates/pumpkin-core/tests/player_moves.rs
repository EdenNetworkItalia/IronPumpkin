//! What the other clients see of a player who moves: the entity tracker sends it, as vanilla
//! `ServerEntity.sendChanges` does for every entity.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    num::NonZeroU8,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    command::CommandSender,
    entity::{
        EntityBase,
        player::{ClientMove, ClientMoveOutcome, Player},
        r#type::from_type,
    },
    net::{PlayerConfig, java::neoforge::NegotiatedState},
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload, player::player_move::PlayerMoveEvent,
    },
    server::Server,
    world::entity_tracker::TrackedEntity,
};
use pumpkin_data::{dimension::Dimension, entity::EntityType, packet::CURRENT_MC_VERSION};
use pumpkin_protocol::{
    RawPacket, ServerPacket,
    java::{
        client::play::{
            CEntityPositionSync, CEntityVelocity, CHeadRot, CRemoveEntities, CSpawnEntity,
            CSystemChatMessage, CUpdateEntityPos, CUpdateEntityPosRot, CUpdateEntityRot,
        },
        packet_decoder::TCPNetworkDecoder,
        server::play::SPlayerPositionRotation,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::{
    math::{pack_degrees, position::BlockPos, vector2::Vector2, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use uuid::Uuid;

/// Half of the step of a relative move, 1/4096 of a block.
const STEP: f64 = 0.5 / 4096.0 + 1.0e-9;

/// The packets about one entity since the last look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Packets {
    spawn: usize,
    remove: usize,
    /// Relative moves, with or without a rotation.
    relative: usize,
    /// A rotation without a move.
    look: usize,
    absolute: usize,
    head: usize,
    motion: usize,
}

/// What a vanilla client knows of an entity.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    pos: Option<Vector3<f64>>,
    /// Packed yaw, pitch and head yaw.
    rot: [u8; 3],
    packets: Packets,
}

impl Seen {
    /// `VecDeltaCodec.decode`: an axis without a change keeps its value.
    fn step(&mut self, delta: Vector3<i16>) {
        let axis = |base: f64, delta: i16| {
            if delta == 0 {
                base
            } else {
                ((base * 4096.0 + 0.5).floor() + f64::from(delta)) / 4096.0
            }
        };
        self.packets.relative += 1;
        // A client ignores the move of an entity that it does not know.
        if let Some(pos) = &mut self.pos {
            *pos = Vector3::new(
                axis(pos.x, delta.x),
                axis(pos.y, delta.y),
                axis(pos.z, delta.z),
            );
        }
    }

    fn handle(&mut self, target: i32, id: i32, mut payload: &[u8]) {
        let version = CURRENT_MC_VERSION;
        let payload = &mut payload;
        if id == CSpawnEntity::to_id(version) {
            let spawn = CSpawnEntity::read_packet_data(*payload, &version).unwrap();
            if spawn.entity_id.0 == target {
                self.packets.spawn += 1;
                self.pos = Some(spawn.position);
                self.rot = [spawn.yaw, spawn.pitch, spawn.head_yaw];
            }
        } else if id == CRemoveEntities::to_id(version) {
            let count = payload.get_var_int().unwrap().0;
            if (0..count).any(|_| payload.get_var_int().unwrap().0 == target) {
                self.packets.remove += 1;
                self.pos = None;
            }
        } else if id == CUpdateEntityPos::to_id(version) {
            let packet = CUpdateEntityPos::read(payload, &version).unwrap();
            if packet.entity_id.0 == target {
                self.step(packet.delta);
            }
        } else if id == CUpdateEntityPosRot::to_id(version) {
            let packet = CUpdateEntityPosRot::read(payload, &version).unwrap();
            if packet.entity_id.0 == target {
                self.step(packet.delta);
                [self.rot[0], self.rot[1]] = [packet.yaw, packet.pitch];
            }
        } else if id == CUpdateEntityRot::to_id(version) {
            let packet = CUpdateEntityRot::read(payload, &version).unwrap();
            if packet.entity_id.0 == target {
                self.packets.look += 1;
                [self.rot[0], self.rot[1]] = [packet.yaw, packet.pitch];
            }
        } else if id == CHeadRot::to_id(version) {
            let packet = CHeadRot::read(payload, &version).unwrap();
            if packet.entity_id.0 == target {
                self.packets.head += 1;
                self.rot[2] = packet.head_yaw;
            }
        } else if id == CEntityPositionSync::to_id(version) {
            if payload.get_var_int().unwrap().0 != target {
                return;
            }
            assert_eq!(payload.get_var_int().unwrap().0, 0, "a linear path");
            let [x, y, z] = [(); 3].map(|()| payload.get_f64_be().unwrap());
            let rot = [(); 3].map(|()| pack_degrees(payload.get_f32_be().unwrap()));
            self.packets.absolute += 1;
            if self.pos.is_some() {
                self.pos = Some(Vector3::new(x, y, z));
                self.rot = rot;
            }
        } else if id == CEntityVelocity::to_id(version)
            && payload.get_var_int().unwrap().0 == target
        {
            self.packets.motion += 1;
        }
    }
}

/// A player whose client follows one entity.
struct Viewer {
    player: Arc<Player>,
    seen: Arc<Mutex<Seen>>,
    markers: Arc<AtomicUsize>,
    /// The client reads nothing while this is set.
    paused: Arc<AtomicBool>,
}

impl Viewer {
    fn join(name: &str, pos: Vector3<f64>, target: Option<i32>) -> Self {
        let (player, peer) = support::player_with_peer(name, NegotiatedState::default());
        player.set_client_loaded(true);
        player.get_entity().set_pos(pos);
        let target = target.unwrap_or_else(|| player.entity_id());
        let viewer = Self {
            player,
            seen: Arc::default(),
            markers: Arc::default(),
            paused: Arc::default(),
        };
        let (seen, markers, paused) = (
            viewer.seen.clone(),
            viewer.markers.clone(),
            viewer.paused.clone(),
        );
        support::RUNTIME.spawn(async move {
            let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
            loop {
                while paused.load(Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let Ok(packet) = peer.get_raw_packet().await else {
                    return;
                };
                if packet.id == CSystemChatMessage::to_id(CURRENT_MC_VERSION) {
                    markers.fetch_add(1, Ordering::Release);
                } else {
                    let mut seen = seen.lock().unwrap();
                    seen.handle(target, packet.id, &packet.payload);
                }
            }
        });
        viewer
    }

    /// What the client knows after everything that the server sent until now.
    fn look(&self) -> Seen {
        let before = self.markers.load(Ordering::Acquire);
        self.player
            .send_system_message(&TextComponent::text("marker"));
        let deadline = Instant::now() + support::SLOW_RUNNER;
        while self.markers.load(Ordering::Acquire) == before {
            assert!(!self.player.client.closed(), "the client left");
            assert!(Instant::now() < deadline, "the client got no marker");
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut seen = self.seen.lock().unwrap();
        let now = *seen;
        seen.packets = Packets::default();
        now
    }
}

/// A player who moves and a viewer who tracks it.
struct Scene {
    mover: Viewer,
    viewer: Viewer,
    home: Vector3<f64>,
}

const LEVEL_LOOK: [f32; 2] = [90.0, 0.0];

/// Two ticks of the tracker, the update interval of a player.
fn update() {
    let world = support::world();
    for _ in 0..2 {
        world.entity_tracker.update_all(&world);
    }
}

impl Scene {
    /// Each test uses its own `x`, and the chunks around it.
    fn new(x: i32) -> Self {
        let home = Vector3::new(f64::from(x) + 0.5, 150.0, 8.5);
        let mover = Viewer::join(&format!("Mover{x}"), home, None);
        mover.player.config.store(Arc::new(PlayerConfig {
            view_distance: NonZeroU8::new(2).unwrap(),
            ..PlayerConfig::default()
        }));
        let id = mover.player.entity_id();
        let viewer = Viewer::join(&format!("Viewer{x}"), home, Some(id));
        let world = support::world();
        for viewer in [&mover, &viewer] {
            let entity: Arc<dyn EntityBase> = viewer.player.clone();
            world.entity_tracker.add_entity(&entity, &world);
        }
        let chunk = viewer.player.get_entity().chunk_pos.load();
        viewer
            .player
            .watched_section
            .store(Cylindrical::new(chunk, NonZeroU8::new(8).unwrap()));
        // The test clients confirm no chunks, and nobody tracks an entity in an unknown chunk.
        let mut sender = viewer.player.chunk_sender.lock().unwrap();
        for x in -3..=3 {
            for z in -3..=3 {
                sender.mark_sent_out_of_band(Vector2::new(chunk.x + x, chunk.y + z));
            }
        }
        drop(sender);
        let scene = Self {
            mover,
            viewer,
            home,
        };
        scene.pair();
        // The first move of a player who stands on the ground is absolute.
        scene.go(home, LEVEL_LOOK);
        update();
        scene.assert_exact("at the start");
        scene
    }

    const fn player(&self) -> &Arc<Player> {
        &self.mover.player
    }

    fn tracked(&self) -> Arc<TrackedEntity> {
        let world = support::world();
        let id = self.player().entity_id();
        world.entity_tracker.get_tracked_entity(id).unwrap()
    }

    /// Lets the tracker look again who sees the mover.
    fn pair(&self) {
        let world = support::world();
        for player in [self.player(), &self.viewer.player] {
            world.entity_tracker.update_player_position(player, &world);
        }
        update();
    }

    fn request(&self, position: Option<Vector3<f64>>, look: Option<[f32; 2]>, on_ground: bool) {
        let outcome = self.try_request(position, look, on_ground);
        assert_eq!(outcome, ClientMoveOutcome::Applied);
    }

    fn try_request(
        &self,
        position: Option<Vector3<f64>>,
        look: Option<[f32; 2]>,
        on_ground: bool,
    ) -> ClientMoveOutcome {
        self.player().apply_client_move(
            support::server(),
            ClientMove {
                position,
                yaw: look.map(|[yaw, _]| yaw),
                pitch: look.map(|[_, pitch]| pitch),
                head_yaw: look.map(|[yaw, _]| yaw),
                on_ground,
                horizontal_collision: false,
            },
        )
    }

    fn go(&self, position: Vector3<f64>, look: [f32; 2]) {
        self.request(Some(position), Some(look), true);
    }

    /// The viewer sees the mover where it is. Returns the packets that brought it there.
    fn assert_exact(&self, when: &str) -> Packets {
        self.assert_within(STEP, when)
    }

    fn assert_within(&self, tolerance: f64, when: &str) -> Packets {
        let seen = self.viewer.look();
        let entity = self.player().get_entity();
        let pos = entity.pos.load();
        assert!(seen.pos.is_some(), "{when}: the viewer sees nobody");
        let at = seen.pos.unwrap();
        let off = at - pos;
        assert!(
            [off.x, off.y, off.z]
                .iter()
                .all(|axis| axis.abs() <= tolerance),
            "{when}: seen at {at:?}, stands at {pos:?}"
        );
        let rot =
            [&entity.yaw, &entity.pitch, &entity.head_yaw].map(|rot| pack_degrees(rot.load()));
        assert_eq!(seen.rot, rot, "{when}: [yaw, pitch, head yaw]");
        seen.packets
    }

    /// The client of the mover confirms the last teleport.
    fn confirm_teleport(&self) {
        *self.player().awaiting_teleport.lock().unwrap() = None;
    }
}

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// `ServerGamePacketListenerImpl.handleMovePlayer` sends nothing to the others. The events of a
/// plugin fire there, for each packet.
#[test]
fn two_moves_in_one_tick_give_one_packet_with_the_last_place() {
    let _serial = support::serial();
    let scene = Scene::new(8);
    let player = scene.player().clone();
    let events = Arc::new(Mutex::new(Vec::new()));
    let (log, mover) = (events.clone(), player.gameprofile.id);
    support::server()
        .plugin_manager
        .register_with::<PlayerMoveEvent, _>(
            Arc::new(Blocking(
                move |event: &mut PlayerMoveEvent| {
                    if event.player.gameprofile.id == mover {
                        log.lock().unwrap().push(event.to);
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    let places = [
        scene.home.add_raw(0.25, 0.0, 0.0),
        scene.home.add_raw(0.25, 0.0, 0.5),
    ];
    for place in places {
        let mut payload = Vec::new();
        for value in [place.x, place.y, place.z] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        for value in LEVEL_LOOK {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.push(1);
        player.inbound_packets.push(RawPacket {
            id: SPlayerPositionRotation::to_id(CURRENT_MC_VERSION),
            payload: payload.into(),
        });
    }

    player.process_inbound_packets(&support::world());

    assert_eq!(*events.lock().unwrap(), places, "the events of the packets");
    assert_eq!(player.position(), places[1]);
    assert_eq!(scene.viewer.look().packets, Packets::default());

    update();
    let packets = scene.assert_exact("after two moves");
    let one = Packets {
        relative: 1,
        ..Packets::default()
    };
    assert_eq!(packets, one);
}

/// `ServerEntity.createMovePacket` for each kind of change.
#[test]
fn each_change_has_its_packet() {
    let _serial = support::serial();
    let scene = Scene::new(200);
    let none = Packets::default();
    let near = scene.home.add_raw(0.5, 0.25, -0.5);
    let far = scene.home.add_raw(-20.0, 0.0, 0.0);
    let cases = [
        (
            "a move",
            Some(near),
            None,
            Packets {
                relative: 1,
                ..none
            },
        ),
        (
            "a look",
            None,
            Some([-45.0, 30.0]),
            Packets {
                look: 1,
                head: 1,
                ..none
            },
        ),
        (
            "both",
            Some(scene.home),
            Some([135.0, -10.0]),
            Packets {
                relative: 1,
                head: 1,
                ..none
            },
        ),
        ("nothing", Some(scene.home), Some([135.0, -10.0]), none),
        (
            "a far move",
            Some(far),
            Some([0.0, 0.0]),
            Packets {
                absolute: 1,
                ..none
            },
        ),
    ];
    for (name, position, look, expected) in cases {
        scene.request(position, look, true);
        update();
        assert_eq!(scene.assert_exact(name), expected, "{name}");
    }

    scene.player().get_entity().head_yaw.store(60.0);
    update();
    let head = Packets { head: 1, ..none };
    assert_eq!(scene.assert_exact("the head"), head, "the head only");
}

/// A move below the limit of `VecDeltaCodec` waits, and counts from the last sent place. Every 60
/// ticks the place goes out in any case, and after 400 updates as an absolute one.
#[test]
fn small_moves_add_up() {
    let _serial = support::serial();
    let scene = Scene::new(400);
    let limit = f64::from(7.629_394_5e-6f32).sqrt();
    let mut packets = 0;
    for step in 1..=20 {
        let place = scene.home.add_raw(f64::from(step) * 0.001, 0.0, 0.0);
        scene.go(place, LEVEL_LOOK);
        update();
        packets += scene.assert_within(limit, "a small move").relative;
    }
    assert!(
        (1..=10).contains(&packets),
        "{packets} packets for 20 steps"
    );

    for _ in 0..30 {
        update();
    }
    scene.assert_exact("after 60 ticks");

    let mut absolute = 0;
    for _ in 0..400 {
        update();
        absolute += scene.viewer.look().packets.absolute;
    }
    assert_eq!(absolute, 1, "absolute places in 800 ticks");
    let seen = scene.viewer.look().pos.unwrap();
    assert_eq!(seen, scene.player().position(), "the absolute place");
}

/// Places in a box around the home, the same ones in each run.
struct Walk {
    state: u64,
    home: Vector3<f64>,
}

impl Walk {
    const fn new(home: Vector3<f64>) -> Self {
        Self { state: 7, home }
    }

    /// From 0 to 1.
    fn random(&mut self) -> f64 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.state >> 33) as f64 / f64::from(1u32 << 31)
    }

    /// A step like one of a player, and a jump of up to 20 blocks now and then.
    fn next(&mut self, from: Vector3<f64>) -> Vector3<f64> {
        let reach = if self.random() < 0.02 { 20.0 } else { 0.6 };
        let home = self.home;
        let mut axis = |from: f64, home: f64| {
            (self.random() - 0.5)
                .mul_add(2.0 * reach, from)
                .clamp(home - 12.0, home + 12.0)
        };
        Vector3::new(
            axis(from.x, home.x),
            axis(from.y, home.y),
            axis(from.z, home.z),
        )
    }
}

#[test]
fn a_thousand_random_moves_do_not_drift() {
    let _serial = support::serial();
    let scene = Scene::new(600);
    let mut walk = Walk::new(scene.home);
    let mut total = Packets::default();
    for step in 0..1_000 {
        let place = walk.next(scene.player().position());
        let look = [
            walk.random() as f32 * 360.0 - 180.0,
            walk.random() as f32 * 180.0 - 90.0,
        ];
        scene.request(Some(place), Some(look), walk.random() < 0.9);
        update();
        if step % 20 == 19 {
            let packets = scene.assert_exact(&format!("after {step} moves"));
            total.relative += packets.relative;
            total.absolute += packets.absolute;
        }
    }
    assert!(
        total.relative > 500,
        "relative moves are the rule: {total:?}"
    );
    assert!(total.absolute > 10, "a jump is absolute: {total:?}");
}

/// The client reads nothing for the time of 1000 moves. Each move counts from the one before, so
/// none may get lost.
#[test]
fn a_slow_client_ends_at_the_right_place() {
    let _serial = support::serial();
    let scene = Scene::new(800);
    let mut walk = Walk::new(scene.home);
    scene.viewer.paused.store(true, Ordering::Relaxed);
    for _ in 0..1_000 {
        scene.go(walk.next(scene.player().position()), LEVEL_LOOK);
        update();
    }
    scene.viewer.paused.store(false, Ordering::Relaxed);
    scene.assert_exact("after the pause");
}

/// `ServerPlayer.teleportTo` sends the teleport to the player only.
#[test]
fn a_teleport_reaches_the_viewer() {
    let _serial = support::serial();
    let scene = Scene::new(1_000);
    let player = scene.player();
    for offset in [2.5, -14.0] {
        let place = scene.home.add_raw(offset, 1.0, 0.0);
        player.request_teleport(place, 45.0, 10.0);
        update();
        assert_eq!(player.position(), place);
        scene.assert_exact("after a teleport");
        scene.confirm_teleport();
    }

    let source = CommandSender::Console
        .into_source(support::server())
        .with_silent();
    support::server()
        .command_dispatcher
        .load()
        .handle_command(&source, "tp Mover1000 1003.5 151 9.5");
    update();
    assert_eq!(player.position(), Vector3::new(1_003.5, 151.0, 9.5));
    scene.assert_exact("after /tp");
    scene.confirm_teleport();

    scene.go(scene.home, LEVEL_LOOK);
    update();
    scene.assert_exact("after the next move");
}

#[test]
fn a_player_who_comes_back_is_at_its_place() {
    let _serial = support::serial();
    let scene = Scene::new(1_200);
    scene.go(scene.home.add_raw(400.0, 0.0, 0.0), LEVEL_LOOK);
    update();
    let seen = scene.viewer.look();
    assert!(seen.pos.is_none(), "out of range");
    assert_eq!(seen.packets.remove, 1);

    scene.go(scene.home.add_raw(401.0, 0.0, 3.3), [10.0, 20.0]);
    update();
    assert_eq!(scene.viewer.look().packets, Packets::default());

    // The spawn packet has the last sent place, and the same update brings the rest.
    scene.go(scene.home.add_raw(1.1, 0.0, 0.7), [70.0, -20.0]);
    update();
    assert_eq!(scene.assert_exact("back in range").spawn, 1);
    scene.go(scene.home, LEVEL_LOOK);
    update();
    assert_eq!(scene.assert_exact("the next move").relative, 1);
}

/// `ServerEntity.sendChanges` sends only the look of a passenger, and an absolute place after the
/// ride.
#[test]
fn a_rider_is_at_its_place_after_the_ride() {
    let _serial = support::serial();
    let scene = Scene::new(1_400);
    let world = support::world();
    let player = scene.player();
    let cart = from_type(&EntityType::MINECART, scene.home, &world, Uuid::new_v4());
    let ride = cart.get_entity();
    assert!(ride.add_passenger(cart.clone(), player.clone()));
    // `ServerPlayer.startRiding` teleports the player to its seat.
    scene.confirm_teleport();
    update();
    scene.viewer.look();

    let place = scene.home.add_raw(3.3, 0.0, 1.7);
    ride.set_pos(place);
    player.get_entity().set_pos(place);
    scene.request(None, Some([-90.0, 15.0]), true);
    update();
    let look = Packets {
        look: 1,
        head: 1,
        ..Packets::default()
    };
    assert_eq!(scene.viewer.look().packets, look, "on the ride");

    assert!(ride.remove_passenger(player.entity_id()));
    update();
    let packets = scene.assert_exact("after the ride");
    assert_eq!(packets.absolute, 1);
    scene.confirm_teleport();
    // A rider is not on the ground, and a change of that gives an absolute place.
    scene.go(place, LEVEL_LOOK);
    update();
    assert_eq!(scene.assert_exact("on the ground").absolute, 1);
    scene.go(scene.home, LEVEL_LOOK);
    update();
    assert_eq!(scene.assert_exact("the next move").relative, 1);
}

/// `ServerEntity.sendChanges` adds the motion of an entity that glides.
#[test]
fn a_gliding_player_sends_its_motion() {
    let _serial = support::serial();
    let scene = Scene::new(1_600);
    let entity = scene.player().get_entity();
    entity.set_fall_flying(true);
    let mut motions = 0;
    for step in 1..=10 {
        entity
            .velocity
            .store(Vector3::new(0.1 * f64::from(step), -0.1, 0.0));
        let place = scene
            .home
            .add_raw(0.7 * f64::from(step), -0.2 * f64::from(step), 0.0);
        scene.request(Some(place), Some([-90.0, 20.0]), false);
        update();
        motions += scene.assert_exact("on the glide").motion;
    }
    assert_eq!(motions, 10);
}

#[test]
fn a_sleeper_is_in_the_bed_and_beside_it() {
    let _serial = support::serial();
    let scene = Scene::new(1_800);
    let bed = BlockPos::floored_v(scene.home).add(3, 0, 1);
    scene.player().sleep(bed);
    scene.confirm_teleport();
    update();
    scene.assert_exact("in the bed");

    let in_bed = scene.player().position();
    for (offset, expected) in [
        (0.5, ClientMoveOutcome::Ignored),
        (3.0, ClientMoveOutcome::Rejected),
    ] {
        let place = in_bed.add_raw(offset, 0.0, 0.0);
        assert_eq!(scene.try_request(Some(place), None, true), expected);
        assert_eq!(scene.player().position(), in_bed, "{offset} blocks");
    }
    scene.confirm_teleport();

    // The player may move at once, also while its sleep timer runs out.
    scene.player().stop_sleep_in_bed(false, false);
    update();
    scene.assert_exact("out of the bed");
    scene.confirm_teleport();
    scene.go(scene.home, LEVEL_LOOK);
    update();
    scene.assert_exact("the next move");
}

#[test]
fn a_player_who_changes_its_world_comes_back_at_its_place() {
    let _serial = support::serial();
    let _runtime = support::RUNTIME.enter();
    let scene = Scene::new(2_000);
    let player = scene.player();
    let nether =
        support::server().create_world("player_moves_nether".to_owned(), Dimension::THE_NETHER);
    support::RUNTIME.block_on(player.teleport_world(nether, scene.home, None, None));
    update();
    assert!(scene.viewer.look().pos.is_none(), "in the other world");

    let place = scene.home.add_raw(2.2, 0.0, -1.3);
    support::RUNTIME.block_on(player.teleport_world(support::world(), place, None, None));
    player.set_client_loaded(true);
    scene.confirm_teleport();
    scene.pair();
    scene.assert_exact("back in the world");
    scene.go(scene.home, LEVEL_LOOK);
    update();
    scene.assert_exact("the next move");
}

/// The chunk tasks pair a viewer while the tracker sends a move. The viewer must not start from
/// the place before that move.
#[test]
fn a_viewer_that_pairs_during_a_move_does_not_drift() {
    let _serial = support::serial();
    let scene = Scene::new(2_200);
    let world = support::world();
    let tracked = scene.tracked();
    let mut walk = Walk::new(scene.home);
    for round in 0..300 {
        let moving = AtomicBool::new(true);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while moving.load(Ordering::Relaxed) {
                    tracked.remove_player(&scene.viewer.player);
                    tracked.add_pairing(&scene.viewer.player);
                }
            });
            for _ in 0..20 {
                scene.go(walk.next(scene.player().position()), LEVEL_LOOK);
                tracked.send_changes(&world);
            }
            moving.store(false, Ordering::Relaxed);
        });
        for _ in 0..2 {
            tracked.send_changes(&world);
        }
        scene.assert_exact(&format!("round {round}"));
    }
}
