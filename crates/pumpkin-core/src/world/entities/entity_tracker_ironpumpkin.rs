use super::{
    Arc, AtomicBool, ClientPlatform, Player, PoisonError, Relaxed, TrackedEntity, TrackingViewer,
};

impl TrackedEntity {
    /// Adds `player` to the viewers without pairing it. Returns whether it was not a viewer.
    pub fn mark_seen_by(&self, player: &Arc<Player>) -> bool {
        use std::collections::hash_map::Entry;

        let _transition = self.lock_pairing_transitions();
        let mut viewers = self.seen_by.write().unwrap_or_else(PoisonError::into_inner);
        if self.retired.load(Relaxed) || self.entity.get_entity().is_removed() {
            return false;
        }
        let Entry::Vacant(entry) = viewers.entry(player.gameprofile.id) else {
            return false;
        };
        entry.insert(Arc::new(TrackingViewer {
            bedrock_spawn_queued: AtomicBool::new(false),
            forgotten: AtomicBool::new(false),
            player: player.clone(),
        }));
        if player.client.bedrock().is_some() {
            self.bedrock_watchers.fetch_add(1, Relaxed);
        }
        true
    }
}

impl TrackedEntity {
    /// The Java viewers of this entity.
    pub fn java_viewers(&self) -> Vec<Arc<Player>> {
        self.seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|viewer| matches!(viewer.player.client.as_ref(), ClientPlatform::Java(_)))
            .map(|viewer| viewer.player.clone())
            .collect()
    }
}
