//! The `IronPumpkin` host side of the mod network API: the payload registration step, the
//! per-channel dispatch of the configuration and play payloads, the mod configuration tasks and
//! the send helpers.
//!
//! The upstream files only call into this module: `NetworkRegistry` keeps the registered
//! channels in [`ModPayloads`], `pending.rs` hands the configuration payloads to
//! [`handle_configuration_payload`], the play packet handler and the connection task hand the play
//! payloads to [`handle_play_payload`] and [`handle_play_payload_on_network`], and the
//! configuration task queue fires [`RegisterConfigurationTasksEvent`] through
//! [`register_configuration_tasks`] and runs a mod task through [`run_mod_task`].

use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use pumpkin_data::translation;
use pumpkin_protocol::{
    ServerPacket,
    codec::var_int::VarInt,
    java::{
        client::play::CCustomPayload, packet_decoder::TCPNetworkDecoder,
        server::play::SCustomPayload,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkWriteExt,
};
use pumpkin_util::{
    identifier::Identifier,
    math::{vector2::Vector2, vector3::Vector3},
    text::TextComponent,
};
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{debug, error, info};

use crate::{
    entity::{EntityBase, player::Player},
    net::{
        DisconnectReason,
        java::{
            JavaClient, JavaReadHalf,
            configuration_tasks::TaskReply,
            neoforge::{ConnectionType, EMULATED_NEOFORGE_VERSION, NegotiatedState},
            pending::{HANDSHAKE_IDLE_TIMEOUT, PendingConnection},
        },
    },
    plugin::api::events::network::{
        ConnectionProtocol, CustomConfigurationTask, HandlerThread, NegotiatedChannels,
        NegotiationWork, NetworkError, PacketFlow, PayloadActions, PayloadContext, PayloadHandler,
        PayloadRegistration, PlayerNegotiationEvent, RegisterConfigurationTasksEvent,
        RegisterPayloadHandlersEvent, TaskContext,
    },
    server::Server,
    world::{World, entity_tracker::TrackedEntity},
};

/// A channel that a mod registered for one protocol.
struct ModPayload {
    flow: Option<PacketFlow>,
    optional: bool,
    thread: HandlerThread,
    handler: Option<PayloadHandler>,
}

#[derive(Default)]
struct ByProtocol {
    configuration: HashMap<String, ModPayload>,
    play: HashMap<String, ModPayload>,
    /// Whether a play channel has a handler on [`HandlerThread::Network`].
    play_network: bool,
}

/// The channels of the mods with their handlers, like `NetworkRegistry.PAYLOAD_REGISTRATIONS`
/// and `SERVERBOUND_HANDLERS`. Empty until the registration step, and fixed after it.
#[derive(Default)]
pub struct ModPayloads(OnceLock<ByProtocol>);

impl ModPayloads {
    fn get(&self, protocol: ConnectionProtocol, channel: &str) -> Option<&ModPayload> {
        let by_protocol = self.0.get()?;
        match protocol {
            ConnectionProtocol::Configuration => by_protocol.configuration.get(channel),
            ConnectionProtocol::Play => by_protocol.play.get(channel),
            _ => None,
        }
    }

    fn has_play_network_handlers(&self) -> bool {
        self.0
            .get()
            .is_some_and(|by_protocol| by_protocol.play_network)
    }
}

/// The configuration tasks that mods registered for one connection, in registration order.
#[derive(Default, Clone)]
pub struct ModTasks(Vec<Arc<dyn CustomConfigurationTask>>);

impl ModTasks {
    /// Adds `task` and returns its index.
    pub(crate) fn push(&mut self, task: Arc<dyn CustomConfigurationTask>) -> usize {
        self.0.push(task);
        self.0.len() - 1
    }

    pub(crate) fn get(&self, index: usize) -> Option<Arc<dyn CustomConfigurationTask>> {
        self.0.get(index).cloned()
    }
}

impl fmt::Debug for ModTasks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|task| task.task_type()))
            .finish()
    }
}

/// The channels that the payload registration step registered, for a later server of the same
/// process.
#[derive(Clone, Default)]
pub struct ModChannels(Arc<[PayloadRegistration]>);

/// The payload registration step, once per process.
///
/// It fires [`RegisterPayloadHandlersEvent`] when a handler listens, then offers the registered
/// channels in the negotiation of `server` and keeps their handlers. It runs before the synced
/// configs load, as `NetworkRegistry.setup` does on `NeoForge`. It returns the channels, which a
/// later server of the process gets through [`add_payload_handlers`]. A second call on one
/// server does nothing.
pub async fn register_payload_handlers(server: &Arc<Server>) -> ModChannels {
    if has_payload_handlers(server) {
        return ModChannels::default();
    }
    let registrations = if server
        .plugin_manager
        .has_handlers::<RegisterPayloadHandlersEvent>()
    {
        let mut taken = BTreeSet::new();
        for protocol in [ConnectionProtocol::Configuration, ConnectionProtocol::Play] {
            for registration in server.network_registry.registrations(protocol).await {
                taken.insert((protocol, registration.id));
            }
        }
        let mut event = RegisterPayloadHandlersEvent::new(taken);
        event = server.plugin_manager.fire(server, event).await;
        event.close()
    } else {
        Vec::new()
    };
    ModChannels(set_payload_handlers(server, registrations).await.into())
}

/// Gives `server` the channels and handlers of an earlier payload registration step.
///
/// It does not fire [`RegisterPayloadHandlersEvent`]: `NeoForge` keeps one network registry for
/// every server of the process. A second call on one server does nothing.
pub async fn add_payload_handlers(server: &Arc<Server>, channels: &ModChannels) {
    set_payload_handlers(server, channels.0.to_vec()).await;
}

/// Whether `server` already has its payload handlers. Logs an error if it has.
fn has_payload_handlers(server: &Server) -> bool {
    let set = server.network_registry.mod_payloads.0.get().is_some();
    if set {
        error!("[ironpumpkin] the payload handlers are registered once");
    }
    set
}

/// Registers `registrations` on `server` and returns the ones it accepted.
async fn set_payload_handlers(
    server: &Arc<Server>,
    registrations: Vec<PayloadRegistration>,
) -> Vec<PayloadRegistration> {
    if has_payload_handlers(server) {
        return Vec::new();
    }
    let mut by_protocol = ByProtocol::default();
    let mut accepted = Vec::with_capacity(registrations.len());
    for registration in registrations {
        if let Err(err) = server
            .network_registry
            .register(
                registration.id.clone(),
                registration.protocols,
                registration.flow,
                &registration.version,
                registration.optional,
            )
            .await
        {
            error!("[ironpumpkin] {err}");
            continue;
        }
        add(&mut by_protocol, &registration);
        accepted.push(registration);
    }
    if server
        .network_registry
        .mod_payloads
        .0
        .set(by_protocol)
        .is_err()
    {
        error!("[ironpumpkin] the payload handlers are registered once");
        accepted.clear();
    }
    accepted
}

fn add(by_protocol: &mut ByProtocol, registration: &PayloadRegistration) {
    let channel = registration.id.to_string();
    for protocol in registration.protocols {
        let payload = ModPayload {
            flow: registration.flow,
            optional: registration.optional,
            thread: registration.thread,
            handler: registration.handler.clone(),
        };
        match protocol {
            ConnectionProtocol::Configuration => {
                by_protocol.configuration.insert(channel.clone(), payload);
            }
            ConnectionProtocol::Play => {
                by_protocol.play_network |=
                    registration.thread == HandlerThread::Network && registration.handler.is_some();
                by_protocol.play.insert(channel.clone(), payload);
            }
            _ => {}
        }
    }
}

/// The `multiplayer.disconnect.incompatible` reason of `NetworkRegistry.handleModdedPayload`.
fn incompatible(detail: &str) -> TextComponent {
    TextComponent::translate(
        translation::java::MULTIPLAYER_DISCONNECT_INCOMPATIBLE,
        [TextComponent::text(format!(
            "NeoForge {EMULATED_NEOFORGE_VERSION} ({detail})"
        ))],
    )
}

/// What the dispatch does with a payload on a mod channel.
enum Route<'a> {
    /// Not a mod channel of this protocol: the plugin events get it.
    NotModded,
    /// A client-bound channel: `getCodec` refuses to decode it, so the server drops it.
    Discarded,
    /// The client cannot send on the channel: disconnect with this reason.
    Refused(TextComponent),
    Handle(&'a PayloadHandler, HandlerThread),
}

/// `NetworkRegistry.getCodec` and `handleModdedPayload`: the channel must be negotiated, or be
/// optional, which makes it readable ad hoc. The checks run in the order of `handleModdedPayload`:
/// the channel, then the handler.
fn route<'a>(
    server: &'a Server,
    protocol: ConnectionProtocol,
    channel: &str,
    negotiated: &NegotiatedChannels<'_>,
) -> Route<'a> {
    let Some(payload) = server.network_registry.mod_payloads.get(protocol, channel) else {
        return Route::NotModded;
    };
    if payload.flow == Some(PacketFlow::Clientbound) {
        return Route::Discarded;
    }
    let is_negotiated = Identifier::parse(channel).is_ok_and(|id| {
        negotiated
            .payload_setup
            .channels
            .get(&protocol)
            .is_some_and(|channels| channels.contains_key(&id))
    });
    if !is_negotiated && !payload.optional {
        return Route::Refused(incompatible(&format!("No Channel for {channel}")));
    }
    let Some(handler) = payload.handler.as_ref() else {
        return Route::Refused(incompatible(&format!("No Handler for {channel}")));
    };
    Route::Handle(handler, payload.thread)
}

/// The channels of a connection in the configuration phase.
const fn configuring_channels(connection: &PendingConnection) -> NegotiatedChannels<'_> {
    NegotiatedChannels {
        connection_type: connection.client_channels.connection_type,
        payload_setup: &connection.payload_setup,
        common: &connection.client_channels.common,
        ad_hoc: &connection.client_channels.ad_hoc,
    }
}

/// The channels a player negotiated before play.
#[must_use]
pub const fn negotiated_channels(state: &NegotiatedState) -> NegotiatedChannels<'_> {
    NegotiatedChannels {
        connection_type: state.connection_type,
        payload_setup: &state.payload_setup,
        common: &state.common_channels,
        ad_hoc: &state.ad_hoc_channels,
    }
}

/// Hands a configuration payload on a mod channel to the handler of its channel. Returns false
/// for any other channel, which the plugin events then get.
pub(crate) async fn handle_configuration_payload(
    connection: &mut PendingConnection,
    server: &Server,
    channel: &str,
    data: &[u8],
) -> bool {
    // `handleModdedPayload` finds no payload setup until the client's `neoforge:register` reply,
    // or until the probe pong for a client that did not answer the probe.
    let no_payload_setup = connection.neoforge_probe_pending
        && connection.client_channels.connection_type != ConnectionType::NeoForge;
    let negotiated = configuring_channels(connection);
    let actions = match route(
        server,
        ConnectionProtocol::Configuration,
        channel,
        &negotiated,
    ) {
        Route::NotModded => return false,
        // `getCodec` drops it at decode, before `handleModdedPayload` checks the payload setup.
        Route::Discarded => {
            debug!(
                "Client {} sent a payload on the client-bound channel {channel}",
                connection.id
            );
            return true;
        }
        _ if no_payload_setup => {
            info!(
                "Client {} sent the modded payload {channel} before the channel negotiation, disconnecting",
                connection.id
            );
            connection.kick(incompatible("No Payload Setup")).await;
            return true;
        }
        Route::Refused(reason) => {
            info!(
                "Client {} sent the modded payload {channel} on a channel it did not negotiate, disconnecting",
                connection.id
            );
            connection.kick(reason).await;
            return true;
        }
        Route::Handle(handler, thread) => {
            let mut context = PayloadContext::new(
                channel,
                ConnectionProtocol::Configuration,
                thread,
                None,
                negotiated,
            );
            handler(data, &mut context);
            context.into_actions()
        }
    };
    for (reply_channel, reply) in actions.replies {
        if connection.is_closed() {
            return true;
        }
        connection.send_custom_payload(&reply_channel, &reply).await;
    }
    if let Some(reason) = actions.disconnect {
        connection.kick(reason).await;
        return true;
    }
    for task_type in actions.finished {
        if !connection
            .finish_configuration_task(TaskReply::ModTask(task_type))
            .await
        {
            return true;
        }
        connection.run_configuration_tasks(server).await;
    }
    true
}

/// Hands a play payload on a mod channel to the handler of its channel, on the world tick of the
/// player. Returns false for any other channel, which the plugin events then get.
pub(crate) fn handle_play_payload(
    player: &Arc<Player>,
    server: &Server,
    channel: &str,
    data: &[u8],
) -> bool {
    let state = player.negotiated_state();
    let negotiated = negotiated_channels(state);
    let actions = match route(server, ConnectionProtocol::Play, channel, &negotiated) {
        Route::NotModded => return false,
        Route::Discarded => return true,
        Route::Refused(reason) => {
            info!(
                "{} sent the modded payload {channel} on a channel it did not negotiate, disconnecting",
                player.gameprofile.name
            );
            player.kick(DisconnectReason::Kicked, &reason);
            return true;
        }
        Route::Handle(handler, thread) => {
            let mut context = PayloadContext::new(
                channel,
                ConnectionProtocol::Play,
                thread,
                Some(player),
                negotiated,
            );
            let _wait = crate::server::PluginWait::start();
            handler(data, &mut context);
            context.into_actions()
        }
    };
    apply_play_actions(player, actions);
    true
}

fn apply_play_actions(player: &Player, actions: PayloadActions) {
    for (channel, data) in actions.replies {
        player.try_send_client_packet(&CCustomPayload::new(&channel, &data));
    }
    if let Some(reason) = actions.disconnect {
        player.kick(DisconnectReason::Kicked, &reason);
    }
}

/// Hands a play payload to its mod handler on the connection task.
///
/// Only a channel whose handler runs on [`HandlerThread::Network`] is handled here. Returns false
/// for any other packet, which goes to the world tick of the player.
pub(crate) fn handle_play_payload_on_network(
    client: &JavaClient,
    player: &Arc<Player>,
    server: &Server,
    packet: &pumpkin_protocol::RawPacket,
) -> bool {
    if !server
        .network_registry
        .mod_payloads
        .has_play_network_handlers()
        || packet.id != SCustomPayload::to_id(client.version.load())
    {
        return false;
    }
    let Ok(payload) = SCustomPayload::read(&mut &packet.payload[..], &client.version.load()) else {
        return false;
    };
    if server
        .network_registry
        .mod_payloads
        .get(ConnectionProtocol::Play, payload.channel)
        .is_none_or(|mod_payload| mod_payload.thread != HandlerThread::Network)
    {
        return false;
    }
    handle_play_payload(player, server, payload.channel, payload.data)
}

/// Fires [`RegisterConfigurationTasksEvent`] when a handler listens, and queues the tasks of the
/// mods before the end of the configuration.
pub(crate) async fn register_configuration_tasks(connection: &mut PendingConnection) {
    let Some(server) = connection.server_arc() else {
        return;
    };
    let mut tasks: Vec<Arc<dyn CustomConfigurationTask>> = Vec::new();
    let (player_name, player_uuid) = connection
        .gameprofile
        .as_ref()
        .map(|profile| (profile.name.clone(), profile.id))
        .unwrap_or_default();
    // `PlayerNegotiationEvent` first: the login waits for the work of its handlers before the
    // tasks of the mods start.
    let connection_type = configuring_channels(connection).connection_type();
    if let Some(event) = server
        .plugin_manager
        .fire_with(&server, || {
            PlayerNegotiationEvent::new(player_name.clone(), player_uuid, connection_type)
        })
        .await
    {
        let work = event.take_work();
        if !work.is_empty() {
            tasks.push(Arc::new(NegotiationTask(Mutex::new(work))));
        }
    }
    if server
        .plugin_manager
        .has_handlers::<RegisterConfigurationTasksEvent>()
    {
        let event = RegisterConfigurationTasksEvent::new(
            player_name,
            player_uuid,
            configuring_channels(connection),
        );
        let mut event = server.plugin_manager.fire(&server, event).await;
        tasks.extend(event.take_tasks());
    }
    connection.configuration_tasks.add_mod_tasks(tasks);
}

/// The configuration task that holds the login until the work of `PlayerNegotiationEvent` ends.
struct NegotiationTask(Mutex<Vec<NegotiationWork>>);

impl CustomConfigurationTask for NegotiationTask {
    fn task_type(&self) -> &'static str {
        NEGOTIATION_TASK
    }

    fn run(&self, _context: &mut TaskContext<'_>) {}

    fn pending_work(&self) -> Option<NegotiationWork> {
        let work = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        Some(Box::pin(async move {
            for work in work {
                work.await;
            }
        }))
    }
}

/// The type of the task of [`NegotiationTask`].
pub const NEGOTIATION_TASK: &str = "ironpumpkin:player_negotiation";

/// Starts the mod task `index` of the connection: runs it, sends its payloads, and finishes it
/// when it asked to.
pub(crate) async fn run_mod_task(connection: &mut PendingConnection, index: usize) {
    let Some(task) = connection.configuration_tasks.mod_task(index) else {
        return;
    };
    let mut context = TaskContext::new(configuring_channels(connection));
    task.run(&mut context);
    let TaskContext {
        sent, mut finished, ..
    } = context;
    for (channel, data) in sent {
        if connection.is_closed() {
            return;
        }
        connection.send_custom_payload(&channel, &data).await;
    }
    if let Some(work) = task.pending_work() {
        if !wait_for_work(connection, work).await {
            return;
        }
        finished = true;
    }
    if finished {
        connection
            .finish_configuration_task(TaskReply::ModTask(task.task_type()))
            .await;
    }
}

/// How the wait for the negotiation work ends.
enum WorkWait {
    Done,
    Closed,
    TimedOut,
}

/// Waits for the negotiation work of a connection and returns whether it finished.
///
/// The connection task is the only reader of the socket and nothing is written during the wait,
/// so the wait looks at the socket itself: a client that closes or resets ends it. It only fills
/// the read buffer of the socket and never reads a packet from it, so the bytes of the client
/// stay for the reads after the wait and TCP backpressure still holds the client. Once bytes are
/// waiting the wait stops watching: it sees a close behind those bytes at the next read after
/// the wait, or at the timeout. The wait ends with a kick after [`HANDSHAKE_IDLE_TIMEOUT`], so
/// work that never ends cannot hold the connection.
async fn wait_for_work(connection: &mut PendingConnection, work: NegotiationWork) -> bool {
    let close_token = connection.close_token.clone();
    let mut work = work;
    let timeout = tokio::time::sleep(HANDSHAKE_IDLE_TIMEOUT);
    tokio::pin!(timeout);
    let mut watching = true;
    let outcome = loop {
        tokio::select! {
            () = close_token.cancelled() => return false,
            () = &mut work => break WorkWait::Done,
            () = &mut timeout => break WorkWait::TimedOut,
            socket = socket_state(&mut connection.network_reader), if watching => match socket {
                SocketState::BytesWaiting => watching = false,
                SocketState::Closed => break WorkWait::Closed,
            },
        }
    };
    match outcome {
        WorkWait::Done => true,
        WorkWait::Closed => {
            connection.close();
            false
        }
        WorkWait::TimedOut => {
            debug!(
                "Client {} waited {}s for the negotiation work, dropping it",
                connection.id,
                HANDSHAKE_IDLE_TIMEOUT.as_secs()
            );
            connection
                .kick(TextComponent::text("The negotiation took too long"))
                .await;
            false
        }
    }
}

/// What the socket of a connection shows without a packet read.
enum SocketState {
    BytesWaiting,
    Closed,
}

/// Waits until the socket has bytes or is closed. Cancel-safe: `fill_buf` keeps what it read in
/// the buffer that the packet reads use.
async fn socket_state(reader: &mut TCPNetworkDecoder<BufReader<JavaReadHalf>>) -> SocketState {
    let Some(stream) = reader.stream_mut() else {
        return SocketState::Closed;
    };
    match stream.fill_buf().await {
        Ok(buffered) if !buffered.is_empty() => SocketState::BytesWaiting,
        Ok(_) => SocketState::Closed,
        Err(err) => {
            debug!("The socket of a client in the negotiation wait failed: {err}");
            SocketState::Closed
        }
    }
}

/// Sends a payload to `player`.
///
/// `NeoForge`: `PacketDistributor#sendToPlayer`.
///
/// # Errors
///
/// [`NetworkError::ChannelNotNegotiated`] when the client of the player did not negotiate
/// `channel`, such as a vanilla client on a mod channel, and [`NetworkError::InvalidChannel`].
pub fn send_to_player(player: &Player, channel: &str, data: &[u8]) -> Result<(), NetworkError> {
    negotiated_channels(player.negotiated_state()).check_send(ConnectionProtocol::Play, channel)?;
    player.try_send_client_packet(&CCustomPayload::new(channel, data));
    Ok(())
}

/// The channel of the spawn data of an entity with `IEntityWithComplexSpawn`.
pub const ADVANCED_ADD_ENTITY_CHANNEL: &str = "neoforge:advanced_add_entity";

/// The serialized spawn data packet of `entity` for the client that starts to track it, or
/// `None` when the entity has no spawn data or the client did not negotiate the channel.
///
/// The payload is the entity id as a `VarInt` and the data as a length-prefixed byte array. The
/// caller sends it through the pairing queue, right after the spawn packet of the entity and
/// before its entity data packet, as the pairing bundle of `NeoForge` does. It calls the mod's
/// `write_spawn_data` here, outside the pairing guard.
///
/// `NeoForge`: `IEntityExtension.sendPairingData` with `AdvancedAddEntityPayload`.
pub fn spawn_data_packet<E: EntityBase + ?Sized>(
    entity: &E,
    client: &JavaClient,
) -> Option<bytes::Bytes> {
    let mut data = Vec::new();
    if !entity.write_spawn_data(&mut data) {
        return None;
    }
    let mut payload = Vec::with_capacity(data.len() + 10);
    if payload
        .write_var_int(&VarInt(entity.get_entity().entity_id))
        .and_then(|()| payload.write_var_int(&VarInt(data.len() as i32)))
        .and_then(|()| payload.write_slice(&data))
        .is_err()
    {
        return None;
    }
    // A vanilla client did not negotiate the channel: it gets nothing.
    negotiated_channels(client.negotiated_state())
        .check_send(ConnectionProtocol::Play, ADVANCED_ADD_ENTITY_CHANNEL)
        .ok()?;
    client
        .serialize_packet(&CCustomPayload::new(ADVANCED_ADD_ENTITY_CHANNEL, &payload))
        .ok()
}

/// Sends a payload to every player of the server whose client negotiated `channel`, skips the
/// others, and returns how many players got it.
///
/// `NeoForge`: `PacketDistributor#sendToAllPlayers`.
pub fn send_to_all_players(server: &Server, channel: &str, data: &[u8]) -> usize {
    server
        .worlds
        .load()
        .iter()
        .map(|world| send_to_players_in_dimension(world, channel, data))
        .sum()
}

/// Sends a payload to every player of `world` whose client negotiated `channel`, skips the
/// others, and returns how many players got it.
///
/// `NeoForge`: `PacketDistributor#sendToPlayersInDimension`.
pub fn send_to_players_in_dimension(world: &World, channel: &str, data: &[u8]) -> usize {
    send_to_each(world.players.load().iter(), channel, data)
}

/// Sends a payload to the players of `world`, except `excluded`, who are closer than `radius`
/// to `position`. Skips the players whose client did not negotiate `channel`, and returns how many
/// players got it.
///
/// `NeoForge`: `PacketDistributor#sendToPlayersNear`.
pub fn send_to_players_near(
    world: &World,
    excluded: Option<&Player>,
    position: &Vector3<f64>,
    radius: f64,
    channel: &str,
    data: &[u8],
) -> usize {
    let mut count = 0;
    world.for_each_player_near(excluded, position, radius, |player| {
        count += usize::from(send_to_player(player, channel, data).is_ok());
    });
    count
}

/// Sends a payload to the players who track `entity`, the players it is visible to.
///
/// Skips the players whose client did not negotiate `channel`, and returns how many players got
/// it. An entity that the world does not track has no viewers.
///
/// `NeoForge`: `PacketDistributor#sendToPlayersTrackingEntity`.
pub fn send_to_players_tracking_entity(
    entity: &dyn EntityBase,
    channel: &str,
    data: &[u8],
) -> usize {
    tracked(entity).map_or(0, |tracked| {
        send_to_each(&tracked.java_viewers(), channel, data)
    })
}

/// Sends a payload to the players who track `entity`, and to `entity` when it is a player.
///
/// The viewers get it as in [`send_to_players_tracking_entity`]. An entity that the world does
/// not track gets nothing, not even a player.
///
/// `NeoForge`: `PacketDistributor#sendToPlayersTrackingEntityAndSelf`.
pub fn send_to_players_tracking_entity_and_self(
    entity: &dyn EntityBase,
    channel: &str,
    data: &[u8],
) -> usize {
    let Some(tracked) = tracked(entity) else {
        return 0;
    };
    let mut count = send_to_each(&tracked.java_viewers(), channel, data);
    if let Some(player) = entity.get_player()
        && send_to_player(player, channel, data).is_ok()
    {
        count += 1;
    }
    count
}

/// Sends a payload to the players whose client holds the chunk at `chunk_pos` of `world`. Skips
/// the players whose client did not negotiate `channel`, and returns how many players got it.
///
/// `NeoForge`: `PacketDistributor#sendToPlayersTrackingChunk`.
pub fn send_to_players_tracking_chunk(
    world: &World,
    chunk_pos: Vector2<i32>,
    channel: &str,
    data: &[u8],
) -> usize {
    let mut count = 0;
    world.for_each_player_tracking_chunk(chunk_pos, |player| {
        count += usize::from(send_to_player(player, channel, data).is_ok());
    });
    count
}

/// The tracker entry of `entity`. The senders collect its viewers into a list first, so a send
/// holds no lock of the tracker.
fn tracked(entity: &dyn EntityBase) -> Option<Arc<TrackedEntity>> {
    entity
        .get_entity()
        .world
        .load()
        .entity_tracker
        .get_tracked_entity(entity.get_entity().entity_id)
}

fn send_to_each<'a>(
    players: impl IntoIterator<Item = &'a Arc<Player>>,
    channel: &str,
    data: &[u8],
) -> usize {
    players
        .into_iter()
        .filter(|player| send_to_player(player, channel, data).is_ok())
        .count()
}
