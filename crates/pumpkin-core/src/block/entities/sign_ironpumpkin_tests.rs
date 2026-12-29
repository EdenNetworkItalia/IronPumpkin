use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::TextComponent;

use super::{SignBlockEntity, SignText};
use crate::block::entities::BlockEntity;

/// A text of `levels` components, each in the `extra` of the one above, as vanilla saves it.
fn extra_chain(levels: usize) -> NbtTag {
    let leaf = || {
        let mut text = NbtCompound::new();
        text.put_string("text", "x".to_string());
        text
    };
    let mut message = NbtTag::Compound(leaf());
    for _ in 1..levels {
        let mut outer = leaf();
        outer.put_list("extra", vec![message]);
        message = NbtTag::Compound(outer);
    }
    message
}

fn sign_text(line: usize, message: NbtTag) -> NbtCompound {
    let mut messages = vec![NbtTag::String("".into()); 4];
    messages[line] = message;
    let mut text = NbtCompound::new();
    text.put_list("messages", messages);
    text
}

fn saved_line(sign: &NbtCompound, side: &str, line: usize) -> NbtTag {
    sign.get_compound(side)
        .unwrap()
        .get_list("messages")
        .unwrap()[line]
        .clone()
}

fn plain_text(message: &str) -> String {
    serde_json::from_str::<TextComponent>(message)
        .map_or_else(|error| format!("<{error}>"), TextComponent::get_text)
}

/// A sign that vanilla 26.3 saved with a deep line, loaded and saved. Vanilla reads text up to
/// the NBT depth limit (`ComponentSerialization.CODEC` has no bound of its own; the review
/// harness decoded 64, 65, 128, 129 and 256 `extra` levels). A line the server holds as JSON
/// saves its text; a deeper one shows empty text and saves its tag unchanged.
/// The empty line that replaces an unreadable one must not make the two lists equal.
#[test]
fn an_unreadable_line_of_only_one_list_stays() {
    let deep = extra_chain(200);
    for (key, other) in [
        ("messages", "filtered_messages"),
        ("filtered_messages", "messages"),
    ] {
        let mut text = sign_text(0, NbtTag::String("back".into()));
        let lines = text.get_list("messages").unwrap().to_vec();
        let mut with_deep = lines.clone();
        with_deep[2] = deep.clone();
        text.put_list(key, with_deep);
        text.put_list(other, lines);
        let saved = NbtTag::from(SignText::from_nbt_tag(&NbtTag::Compound(text), false));
        let saved = saved.extract_compound().unwrap();
        assert_eq!(saved.get_list(key).unwrap()[2], deep, "{key}");
        assert_ne!(saved.get_list(other).unwrap()[2], deep, "{key}");
    }
}

#[test]
fn sign_message_survives_a_load_and_save() {
    let position = BlockPos::new(1, 64, 2);
    for levels in [64, 65, 128, 129, 256] {
        let message = extra_chain(levels);
        let mut nbt = NbtCompound::new();
        nbt.put_compound("front_text", sign_text(0, message.clone()));
        nbt.put_compound("back_text", sign_text(3, message.clone()));

        let sign = SignBlockEntity::from_nbt(&nbt, position);
        let mut saved = NbtCompound::new();
        sign.write_nbt(&mut saved);
        let reloaded = SignBlockEntity::from_nbt(&saved, position);

        for (side, line, text) in [
            ("front_text", 0, &reloaded.front_text),
            ("back_text", 3, &reloaded.back_text),
        ] {
            if levels <= 64 {
                assert_eq!(
                    plain_text(&text.get_message(line, false)),
                    "x".repeat(levels),
                    "{levels} levels, {side}"
                );
            } else {
                assert_eq!(
                    saved_line(&saved, side, line),
                    message,
                    "{levels} levels, {side}"
                );
                assert_eq!(plain_text(&text.get_message(line, false)), "");
            }
        }
        assert!(
            saved
                .get_compound("front_text")
                .unwrap()
                .get("filtered_messages")
                .is_none()
        );
    }
}

/// Vanilla `SignBlockEntity.setMessages` replaces every line a player submits, so a kept line
/// that a player edits saves the new text.
#[test]
fn an_edited_line_drops_its_kept_tag() {
    let position = BlockPos::new(1, 64, 2);
    let mut nbt = NbtCompound::new();
    nbt.put_compound("front_text", sign_text(0, extra_chain(256)));
    let sign = SignBlockEntity::from_nbt(&nbt, position);

    sign.front_text.set_client_messages(&[
        Box::from(""),
        Box::from(""),
        Box::from(""),
        Box::from(""),
    ]);
    let mut saved = NbtCompound::new();
    sign.write_nbt(&mut saved);

    let NbtTag::Compound(line) = saved_line(&saved, "front_text", 0) else {
        panic!("an edited line saves as a text compound");
    };
    assert_eq!(line.get_string("text"), Some(""));
    assert!(line.get("extra").is_none());
}
