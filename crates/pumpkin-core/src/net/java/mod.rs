use pumpkin_protocol::java::client::play::{
    CChunkBatchEnd, CChunkBatchStart, CCustomPayload, CPlayDisconnect,
};
use pumpkin_world::level::SyncChunk;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use std::{io::Write, sync::Arc};

use bytes::Bytes;
use crossbeam::atomic::AtomicCell;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::translation;
use pumpkin_protocol::java::server::play::{
    SAttack, SBlockEntityTagQuery, SBundleItemSelected, SChangeDifficulty, SChangeGameMode,
    SChatAck, SChatCommand, SChatCommandSigned, SChatMessage, SChunkBatch, SClickSlot,
    SClientCommand, SClientInformationPlay, SClientTickEnd, SCloseContainer, SCommandSuggestion,
    SConfigurationAcknowledged, SConfirmTeleport, SContainerButtonClick,
    SContainerSlotStateChanged, SCookieResponse as SPCookieResponse, SCustomPayload,
    SDebugSampleSubscription, SDebugSubscriptionRequest, SEditBook, SEntityTagQuery, SInteract,
    SJigsawGenerate, SLockDifficulty, SMoveVehicle, SPaddleBoat, SPickItemFromBlock, SPlaceRecipe,
    SPlayPingRequest, SPlayPong, SPlayResourcePack, SPlayerAbilities, SPlayerAction,
    SPlayerCommand, SPlayerInput, SPlayerLoaded, SPlayerPosition, SPlayerPositionRotation,
    SPlayerRotation, SPlayerSession, SRecipeBookChangeSettings, SRecipeBookSeenRecipe, SRenameItem,
    SSeenAdvancement, SSelectTrade, SSetBeacon, SSetCommandBlock, SSetCommandMinecart,
    SSetCreativeSlot, SSetGameRule, SSetHeldItem, SSetJigsawBlock, SSetPlayerGround,
    SSetStructureBlock, SSetTestBlock, SSpectateEntity, SSwingArm, STeleportToEntity,
    STestInstanceBlockAction, SUpdateSign, SUseItem, SUseItemOn,
};
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, EncodingKey, PacketDecodeError, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::{config::CConfigDisconnect, login::CLoginDisconnect},
        neoforge::{Accepted, SplitPacketPayload, SplitPacketReassembler},
        packet_decoder::TCPNetworkDecoder,
        packet_encoder::TCPNetworkEncoder,
    },
    ser::{NetworkReadExt, NetworkWriteExt, WritingError},
};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;
use tokio::{
    io::{AsyncRead, AsyncWrite, BufReader, BufWriter},
    sync::oneshot,
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing::{debug, error, warn};

/// The client-to-server half of a Java connection: a TCP socket, or an in-memory pipe when the
/// server is embedded in a client.
pub type JavaReadHalf = Box<dyn AsyncRead + Send + Sync + Unpin>;
/// The server-to-client half of a Java connection.
pub type JavaWriteHalf = Box<dyn AsyncWrite + Send + Sync + Unpin>;

pub mod chunk_data;
pub mod configuration_payloads;
pub mod configuration_tasks;
#[cfg(test)]
mod encoding_key_tests;
pub mod handshake;
pub mod login;
pub mod neoforge;
mod outgoing;
pub mod pending;
pub mod play;
pub mod recipe_helper;
pub mod status;
pub mod versions;

pub use chunk_data::{CChunkData, ChunkLightExt};
use outgoing::{DISCONNECT_FLUSH_TIMEOUT, OutgoingPacket, run_outgoing_packet_writer};
pub use versions::JavaVersions;

use arc_swap::ArcSwap;
use pending::PendingConnection;

use crate::entity::player::Player;
use crate::net::chunk_sender::{ChunkSendOutcome, DeliveryFailure};
use crate::net::{
    ClientPlatform, GameProfile, MAX_PENDING_BYTES, PacketRateLimiter, PlayerConfig,
    decrement_pending_bytes, java::neoforge::NegotiatedState,
};
use crate::plugin::api::events::world::chunk_send::ChunkSend;
use crate::plugin::guest_call::{self, GuestCall};
use crate::plugin::player::player_custom_payload::PlayerCustomPayloadEvent;
use crate::plugin::server::packet::PacketSentEvent;
use crate::{error::PumpkinError, server::Server};

/// Packet id followed by its payload, as the outgoing writer expects it.
fn frame_packet(packet_id: i32, payload: &[u8]) -> Option<Bytes> {
    let mut framed = Vec::with_capacity(5 + payload.len());
    framed.write_var_int(&VarInt(packet_id)).ok()?;
    framed.extend_from_slice(payload);
    Some(framed.into())
}

#[repr(C)]
/// The kinds that have failed once. A packet kind is a type name, and a connection sends a few
/// dozen kinds, so a list is enough.
#[derive(Default)]
struct FirstFailures(std::sync::Mutex<Vec<&'static str>>);

impl FirstFailures {
    /// Records a failure of the kind, and tells whether it is the first one.
    fn is_first(&self, kind: &'static str) -> bool {
        let mut kinds = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if kinds.contains(&kind) {
            false
        } else {
            kinds.push(kind);
            true
        }
    }
}

pub struct JavaClient {
    pub id: u64,
    /// The protocol the client speaks. Play packets are always encoded/decoded as
    /// `CURRENT_MC_VERSION`. Older clients are not admitted; the packet events are the hook
    /// for a plugin that converts them.
    pub version: AtomicCell<JavaMinecraftVersion>,
    /// The client's game profile information. Direct field (lock-free).
    pub gameprofile: GameProfile,
    /// The client's configuration settings. Lock-free `ArcSwap`.
    pub config: ArcSwap<PlayerConfig>,
    /// The Address used to connect to the Server, Sent in the Handshake. Direct field.
    pub server_address: String,
    /// The current connection state of the client (e.g., Handshaking, Status, Play).
    pub connection_state: AtomicCell<ConnectionState>,
    /// The client's IP address. Direct field (lock-free).
    pub address: SocketAddr,
    /// The client's brand or modpack information. Lock-free `ArcSwap`.
    pub brand: ArcSwap<Option<String>>,
    /// Associated player reference. Lock-free `ArcSwap`.
    pub player: ArcSwap<Option<Arc<Player>>>,
    /// A collection of tasks associated with this client. The tasks await completion when removing the client.
    tasks: TaskTracker,
    rt_handle: tokio::runtime::Handle,
    /// An notifier that is triggered when this client is closed.
    close_token: CancellationToken,
    /// Per-connection FIFO of serialized packets (vanilla Netty eventLoop).
    /// Unbounded like vanilla; `MAX_PENDING_BYTES` is the limit.
    outgoing_packet_queue_send: UnboundedSender<OutgoingPacket>,
    outgoing_packet_queue_recv: Option<UnboundedReceiver<OutgoingPacket>>,
    /// Tracks total buffered payload bytes in the outgoing queue.
    pub pending_bytes: Arc<AtomicUsize>,
    /// The kinds of packet that failed to encode on this connection, so each is logged once.
    failed_packet_kinds: FirstFailures,
    /// The packet encoder for outgoing packets.
    network_writer: std::sync::Mutex<Option<TCPNetworkEncoder<BufWriter<JavaWriteHalf>>>>,
    /// The packet decoder for incoming packets.
    network_reader: std::sync::Mutex<Option<TCPNetworkDecoder<BufReader<JavaReadHalf>>>>,
    /// Keep Alive:
    ///
    /// Whether we are waiting for a response after sending a keep alive packet.
    pub wait_for_keep_alive: AtomicBool,
    /// Set to `true` when any movement packet is received this tick.
    /// On `SClientTickEnd` (≥1.21.4), if still `false`, the player's known
    /// movement is zeroed (they stood still). Matches vanilla's `receivedMovementThisTick`.
    pub received_movement_this_tick: AtomicBool,
    /// The keep alive packet payload we send. The client should respond with the same id.
    pub keep_alive_id: AtomicCell<i64>,
    /// The last time we sent a keep alive packet.
    pub last_keep_alive_time: AtomicCell<Instant>,
    /// The last time any packet was received from the client.
    pub last_packet_time: AtomicCell<Instant>,
    /// Recent in-flight keep alive IDs with their sent timestamps.
    pub pending_keep_alives: std::sync::Mutex<Vec<(i64, Instant)>>,

    pub packet_sequence: AtomicI32,
    /// Block entities whose data must be re-sent right after the next block-change ACK.
    /// Sending it earlier is dropped by the client while the position is still predicted.
    pub pending_block_entity_resync: std::sync::Mutex<Vec<pumpkin_util::math::position::BlockPos>>,
    /// Packet rate limiter for incoming client packets.
    pub packet_limiter: PacketRateLimiter,
    /// ID of the last vehicle ridden by this player.
    pub last_vehicle_id: AtomicCell<Option<i32>>,
    /// Whether the player was floating on their last move packet.
    pub client_is_floating: AtomicBool,
    /// Consecutive ticks the player has been floating on foot.
    pub above_ground_tick_count: AtomicI32,
    /// Whether the player's controlled vehicle was floating on its last move packet.
    pub client_vehicle_is_floating: AtomicBool,
    /// Consecutive ticks the player has been floating a non-flying vehicle.
    pub above_ground_vehicle_tick_count: AtomicI32,
    /// Vanilla `suspendFlushingOnServerThread`.
    suspend_flushing: Arc<AtomicBool>,
    /// What the connection negotiated in the configuration phase. It never changes in play.
    negotiated: NegotiatedState,
}

impl JavaClient {
    #[must_use]
    pub fn from_pending(
        pending: PendingConnection,
        gameprofile: GameProfile,
        config: PlayerConfig,
        negotiated: NegotiatedState,
    ) -> Self {
        let (send, recv) = tokio::sync::mpsc::unbounded_channel();
        let mut network_writer = pending.network_writer;
        let split =
            SplitPacketPayload::is_declared(&negotiated.payload_setup, &negotiated.ad_hoc_channels);
        // A `JavaClient` exists only in play, so its parts are always play `custom_payload` packets.
        network_writer
            .set_split_payload_id(split.then(|| CCustomPayload::to_id(pending.version.load())));

        Self {
            id: pending.id,
            gameprofile,
            config: ArcSwap::from_pointee(config),
            server_address: pending.server_address,
            address: pending.address,
            connection_state: pending.connection_state,
            close_token: pending.close_token,
            tasks: TaskTracker::new(),
            rt_handle: tokio::runtime::Handle::current(),
            outgoing_packet_queue_send: send,
            outgoing_packet_queue_recv: Some(recv),
            pending_bytes: Arc::new(AtomicUsize::new(0)),
            failed_packet_kinds: FirstFailures::default(),
            version: pending.version,
            network_writer: std::sync::Mutex::new(Some(network_writer)),
            network_reader: std::sync::Mutex::new(Some(pending.network_reader)),
            brand: ArcSwap::from_pointee(pending.brand),
            player: ArcSwap::from_pointee(None),
            wait_for_keep_alive: AtomicBool::new(false),
            received_movement_this_tick: AtomicBool::new(false),
            keep_alive_id: AtomicCell::new(0),
            last_keep_alive_time: AtomicCell::new(Instant::now()),
            last_packet_time: AtomicCell::new(Instant::now()),
            pending_keep_alives: std::sync::Mutex::new(Vec::new()),
            packet_sequence: AtomicI32::new(-1),
            pending_block_entity_resync: std::sync::Mutex::new(Vec::new()),
            packet_limiter: pending.packet_limiter,
            last_vehicle_id: AtomicCell::new(None),
            client_is_floating: AtomicBool::new(false),
            above_ground_tick_count: AtomicI32::new(0),
            client_vehicle_is_floating: AtomicBool::new(false),
            above_ground_vehicle_tick_count: AtomicI32::new(0),
            suspend_flushing: Arc::new(AtomicBool::new(false)),
            negotiated,
        }
    }

    /// What the connection negotiated in the configuration phase.
    #[must_use]
    pub const fn negotiated_state(&self) -> &NegotiatedState {
        &self.negotiated
    }

    /// Vanilla `ServerCommonPacketListenerImpl.suspendFlushing`.
    pub fn suspend_flushing(&self) {
        self.suspend_flushing.store(true, Ordering::Release);
    }

    pub fn reset_flying_ticks(&self) {
        self.client_is_floating.store(false, Ordering::Relaxed);
        self.above_ground_tick_count.store(0, Ordering::Relaxed);
        self.client_vehicle_is_floating
            .store(false, Ordering::Relaxed);
        self.above_ground_vehicle_tick_count
            .store(0, Ordering::Relaxed);
    }

    /// Vanilla `resumeFlushing`: queue `flushChannel` then lift the hold.
    pub fn resume_flushing(&self) {
        self.flush_channel();
        self.suspend_flushing.store(false, Ordering::Release);
    }

    /// Flushes Channel even while suspended.
    pub fn flush_channel(&self) {
        if self
            .outgoing_packet_queue_send
            .send(OutgoingPacket::Flush)
            .is_err()
            && !self.close_token.is_cancelled()
        {
            warn!(
                "Failed to queue flush for client {}: channel closed",
                self.id
            );
            self.close();
        }
    }

    /// Drops the player again when joining failed.
    pub fn clear_player(&self) {
        self.player.store(Arc::new(None));
    }

    pub fn set_player(&self, player: Arc<Player>) {
        self.player.store(Arc::new(Some(player)));
    }

    pub async fn progress_player_packets(&self, player: &Arc<Player>, server: &Arc<Server>) {
        let Some(mut network_reader) = self
            .network_reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };

        let keep_alive_time = server.advanced_config.networking.java.keep_alive_time;
        let mut keep_alive_interval =
            tokio::time::interval(std::time::Duration::from_secs(keep_alive_time.max(1)));
        let timeout_duration =
            std::time::Duration::from_secs(keep_alive_time.saturating_mul(2).max(1));

        // Skip the immediate first tick so we don't send a keep-alive the exact millisecond they join
        keep_alive_interval.tick().await;

        let joins_split = neoforge::joins_split_packets(
            neoforge::detects_neoforge_clients(&server.basic_config),
            &self.negotiated.payload_setup,
            &self.negotiated.ad_hoc_channels,
        );
        // The parts are joined before the multiversion translation, so they carry the id of the
        // client's version.
        let mut split = joins_split.then(|| {
            let id = SCustomPayload::to_id(self.version.load());
            (id, SplitPacketReassembler::default())
        });

        loop {
            tokio::select! {
                // KEEP-ALIVE TIMER
                _ = keep_alive_interval.tick() => {
                    // Check if the client has timed out on keep-alive responses or no packet activity
                    let has_timed_out = {
                        let pending = self
                            .pending_keep_alives
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        pending.iter().any(|(_, send_time)| send_time.elapsed() > timeout_duration)
                    } || (self.wait_for_keep_alive.load(Ordering::Relaxed) && self.last_keep_alive_time.load().elapsed() > timeout_duration)
                      || (self.last_packet_time.load().elapsed() > timeout_duration);

                    if has_timed_out {
                        self.kick(pumpkin_macros::translate_cross!(translation::java::DISCONNECT_TIMEOUT, translation::bedrock::DISCONNECT_TIMEOUT)).await;
                        break;
                    }

                    let keep_alive_id = i64::from(
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as i32,
                    );

                    self.keep_alive_id.store(keep_alive_id);
                    self.wait_for_keep_alive.store(true, Ordering::Relaxed);
                    self.last_keep_alive_time.store(Instant::now());
                    {
                        let mut pending = self
                            .pending_keep_alives
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        pending.push((keep_alive_id, Instant::now()));
                        if pending.len() > 16 {
                            pending.remove(0);
                        }
                    }
                    let packet = pumpkin_protocol::java::client::play::CKeepAlive::new(keep_alive_id);
                    self.enqueue_client_packet(&packet).await;
                }

                () = self.close_token.cancelled() => {
                    break;
                }

                // INCOMING PACKETS
                packet_opt = self.get_packet_with_reader(&mut network_reader) => {
                    let Some(packet) = packet_opt else {
                        break;
                    };
                    self.last_packet_time.store(Instant::now());

                    if !self.packet_limiter.check_packet() {
                        warn!(
                            "Client {} ({}) exceeded packet rate limit (rate: {}/s)",
                            self.id,
                            self.gameprofile.name,
                            self.packet_limiter.max_rate()
                        );
                        self.kick(TextComponent::text(
                            server
                                .advanced_config
                                .networking
                                .java
                                .packet_limiter
                                .kick_message
                                .clone(),
                        ))
                        .await;
                        break;
                    }

                    if let Some(packet) = self.reassemble_split(split.as_mut(), packet).await
                        && !crate::plugin::network_events::handle_play_payload_on_network(
                            self, player, server, &packet,
                        )
                    {
                        player.inbound_packets.push(packet);
                    }
                }
            }
        }
    }

    /// Disconnects the client when `packet` has a negative id, and returns whether it did.
    ///
    /// Vanilla `IdDispatchCodec.decode` rejects a negative id. The id -1 also marks a synced task
    /// in the inbound queue of the player, so the queue must never get it from a client.
    async fn rejects_negative_packet_id(&self, packet: &RawPacket) -> bool {
        if packet.id >= 0 {
            return false;
        }
        warn!(
            "Client {} ({}) sent the unknown packet id {}",
            self.id, self.gameprofile.name, packet.id
        );
        self.kick(TextComponent::text(format!(
            "Received unknown packet id {}",
            packet.id
        )))
        .await;
        true
    }

    /// Joins the `neoforge:split` parts of the play phase; any other packet passes through. `None`
    /// while a split packet is incomplete, or after a broken one disconnected the client.
    async fn reassemble_split(
        &self,
        split: Option<&mut (i32, SplitPacketReassembler)>,
        packet: RawPacket,
    ) -> Option<RawPacket> {
        let Some((custom_payload_id, reassembler)) = split else {
            return Some(packet);
        };
        match reassembler.accept(packet, *custom_payload_id) {
            // Play decodes no `NeoForge` payload, so a joined packet needs no mark: the data of a
            // joined `custom_payload` reaches the plugins with any padding after it.
            Ok(accepted) => accepted.map(Accepted::into_packet),
            Err(err) => {
                let text = format!("Error while reading incoming packet {err}");
                self.kick(TextComponent::text(text)).await;
                None
            }
        }
    }

    pub async fn await_tasks(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    /// Spawns a task associated with this client. All tasks spawned with this method are awaited
    /// when the client. This means tasks should complete in a reasonable amount of time or select
    /// on `Self::await_close_interrupt` to cancel the task when the client is closed
    ///
    /// Returns an `Option<JoinHandle<F::Output>>`. If the client is closed, this returns `None`.
    pub fn spawn_task<F>(&self, task: F) -> Option<JoinHandle<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        if self.close_token.is_cancelled() {
            None
        } else {
            Some(self.tasks.spawn_on(task, &self.rt_handle))
        }
    }

    /// Queues the chunks and reports which were sent and why the others were not.
    pub async fn send_chunks(&self, chunks: &[SyncChunk]) -> ChunkSendOutcome {
        let mut outcome = ChunkSendOutcome::default();
        let player = self.player.load_full();
        let Some(player) = player.as_ref() else {
            return outcome;
        };
        let Some(server) = player.world().server.upgrade() else {
            return outcome;
        };

        let valid_chunks = ChunkSend::filter(&server, &player.world(), chunks).await;
        outcome.record_cancelled(chunks, &valid_chunks);
        if valid_chunks.is_empty() {
            return outcome;
        }
        let valid_positions: Vec<_> = valid_chunks
            .iter()
            .map(|chunk| Vector2::new(chunk.x, chunk.z))
            .collect();

        let key = self.encoding_key();
        let world = player.world();
        let (tx, rx) = oneshot::channel();
        server.compute_pool.spawn(move || {
            let mut serialized = Vec::with_capacity(valid_chunks.len());
            for chunk in valid_chunks {
                let pos = Vector2::new(chunk.x, chunk.z);
                let mut buf = Vec::with_capacity(32 * 1024);
                if let Err(err) = buf.write_var_int(&VarInt(CChunkData::to_id(CURRENT_MC_VERSION)))
                {
                    error!("Failed to write chunk data id: {err:?}");
                    serialized.push((pos, None));
                    continue;
                }
                if let Err(err) = CChunkData::new(&world, &chunk).write_packet_data(&mut buf, &key)
                {
                    error!("Failed to write chunk data: {err:?}");
                    serialized.push((pos, None));
                    continue;
                }
                serialized.push((pos, Some(Bytes::from(buf))));
            }
            let _ = tx.send(serialized);
        });

        let Ok(serialized) = rx.await else {
            // Encoding task died -> counts as an encode failure for every chunk
            outcome.failed.extend(
                valid_positions
                    .into_iter()
                    .map(|pos| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        };
        if serialized.iter().all(|(_, data)| data.is_none()) {
            outcome.failed.extend(
                serialized
                    .into_iter()
                    .map(|(pos, _)| (pos, DeliveryFailure::Unencodable)),
            );
            return outcome;
        }

        self.send_packet(&CChunkBatchStart).await;

        // One FIFO per connection: batch start/data/end stay in enqueue order.
        for (pos, chunk_data) in serialized {
            let Some(chunk_data) = chunk_data else {
                outcome.failed.push((pos, DeliveryFailure::Unencodable));
                continue;
            };
            if self.send_packet_now_data(chunk_data).await {
                outcome.sent.push(pos);
            } else {
                outcome.failed.push((pos, DeliveryFailure::Deferred));
            }
        }

        // Count only queued chunks -> a `PacketSentEvent` cancel drops one without closing.
        // A chunk that a guest call defers counts as sent before its event runs: a later cancel
        // leaves the count one too high (see `Self::deferring_guest_call`).
        self.send_packet(&CChunkBatchEnd::new(outcome.sent.len() as u16))
            .await;
        outcome
    }

    pub async fn enqueue_packet(&self, packet_data: Bytes) {
        self.enqueue_packet_data(packet_data).await;
    }

    #[allow(clippy::unused_async)]
    pub async fn enqueue_packet_data(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// Outbound choke point of all enqueue/send paths. `None` when the packet must be dropped.
    /// The returned extra packets must be queued right after the packet itself.
    fn reserve_pending_bytes(
        &self,
        packet_data: Bytes,
        observe: bool,
    ) -> Option<(Bytes, usize, Vec<Bytes>)> {
        if self.close_token.is_cancelled() {
            return None;
        }
        let (packet_data, extras) = self.translate_outgoing(packet_data, observe);
        let Some(packet_data) = packet_data else {
            // Extra packets still go out when the packet itself was cancelled.
            self.queue_extra_packets(extras);
            return None;
        };
        let packet_len = self.reserve_bytes(packet_data.len())?;
        Some((packet_data, packet_len, extras))
    }

    /// Adds `packet_len` to the pending bytes. `None` (and the connection closed) on overflow.
    fn reserve_bytes(&self, packet_len: usize) -> Option<usize> {
        // Reserve first, release again if it does not fit.
        let prev_bytes = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
        let new_bytes = prev_bytes.saturating_add(packet_len);

        if new_bytes > MAX_PENDING_BYTES {
            decrement_pending_bytes(&self.pending_bytes, packet_len);
            if !self.close_token.is_cancelled() {
                warn!(
                    "Client {} outbound packet buffer overflow ({} bytes > {} bytes). Closing connection.",
                    self.id, new_bytes, MAX_PENDING_BYTES
                );
                self.close();
            }
            return None;
        }
        Some(packet_len)
    }

    /// Queues packets a `PacketSentEvent` handler added, already in the client's format.
    fn queue_extra_packets(&self, extras: Vec<Bytes>) {
        for extra in extras {
            let Some(packet_len) = self.reserve_bytes(extra.len()) else {
                return;
            };
            if !self.queue_outgoing(OutgoingPacket::normal(extra), packet_len) {
                return;
            }
        }
    }

    /// `PacketSentEvent` for clients the multiversion plugin admitted below
    /// `CURRENT_MC_VERSION`: it gets the 26.3 id + payload and rewrites both.
    /// The packet is `None` when cancelled; the extra packets are sent either way.
    ///
    /// For clients on `CURRENT_MC_VERSION` the event is fired as a read-only observation
    /// (cancellable) for packets in the play state when `observe` is set, so packet-level
    /// plugins (anti-cheats, protocol libraries) see every outbound packet. `observe` is
    /// `false` for packets a plugin injected itself, to avoid echoing them back.
    fn translate_outgoing(&self, packet_data: Bytes, observe: bool) -> (Option<Bytes>, Vec<Bytes>) {
        let Some((player, server)) = self.packet_sent_target(observe) else {
            return (Some(packet_data), Vec::new());
        };
        let current_version = self.version.load() == CURRENT_MC_VERSION;

        let mut reader = &packet_data[..];
        let Ok(packet_id) = reader.get_var_int() else {
            return (Some(packet_data), Vec::new());
        };
        let payload = packet_data.slice(packet_data.len() - reader.len()..);
        let mut event = PacketSentEvent::new_raw(player, packet_id.0, payload);
        event = server.plugin_manager.fire_blocking(&server, event);

        let extras = event
            .extra_packets
            .iter()
            .filter_map(|(id, payload)| frame_packet(*id, payload))
            .collect();
        if event.cancelled {
            return (None, extras);
        }
        if current_version {
            return (Some(packet_data), extras);
        }
        (frame_packet(event.packet_id, &event.payload), extras)
    }

    /// The player and the server of the `PacketSentEvent` that a send fires, or `None` when the
    /// send fires no event.
    fn packet_sent_target(&self, observe: bool) -> Option<(Arc<Player>, Arc<Server>)> {
        if self.version.load() == CURRENT_MC_VERSION
            && (!observe || !matches!(self.connection_state.load(), ConnectionState::Play))
        {
            return None;
        }
        let player = self.player.load_full().as_ref().clone()?;
        let server = player.world().server.upgrade()?;
        server
            .plugin_manager
            .has_handlers::<PacketSentEvent>()
            .then_some((player, server))
    }

    /// The guest call that defers a send of this connection, and the player of the connection.
    /// `None`, and the send runs now, outside a guest call or when the send fires no
    /// `PacketSentEvent` that a Wasm plugin handles. A Wasm handler waits for the root permit that
    /// the guest call holds, so the event and the send run after the guest call.
    fn deferring_guest_call(&self, observe: bool) -> Option<(Arc<dyn GuestCall>, Arc<Player>)> {
        let call = guest_call::current()?;
        let (player, server) = self.packet_sent_target(observe)?;
        server
            .plugin_manager
            .has_wasm_handlers::<PacketSentEvent>()
            .then_some((call, player))
    }

    /// Moves the send to the deferred queue of the guest call that runs on this thread, and
    /// returns `true`. The queue keeps the order of the sends. Returns `false`, and defers
    /// nothing, when [`Self::deferring_guest_call`] finds no guest call.
    fn defer_in_guest_call(&self, packet_data: &Bytes, observe: bool) -> bool {
        let Some((call, player)) = self.deferring_guest_call(observe) else {
            return false;
        };
        let packet_data = packet_data.clone();
        call.defer(
            "packet send",
            Box::new(move || {
                if let ClientPlatform::Java(java) = player.client.as_ref() {
                    if observe {
                        java.try_enqueue_packet_data(packet_data);
                    } else {
                        java.try_enqueue_packet_data_unobserved(packet_data);
                    }
                }
            }),
        );
        true
    }

    pub fn try_enqueue_packet(&self, packet_data: Bytes) {
        self.try_enqueue_packet_data(packet_data);
    }

    /// `false` when the packet was dropped instead (cancelled, closed, buffer full). `true` also
    /// when a guest call deferred the send: see [`Self::defer_in_guest_call`].
    pub fn try_enqueue_packet_data(&self, packet_data: Bytes) -> bool {
        if self.defer_in_guest_call(&packet_data, true) {
            return true;
        }
        let Some((packet_data, packet_len, extras)) = self.reserve_pending_bytes(packet_data, true)
        else {
            return false;
        };
        let queued = self.queue_outgoing(OutgoingPacket::normal(packet_data), packet_len);
        if queued {
            self.queue_extra_packets(extras);
        }
        queued
    }

    /// Like [`Self::try_enqueue_packet_data`] but does not fire `PacketSentEvent` for
    /// current-version clients. For packets that a plugin already observed itself.
    pub fn try_enqueue_packet_data_unobserved(&self, packet_data: Bytes) -> bool {
        if self.defer_in_guest_call(&packet_data, false) {
            return true;
        }
        let Some((packet_data, packet_len, extras)) =
            self.reserve_pending_bytes(packet_data, false)
        else {
            return false;
        };
        let queued = self.queue_outgoing(OutgoingPacket::normal(packet_data), packet_len);
        if queued {
            self.queue_extra_packets(extras);
        }
        queued
    }

    /// Queues an already-formatted raw Java packet (`packet_id` + client-version `payload`)
    /// directly onto the wire queue without firing `PacketSentEvent`. In a guest call that defers
    /// the sends of this connection, the packet goes to the same queue, so that it keeps its place
    /// between the deferred sends. `true` also when the guest call deferred it.
    pub fn try_enqueue_raw_packet_direct(&self, packet_id: i32, payload: &[u8]) -> bool {
        if let Some((call, player)) = self.deferring_guest_call(true) {
            let payload = payload.to_vec();
            call.defer(
                "raw packet send",
                Box::new(move || {
                    if let ClientPlatform::Java(java) = player.client.as_ref() {
                        java.try_enqueue_raw_packet_direct(packet_id, &payload);
                    }
                }),
            );
            return true;
        }
        if self.close_token.is_cancelled() {
            return false;
        }
        let Some(packet_data) = frame_packet(packet_id, payload) else {
            return false;
        };
        let Some(packet_len) = self.reserve_bytes(packet_data.len()) else {
            return false;
        };
        self.queue_outgoing(OutgoingPacket::normal(packet_data), packet_len)
    }

    /// `false` once the writer is gone. Then the connection is closed.
    fn queue_outgoing(&self, packet: OutgoingPacket, packet_len: usize) -> bool {
        if self.outgoing_packet_queue_send.send(packet).is_ok() {
            return true;
        }
        decrement_pending_bytes(&self.pending_bytes, packet_len);
        // It is expected that the packet will fail if closed
        if !self.close_token.is_cancelled() {
            warn!(
                "Failed to add packet to the outgoing packet queue for client {}: channel closed",
                self.id
            );
            // Connection to the client closed since the stream is in an unknown state
            self.close();
        }
        false
    }

    pub async fn await_close_interrupt(&self) {
        self.close_token.cancelled().await;
    }

    pub async fn get_packet_with_reader(
        &self,
        network_reader: &mut TCPNetworkDecoder<BufReader<JavaReadHalf>>,
    ) -> Option<RawPacket> {
        tokio::select! {
            () = self.await_close_interrupt() => {
                debug!("Canceling player packet processing");
                None
            },
            packet_result = network_reader.get_raw_packet() => {
                match packet_result {
                    Ok(packet) => (!self.rejects_negative_packet_id(&packet).await).then_some(packet),
                    Err(err) => {
                        if !matches!(err, PacketDecodeError::ConnectionClosed) {
                            debug!("Failed to decode packet from client {}: {}", self.id, err);
                            let text = format!("Error while reading incoming packet {err}");
                            self.kick(TextComponent::text(text)).await;
                        }
                        None
                    }
                }
            }
        }
    }

    /// Disconnect packet for the current state. `None` in handshake/status.
    fn serialize_disconnect(&self, reason: &TextComponent) -> Option<Bytes> {
        match self.connection_state.load() {
            ConnectionState::Login => {
                // TextComponent implements Serialize and writes in bytes instead of String
                let packet = CLoginDisconnect::new(
                    serde_json::to_string(&reason.0).unwrap_or_else(|_| String::new()),
                );
                self.serialize_packet(&packet).ok()
            }
            ConnectionState::Config => {
                let packet = CConfigDisconnect::new(reason);
                self.serialize_packet(&packet).ok()
            }
            ConnectionState::Play => {
                let packet = CPlayDisconnect::new(reason);
                self.serialize_packet(&packet).ok()
            }
            _ => None,
        }
    }

    /// Sends the disconnect packet and closes the connection. In a guest call that defers the
    /// sends of this connection, the packet and the close run after the guest call.
    pub fn try_kick(&self, reason: &TextComponent) {
        // The kick defers when the sends of this connection defer, so that it does not overtake
        // them: `true`, although the disconnect packet itself fires no event on this version.
        if let Some((call, player)) = self.deferring_guest_call(true) {
            let reason = reason.clone();
            call.defer(
                "kick",
                Box::new(move || {
                    if let ClientPlatform::Java(java) = player.client.as_ref() {
                        java.try_kick(&reason);
                    }
                }),
            );
            return;
        }
        if let Some(data) = self
            .serialize_disconnect(reason)
            .and_then(|data| self.translate_outgoing(data, false).0)
        {
            let packet_len = data.len();
            let _ = self.pending_bytes.fetch_add(packet_len, Ordering::AcqRel);
            // The writer drains and flushes it after `close()`
            if self
                .outgoing_packet_queue_send
                .send(OutgoingPacket::normal(data))
                .is_err()
            {
                decrement_pending_bytes(&self.pending_bytes, packet_len);
                // Expected: the writer task is already gone.
                debug!(
                    "Disconnect packet for client {} dropped: outgoing packet queue closed",
                    self.id
                );
            }
        }
        let reason_text = reason.clone().get_text();
        warn!("Closing connection for {}: {reason_text}", self.id);
        self.close();
    }

    pub async fn kick(&self, reason: TextComponent) {
        self.kick_explicit(&reason, true).await;
    }

    /// Sends the disconnect packet when `send_packet`, then closes the connection. In a guest call
    /// that defers the sends of this connection, the packet and the close run after the guest
    /// call, so that the close does not drop the deferred packet. This call then returns before
    /// the connection closes.
    pub async fn kick_explicit(&self, reason: &TextComponent, send_packet: bool) {
        // Also without a packet: a close now would drop the sends that the guest call deferred.
        if let Some((call, player)) = self.deferring_guest_call(true) {
            let reason = reason.clone();
            let runtime = tokio::runtime::Handle::current();
            call.defer(
                "kick",
                Box::new(move || {
                    let ClientPlatform::Java(java) = player.client.as_ref() else {
                        return;
                    };
                    // The packet goes out in the order of the deferred sends. The wait for the
                    // flush runs on a task: a stalled peer does not hold the deferred queue.
                    let flushed = send_packet
                        .then(|| java.serialize_disconnect(&reason))
                        .flatten()
                        .and_then(|data| java.queue_with_completion(data, OutgoingPacket::flushed));
                    runtime.spawn(async move {
                        if let Some(flushed) = flushed {
                            let _ = tokio::time::timeout(DISCONNECT_FLUSH_TIMEOUT, flushed).await;
                        }
                        if let ClientPlatform::Java(java) = player.client.as_ref() {
                            java.close_for_kick(&reason);
                        }
                    });
                }),
            );
            return;
        }
        if send_packet && let Some(data) = self.serialize_disconnect(reason) {
            // Stalled peer: never flushes -> Close anyway.
            let _ = tokio::time::timeout(
                DISCONNECT_FLUSH_TIMEOUT,
                self.send_and_wait(data, OutgoingPacket::flushed),
            )
            .await;
        }
        self.close_for_kick(reason);
    }

    fn close_for_kick(&self, reason: &TextComponent) {
        let reason_text = reason.clone().get_text();
        warn!("Closing connection for {}: {reason_text}", self.id);
        self.close();
    }

    pub async fn send_packet_now(&self, packet: Bytes) {
        self.send_packet_now_data(packet).await;
    }

    /// Enqueue on the per-connection FIFO and wait until the writer has
    /// `write_frame`d into the `BufWriter`. Never waits for a TCP flush.
    /// `false` when the packet was dropped instead (cancelled, closed, buffer full).
    /// In a guest call that defers the sends of this connection, the packet goes to the deferred
    /// queue with the normal priority, and this call returns `true` without waiting for the write.
    pub async fn send_packet_now_data(&self, packet: Bytes) -> bool {
        self.send_and_wait(packet, OutgoingPacket::high_priority)
            .await
    }

    /// Enqueue and wait for the writer's completion, `Framed` or `Flushed` per `make`.
    /// `false` when the packet was dropped instead of queued. In a guest call that defers the
    /// sends of this connection, the packet goes to the deferred queue with the normal priority,
    /// and this call returns `true` without waiting for the write: see
    /// [`Self::deferring_guest_call`].
    async fn send_and_wait(
        &self,
        packet: Bytes,
        make: fn(Bytes, oneshot::Sender<()>) -> OutgoingPacket,
    ) -> bool {
        if self.defer_in_guest_call(&packet, true) {
            return true;
        }
        let Some(completion_rx) = self.queue_with_completion(packet, make) else {
            return false;
        };

        if completion_rx.await.is_err() && !self.close_token.is_cancelled() {
            // The outgoing packet task dropped before confirming the write.
            self.close();
        }
        true
    }

    /// Queues `packet`, made by `make`, and its extra packets. The receiver completes when the
    /// writer completes the packet. `None` when the packet was dropped instead of queued.
    fn queue_with_completion(
        &self,
        packet: Bytes,
        make: fn(Bytes, oneshot::Sender<()>) -> OutgoingPacket,
    ) -> Option<oneshot::Receiver<()>> {
        let (packet, packet_len, extras) = self.reserve_pending_bytes(packet, true)?;
        let (completion_tx, completion_rx) = oneshot::channel();
        if !self.queue_outgoing(make(packet, completion_tx), packet_len) {
            return None;
        }
        self.queue_extra_packets(extras);
        Some(completion_rx)
    }

    /// A bare version encodes display ids.
    pub fn write_packet_for_version<P: ClientPacket>(
        packet: &P,
        version: impl Into<EncodingKey>,
        write: impl Write,
    ) -> Result<(), WritingError> {
        pumpkin_protocol::java::packet_encoder::write_packet(packet, &version.into(), write)
    }

    pub fn serialize_packet_for_version<P: ClientPacket>(
        packet: &P,
        version: EncodingKey,
    ) -> Result<Bytes, WritingError> {
        pumpkin_protocol::java::packet_encoder::serialize_packet(packet, &version)
    }

    /// What packets for this connection are encoded for. Always `CURRENT_MC_VERSION`: older
    /// clients are converted per connection by the multiversion plugin.
    #[must_use]
    pub const fn encoding_key(&self) -> EncodingKey {
        EncodingKey::new(CURRENT_MC_VERSION, self.negotiated.content_ids)
    }

    /// The callers drop a packet that fails to encode. The first failure of each packet kind on
    /// a connection is logged.
    pub fn serialize_packet<P: ClientPacket>(&self, packet: &P) -> Result<Bytes, WritingError> {
        Self::serialize_packet_for_version(packet, self.encoding_key()).inspect_err(|error| {
            let kind = std::any::type_name::<P>();
            if self.failed_packet_kinds.is_first(kind) {
                tracing::warn!(
                    "Dropping {kind} for {}: it failed to encode: {error}. Later failures of \
                     this packet kind on this connection are not logged.",
                    self.gameprofile.name
                );
            }
        })
    }

    /// `false` when the packet was dropped instead (cancelled, closed, buffer full).
    pub fn try_send_packet<P: ClientPacket>(&self, packet: &P) -> bool {
        self.serialize_packet(packet)
            .is_ok_and(|data| self.try_enqueue_packet_data(data))
    }

    pub async fn send_packet<P: ClientPacket>(&self, packet: &P) {
        if let Ok(data) = self.serialize_packet(packet) {
            self.send_packet_now(data).await;
        }
    }

    pub async fn enqueue_client_packet<P: ClientPacket>(&self, packet: &P) {
        if let Ok(data) = self.serialize_packet(packet) {
            self.enqueue_packet(data).await;
        }
    }

    pub fn write_packet<P: ClientPacket>(
        &self,
        packet: &P,
        write: impl Write,
    ) -> Result<(), WritingError> {
        Self::write_packet_for_version(packet, self.encoding_key(), write)
    }

    /// Handles an incoming packet, routing it to the appropriate handler based on the current connection state.
    ///
    /// This function takes a `RawPacket` and routes it to the corresponding handler based on the current connection state.
    /// It supports the following connection states:
    ///
    /// - **Handshake:** Handles handshake packets.
    /// - **Status:** Handles status request and ping packets.
    /// - **Login/Transfer:** Handles login and transfer packets.
    /// - **Config:** Handles configuration packets.
    pub fn start_outgoing_packet_task(&mut self) {
        let Some(packet_receiver) = self.outgoing_packet_queue_recv.take() else {
            return;
        };
        let close_token = self.close_token.clone();
        let pending_bytes = self.pending_bytes.clone();
        let Some(writer) = self
            .network_writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };
        let id = self.id;
        let suspend_flushing = self.suspend_flushing.clone();
        self.spawn_task(async move {
            run_outgoing_packet_writer(
                packet_receiver,
                writer,
                close_token,
                suspend_flushing,
                pending_bytes,
                id,
            )
            .await;
        });
    }

    /// Closes the connection to the client.
    ///
    /// This function marks the connection as closed using an atomic flag. It's generally preferable
    /// to use the `kick` function if you want to send a specific message to the client explaining the reason for the closure.
    /// However, use `close` in scenarios where sending a message is not critical or might not be possible (e.g., sudden connection drop).
    ///
    /// # Notes
    ///
    /// This function does not attempt to send any disconnect packets to the client.
    /// Packets already queued are still written and flushed, bounded by `DISCONNECT_FLUSH_TIMEOUT`.
    pub fn close(&self) {
        self.close_token.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.close_token.is_cancelled()
    }

    #[expect(clippy::too_many_lines)]
    pub fn handle_play_packet(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<(), Box<dyn PumpkinError>> {
        // The multiversion plugin has converted older clients' packets to 26.3 by now.
        let version = CURRENT_MC_VERSION;

        let event_payload;
        let (packet_id, mut payload) = if server
            .plugin_manager
            .has_handlers::<crate::plugin::server::packet::PacketReceivedEvent>(
        ) {
            let mut event = crate::plugin::server::packet::PacketReceivedEvent::new(
                player.clone(),
                packet.id,
                packet.payload.clone(),
            );
            event = server.plugin_manager.fire_blocking(server, event);
            if event.cancelled {
                return Ok(());
            }
            event_payload = event.payload;
            (event.packet_id, &event_payload[..])
        } else {
            (packet.id, &packet.payload[..])
        };

        match packet_id {
            id if id == SConfirmTeleport::to_id(version) => {
                self.handle_confirm_teleport(
                    player,
                    &SConfirmTeleport::read(&mut payload, &version)?,
                );
            }
            id if id == SChangeGameMode::to_id(version) => {
                self.handle_change_game_mode(
                    player,
                    &SChangeGameMode::read(&mut payload, &version)?,
                );
            }
            id if id == SChatAck::to_id(version) => {
                let packet = SChatAck::read(&mut payload, &version)?;
                self.handle_chat_ack(player, &packet);
            }
            id if id == SChatCommand::to_id(version) => {
                let packet = SChatCommand::read(&mut payload, &version)?;
                let cmd = packet.command.to_string();
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatCommandSigned::to_id(version) => {
                let mut signed_payload = payload;
                let cmd =
                    if let Ok(signed) = SChatCommandSigned::read(&mut signed_payload, &version) {
                        signed.command.to_string()
                    } else {
                        SChatCommand::read(&mut payload, &version)?
                            .command
                            .to_string()
                    };
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatCommand { command: &cmd };
                        client
                            .handle_chat_command(&player_c, &server_c, &packet)
                            .await;
                    }
                });
            }
            id if id == SChatMessage::to_id(version) => {
                let packet = SChatMessage::read(&mut payload, &version)?;
                let msg = packet.message.to_string();
                let signature = packet.signature.map(<[u8]>::to_vec);
                let ack = packet.acknowledged.to_vec();
                let ts = packet.timestamp;
                let salt = packet.salt;
                let count = packet.message_count;
                let checksum = packet.checksum;
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        let packet = SChatMessage {
                            message: &msg,
                            timestamp: ts,
                            salt,
                            signature: signature.as_deref(),
                            message_count: count,
                            acknowledged: &ack,
                            checksum,
                        };
                        client
                            .handle_chat_message(&server_c, &player_c, packet)
                            .await;
                    }
                });
            }
            id if id == SClientInformationPlay::to_id(version) => {
                self.handle_client_information(
                    server,
                    player,
                    &SClientInformationPlay::read(&mut payload, &version)?,
                );
            }
            id if id == SClientCommand::to_id(version) => {
                self.handle_client_status(player, &SClientCommand::read(&mut payload, &version)?);
            }
            id if id == SPlayerInput::to_id(version) => {
                self.handle_player_input(
                    player,
                    &SPlayerInput::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SMoveVehicle::to_id(version) => {
                self.handle_move_vehicle(
                    player,
                    &SMoveVehicle::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPaddleBoat::to_id(version) => {
                self.handle_paddle_boat(player, &SPaddleBoat::read(&mut payload, &version)?);
            }
            id if id == SInteract::to_id(version) => {
                self.handle_interact(player, &SInteract::read(&mut payload, &version)?, server);
            }
            id if id == SBundleItemSelected::to_id(version) => {
                self.handle_bundle_item_selected(
                    player,
                    &SBundleItemSelected::read(&mut payload, &version)?,
                );
            }
            id if id == SAttack::to_id(version) => {
                self.handle_attack(player, &SAttack::read(&mut payload, &version)?, server);
            }
            id if id == STeleportToEntity::to_id(version) => {
                self.handle_teleport_to_entity(
                    player,
                    &STeleportToEntity::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == pumpkin_protocol::java::server::play::SKeepAlive::to_id(version) => {
                self.handle_keep_alive(
                    player,
                    &pumpkin_protocol::java::server::play::SKeepAlive::read(
                        &mut payload,
                        &version,
                    )?,
                );
            }
            id if id == SClientTickEnd::to_id(version) => {
                self.handle_client_tick_end(player);
            }
            id if id == STestInstanceBlockAction::to_id(version) => {
                self.handle_test_instance_block_action(
                    player,
                    &STestInstanceBlockAction::read(&mut payload, &version)?,
                );
            }
            id if id == SSetTestBlock::to_id(version) => {
                self.handle_set_test_block(player, &SSetTestBlock::read(&mut payload, &version)?);
            }
            id if id == SDebugSubscriptionRequest::to_id(version) => {
                self.handle_debug_subscription_request(
                    player,
                    &SDebugSubscriptionRequest::read(&mut payload, &version)?,
                );
            }
            id if id == SDebugSampleSubscription::to_id(version) => {
                self.handle_debug_sample_subscription(
                    player,
                    &SDebugSampleSubscription::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerPosition::to_id(version) => {
                self.handle_position(
                    player,
                    server,
                    &SPlayerPosition::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerPositionRotation::to_id(version) => {
                self.handle_position_rotation(
                    player,
                    server,
                    &SPlayerPositionRotation::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerRotation::to_id(version) => {
                self.handle_rotation(
                    player,
                    server,
                    &SPlayerRotation::read(&mut payload, &version)?,
                );
            }
            id if id == SSetPlayerGround::to_id(version) => {
                self.handle_player_ground(
                    player,
                    server,
                    &SSetPlayerGround::read(&mut payload, &version)?,
                );
            }
            id if id == SPickItemFromBlock::to_id(version) => {
                self.handle_pick_item_from_block(
                    player,
                    &SPickItemFromBlock::read(&mut payload, &version)?,
                );
            }
            id if id
                == pumpkin_protocol::java::server::play::SPickItemFromEntity::to_id(version) =>
            {
                self.handle_pick_item_from_entity(
                    player,
                    &pumpkin_protocol::java::server::play::SPickItemFromEntity::read(
                        &mut payload,
                        &version,
                    )?,
                );
            }
            id if id == SPlayerAbilities::to_id(version) => {
                self.handle_player_abilities(
                    player,
                    &SPlayerAbilities::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPlayerAction::to_id(version) => {
                self.handle_player_action(
                    player,
                    &SPlayerAction::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SSetCommandBlock::to_id(version) => {
                self.handle_set_command_block(
                    player,
                    &SSetCommandBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SSetJigsawBlock::to_id(version) => {
                self.handle_set_jigsaw_block(
                    player,
                    &SSetJigsawBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SJigsawGenerate::to_id(version) => {
                self.handle_jigsaw_generate(
                    player,
                    &SJigsawGenerate::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayerCommand::to_id(version) => {
                self.handle_player_command(
                    player,
                    &SPlayerCommand::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPlayerLoaded::to_id(version) => {
                Self::handle_player_loaded(player);
            }
            id if id == SPlayPingRequest::to_id(version) => {
                self.handle_play_ping_request(&SPlayPingRequest::read(&mut payload, &version)?);
            }
            id if id == SClickSlot::to_id(version) => {
                player.on_slot_click(SClickSlot::read(&mut payload, &version)?, server);
            }
            id if id == SContainerButtonClick::to_id(version) => {
                player.on_container_button_click(&SContainerButtonClick::read(
                    &mut payload,
                    &version,
                )?);
            }
            id if id == SSetHeldItem::to_id(version) => {
                self.handle_set_held_item(
                    server,
                    player,
                    &SSetHeldItem::read(&mut payload, &version)?,
                );
            }
            id if id == SSetCreativeSlot::to_id(version) => {
                self.handle_set_creative_slot(
                    player,
                    SSetCreativeSlot::read(&mut payload, &version)?,
                )?;
            }
            id if id == SSwingArm::to_id(version) => {
                self.handle_swing_arm(server, player, &SSwingArm::read(&mut payload, &version)?);
            }
            id if id == SUpdateSign::to_id(version) => {
                self.handle_sign_update(player, &SUpdateSign::read(&mut payload, &version)?);
            }
            id if id == SEditBook::to_id(version) => {
                self.handle_edit_book(player, &SEditBook::read(&mut payload, &version)?);
            }
            id if id == SUseItemOn::to_id(version) => {
                self.handle_use_item_on(
                    player,
                    &SUseItemOn::read(&mut payload, &version)?,
                    server,
                )?;
            }
            id if id == SUseItem::to_id(version) => {
                self.handle_use_item(player, &SUseItem::read(&mut payload, &version)?, server);
            }
            id if id == SCommandSuggestion::to_id(version) => {
                self.handle_command_suggestion(
                    player,
                    &SCommandSuggestion::read(&mut payload, &version)?,
                    server,
                );
            }
            id if id == SPCookieResponse::to_id(version) => {
                self.handle_cookie_response(&SPCookieResponse::read(&mut payload, &version)?);
            }
            id if id == SCloseContainer::to_id(version) => {
                let _ = SCloseContainer::read(&mut payload, &version)?;
                self.handle_close_container(player);
            }
            id if id == SChunkBatch::to_id(version) => {
                self.handle_chunk_batch(player, &SChunkBatch::read(&mut payload, &version)?);
            }
            id if id == SPlayerSession::to_id(version) => {
                let session = SPlayerSession::read(&mut payload, &version)?;
                let client_platform = player.client.clone();
                let player_c = player.clone();
                let server_c = server.clone();
                server.spawn_task(async move {
                    if let ClientPlatform::Java(client) = client_platform.as_ref() {
                        client
                            .handle_chat_session_update(&player_c, &server_c, session)
                            .await;
                    }
                });
            }
            id if id == SCustomPayload::to_id(version) => {
                let payload = SCustomPayload::read(&mut payload, &version)?;
                if crate::plugin::network_events::handle_play_payload(
                    player,
                    server,
                    payload.channel,
                    payload.data,
                ) {
                    return Ok(());
                }
                let channel_str = payload.channel.to_string();
                let event = PlayerCustomPayloadEvent::new(
                    player.clone(),
                    channel_str.clone(),
                    Bytes::copy_from_slice(payload.data),
                );
                server.plugin_manager.fire_blocking(server, event);

                if channel_str == "minecraft:register" {
                    if let Ok(channels_data) = std::str::from_utf8(payload.data) {
                        for ch in channels_data.split('\0') {
                            if !ch.is_empty() {
                                let mut reg_event = crate::plugin::api::events::player::player_register_channel::PlayerRegisterChannelEvent::new(
                                    player.clone(),
                                    ch.to_string(),
                                );
                                reg_event = server.plugin_manager.fire_blocking(server, reg_event);
                                let ch_event = crate::plugin::api::events::player::player_channel::PlayerChannelEvent {
                                    player: player.clone(),
                                    channel: ch.to_string(),
                                    cancelled: false,
                                };
                                server.plugin_manager.fire_blocking(server, ch_event);
                            }
                        }
                    }
                } else if channel_str == "minecraft:unregister"
                    && let Ok(channels_data) = std::str::from_utf8(payload.data)
                {
                    for ch in channels_data.split('\0') {
                        if !ch.is_empty() {
                            let mut unreg_event = crate::plugin::api::events::player::player_unregister_channel::PlayerUnregisterChannelEvent::new(
                                player.clone(),
                                ch.to_string(),
                            );
                            unreg_event = server.plugin_manager.fire_blocking(server, unreg_event);
                        }
                    }
                } else if channel_str == "minecraft:brand" {
                    use pumpkin_protocol::ser::NetworkReadSliceExt;
                    let mut brand_slice = payload.data;
                    if let Ok(brand) = brand_slice.get_str_bounded_borrowed(256) {
                        self.brand.store(Arc::new(Some(brand.to_string())));
                    }
                }
            }
            id if id == SRecipeBookChangeSettings::to_id(version) => {
                self.handle_recipe_book_change_settings(
                    server,
                    player,
                    &SRecipeBookChangeSettings::read(&mut payload, &version)?,
                );
            }
            id if id == SRecipeBookSeenRecipe::to_id(version) => {
                self.handle_recipe_book_seen_recipe(
                    server,
                    player,
                    &SRecipeBookSeenRecipe::read(&mut payload, &version)?,
                );
            }
            id if id == SRenameItem::to_id(version) => {
                player.on_rename_item(&SRenameItem::read(&mut payload, &version)?);
            }
            id if id == SPlaceRecipe::to_id(version) => {
                let packet = SPlaceRecipe::read(&mut payload, &version)?;
                self.handle_place_recipe(server, player, &packet);
            }
            id if id
                == pumpkin_protocol::java::server::play::SCustomClickAction::to_id(version) =>
            {
                let packet = pumpkin_protocol::java::server::play::SCustomClickAction::read(
                    &mut payload,
                    &version,
                )?;
                let event = crate::plugin::api::events::dialog::dialog_click_action::DialogClickActionEvent::new(
                    player.clone(),
                    packet.action_id.to_string(),
                    packet.payload.map(Bytes::copy_from_slice),
                );
                server.plugin_manager.fire_blocking(server, event);
            }
            id if id == SSelectTrade::to_id(version) => {
                self.handle_select_trade(player, &SSelectTrade::read(&mut payload, &version)?);
            }
            id if id == SSeenAdvancement::to_id(version) => {
                self.handle_seen_advancement(
                    player,
                    &SSeenAdvancement::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayResourcePack::to_id(version) => {
                self.handle_play_resource_pack_response(
                    server,
                    player,
                    &SPlayResourcePack::read(&mut payload, &version)?,
                );
            }
            id if id == SPlayPong::to_id(version) => {
                self.handle_play_pong(player, &SPlayPong::read(&mut payload, &version)?);
            }
            id if id == SLockDifficulty::to_id(version) => {
                self.handle_lock_difficulty(
                    server,
                    player,
                    &SLockDifficulty::read(&mut payload, &version)?,
                );
            }
            id if id == SChangeDifficulty::to_id(version) => {
                self.handle_change_difficulty(
                    server,
                    player,
                    &SChangeDifficulty::read(&mut payload, &version)?,
                );
            }
            id if id == SSetBeacon::to_id(version) => {
                self.handle_set_beacon(player, &SSetBeacon::read(&mut payload, &version)?);
            }
            id if id == SContainerSlotStateChanged::to_id(version) => {
                self.handle_container_slot_state_changed(
                    player,
                    &SContainerSlotStateChanged::read(&mut payload, &version)?,
                );
            }
            id if id == SSpectateEntity::to_id(version) => {
                self.handle_spectate_entity(
                    player,
                    &SSpectateEntity::read(&mut payload, &version)?,
                );
            }
            id if id == SSetCommandMinecart::to_id(version) => {
                self.handle_set_command_minecart(
                    player,
                    &SSetCommandMinecart::read(&mut payload, &version)?,
                );
            }
            id if id == SSetStructureBlock::to_id(version) => {
                self.handle_set_structure_block(
                    player,
                    &SSetStructureBlock::read(&mut payload, &version)?,
                );
            }
            id if id == SSetGameRule::to_id(version) => {
                self.handle_set_game_rule(player, &SSetGameRule::read(&mut payload, &version)?);
            }
            id if id == SBlockEntityTagQuery::to_id(version) => {
                self.handle_block_entity_tag_query(
                    player,
                    &SBlockEntityTagQuery::read(&mut payload, &version)?,
                );
            }
            id if id == SEntityTagQuery::to_id(version) => {
                self.handle_entity_tag_query(
                    player,
                    &SEntityTagQuery::read(&mut payload, &version)?,
                );
            }
            id if id == SConfigurationAcknowledged::to_id(version) => {
                self.handle_configuration_acknowledged(player);
            }
            _ => {
                warn!("Failed to handle player packet id {}", packet_id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod first_failure_tests {
    use super::FirstFailures;

    #[test]
    fn each_packet_kind_is_logged_once() {
        let failures = FirstFailures::default();
        assert!(failures.is_first("CSetContainerContent"));
        assert!(!failures.is_first("CSetContainerContent"));
        assert!(failures.is_first("CSetEquipment"));
        assert!(!failures.is_first("CSetEquipment"));
        assert!(!failures.is_first("CSetContainerContent"));
    }
}
