#[allow(clippy::wildcard_imports)]
use super::*;
use crate::plugin::attachments::{ATTACHMENTS_NBT_KEY, REPLACED_NBT_KEY};
use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_protocol::java::{
    client::play::CTagQueryResponse,
    server::play::{SBlockEntityTagQuery, SEntityTagQuery},
};

impl JavaClient {
    pub fn handle_block_entity_tag_query(&self, player: &Player, packet: &SBlockEntityTagQuery) {
        if player.permission_lvl.load() < PermissionLvl::Two {
            return;
        }

        let mut compound = NbtCompound::new();
        if let Some(block_entity) = player.world().get_block_entity(&packet.location) {
            block_entity.write_nbt(&mut compound);
        }

        self.answer_tag_query(packet.transaction_id, compound);
    }

    pub fn handle_entity_tag_query(&self, player: &Player, packet: &SEntityTagQuery) {
        if player.permission_lvl.load() < PermissionLvl::Two {
            return;
        }

        let mut compound = NbtCompound::new();
        if let Some(entity) = player.world().get_entity_by_id(packet.entity_id.0) {
            entity.write_nbt(&mut compound);
            // The saved form can hold entries that the server keeps: they never reach a client.
            compound.child_tags.remove(ATTACHMENTS_NBT_KEY);
            compound.child_tags.remove(REPLACED_NBT_KEY);
        }

        self.answer_tag_query(packet.transaction_id, compound);
    }

    fn answer_tag_query(&self, transaction_id: VarInt, compound: NbtCompound) {
        match Nbt::new(String::new(), compound).write_unnamed() {
            Ok(bytes) => {
                self.try_send_packet(&CTagQueryResponse::new(transaction_id, &bytes));
            }
            Err(error) => tracing::error!("Failed to write the answer to a tag query: {error}"),
        }
    }
}
