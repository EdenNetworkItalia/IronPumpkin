//! The Wasm conversion of `ConfigCustomPayloadEvent`, a custom payload of the configuration phase.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use pumpkin_core::{
    net::java::neoforge::ConnectionType,
    plugin::server::config_custom_payload::ConfigCustomPayloadEvent,
};
use pumpkin_protocol::java::neoforge::{
    ConnectionProtocol, ModdedNetworkQueryComponent, PacketFlow,
};

use crate::{
    events::ToFromWasmEvent,
    pumpkin::plugin::neoforge_events::{
        ConfigCustomPayloadEventData, ConnectionProtocol as WitConnectionProtocol,
        ConnectionType as WitConnectionType, ModdedChannel, OutgoingPayload,
        PacketFlow as WitPacketFlow,
    },
    state::PluginHostState,
};

fn to_wit_modded_channels(
    channels: &BTreeMap<ConnectionProtocol, BTreeSet<ModdedNetworkQueryComponent>>,
) -> Vec<ModdedChannel> {
    channels
        .iter()
        .flat_map(|(protocol, components)| {
            components.iter().map(|component| ModdedChannel {
                protocol: match protocol {
                    ConnectionProtocol::Handshaking => WitConnectionProtocol::Handshaking,
                    ConnectionProtocol::Play => WitConnectionProtocol::Play,
                    ConnectionProtocol::Status => WitConnectionProtocol::Status,
                    ConnectionProtocol::Login => WitConnectionProtocol::Login,
                    ConnectionProtocol::Configuration => WitConnectionProtocol::Configuration,
                },
                id: component.id.to_string(),
                version: component.version.clone(),
                flow: component.flow.map(|flow| match flow {
                    PacketFlow::Serverbound => WitPacketFlow::Serverbound,
                    PacketFlow::Clientbound => WitPacketFlow::Clientbound,
                }),
                optional: component.optional,
            })
        })
        .collect()
}

#[cfg(test)]
use pumpkin_util::identifier::Identifier;

#[cfg(test)]
fn from_wit_modded_channels(
    channels: Vec<ModdedChannel>,
) -> BTreeMap<ConnectionProtocol, BTreeSet<ModdedNetworkQueryComponent>> {
    let mut map: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for channel in channels {
        let Ok(id) = Identifier::parse(&channel.id) else {
            continue;
        };
        let protocol = match channel.protocol {
            WitConnectionProtocol::Handshaking => ConnectionProtocol::Handshaking,
            WitConnectionProtocol::Play => ConnectionProtocol::Play,
            WitConnectionProtocol::Status => ConnectionProtocol::Status,
            WitConnectionProtocol::Login => ConnectionProtocol::Login,
            WitConnectionProtocol::Configuration => ConnectionProtocol::Configuration,
        };
        map.entry(protocol)
            .or_default()
            .insert(ModdedNetworkQueryComponent {
                id,
                version: channel.version,
                flow: channel.flow.map(|flow| match flow {
                    WitPacketFlow::Serverbound => PacketFlow::Serverbound,
                    WitPacketFlow::Clientbound => PacketFlow::Clientbound,
                }),
                optional: channel.optional,
            });
    }
    map
}

impl ToFromWasmEvent for ConfigCustomPayloadEvent {
    type Wit = ConfigCustomPayloadEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> wasmtime::Result<Self::Wit> {
        Ok(Self::Wit {
            connection_id: self.connection_id,
            player_name: self.player_name.clone(),
            player_uuid: self.player_uuid.into(),
            protocol_version: self.version.protocol_version(),
            connection_type: match self.connection_type {
                ConnectionType::NeoForge => WitConnectionType::Neoforge,
                ConnectionType::Other => WitConnectionType::Other,
            },
            modded_channels: to_wit_modded_channels(&self.modded_channels),
            ad_hoc_channels: self
                .ad_hoc_channels
                .iter()
                .map(ToString::to_string)
                .collect(),
            channel: self.channel.clone(),
            data: self.data.to_vec(),
            responses: self
                .responses
                .iter()
                .map(|(channel, data)| OutgoingPayload {
                    channel: channel.clone(),
                    data: data.to_vec(),
                })
                .collect(),
        })
    }

    // Only the guest's own additions to the response queue come back; the queued responses of
    // earlier handlers and the identity and channel fields stay as they were.
    fn apply_wasm_event(
        &mut self,
        data: Self::Wit,
        _state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        let queued = self.responses.len();
        self.responses.extend(
            data.responses
                .into_iter()
                .skip(queued)
                .map(|payload| (payload.channel, Bytes::from(payload.data))),
        );
        Ok(())
    }
}

neoforge_cleanup!(ConfigCustomPayloadEventData {});

#[cfg(test)]
#[path = "server_ironpumpkin_tests.rs"]
mod tests;
