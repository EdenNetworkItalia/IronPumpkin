//! `MessageArgument`: the rest of the line, with the entity selectors that it contains.

use crate::command::argument_types::argument_type::{ArgumentType, JavaClientArgumentType};
use crate::command::argument_types::entity::ENTITY_SELECTOR_PERMISSION;
use crate::command::argument_types::entity_selector::EntitySelector;
use crate::command::argument_types::entity_selector::parser::{
    EntitySelectorParser, MISSING_SELECTOR_TYPE_ERROR_TYPE, UNKNOWN_SELECTOR_TYPE_ERROR_TYPE,
};
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::string_reader::StringReader;
use pumpkin_data::translation;
use pumpkin_util::text::TextComponent;

/// The longest message, in UTF-16 units.
const MAX_MESSAGE_LENGTH: usize = 256;

const TOO_LONG_ERROR_TYPE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::ARGUMENT_MESSAGE_TOO_LONG,
    translation::java::ARGUMENT_MESSAGE_TOO_LONG,
);

/// A selector inside a message, with the byte range of its text.
struct Part {
    start: usize,
    end: usize,
    selector: EntitySelector,
}

impl Part {
    /// Vanilla `MessageArgument.Part.toComponent`.
    fn to_component(&self, source: &CommandSource) -> Result<TextComponent, CommandSyntaxError> {
        Ok(EntitySelector::join_names(
            &self.selector.find_entities(source)?,
        ))
    }
}

/// The text of a message and the selectors in it.
pub struct Message {
    text: String,
    parts: Vec<Part>,
}

impl Message {
    /// The message as typed.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Vanilla `MessageArgument.Message.toComponent`: replaces each selector with the names of the
    /// entities it finds when `allow_selectors` is set, and keeps the text as typed otherwise.
    pub fn to_component(
        &self,
        source: &CommandSource,
        allow_selectors: bool,
    ) -> Result<TextComponent, CommandSyntaxError> {
        let Some(first) = self.parts.first().filter(|_| allow_selectors) else {
            return Ok(TextComponent::text(self.text.clone()));
        };
        let mut result = TextComponent::text(self.text[..first.start].to_owned());
        let mut read_to = first.start;
        for part in &self.parts {
            let component = part.to_component(source)?;
            if read_to < part.start {
                result = result.add_text(self.text[read_to..part.start].to_owned());
            }
            result = result.add_child(component);
            read_to = part.end;
        }
        if read_to < self.text.len() {
            result = result.add_text(self.text[read_to..].to_owned());
        }
        Ok(result)
    }

    /// Vanilla `MessageArgument.Message.parseText`.
    fn parse_text(
        reader: &mut StringReader,
        allow_selectors: bool,
    ) -> Result<Self, CommandSyntaxError> {
        let length = reader.remaining_part().encode_utf16().count();
        if length > MAX_MESSAGE_LENGTH {
            return Err(TOO_LONG_ERROR_TYPE.create_without_context(
                TextComponent::text(length.to_string()),
                TextComponent::text(MAX_MESSAGE_LENGTH.to_string()),
            ));
        }

        let text = reader.remaining_part().to_owned();
        if !allow_selectors {
            reader.set_cursor(reader.total_length());
            return Ok(Self {
                text,
                parts: Vec::new(),
            });
        }

        let mut parts = Vec::new();
        let offset = reader.cursor();
        while reader.peek().is_some() {
            if reader.peek() != Some('@') {
                reader.skip();
                continue;
            }
            let start = reader.cursor();
            match EntitySelectorParser::new(reader, true).parse_and_consume() {
                Ok(selector) => parts.push(Part {
                    start: start - offset,
                    end: reader.cursor() - offset,
                    selector,
                }),
                Err(error)
                    if error.is(&MISSING_SELECTOR_TYPE_ERROR_TYPE)
                        || error.is(&UNKNOWN_SELECTOR_TYPE_ERROR_TYPE) =>
                {
                    reader.set_cursor(start + 1);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Self { text, parts })
    }
}

/// Reads the rest of the line as a [`Message`]. Read it with [`MessageArgumentType::get_message`],
/// or with [`MessageArgumentType::get_text`] when the command wants the text as typed.
pub struct MessageArgumentType;

impl ArgumentType<CommandSource> for MessageArgumentType {
    type Item = Message;

    fn parse(&self, reader: &mut StringReader) -> Result<Message, CommandSyntaxError> {
        Message::parse_text(reader, true)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<Message, CommandSyntaxError> {
        Message::parse_text(reader, source.has_permission(ENTITY_SELECTOR_PERMISSION))
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::Message
    }

    fn examples(&self) -> Vec<String> {
        examples!("Hello world!", "foo", "@e", "Hello @p :)")
    }
}

impl MessageArgumentType {
    /// Vanilla `MessageArgument.getMessage`: the message with its selectors replaced by the names
    /// of the entities they find, for a source with the selector permission.
    pub fn get_message(
        context: &CommandContext<'_>,
        name: &str,
    ) -> Result<TextComponent, CommandSyntaxError> {
        let source = context.source.as_ref();
        context
            .get_argument::<Message>(name)?
            .to_component(source, source.has_permission(ENTITY_SELECTOR_PERMISSION))
    }

    /// The message as typed, with no selector resolved.
    pub fn get_text<'a>(
        context: &'a CommandContext<'_>,
        name: &str,
    ) -> Result<&'a str, CommandSyntaxError> {
        Ok(context.get_argument::<Message>(name)?.text())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::client::play::CDisguisedChatMessage, packet::MultiVersionJavaPacket,
    };
    use pumpkin_util::PermissionLvl;

    use crate::entity::ai::test_support::{java_sound_recipient, server, wait_for_java_packets};
    use crate::plugin::server::packet::PacketSentEvent;
    use crate::plugin::server::server_broadcast::ServerBroadcastEvent;
    use crate::plugin::{BoxFuture, EventHandler, EventPriority};
    use crate::server::Server;

    /// What the `ServerBroadcastEvent` handler saw: the plain text of each broadcast.
    #[derive(Default)]
    struct Broadcasts(Mutex<Vec<String>>);

    impl EventHandler<ServerBroadcastEvent> for Broadcasts {
        fn handle_blocking<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut ServerBroadcastEvent,
        ) -> BoxFuture<'a, ()> {
            self.0
                .lock()
                .unwrap()
                .push(event.message.clone().get_text());
            Box::pin(async {})
        }
    }

    /// The payload of each private message that `PacketSentEvent` saw for the player `name`.
    struct DisguisedChats {
        name: &'static str,
        payloads: Mutex<Vec<Vec<u8>>>,
    }

    impl EventHandler<PacketSentEvent> for DisguisedChats {
        fn handle_blocking<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            if event.player.gameprofile.name == self.name
                && event.packet_id == CDisguisedChatMessage::to_id(CURRENT_MC_VERSION)
            {
                self.payloads.lock().unwrap().push(event.payload.to_vec());
            }
            Box::pin(async {})
        }
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack
            .windows(needle.len())
            .any(|window| window == needle.as_bytes())
    }

    const SELECTOR: &str = "@a[name=Wanted]";

    /// Vanilla `MessageArgument.Message.resolveComponent` replaces a selector with
    /// `EntitySelector.joinNames` only when the source has `Permissions.COMMANDS_ENTITY_SELECTORS`
    /// (level 2), and `MessageArgument.parse` keeps the text as typed otherwise, with no error.
    /// `/me` takes a level 0 source, so it covers both cases of `EmoteCommands`; `/say` needs
    /// level 2.
    #[tokio::test(flavor = "multi_thread")]
    async fn say_and_me_resolve_selectors_for_a_level_two_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("no world")?;
        let (speaker, _speaker_peer) = java_sound_recipient(&server, &world, "Speaker")?;
        let (_wanted, _wanted_peer) = java_sound_recipient(&server, &world, "Wanted")?;
        let broadcasts = Arc::new(Broadcasts::default());
        server.plugin_manager.register::<ServerBroadcastEvent, _>(
            broadcasts.clone(),
            EventPriority::Normal,
            true,
        );
        let dispatcher = server.command_dispatcher.load();
        let run = |input: &str, level| {
            speaker.permission_lvl.store(level);
            let source = speaker.get_command_source(&server).with_silent();
            let result = dispatcher.execute_input(input, &source);
            assert!(result.is_ok(), "{input} at {level:?}: {result:?}");
            broadcasts.0.lock().unwrap().pop().unwrap_or_default()
        };

        assert_eq!(
            run(&format!("me waves {SELECTOR}"), PermissionLvl::Zero),
            format!("waves {SELECTOR}")
        );
        assert_eq!(
            run(&format!("me waves {SELECTOR}"), PermissionLvl::Two),
            "waves Wanted"
        );
        assert_eq!(
            run(&format!("say hi {SELECTOR} and bye"), PermissionLvl::Two),
            "hi Wanted and bye"
        );
        Ok(())
    }

    /// `/msg` resolves the selectors of its message like `/say` does, and sends the target the
    /// text as typed when the source lacks the selector permission.
    #[tokio::test(flavor = "multi_thread")]
    async fn msg_resolves_selectors_for_a_level_two_source()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("no world")?;
        let (sender, _sender_peer) = java_sound_recipient(&server, &world, "Sender")?;
        let (target, mut target_peer) = java_sound_recipient(&server, &world, "Target")?;
        let (_wanted, _wanted_peer) = java_sound_recipient(&server, &world, "Wanted")?;
        let seen = Arc::new(DisguisedChats {
            name: "Target",
            payloads: Mutex::new(Vec::new()),
        });
        server.plugin_manager.register::<PacketSentEvent, _>(
            seen.clone(),
            EventPriority::Normal,
            true,
        );
        let dispatcher = server.command_dispatcher.load();

        for (level, resolved) in [(PermissionLvl::Zero, false), (PermissionLvl::Two, true)] {
            sender.permission_lvl.store(level);
            let source = sender.get_command_source(&server).with_silent();
            seen.payloads.lock().unwrap().clear();
            let result = dispatcher.execute_input(&format!("msg Target hi {SELECTOR}"), &source);
            assert!(result.is_ok(), "level {level:?}: {result:?}");
            // The writer task fires `PacketSentEvent`, so the handler has seen the message once the
            // marker that follows it has reached the peer.
            wait_for_java_packets(&target, &mut target_peer).await?;
            let payloads = seen.payloads.lock().unwrap();
            let [payload] = payloads.as_slice() else {
                panic!("level {level:?}: {} private messages", payloads.len());
            };
            assert_eq!(contains(payload, SELECTOR), !resolved, "level {level:?}");
        }
        Ok(())
    }

    /// Vanilla `MessageArgument.Message.parseText` refuses more than 256 characters with
    /// `argument.message.too_long`, counted by `StringReader.getRemainingLength` in UTF-16 units.
    /// The parse comes before the command, so the limit holds for a source of any level.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_message_has_at_most_256_utf_16_units() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.worlds.load().first().cloned().ok_or("no world")?;
        let (speaker, _speaker_peer) = java_sound_recipient(&server, &world, "Speaker")?;
        let dispatcher = server.command_dispatcher.load();

        for level in [PermissionLvl::Zero, PermissionLvl::Two] {
            speaker.permission_lvl.store(level);
            let source = speaker.get_command_source(&server).with_silent();
            let run = |message: String| {
                dispatcher
                    .execute_input(&format!("me {message}"), &source)
                    .map_err(|error| error.message.get_text())
            };
            // Two UTF-8 bytes and one UTF-16 unit, then four bytes and two units.
            for longest in ["\u{e8}".repeat(256), "\u{1f600}".repeat(128)] {
                let result = run(longest.clone());
                assert!(result.is_ok(), "level {level:?}: {result:?}");
                assert_eq!(
                    run(longest + "a"),
                    Err("Chat message was too long (257 > maximum 256 characters)".to_owned()),
                    "level {level:?}"
                );
            }
        }
        Ok(())
    }
}
