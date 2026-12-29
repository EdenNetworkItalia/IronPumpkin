//! A `custom_name` that the server does not read in full stays with the block entity, the item or
//! the entity that has it, and goes on to the next one unchanged.

use std::sync::Arc;

use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{compound::NbtCompound, snbt::parse_snbt, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use super::BlockEntity;
use super::banner::BannerBlockEntity;
use super::beacon::BeaconBlockEntity;
use super::chest::ChestBlockEntity;
use super::command_block::CommandBlockEntity;
use super::copper_golem_statue::CopperGolemStatueBlockEntity;
use super::enchanting_table::EnchantingTableBlockEntity;
use super::skull::SkullBlockEntity;
use crate::entity::decoration::armor_stand::ArmorStandEntity;
use crate::entity::decoration::display::TextDisplayEntity;
use crate::entity::decoration::item_frame::ItemFrameEntity;
use crate::entity::decoration::mannequin::MannequinEntity;
use crate::entity::r#type::load_entity_from_nbt;
use crate::entity::{Entity, EntityBase};
use crate::saved_name::SavedName;
use crate::test_support::TestServer;

type Load = fn(&NbtCompound, BlockPos) -> Arc<dyn BlockEntity>;

fn load<T: BlockEntity + 'static>(nbt: &NbtCompound, pos: BlockPos) -> Arc<dyn BlockEntity> {
    Arc::new(T::from_nbt(nbt, pos))
}

/// Each block entity with a name, and the field that saves it.
const HOLDERS: [(&str, &str, Load); 6] = [
    ("chest", "CustomName", load::<ChestBlockEntity>),
    ("beacon", "CustomName", load::<BeaconBlockEntity>),
    ("banner", "CustomName", load::<BannerBlockEntity>),
    ("skull", "custom_name", load::<SkullBlockEntity>),
    ("command block", "CustomName", load::<CommandBlockEntity>),
    (
        "enchanting table",
        "CustomName",
        load::<EnchantingTableBlockEntity>,
    ),
];

/// A text nested past the text bounds, which vanilla reads up to the NBT depth limit.
fn deep_text() -> NbtTag {
    let leaf = || {
        let mut leaf = NbtCompound::new();
        leaf.put_string("text", "x".to_string());
        leaf
    };
    (1..200).fold(NbtTag::Compound(leaf()), |inner, _| {
        let mut outer = leaf();
        outer.put_list("extra", vec![inner]);
        NbtTag::Compound(outer)
    })
}

/// Names that a player can keep on an item and a holder.
fn unreadable_texts() -> [NbtTag; 2] {
    [deep_text(), parse_snbt("{zzz:1}").unwrap()]
}

fn holder_nbt(field: &str, name: &NbtTag) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put(field, name.clone());
    nbt
}

fn saved_name(holder: &dyn BlockEntity, field: &str) -> Option<NbtTag> {
    let mut nbt = NbtCompound::new();
    holder.write_nbt(&mut nbt);
    nbt.get(field).cloned()
}

/// The item after a save and a load.
fn reload(stack: &ItemStack) -> ItemStack {
    ItemStack::read_item_stack(&stack.to_nbt().unwrap()).unwrap()
}

fn item_name_tag(stack: &ItemStack) -> Option<NbtTag> {
    let nbt = stack.to_nbt()?;
    nbt.get_compound("components")?
        .get("minecraft:custom_name")
        .cloned()
}

#[test]
fn a_block_entity_saves_an_unreadable_name_unchanged() {
    let pos = BlockPos::new(1, 64, 2);
    for name in unreadable_texts().into_iter().chain([NbtTag::Int(5)]) {
        for (holder, field, load) in HOLDERS {
            let entity = load(&holder_nbt(field, &name), pos);
            assert_eq!(
                saved_name(entity.as_ref(), field),
                Some(name.clone()),
                "{holder}"
            );
        }
    }
}

/// Vanilla `collectImplicitComponents` and `applyImplicitComponents`: a broken block gives its
/// name to the item, and the placed item gives it back.
#[test]
fn an_unreadable_name_goes_through_the_item_of_a_block() {
    let pos = BlockPos::new(1, 64, 2);
    for name in unreadable_texts() {
        for (holder, field, load) in HOLDERS {
            let entity = load(&holder_nbt(field, &name), pos);
            let mut stack = ItemStack::new(1, &Item::STONE);
            entity.collect_loot_components(&mut stack, None);
            assert_eq!(item_name_tag(&stack), Some(name.clone()), "{holder}");
            let placed = load(&NbtCompound::new(), pos);
            placed.apply_item_components(&reload(&stack));
            assert_eq!(
                saved_name(placed.as_ref(), field),
                Some(name.clone()),
                "{holder}"
            );
        }
    }
}

#[tokio::test]
async fn an_unreadable_name_goes_between_an_item_and_an_entity() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let entity = |kind| Entity::new(world.clone(), Vector3::new(0.5, 64.0, 0.5), kind);
    for name in unreadable_texts() {
        let components = holder_nbt("minecraft:custom_name", &name);
        let mut item = NbtCompound::new();
        item.put_string("id", "minecraft:armor_stand".to_string());
        item.put_int("count", 1);
        item.put_compound("components", components);
        let item = ItemStack::read_item_stack(&item).unwrap();

        let stand = ArmorStandEntity::new(entity(&EntityType::ARMOR_STAND));
        crate::item::items::spawn_egg::apply_entity_variant(&item, &stand, None);
        let mut saved = NbtCompound::new();
        stand.get_entity().write_nbt(&mut saved);
        assert_eq!(saved.get("CustomName"), Some(&name));

        let frame = ItemFrameEntity::new(entity(&EntityType::ITEM_FRAME));
        frame.get_entity().read_nbt_non_mut(&saved);
        let dropped = frame.get_frame_item_stack_with_data();
        assert_eq!(item_name_tag(&reload(&dropped)), Some(name));
    }
}

/// Another thread renames the entity while an item gives it a name.
#[tokio::test]
async fn a_rename_does_not_get_the_saved_tag_of_another_name() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let stand = ArmorStandEntity::new(Entity::new(
        world,
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::ARMOR_STAND,
    ));
    let unread = parse_snbt("{zzz:1}").unwrap();
    let name = SavedName::read("test", &unread);
    let renamed = Some(TextComponent::text("new"));
    let runtime = tokio::runtime::Handle::current();
    for _ in 0..2000 {
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _runtime = runtime.enter();
                start.wait();
                name.clone().set_on(&stand);
            });
            scope.spawn(|| {
                let _runtime = runtime.enter();
                start.wait();
                stand.set_custom_name(TextComponent::text("new"));
            });
        });
        let is_renamed = *stand.get_entity().custom_name.load_full() == renamed;
        let mut saved = NbtCompound::new();
        stand.get_entity().write_nbt(&mut saved);
        let expected = if is_renamed {
            NbtTag::String("new".into())
        } else {
            unread.clone()
        };
        assert_eq!(saved.get("CustomName"), Some(&expected));
    }
}

/// Texts whose style a vanilla client does not decode.
const BAD_STYLES: [&str; 4] = [
    r#"{text:"x",hover_event:{action:"show_item",id:"gone:item",count:1}}"#,
    r#"{text:"x",click_event:{action:"open_url",url:"ftp://a"}}"#,
    r#"{text:"x",click_event:{action:"open_file",path:"a"}}"#,
    r#"{text:"x",click_event:{action:"change_page",page:0}}"#,
];

/// The form of a text that a client gets.
fn sent_form(name: &TextComponent) -> NbtTag {
    name.to_nbt_tag_for_version(&JavaMinecraftVersion::V_26_4)
}

fn plain() -> NbtTag {
    NbtTag::String("x".into())
}

/// The name goes from a name tag to an entity, which a restart saves and loads. A save of an
/// older Pumpkin holds the name as a JSON string.
#[tokio::test]
async fn an_entity_sends_no_undecodable_name_after_a_reload() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let stand = || {
        ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ))
    };
    let json = r#"{"text":"x","click_event":{"action":"open_file","path":"a"}}"#;
    let saved_names = BAD_STYLES
        .map(|text| parse_snbt(text).unwrap())
        .into_iter()
        .chain([NbtTag::String(json.into())]);
    for name in saved_names {
        let mut saved = NbtCompound::new();
        saved.put("CustomName", name.clone());
        let loaded = stand();
        loaded.get_entity().read_nbt_non_mut(&saved);
        let entity = loaded.get_entity();
        let name_sent = (*entity.custom_name.load_full()).as_ref().map(sent_form);
        assert_eq!(name_sent, Some(plain()));
        let mut again = NbtCompound::new();
        entity.write_nbt(&mut again);
        assert_eq!(again.get("CustomName"), Some(&name));
    }
}

/// The mannequin, the text display and the statue give a client the form that it decodes, and save
/// the tag unchanged.
#[tokio::test]
async fn a_holder_sends_no_undecodable_text_after_a_load() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let bad = parse_snbt(BAD_STYLES[0]).unwrap();
    for (id, field) in [("mannequin", "description"), ("text_display", "text")] {
        let mut record = NbtCompound::new();
        record.put_string("id", format!("minecraft:{id}"));
        record.put(field, bad.clone());
        let entity = load_entity_from_nbt(&record, Vector3::default(), &world).unwrap();
        let any = entity.cast_any();
        let text = any.downcast_ref::<MannequinEntity>().map_or_else(
            || {
                any.downcast_ref::<TextDisplayEntity>()
                    .map(TextDisplayEntity::get_text)
            },
            MannequinEntity::get_description,
        );
        assert_eq!(text.as_ref().map(sent_form), Some(plain()), "{id}");
        let mut saved = NbtCompound::new();
        entity.save_nbt(&mut saved);
        assert_eq!(saved.get(field), Some(&bad), "{id}");
    }

    let mut components = NbtCompound::new();
    components.put("minecraft:custom_name", bad);
    let mut record = NbtCompound::new();
    record.put_compound("components", components.clone());
    let statue = CopperGolemStatueBlockEntity::from_nbt(&record, BlockPos::new(1, 64, 2));
    let name_sent = statue.custom_name.lock().unwrap().as_ref().map(sent_form);
    assert_eq!(name_sent, Some(plain()));
    let mut saved = NbtCompound::new();
    statue.write_nbt(&mut saved);
    assert_eq!(saved.get_compound("components"), Some(&components));
}

/// Vanilla `BlockEntity.getUpdateTag` goes to a client.
#[test]
fn a_block_entity_sends_no_undecodable_name() {
    let pos = BlockPos::new(1, 64, 2);
    let bad = parse_snbt(r#"{text:"x",click_event:{action:"open_file",path:"a"}}"#).unwrap();
    for (holder, field, load) in HOLDERS {
        let entity = load(&holder_nbt(field, &bad), pos);
        if let Some(sent) = entity.chunk_data_nbt() {
            let sent = sent.get(field).map(TextComponent::from_nbt);
            assert_eq!(sent.as_ref().map(sent_form), Some(plain()), "{holder}");
        }
        assert_eq!(
            saved_name(entity.as_ref(), field),
            Some(bad.clone()),
            "{holder}"
        );
    }
}

#[test]
fn a_name_that_is_no_text_goes_from_the_item_to_the_block() {
    let pos = BlockPos::new(1, 64, 2);
    let name = NbtTag::Int(5);
    let mut stack = ItemStack::new(1, &Item::STONE);
    load::<ChestBlockEntity>(&holder_nbt("CustomName", &name), pos)
        .collect_loot_components(&mut stack, None);
    assert_eq!(item_name_tag(&stack), Some(name.clone()));
    for (holder, field, load) in HOLDERS {
        let placed = load(&NbtCompound::new(), pos);
        placed.apply_item_components(&reload(&stack));
        assert_eq!(
            saved_name(placed.as_ref(), field),
            Some(name.clone()),
            "{holder}"
        );
    }
}

#[tokio::test]
async fn a_name_that_is_no_text_goes_from_the_item_to_an_entity() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut record = NbtCompound::new();
    record.put_string("id", "minecraft:armor_stand".to_string());
    record.put_int("count", 1);
    record.put_compound(
        "components",
        holder_nbt("minecraft:custom_name", &NbtTag::Int(5)),
    );
    let item = ItemStack::read_item_stack(&record).unwrap();
    let stand = ArmorStandEntity::new(Entity::new(
        world,
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::ARMOR_STAND,
    ));
    crate::item::items::spawn_egg::apply_entity_variant(&item, &stand, None);
    let mut saved = NbtCompound::new();
    stand.get_entity().write_nbt(&mut saved);
    assert_eq!(saved.get("CustomName"), Some(&NbtTag::Int(5)));
}
