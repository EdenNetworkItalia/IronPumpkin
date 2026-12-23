use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

const DESCRIPTION: &str = "Kills all target entities.";

const PERMISSION: &str = "minecraft:command.kill";

const ARG_TARGETS: &str = "targets";

struct TargetsExecutor;

impl CommandExecutor for TargetsExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_entities(context, ARG_TARGETS)?;

        let target_count = targets.len();
        for target in &targets {
            target.kill(target.as_ref());
        }

        let msg = if target_count == 1 {
            TextComponent::translate_cross(
                translation::java::COMMANDS_KILL_SUCCESS_SINGLE,
                translation::bedrock::COMMANDS_KILL_SUCCESSFUL,
                [targets[0].get_display_name()],
            )
        } else {
            TextComponent::translate_cross(
                translation::java::COMMANDS_KILL_SUCCESS_MULTIPLE,
                translation::bedrock::COMMANDS_KILL_SUCCESSFUL,
                [TextComponent::text(target_count.to_string())],
            )
        };

        context.source.send_feedback(msg, true);

        Ok(target_count as i32)
    }
}

struct SelfExecutor;

impl CommandExecutor for SelfExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let target = context.source.entity_or_err()?;
        target.kill(&*target);

        context.source.send_feedback(
            TextComponent::translate_cross(
                translation::java::COMMANDS_KILL_SUCCESS_SINGLE,
                translation::bedrock::COMMANDS_KILL_SUCCESSFUL,
                [target.get_display_name()],
            ),
            true,
        );

        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    dispatcher.register(
        command("kill", DESCRIPTION)
            .requires(PERMISSION)
            .then(argument(ARG_TARGETS, EntityArgumentType::Entities).executes(TargetsExecutor))
            .executes(SelfExecutor),
    );
}

#[cfg(test)]
mod tests {
    use pumpkin_util::PermissionLvl;

    use crate::entity::ai::test_support::{java_sound_recipient, server};

    /// Vanilla `ServerPlayer.isInvulnerableTo` protects a player until
    /// `ServerGamePacketListenerImpl.hasClientLoaded`, from `/kill` as well, and
    /// `KillCommand.kill` counts the player either way.
    #[tokio::test(flavor = "multi_thread")]
    async fn kill_spares_a_player_whose_client_has_not_loaded()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("no world")?;
        let (operator, _operator_peer) = java_sound_recipient(&server, &world, "Operator")?;
        let (victim, _victim_peer) = java_sound_recipient(&server, &world, "Victim")?;
        operator.permission_lvl.store(PermissionLvl::Two);
        let source = operator.get_command_source(&server).with_silent();
        let dispatcher = server.command_dispatcher.load();

        for loaded in [false, true] {
            victim.set_client_loaded(loaded);
            let killed = dispatcher.execute_input("kill Victim", &source);
            assert!(matches!(killed, Ok(1)), "loaded {loaded}: {killed:?}");
            assert_eq!(victim.living_entity.is_dead_or_dying(), loaded);
        }
        Ok(())
    }
}
