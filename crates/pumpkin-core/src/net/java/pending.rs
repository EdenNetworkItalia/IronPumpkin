use std::{
    net::SocketAddr,
    num::NonZero,
    sync::{Arc, Weak},
};

use bytes::Bytes;
use crossbeam::atomic::AtomicCell;
use pumpkin_config::networking::compression::CompressionInfo;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, PacketDecodeError, RawPacket, ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::config::{CConfigDisconnect, CPluginMessage},
        client::login::CLoginDisconnect,
        client::play::CPlayDisconnect,
        neoforge::{
            Accepted, NetworkPayloadSetup, SplitPacketPayload, SplitPacketReassembler,
            decode_payload,
        },
        packet_decoder::TCPNetworkDecoder,
        packet_encoder::TCPNetworkEncoder,
        server::config::{
            SAcceptCodeOfConduct, SAcknowledgeFinishConfig, SClientInformationConfig,
            SConfigCookieResponse, SConfigPong, SConfigResourcePack, SKeepAlive, SKnownPacks,
            SPluginMessage,
        },
    },
    packet::MultiVersionJavaPacket,
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt, ReadingError},
};
use pumpkin_util::{
    Hand, identifier::Identifier, text::TextComponent, version::JavaMinecraftVersion,
};
use tokio::{
    io::{BufReader, BufWriter},
    net::TcpStream,
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, warn};

use crate::{
    entity::player::{ChatMode, ParticleStatus},
    net::{
        EncryptionError, GameProfile, PacketHandlerResult, PacketRateLimiter, PlayerConfig,
        can_not_join,
    },
    plugin::server::{
        config_custom_payload::ConfigCustomPayloadEvent,
        packet::{JavaConnectionPacketReceivedEvent, JavaConnectionPacketSentEvent},
    },
    server::{
        Server,
        session_key_exchange::{SessionKeyExchange, StreamKeys},
    },
};

use super::{
    JavaClient, JavaReadHalf, JavaWriteHalf,
    configuration_tasks::{ConfigurationTasks, TaskReply, is_terminal_resource_pack_response},
    neoforge::{self, ClientChannels},
};

/// The channel of vanilla `BrandPayload`.
pub const BRAND_CHANNEL: &str = "minecraft:brand";

/// `BrandPayload.STREAM_CODEC`: `FriendlyByteBuf.readUtf()`, a `VarInt` byte length, then UTF-8 of
/// at most 32767 UTF-16 units, and nothing after it.
fn read_brand(data: &[u8], joined: bool) -> Result<String, ReadingError> {
    decode_payload(data, joined, |read| Ok(read.get_str_borrowed()?.to_owned()))
}

/// How long a connection may stay silent before login finishes.
///
/// Once a player is in game, [`JavaClient::progress_player_packets`] keeps the
/// connection honest with keep-alives. Nothing plays that role beforehand, and
/// accepted sockets have no TCP keep-alive either, so a peer that stops talking
/// without closing would otherwise hold its descriptor for the lifetime of the
/// server. The timer covers silence rather than the whole handshake: it is reset
/// on every packet, so a slow but progressing login is never cut off.
pub(crate) const HANDSHAKE_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub struct PendingConnection {
    pub id: u64,
    pub address: SocketAddr,
    pub server_address: String,
    pub version: AtomicCell<JavaMinecraftVersion>,
    pub connection_state: AtomicCell<ConnectionState>,
    pub close_token: CancellationToken,
    pub network_writer: TCPNetworkEncoder<BufWriter<JavaWriteHalf>>,
    pub network_reader: TCPNetworkDecoder<BufReader<JavaReadHalf>>,
    pub gameprofile: Option<GameProfile>,
    pub config: Option<PlayerConfig>,
    pub brand: Option<String>,
    pub packet_limiter: PacketRateLimiter,
    pub verify_token: Option<[u8; 4]>,
    pub session_key_exchange: Option<SessionKeyExchange>,
    pub vine_challenge: Option<[u8; 16]>,
    pub client_channels: ClientChannels,
    /// The `NeoForge` probe ping went out and its pong has not come back.
    pub neoforge_probe_pending: bool,
    /// The channels negotiated with a `NeoForge` client, like `ChannelAttributes.setPayloadSetup`.
    /// Empty for any other client.
    pub payload_setup: NetworkPayloadSetup,
    /// Which ids the client gets for custom content in play. `Real` only for a `NeoForge` client
    /// that completed the registry sync.
    pub content_ids: pumpkin_data::dynamic::ContentIds,
    /// The configuration tasks: filled after `update_enabled_features`, and each reply finishes
    /// the current task.
    pub configuration_tasks: ConfigurationTasks,
    /// Joins the `neoforge:split` parts the client sends in the configuration phase.
    split_reassembler: SplitPacketReassembler,
    /// Whether the packet in hand was joined from `neoforge:split` parts, so its payload can end
    /// with padding.
    pub(super) packet_joined: bool,
    pub velocity_message_id: Option<i32>,
    /// Whether a login was started. Used to reject a second `SLoginStart`, which
    /// would otherwise replace an already authenticated profile.
    pub login_started: bool,
    /// Whether `CLoginSuccess` has been sent, mirroring vanilla's
    /// `State::PROTOCOL_SWITCHING`. Login acknowledgement is only valid after it.
    pub login_success_sent: bool,
    /// The verified stream keys, switched on once the client answers `CApplyOptions`.
    pub pending_stream_keys: Option<StreamKeys>,
    /// Compression announced to the client, switched on at login acknowledgement.
    pub requested_compression: Option<CompressionInfo>,
    /// Whether the known packs exchange was started. It runs once, like a vanilla config task.
    pub known_packs_started: bool,
    /// Whether `CKnownPacks` was sent and its answer is still awaited.
    pub awaiting_known_packs: bool,
    /// Whether `CFinishConfig` was sent. `SAcknowledgeFinishConfig` is only valid after it.
    pub finish_config_sent: bool,
    /// For the connection packet events.
    server: Weak<Server>,
}

impl PendingConnection {
    #[must_use]
    pub fn new(
        tcp_stream: TcpStream,
        address: SocketAddr,
        id: u64,
        packet_limiter: PacketRateLimiter,
        server: Weak<Server>,
    ) -> Self {
        let (read, write) = tcp_stream.into_split();
        Self::from_transport(
            Box::new(read),
            Box::new(write),
            address,
            id,
            packet_limiter,
            server,
        )
    }

    /// A connection over any byte stream, such as the in-memory pipe of an integrated server.
    #[must_use]
    pub fn from_transport(
        read: JavaReadHalf,
        write: JavaWriteHalf,
        address: SocketAddr,
        id: u64,
        packet_limiter: PacketRateLimiter,
        server: Weak<Server>,
    ) -> Self {
        Self {
            id,
            address,
            server_address: String::new(),
            version: AtomicCell::new(CURRENT_MC_VERSION),
            connection_state: AtomicCell::new(ConnectionState::HandShake),
            close_token: CancellationToken::new(),
            network_writer: TCPNetworkEncoder::new(BufWriter::new(write)),
            network_reader: TCPNetworkDecoder::new(BufReader::new(read)),
            gameprofile: None,
            config: None,
            brand: None,
            packet_limiter,
            login_started: false,
            login_success_sent: false,
            known_packs_started: false,
            awaiting_known_packs: false,
            finish_config_sent: false,
            pending_stream_keys: None,
            requested_compression: None,
            verify_token: None,
            session_key_exchange: None,
            vine_challenge: None,
            client_channels: ClientChannels::default(),
            neoforge_probe_pending: false,
            payload_setup: NetworkPayloadSetup::default(),
            content_ids: pumpkin_data::dynamic::ContentIds::default(),
            configuration_tasks: ConfigurationTasks::default(),
            split_reassembler: SplitPacketReassembler::default(),
            packet_joined: false,
            velocity_message_id: None,
            server,
        }
    }

    pub fn close(&self) {
        self.close_token.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.close_token.is_cancelled()
    }

    pub async fn await_close_interrupt(&self) {
        self.close_token.cancelled().await;
    }

    pub async fn set_encryption(&mut self, keys: &StreamKeys) -> Result<(), EncryptionError> {
        // Drain all unencrypted outgoing bytes before switching the wire cipher.
        // A failed flush is fatal; the client must not see mixed wire modes.
        self.network_writer
            .flush()
            .await
            .map_err(|err| EncryptionError::UnencryptedFlushFailed(err.to_string()))?;
        self.network_writer
            .set_encryption(&keys.outbound_key, &keys.outbound_iv)
            .map_err(|_| EncryptionError::AlreadyEncrypted)?;
        self.network_reader
            .set_encryption(&keys.inbound_key, &keys.inbound_iv)
            .map_err(|_| EncryptionError::AlreadyEncrypted)?;
        Ok(())
    }

    pub fn set_compression(&mut self, compression: &CompressionInfo) {
        if compression.level > 9 {
            error!("Invalid compression level! Clients will not be able to read this!");
        }

        self.network_reader
            .set_compression(compression.threshold as usize);

        self.network_writer
            .set_compression((compression.threshold as usize, compression.level));
    }

    pub async fn get_packet(&mut self) -> Option<RawPacket> {
        let close_token = self.close_token.clone();
        let packet_result = tokio::select! {
            () = close_token.cancelled() => {
                debug!("Canceling pending connection packet processing");
                return None;
            },
            () = tokio::time::sleep(HANDSHAKE_IDLE_TIMEOUT) => {
                debug!(
                    "Client {} sent nothing for {}s before finishing login, dropping it",
                    self.id,
                    HANDSHAKE_IDLE_TIMEOUT.as_secs()
                );
                return None;
            },
            res = self.network_reader.get_raw_packet() => res,
        };

        match packet_result {
            Ok(packet) => Some(packet),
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

    /// The server of the connection, when it still runs.
    pub(crate) fn server_arc(&self) -> Option<Arc<Server>> {
        self.server.upgrade()
    }

    /// Server for the connection packet events, only for clients below 26.3 after handshake.
    fn translating_server(&self) -> Option<Arc<Server>> {
        if self.version.load() == CURRENT_MC_VERSION
            || self.connection_state.load() == ConnectionState::HandShake
        {
            return None;
        }
        self.server.upgrade()
    }

    /// Clients before 26.4 log in with RSA and a verify token instead of the key exchange.
    pub(super) fn uses_rsa_login(&self) -> bool {
        self.version.load() < JavaMinecraftVersion::V_26_4
    }

    /// The layout of the encryption request and response. The current packets have no field for
    /// the RSA verify token, so an RSA login uses 26.3's.
    pub(super) fn encryption_layout(&self) -> JavaMinecraftVersion {
        if self.uses_rsa_login() {
            JavaMinecraftVersion::V_26_3
        } else {
            CURRENT_MC_VERSION
        }
    }

    /// Encoded as `CURRENT_MC_VERSION`. `JavaConnectionPacketSentEvent` can rewrite it.
    pub async fn send_packet_now<P: ClientPacket>(&mut self, packet: &P) {
        self.send_packet_now_as(packet, CURRENT_MC_VERSION).await;
    }

    /// [`Self::send_packet_now`] with the packet encoded as `layout`.
    pub(super) async fn send_packet_now_as<P: ClientPacket>(
        &mut self,
        packet: &P,
        layout: JavaMinecraftVersion,
    ) {
        let mut packet_buf = Vec::new();
<<<<<<< HEAD
        let key = pumpkin_protocol::EncodingKey::new(CURRENT_MC_VERSION, self.content_ids);
        if let Err(err) = JavaClient::write_packet_for_version(packet, key, &mut packet_buf) {
=======
        if let Err(err) = JavaClient::write_packet_for_version(packet, layout, &mut packet_buf) {
>>>>>>> upstream/master
            error!("Failed to write packet: {err:?}");
            return;
        }
        let (payload, extras) = self.translate_outgoing(Bytes::from(packet_buf)).await;
        let split = self.connection_state.load() == ConnectionState::Config
            && SplitPacketPayload::is_declared(&self.payload_setup, &self.client_channels.ad_hoc);
        // The parts are written after `translate_outgoing`, in the client's version.
        self.network_writer
            .set_split_payload_id(split.then(|| CPluginMessage::to_id(self.version.load())));
        if let Some(payload) = payload
            && let Err(err) = self.network_writer.write_packet(payload).await
        {
            warn!("Failed to send packet to client {}: {}", self.id, err);
            self.close();
            return;
        }
        for extra in extras {
            if let Err(err) = self.network_writer.write_packet(extra).await {
                warn!("Failed to send extra packet to client {}: {}", self.id, err);
                self.close();
                return;
            }
        }
        if let Err(err) = self.network_writer.flush().await {
            warn!("Failed to flush packet for client {}: {}", self.id, err);
            self.close();
        }
    }

    fn frame_raw_packet(packet_id: i32, payload: &[u8]) -> Option<Bytes> {
        let mut framed = Vec::with_capacity(5 + payload.len());
        framed.write_var_int(&VarInt(packet_id)).ok()?;
        framed.extend_from_slice(payload);
        Some(framed.into())
    }

    /// `JavaConnectionPacketSentEvent` with the 26.3 packet. `(None, extras)` when cancelled.
    async fn translate_outgoing(&self, packet_data: Bytes) -> (Option<Bytes>, Vec<Bytes>) {
        let Some(server) = self.translating_server() else {
            return (Some(packet_data), Vec::new());
        };
        if !server
            .plugin_manager
            .has_handlers::<JavaConnectionPacketSentEvent>()
        {
            return (Some(packet_data), Vec::new());
        }

        let mut reader = &packet_data[..];
        let Ok(packet_id) = reader.get_var_int() else {
            return (Some(packet_data), Vec::new());
        };
        let payload = packet_data.slice(packet_data.len() - reader.len()..);
        let mut event = JavaConnectionPacketSentEvent::new(
            self.id,
            self.version.load(),
            self.connection_state.load(),
            packet_id.0,
            payload,
        );
        event = server.plugin_manager.fire(&server, event).await;
        let extras = event
            .extra_packets
            .iter()
            .filter_map(|(id, payload)| Self::frame_raw_packet(*id, payload))
            .collect();
        if event.cancelled {
            return (None, extras);
        }

        (
            Self::frame_raw_packet(event.packet_id, &event.payload),
            extras,
        )
    }

    /// `JavaConnectionPacketReceivedEvent` with the client's packet; handlers rewrite it to 26.3.
    /// `None` when cancelled.
    async fn translate_incoming(&self, packet: &RawPacket) -> Option<RawPacket> {
        let unchanged = || RawPacket {
            id: packet.id,
            payload: packet.payload.clone(),
        };
        let Some(server) = self.translating_server() else {
            return Some(unchanged());
        };
        if !server
            .plugin_manager
            .has_handlers::<JavaConnectionPacketReceivedEvent>()
        {
            return Some(unchanged());
        }

        let mut event = JavaConnectionPacketReceivedEvent::new(
            self.id,
            self.version.load(),
            self.connection_state.load(),
            packet.id,
            packet.payload.clone(),
        );
        event = server.plugin_manager.fire(&server, event).await;
        (!event.cancelled).then(|| RawPacket {
            id: event.packet_id,
            payload: event.payload,
        })
    }

    pub async fn kick(&mut self, reason: TextComponent) {
        match self.connection_state.load() {
            ConnectionState::Login => {
                self.send_packet_now(&CLoginDisconnect::new(
                    serde_json::to_string(&reason.0).unwrap_or_else(|_| String::new()),
                ))
                .await;
            }
            ConnectionState::Config => {
                self.send_packet_now(&CConfigDisconnect::new(&reason)).await;
            }
            ConnectionState::Play => {
                self.send_packet_now(&CPlayDisconnect::new(&reason)).await;
            }
            _ => {}
        }
        debug!("Closing connection for {}", self.id);
        self.close();
    }

    async fn read_haproxy_header(&mut self) -> bool {
        let Some(reader) = self.network_reader.reader_mut() else {
            return false;
        };
        let close_token = self.close_token.clone();
        let result = tokio::select! {
            () = close_token.cancelled() => {
                debug!("Canceling pending connection HAProxy header read");
                return false;
            },
            () = tokio::time::sleep(HANDSHAKE_IDLE_TIMEOUT) => {
                debug!(
                    "Client {} sent no HAProxy header for {}s, dropping it",
                    self.id,
                    HANDSHAKE_IDLE_TIMEOUT.as_secs()
                );
                return false;
            },
            res = crate::net::proxy::haproxy::read_header(reader) => res,
        };

        match result {
            Ok(Some(address)) => {
                debug!("Updated address from HAProxy header for client {}", self.id);
                self.address = address;
                true
            }
            Ok(None) => true,
            Err(err) => {
                debug!(
                    "Failed to read HAProxy header from client {}: {}",
                    self.id, err
                );
                false
            }
        }
    }

    pub async fn handle_login_sequence(&mut self, server: &Arc<Server>) -> PacketHandlerResult {
        if server.advanced_config.networking.proxy.enabled
            && server.advanced_config.networking.proxy.haproxy.enabled
            && !self.read_haproxy_header().await
        {
            return PacketHandlerResult::Stop;
        }

        // Like vanilla `Connection.channelRead0`, a closed connection handles nothing more,
        // including packets that were already buffered when the kick closed it.
        while let Some(packet) = self.get_packet().await
            && !self.is_closed()
        {
            if !self.packet_limiter.check_packet() {
                warn!(
                    "Pending client {} exceeded packet rate limit (rate: {}/s)",
                    self.id,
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
                return PacketHandlerResult::Stop;
            }

            match self.handle_packet(server, &packet).await {
                Ok(result) => {
                    if let Some(result) = result {
                        return result;
                    }
                }
                Err(error) => {
                    let text = format!("Error while reading incoming packet {error}");
                    debug!(
                        "Failed to read incoming packet with id {}: {}",
                        packet.id, error
                    );
                    self.kick(TextComponent::text(text)).await;
                }
            }
        }
        self.log_left_during_task();
        PacketHandlerResult::Stop
    }

    pub async fn handle_packet(
        &mut self,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<Option<PacketHandlerResult>, ReadingError> {
        let Some(packet) = self.translate_incoming(packet).await else {
            return Ok(None);
        };
        let packet = if self.connection_state.load() == ConnectionState::Config
            && neoforge::joins_split_packets(
                neoforge::detects_neoforge_clients(&server.basic_config),
                &self.payload_setup,
                &self.client_channels.ad_hoc,
            ) {
            // `translate_incoming` has turned the parts into 26.3 packets.
            let custom_payload_id = SPluginMessage::to_id(CURRENT_MC_VERSION);
            match self.split_reassembler.accept(packet, custom_payload_id)? {
                Some(accepted) => accepted,
                None => return Ok(None),
            }
        } else {
            Accepted::Whole(packet)
        };
        self.packet_joined = packet.is_joined();
        let packet = &packet.into_packet();
        match self.connection_state.load() {
            ConnectionState::HandShake => self.handle_handshake_packet(server, packet).await,
            ConnectionState::Status => self.handle_status_packet(server, packet).await,
            ConnectionState::Login | ConnectionState::Transfer => {
                self.handle_login_packet(server, packet).await
            }
            ConnectionState::Config => self.handle_config_packet(server, packet).await,
            ConnectionState::Play => Ok(None),
        }
    }

    async fn handle_handshake_packet(
        &mut self,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<Option<PacketHandlerResult>, ReadingError> {
        debug!("Handling handshake group");
        let mut payload = &packet.payload[..];
        match packet.id {
            0 => {
                self.handle_handshake(
                    server,
                    pumpkin_protocol::java::server::handshake::SHandShake::read(
                        &mut payload,
                        &CURRENT_MC_VERSION,
                    )?,
                )
                .await;
                Ok(None)
            }
            _ => Err(ReadingError::Message(format!(
                "Failed to handle packet id {} in Handshake State",
                packet.id
            ))),
        }
    }

    async fn handle_status_packet(
        &mut self,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<Option<PacketHandlerResult>, ReadingError> {
        debug!("Handling status group");
        let mut payload = &packet.payload[..];
        let version = CURRENT_MC_VERSION;

        match packet.id {
            id if id == pumpkin_protocol::java::server::status::SStatusRequest::to_id(version) => {
                self.handle_status_request(server).await;
                Ok(None)
            }
            id if id
                == pumpkin_protocol::java::server::status::SStatusPingRequest::to_id(version) =>
            {
                self.handle_ping_request(
                    pumpkin_protocol::java::server::status::SStatusPingRequest::read(
                        &mut payload,
                        &version,
                    )?,
                )
                .await;
                Ok(None)
            }
            _ => Err(ReadingError::Message(format!(
                "Failed to handle java client packet id {} in Status State",
                packet.id
            ))),
        }
    }

    async fn handle_login_packet(
        &mut self,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<Option<PacketHandlerResult>, ReadingError> {
        debug!("Handling login group");
        let mut payload = &packet.payload[..];
        let version = CURRENT_MC_VERSION;

        match packet.id {
            id if id == pumpkin_protocol::java::server::login::SLoginStart::to_id(version) => {
                Ok(self
                    .handle_login_start(
                        server,
                        pumpkin_protocol::java::server::login::SLoginStart::read(
                            &mut payload,
                            &version,
                        )?,
                    )
                    .await)
            }
            id if id
                == pumpkin_protocol::java::server::login::SEncryptionResponse::to_id(version) =>
            {
                Ok(self
                    .handle_encryption_response(
                        server,
                        pumpkin_protocol::java::server::login::SEncryptionResponse::read(
                            &mut payload,
                            &self.encryption_layout(),
                        )?,
                    )
                    .await)
            }
            id if id
                == pumpkin_protocol::java::server::login::SLoginPluginResponse::to_id(version) =>
            {
                Ok(self
                    .handle_plugin_response(
                        server,
                        pumpkin_protocol::java::server::login::SLoginPluginResponse::read(
                            &mut payload,
                            &version,
                        )?,
                    )
                    .await)
            }
            id if id
                == pumpkin_protocol::java::server::login::SLoginCookieResponse::to_id(version) =>
            {
                self.handle_login_cookie_response(
                    &pumpkin_protocol::java::server::login::SLoginCookieResponse::read(
                        &mut payload,
                        &version,
                    )?,
                );
                Ok(None)
            }
            id if id == pumpkin_protocol::java::server::login::SOptionsApplied::to_id(version) => {
                Ok(self.handle_options_applied(server).await)
            }
            id if id
                == pumpkin_protocol::java::server::login::SLoginAcknowledged::to_id(version) =>
            {
                Ok(self.handle_login_acknowledged(server).await)
            }
            _ => Err(ReadingError::Message(format!(
                "Failed to handle packet id {} in Login State",
                packet.id
            ))),
        }
    }

    async fn handle_config_packet(
        &mut self,
        server: &Arc<Server>,
        packet: &RawPacket,
    ) -> Result<Option<PacketHandlerResult>, ReadingError> {
        debug!("Handling config group");
        let mut payload = &packet.payload[..];
        let version = CURRENT_MC_VERSION;

        match packet.id {
            id if id == SClientInformationConfig::to_id(version) => {
                self.handle_client_information_config(SClientInformationConfig::read(
                    &mut payload,
                    &version,
                )?)
                .await;
                Ok(None)
            }
            id if id == SPluginMessage::to_id(version) => {
                self.handle_plugin_message(server, SPluginMessage::read(&mut payload, &version)?)
                    .await?;
                Ok(None)
            }
            id if id == SAcknowledgeFinishConfig::to_id(version) => {
<<<<<<< HEAD
                if !self
                    .finish_configuration_task(TaskReply::FinishConfiguration)
                    .await
                {
                    return Ok(Some(PacketHandlerResult::Stop));
=======
                if !self.finish_config_sent {
                    return Err(ReadingError::Message(
                        "Unexpected finish configuration acknowledgement".into(),
                    ));
>>>>>>> upstream/master
                }
                let Some(profile) = self.gameprofile.clone() else {
                    return Ok(Some(PacketHandlerResult::Stop));
                };
                let config = self.config.clone().unwrap_or_default();
                self.connection_state.store(ConnectionState::Play);
                if let Some(reason) = can_not_join(&profile, &self.address, server).await {
                    self.kick(reason).await;
                    Ok(Some(PacketHandlerResult::Stop))
                } else {
                    Ok(Some(PacketHandlerResult::ReadyToPlay(
                        profile,
                        config,
                        Box::new(self.take_negotiated_state()),
                    )))
                }
            }
            id if id == SKnownPacks::to_id(version) => {
<<<<<<< HEAD
                if self.finish_configuration_task(TaskReply::KnownPacks).await {
                    self.handle_known_packs(server).await;
                    self.run_configuration_tasks(server).await;
                }
=======
                if !std::mem::take(&mut self.awaiting_known_packs) {
                    return Err(ReadingError::Message(
                        "Unexpected known packs response".into(),
                    ));
                }
                self.handle_known_packs(server).await;
>>>>>>> upstream/master
                Ok(None)
            }
            id if id == SKeepAlive::to_id(version) => {
                let _keep_alive = SKeepAlive::read(&mut payload, &version)?;
                Ok(None)
            }
            id if id == SConfigResourcePack::to_id(version) => {
                self.handle_resource_pack_response(
                    server,
                    SConfigResourcePack::read(&mut payload, &version)?,
                )
                .await;
                Ok(None)
            }
            id if id == SConfigCookieResponse::to_id(version) => {
                self.handle_config_cookie_response(&SConfigCookieResponse::read(
                    &mut payload,
                    &version,
                )?);
                Ok(None)
            }
            id if id == SConfigPong::to_id(version) => {
                let pong = SConfigPong::read(&mut payload, &version)?;
                self.handle_neoforge_probe_pong(server, &pong).await;
                Ok(None)
            }
            id if id == SAcceptCodeOfConduct::to_id(version) => {
                let _accept = SAcceptCodeOfConduct::read(&mut payload, &version)?;
                Ok(None)
            }
            _ => Err(ReadingError::Message(format!(
                "Failed to handle packet id {} in Config State",
                packet.id
            ))),
        }
    }

    pub async fn handle_client_information_config(
        &mut self,
        client_information: SClientInformationConfig<'_>,
    ) {
        debug!("Handling client settings");
        if let (Ok(main_hand), Ok(chat_mode)) = (
            Hand::try_from(client_information.main_hand.0),
            ChatMode::try_from(client_information.chat_mode.0),
        ) {
            self.config = Some(PlayerConfig {
                locale: client_information.locale.to_string(),
                view_distance: NonZero::new(client_information.view_distance as u8)
                    .unwrap_or(NonZero::<u8>::MIN),
                chat_mode,
                chat_colors: client_information.chat_colors,
                skin_parts: client_information.skin_parts,
                main_hand,
                text_filtering: client_information.text_filtering,
                server_listing: client_information.server_listing,
                particle_status: ParticleStatus::from(client_information.particle_status.0),
            });
        } else {
            self.kick(TextComponent::text("Invalid hand or chat type"))
                .await;
        }
    }

    pub async fn handle_plugin_message(
        &mut self,
        server: &Arc<Server>,
        plugin_message: SPluginMessage<'_>,
    ) -> Result<(), ReadingError> {
        debug!("Handling plugin message");
        if plugin_message.channel == BRAND_CHANNEL {
            let brand = read_brand(plugin_message.data, self.packet_joined)?;
            debug!("Got a client brand {brand:?}");
            self.brand = Some(brand);
        } else if let Some(reply) = TaskReply::for_channel(plugin_message.channel)
            && neoforge::detects_neoforge_clients(&server.basic_config)
        {
            if self.finish_configuration_task(reply).await {
                self.handle_task_reply(reply, plugin_message.data).await?;
                self.run_configuration_tasks(server).await;
            }
        } else {
            let handled = neoforge::detects_neoforge_clients(&server.basic_config)
                && self
                    .handle_neoforge_payload(server, plugin_message.channel, plugin_message.data)
                    .await?;
            if !handled
                && crate::plugin::network_events::handle_configuration_payload(
                    self,
                    server,
                    plugin_message.channel,
                    plugin_message.data,
                )
                .await
            {
                return Ok(());
            }
            if !handled {
                debug!(
                    "Client {} sent a payload on unknown configuration channel {}",
                    self.id, plugin_message.channel
                );
            }
        }
        self.fire_config_custom_payload(server, &plugin_message)
            .await;
        Ok(())
    }

    /// Fires `ConfigCustomPayloadEvent` after the built-in handling, so handlers see the channels
    /// this payload declared and cannot change what the server does with it.
    async fn fire_config_custom_payload(
        &mut self,
        server: &Arc<Server>,
        plugin_message: &SPluginMessage<'_>,
    ) {
        if self.is_closed()
            || !server
                .plugin_manager
                .has_handlers::<ConfigCustomPayloadEvent>()
        {
            return;
        }
        let (player_name, player_uuid) = self
            .gameprofile
            .as_ref()
            .map(|profile| (profile.name.clone(), profile.id))
            .unwrap_or_default();
        let channels = &self.client_channels;
        let mut event = ConfigCustomPayloadEvent {
            connection_id: self.id,
            player_name,
            player_uuid,
            version: self.version.load(),
            connection_type: channels.connection_type,
            modded_channels: channels.modded.clone(),
            ad_hoc_channels: channels.ad_hoc.iter().cloned().collect(),
            channel: plugin_message.channel.to_string(),
            data: Bytes::copy_from_slice(plugin_message.data),
            responses: Vec::new(),
        };
        event = server.plugin_manager.fire(server, event).await;
        for (channel, data) in event.responses {
            if self.is_closed() {
                break;
            }
            self.send_custom_payload(&channel, &data).await;
        }
    }

    /// Sends a custom payload with the configuration-phase `CPluginMessage`.
    ///
    /// A payload on a channel that is not a valid identifier is dropped with a warning.
    pub async fn send_custom_payload(&mut self, channel: &str, data: &[u8]) {
        if Identifier::parse(channel).is_err() {
            warn!(
                "Dropping a custom payload for client {} on invalid channel {channel}",
                self.id
            );
            return;
        }
        self.send_packet_now(&CPluginMessage::new(channel, data))
            .await;
    }

    pub async fn handle_resource_pack_response(
        &mut self,
        server: &Server,
        packet: SConfigResourcePack,
    ) {
        use pumpkin_protocol::java::server::config::ResourcePackResponseResult;
        let result = packet.response_result();
        if let ResourcePackResponseResult::Unknown(_) = result {
            // Vanilla fails to decode an action it does not know and disconnects.
            self.kick(TextComponent::text("Invalid resource pack response"))
                .await;
            return;
        }
        if !is_terminal_resource_pack_response(&result)
            || !self
                .finish_configuration_task(TaskReply::ResourcePack)
                .await
        {
            return;
        }
        let force = server.advanced_config.resource_pack.java.force;
        let kick_reason = match result {
            ResourcePackResponseResult::Declined if force => {
                Some("Required resource pack was declined")
            }
            ResourcePackResponseResult::DownloadFail if force => {
                Some("Failed to download resource pack")
            }
            ResourcePackResponseResult::InvalidUrl => Some("Invalid resource pack URL"),
            ResourcePackResponseResult::ReloadFailed => Some("Failed to reload resource pack"),
            _ => None,
        };
        if let Some(reason) = kick_reason {
            self.kick(TextComponent::text(reason)).await;
        } else {
            self.run_configuration_tasks(server).await;
        }
    }

    pub fn handle_config_cookie_response(&self, packet: &SConfigCookieResponse<'_>) {
        debug!(
            "Received cookie_response[config]: key: \"{}\", payload_length: \"{:?}\"",
            packet.key,
            packet.payload.as_ref().map(|p| p.len())
        );
    }
}

#[cfg(test)]
#[path = "pending_ironpumpkin_tests.rs"]
mod tests;
