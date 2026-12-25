#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub async fn handle_chat_command(
        &self,
        player: &Arc<Player>,
        server: &Arc<Server>,
        command: &SChatCommand<'_>,
    ) {
        player.update_last_action_time();
        if player.check_chat_spam(server, crate::entity::player::SpamType::Command) {
            return;
        }
        // Keep a leading slash: a client typing `//wand` (WorldEdit style) sends `/wand`, and the
        // dispatcher decides itself whether that slash belongs to the command name or is a prefix.
        let Some(command_str) =
            crate::plugin::server_events::preprocess_command(server, player, command.command).await
        else {
            return;
        };
        send_cancellable! {{
            server;
            PlayerCommandPreprocessEvent {
                player: player.clone(),
                command: command_str,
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
