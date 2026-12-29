use super::{BLOCK_STATE, read_block_state, write_block_state};
use pumpkin_data::BlockStateId;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::block::state_nbt::block_state_to_nbt;

#[test]
fn an_unreadable_state_becomes_air() {
    let air = Some(i32::from(BlockStateId::AIR.as_u16()));
    let mut nbt = NbtCompound::new();
    nbt.put_int(BLOCK_STATE, i32::MAX);
    assert_eq!(read_block_state(&nbt), air);

    let mut nbt = NbtCompound::new();
    nbt.put_string(BLOCK_STATE, "minecraft:not_a_block".to_string());
    assert_eq!(read_block_state(&nbt), air);

    assert_eq!(read_block_state(&NbtCompound::new()), None);
}

#[test]
fn an_invalid_state_id_is_written_as_air() {
    let mut nbt = NbtCompound::new();
    write_block_state(&mut nbt, -5);
    let mut air = NbtCompound::new();
    air.put_compound(BLOCK_STATE, block_state_to_nbt(BlockStateId::AIR));
    assert_eq!(nbt, air);
}

/// Vanilla `Display.TextDisplay.addAdditionalSaveData` stores `text` with
/// `ComponentSerialization.CODEC`.
#[tokio::test]
async fn a_text_display_saves_its_text_as_a_component() {
    use crate::entity::decoration::display::TextDisplayEntity;
    use crate::entity::r#type::load_entity_from_nbt;
    use crate::test_support::TestServer;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::text::{TextComponent, color::NamedColor};
    use pumpkin_util::version::JavaMinecraftVersion;

    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let load = |nbt: &NbtCompound| load_entity_from_nbt(nbt, Vector3::default(), &world).unwrap();
    let mut record = NbtCompound::new();
    record.put_string("id", "minecraft:text_display".to_string());
    // The last one reads as the JSON string of an older save, so it saves as a compound.
    for text in [
        TextComponent::text("hi"),
        TextComponent::text("hi").color_named(NamedColor::Red),
        TextComponent::text(r#"{"text":"a"}"#),
    ] {
        let entity = load(&record);
        let display = entity
            .cast_any()
            .downcast_ref::<TextDisplayEntity>()
            .unwrap();
        display.set_text(text.clone());
        let mut saved = NbtCompound::new();
        entity.save_nbt(&mut saved);
        let form = text.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4);
        let expected = match form {
            NbtTag::String(plain) if plain.starts_with('{') => {
                NbtTag::Compound(text.to_nbt_compound_for_version(&JavaMinecraftVersion::V_26_4))
            }
            form => form,
        };
        assert_eq!(saved.get("text"), Some(&expected));
        let reloaded = load(&saved);
        let reloaded = reloaded
            .cast_any()
            .downcast_ref::<TextDisplayEntity>()
            .unwrap();
        assert_eq!(reloaded.get_text(), text);
    }

    record.put_string("text", r#"{"text":"old","color":"red"}"#.to_string());
    let entity = load(&record);
    let display = entity
        .cast_any()
        .downcast_ref::<TextDisplayEntity>()
        .unwrap();
    assert_eq!(
        display.get_text(),
        TextComponent::text("old").color_named(NamedColor::Red)
    );
}
