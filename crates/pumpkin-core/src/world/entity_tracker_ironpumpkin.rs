use super::{Arc, ClientPlatform, Player, Relaxed, TrackedEntity};

impl TrackedEntity {
    /// Adds `player` to the viewers without pairing it. Returns whether it was not a viewer.
    pub fn mark_seen_by(&self, player: &Arc<Player>) -> bool {
        let inserted = self
            .seen_by
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(player.gameprofile.id, player.clone())
            .is_none();
        if inserted && matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)) {
            self.bedrock_watchers.fetch_add(1, Relaxed);
        }
        inserted
    }
}

impl TrackedEntity {
    /// Undoes the pairing of an entity that left the tracker while `player` paired with it.
    ///
    /// The removal is sent also when `seen_by` no longer holds the player: `broadcast_removed`
    /// can run between `mark_seen_by` and the spawn packet, and the client then keeps a ghost.
    /// A client ignores the removal of an id it does not know.
    pub fn unpair_player(&self, player: &Player) {
        let removed = self
            .seen_by
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&player.gameprofile.id)
            .is_some();
        if removed && matches!(player.client.as_ref(), ClientPlatform::Bedrock(_)) {
            self.bedrock_watchers.fetch_sub(1, Relaxed);
        }
        self.remove_pairing(player);
        if removed {
            crate::plugin::player_events::stop_tracking(player, &self.entity);
        }
    }
}

impl TrackedEntity {
    /// The Java viewers of this entity.
    pub fn java_viewers(&self) -> Vec<Arc<Player>> {
        self.seen_by
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|player| matches!(player.client.as_ref(), ClientPlatform::Java(_)))
            .cloned()
            .collect()
    }
}
