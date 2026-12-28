use super::{
    DisconnectReason, Duration, MAX_TICKS_BEFORE_LOGIN, Server, TextComponent,
    duplicate_login_disconnect_message,
};

impl Server {
    /// Vanilla `PlayerList.disconnectAllPlayersWithProfile` for a new login of the profile: kicks
    /// the online player of the profile and waits until its session is released. Returns the
    /// reason to refuse the new login when the wait reaches `MAX_TICKS_BEFORE_LOGIN`.
    pub async fn disconnect_all_players_with_profile(
        &self,
        id: uuid::Uuid,
    ) -> Option<TextComponent> {
        let max_wait = Duration::from_nanos(
            self.tick_rate_manager
                .nanoseconds_per_tick()
                .unsigned_abs()
                .saturating_mul(MAX_TICKS_BEFORE_LOGIN),
        );
        let message = duplicate_login_disconnect_message();
        let released = self
            .online_profiles
            .replace(id, max_wait, |player| {
                player.kick(DisconnectReason::LoggedInOtherLocation, &message);
            })
            .await;
        // The state of the last session is not ready before the end of the tick.
        let late = "Your last session on this server has not ended yet, because the server is behind. \
                    Try again in a few minutes.";
        if !released {
            return Some(TextComponent::text(late));
        }
        let server = self.shared()?;
        match tokio::time::timeout(max_wait, self.saves.settle(&server, &id)).await {
            Ok(Ok(())) => None,
            Ok(Err(error)) => {
                tracing::warn!("Refused the login of {id}: its last session is not saved: {error}");
                Some(TextComponent::text(
                    "The server cannot save your last session. Nothing of it is lost. Contact an \
                     administrator of the server.",
                ))
            }
            Err(_) => Some(TextComponent::text(late)),
        }
    }
}
