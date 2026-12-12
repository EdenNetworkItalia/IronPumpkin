use pumpkin_data::entity::EntityType;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use super::Entity;
use crate::entity::ai::test_support::world;

/// A text of `levels` components, each in the `extra` of the one above.
fn extra_chain(levels: usize) -> NbtTag {
    let mut message = NbtTag::String("x".into());
    for _ in 1..levels {
        let mut outer = NbtCompound::new();
        outer.put_string("text", "x".to_string());
        outer.put_list("extra", vec![message]);
        message = NbtTag::Compound(outer);
    }
    message
}

/// Vanilla `Entity.load` reads `CustomName` with `ComponentSerialization.CODEC`, which has no
/// bound below the NBT depth limit. A name deeper than the server's text bounds shows empty and
/// saves unchanged until the entity gets a new name.
#[tokio::test]
async fn a_custom_name_too_deep_for_the_server_saves_unchanged()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let entity = Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    );
    let name = extra_chain(200);
    let mut nbt = NbtCompound::new();
    nbt.put("CustomName", name.clone());

    entity.read_nbt_non_mut(&nbt);
    assert_eq!(
        entity
            .custom_name
            .load()
            .as_ref()
            .clone()
            .map(TextComponent::get_text),
        Some(String::new())
    );
    let mut saved = NbtCompound::new();
    entity.write_nbt(&mut saved);
    assert_eq!(saved.get("CustomName"), Some(&name));

    entity.set_custom_name(TextComponent::text("Bessie"));
    let mut renamed = NbtCompound::new();
    entity.write_nbt(&mut renamed);
    assert_eq!(
        renamed.get("CustomName").map(TextComponent::from_nbt),
        Some(TextComponent::text("Bessie"))
    );
    world.level.shutdown().await;
    Ok(())
}
