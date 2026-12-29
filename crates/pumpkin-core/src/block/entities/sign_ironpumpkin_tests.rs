use std::sync::Arc;

use pumpkin_data::data_component_impl::SignTextFrontImpl;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::dye_color::DyeColor;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{ItemStack, for_client};
use pumpkin_data::{Block, BlockDirection};
use pumpkin_inventory::inventory::Clearable;
use pumpkin_nbt::snbt::to_snbt;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::java::server::play::SPickItemFromBlock;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::{GameMode, PermissionLvl};
use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

use super::{SignBlockEntity, SignText};
use crate::block::BlockPlaceContext;
use crate::block::entities::BlockEntity;
use crate::block::entities::hanging_sign::HangingSignBlockEntity;
use crate::entity::EntityBase;
use crate::entity::ai::test_support;
use crate::test_support::TestServer;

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

/// The save of the sign that the picked `item` of `sign` places, as vanilla `BlockItem.place`
/// with the block entity data of the pick.
fn place_sign(sign: &SignBlockEntity, item: &ItemStack) -> NbtCompound {
    let mut data = NbtCompound::new();
    sign.write_nbt(&mut data);
    sign.remove_components_from_tag(&mut data);
    let placed = SignBlockEntity::from_nbt(&data, BlockPos::new(2, 64, 2));
    placed.apply_item_components(item);
    let mut saved = NbtCompound::new();
    placed.write_nbt(&mut saved);
    saved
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

    sign.front_text
        .set_client_messages(&["new".into(), "".into(), "".into(), "".into()]);
    let mut saved = NbtCompound::new();
    sign.write_nbt(&mut saved);

    let NbtTag::Compound(line) = saved_line(&saved, "front_text", 0) else {
        panic!("an edited line saves as a text compound");
    };
    assert_eq!(line.get_string("text"), Some("new"));
    assert!(line.get("extra").is_none());
}

/// The editor sends every line when it closes. A line that comes back as the client got it is no
/// edit, so the line that the server keeps stays. Vanilla has no line that it cannot show.
#[test]
fn an_unedited_line_keeps_its_kept_tag() {
    let position = BlockPos::new(1, 64, 2);
    let styled =
        pumpkin_nbt::snbt::parse_snbt(r#"{text:"a",click_event:{action:"open_file",path:"a"}}"#)
            .unwrap();
    for (kept, shown) in [(extra_chain(256), ""), (styled, "a")] {
        let mut nbt = NbtCompound::new();
        nbt.put_compound("front_text", sign_text(0, kept.clone()));
        let sign = SignBlockEntity::from_nbt(&nbt, position);
        for other in ["b", "c"] {
            sign.front_text.set_client_messages(&[
                shown.into(),
                other.into(),
                "".into(),
                "".into(),
            ]);
            let mut saved = NbtCompound::new();
            sign.write_nbt(&mut saved);
            assert_eq!(saved_line(&saved, "front_text", 0), kept);
            let front = saved.get_compound("front_text").unwrap();
            assert!(front.get_list("filtered_messages").is_none());
            let line = saved_line(&saved, "front_text", 1);
            assert_eq!(TextComponent::from_nbt(&line).get_text(), other);
        }
    }
}

/// Vanilla `ServerGamePacketListenerImpl.handlePickItemFromBlock` with data, and
/// `BlockItem.place`. The picked sign and the sign that it places have the line that the server
/// does not read.
#[tokio::test]
async fn a_picked_sign_keeps_an_unreadable_line() -> Result<(), Box<dyn std::error::Error>> {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Scribe")?;
    let pos = BlockPos::new(4, 64, 4);
    let target = BlockPos::new(8, 64, 4);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    player.gamemode.store(GameMode::Creative);
    player.permission_lvl.store(PermissionLvl::Four);

    for (block, hanging) in [(&Block::OAK_SIGN, false), (&Block::OAK_HANGING_SIGN, true)] {
        let deep = extra_chain(256);
        let filtered = extra_chain(200);
        let mut front = sign_text(1, deep.clone());
        front.put_string("color", "red".to_string());
        let mut lines = front.get_list("messages").ok_or("lines")?.to_vec();
        lines[0] = NbtTag::String("kept".into());
        front.put_list("messages", lines.clone());
        let mut back = sign_text(0, NbtTag::String("back".into()));
        let mut filtered_lines = back.get_list("messages").ok_or("lines")?.to_vec();
        filtered_lines[2] = filtered.clone();
        back.put_list("filtered_messages", filtered_lines);
        let mut nbt = NbtCompound::new();
        nbt.put_compound("front_text", front);
        nbt.put_compound("back_text", back);

        world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
        let sign: Arc<dyn BlockEntity> = if hanging {
            Arc::new(HangingSignBlockEntity::from_nbt(&nbt, pos))
        } else {
            Arc::new(SignBlockEntity::from_nbt(&nbt, pos))
        };
        world.add_block_entity(sign);
        player.get_entity().set_pos(pos.add(0, 0, 2).to_f64());
        player.inventory().clear();
        player
            .client
            .java()
            .ok_or("missing client")?
            .handle_pick_item_from_block(
                &player,
                &SPickItemFromBlock {
                    pos,
                    include_data: true,
                },
            );
        // The item goes to disk before it is placed.
        let held = player.inventory().held_item();
        let held = ItemStack::read_item_stack(&held.to_nbt().ok_or("empty")?).ok_or("unread")?;

        let (support, face) = if hanging {
            (target.up(), BlockDirection::Down)
        } else {
            (target.down(), BlockDirection::Up)
        };
        world.set_block_state(&support, Block::STONE.default_state.id, BlockFlags::empty());
        player.get_entity().set_pos(target.add(0, 0, 2).to_f64());
        let placed = server.block_registry.place_block(
            &player,
            block,
            &server,
            &BlockPlaceContext {
                clicked_pos: support,
                clicked_face: face,
                cursor_pos: Vector3::new(0.5, 0.5, 0.5),
            },
            &held,
        );
        assert!(matches!(placed, Ok(Some(_))), "{}", block.name);
        let mut saved = NbtCompound::new();
        world
            .get_block_entity(&target)
            .ok_or("missing sign")?
            .write_nbt(&mut saved);
        assert_eq!(saved_line(&saved, "front_text", 1), deep, "{}", block.name);
        let front = saved.get_compound("front_text").ok_or("front")?;
        assert_eq!(front.get_string("color"), Some("red"));
        let back = saved.get_compound("back_text").ok_or("back")?;
        assert_eq!(
            back.get_list("filtered_messages").ok_or("filtered")?[2],
            filtered
        );
        assert_eq!(
            to_snbt(&saved_line(&saved, "front_text", 0)),
            r#"{text:"kept"}"#
        );
        world.remove_block_entity(&pos);
        world.remove_block_entity(&target);
        world.set_block_state(&target, Block::AIR.default_state.id, BlockFlags::empty());
        world.set_block_state(&support, Block::AIR.default_state.id, BlockFlags::empty());
    }
    Ok(())
}

/// A client does not decode a line that the server keeps, and then it drops the whole side.
#[test]
fn a_client_gets_an_empty_line_for_a_kept_line() {
    let position = BlockPos::new(1, 64, 2);
    let unread = NbtTag::Compound(
        pumpkin_nbt::snbt::parse_snbt("{zzz:1}")
            .unwrap()
            .extract_compound()
            .unwrap()
            .clone(),
    );
    let mut nbt = NbtCompound::new();
    nbt.put_compound("front_text", sign_text(0, unread.clone()));
    let signs: [Arc<dyn BlockEntity>; 2] = [
        Arc::new(SignBlockEntity::from_nbt(&nbt, position)),
        Arc::new(HangingSignBlockEntity::from_nbt(&nbt, position)),
    ];
    for sign in signs {
        let sent = sign.chunk_data_nbt().unwrap();
        let line = saved_line(&sent, "front_text", 0);
        assert_eq!(
            TextComponent::try_from_nbt(&line),
            Some(TextComponent::empty())
        );
        let mut saved = NbtCompound::new();
        sign.write_nbt(&mut saved);
        assert_eq!(saved_line(&saved, "front_text", 0), unread);
    }
}

/// A client does not decode the style, so it gets the line without it. The save and a picked sign
/// keep it.
#[test]
fn a_sign_line_with_a_bad_style_goes_to_no_client() {
    let position = BlockPos::new(1, 64, 2);
    let bad =
        pumpkin_nbt::snbt::parse_snbt(r#"{text:"a",click_event:{action:"open_file",path:"a"}}"#)
            .unwrap();
    let mut nbt = NbtCompound::new();
    nbt.put_compound("front_text", sign_text(0, bad.clone()));
    let sign = SignBlockEntity::from_nbt(&nbt, position);
    let sent = sign.chunk_data_nbt().unwrap();
    let line = saved_line(&sent, "front_text", 0);
    assert!(!to_snbt(&line).contains("open_file"), "{}", to_snbt(&line));
    assert_eq!(TextComponent::from_nbt(&line).get_text(), "a");

    let mut item = ItemStack::new(1, &Item::OAK_SIGN);
    sign.collect_item_components(&mut item);
    let sent = for_client(|| item.to_nbt()).unwrap();
    assert!(!format!("{sent:?}").contains("open_file"), "{sent:?}");
    let placed = place_sign(&sign, &item);
    assert_eq!(saved_line(&placed, "front_text", 0), bad);
}

/// Vanilla `SignText.CODEC` reads no such side. The save keeps it until a player changes it.
#[test]
fn a_sign_side_with_an_unknown_color_keeps_its_lines() {
    let position = BlockPos::new(1, 64, 2);
    for side in [
        r#"{messages:["a","b","c","d"],color:"gone:pink",has_glowing_text:0b}"#,
        r#"{messages:["a","b","c"],color:"black",has_glowing_text:0b}"#,
        r#"{messages:["a","b","c","d"],filtered_messages:["e"],color:"black",has_glowing_text:0b}"#,
    ] {
        let side = pumpkin_nbt::snbt::parse_snbt(side).unwrap();
        let mut nbt = NbtCompound::new();
        nbt.put("front_text", side.clone());
        let sign = SignBlockEntity::from_nbt(&nbt, position);
        let saved_side = |saved: &NbtCompound| saved.get("front_text").cloned();
        let mut saved = NbtCompound::new();
        sign.write_nbt(&mut saved);
        assert_eq!(saved_side(&saved), Some(side.clone()));

        let sent = sign.chunk_data_nbt().unwrap();
        let sent = sent.get_compound("front_text").unwrap();
        assert_eq!(sent.get_list("messages").unwrap().len(), 4);
        assert_ne!(sent.get_string("color"), Some("gone:pink"));

        let mut item = ItemStack::new(1, &Item::OAK_SIGN);
        sign.collect_item_components(&mut item);
        assert_eq!(saved_side(&place_sign(&sign, &item)), Some(side.clone()));

        // A closed editor sends the lines that it shows.
        let shown = std::array::from_fn(|line| {
            plain_text(&sign.front_text.get_message(line, false)).into_boxed_str()
        });
        let shown = shown.map(|line: Box<str>| {
            if line.starts_with('<') {
                "".into()
            } else {
                line
            }
        });
        sign.front_text.set_client_messages(&shown);
        let mut saved = NbtCompound::new();
        sign.write_nbt(&mut saved);
        assert_eq!(saved_side(&saved), Some(side));

        sign.front_text
            .set_client_messages(&["new".into(), "".into(), "".into(), "".into()]);
        let mut saved = NbtCompound::new();
        sign.write_nbt(&mut saved);
        let line = saved_line(&saved, "front_text", 0);
        assert_eq!(TextComponent::from_nbt(&line).get_text(), "new");
    }
}

/// An item of a vanilla world holds the side in its component.
#[test]
fn a_sign_side_that_does_not_read_goes_from_the_item_to_the_sign() {
    let side = r#"{messages:["a","b","c","d"],color:"gone:pink",has_glowing_text:0b}"#;
    let side = pumpkin_nbt::snbt::parse_snbt(side).unwrap();
    let mut components = NbtCompound::new();
    components.put("minecraft:sign_text_front", side.clone());
    let mut record = NbtCompound::new();
    record.put_string("id", "minecraft:oak_sign".to_string());
    record.put_int("count", 1);
    record.put_compound("components", components);
    let item = ItemStack::read_item_stack(&record).unwrap();
    let sign = SignBlockEntity::from_nbt(&NbtCompound::new(), BlockPos::new(1, 64, 2));
    sign.apply_item_components(&item);
    let mut saved = NbtCompound::new();
    sign.write_nbt(&mut saved);
    assert_eq!(saved.get("front_text"), Some(&side));
}

/// A picked sign has the kept line in its block entity data. An empty line that a command or a
/// player sets on its item is not that line.
#[test]
fn an_empty_line_set_on_purpose_replaces_a_kept_line() {
    let position = BlockPos::new(1, 64, 2);
    let deep = extra_chain(256);
    let mut nbt = NbtCompound::new();
    nbt.put_compound("front_text", sign_text(0, deep.clone()));
    let sign = SignBlockEntity::from_nbt(&nbt, position);
    let mut item = ItemStack::new(1, &Item::OAK_SIGN);
    sign.collect_item_components(&mut item);
    let item = ItemStack::read_item_stack(&item.to_nbt().unwrap()).unwrap();
    assert_eq!(saved_line(&place_sign(&sign, &item), "front_text", 0), deep);

    let mut emptied = item.clone();
    let mut side = SignTextFrontImpl::DEFAULT;
    side.color = DyeColor::Red;
    emptied.set_data_component(side);
    assert_ne!(
        saved_line(&place_sign(&sign, &emptied), "front_text", 0),
        deep
    );

    // A sign without the block entity data has no line to restore.
    let fresh = SignBlockEntity::from_nbt(&NbtCompound::new(), position);
    fresh.apply_item_components(&item);
    let mut saved = NbtCompound::new();
    fresh.write_nbt(&mut saved);
    let line = saved_line(&saved, "front_text", 0);
    assert_eq!(
        TextComponent::try_from_nbt(&line),
        Some(TextComponent::empty())
    );
}
