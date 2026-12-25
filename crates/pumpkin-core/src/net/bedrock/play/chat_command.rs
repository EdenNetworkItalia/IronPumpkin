#[allow(clippy::wildcard_imports)]
use super::*;

impl BedrockClient {
    pub async fn handle_chat_command(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        packet: SCommandRequest<'_>,
    ) {
        player.update_last_action_time();
        if player.check_chat_spam(server, crate::entity::player::SpamType::Command) {
            return;
        }
        let command = packet.command.strip_prefix('/').unwrap_or(&packet.command);
        let Some(command) =
            crate::plugin::server_events::preprocess_command(server, player, command).await
        else {
            return;
        };

        send_cancellable! {{
            server;
            PlayerCommandPreprocessEvent {
                player: player.clone(),
                command,
                cancelled: false
            };

            'after: {
                let command = event.command;
                server
                    .run_between_ticks(|| {
                        server
                            .command_dispatcher
                            .load()
                            .handle_command(&player.get_command_source(server), &command);
                    })
                    .await;

                if server.advanced_config.commands.log_console {
                    info!(
                        "Player ({}): executed command /{}",
                        player.gameprofile.name,
                        command
                    );
                }
            }
        }}
    }
}
