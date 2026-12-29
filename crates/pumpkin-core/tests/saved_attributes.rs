//! Saved attributes of an entity become live when its type has them, as with vanilla
//! `AttributeMap#apply` and the default attributes that `NeoForge` gives
//! (`LivingEntity#createLivingAttributes`, `EntityAttributeModificationEvent`). The content registry
//! is process-wide and freezes once, so this file is its own test binary. It holds the
//! `/attribute` tests with a mod attribute for the same reason.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first error"
)]

mod support;

use std::sync::{Arc, LazyLock};

use pumpkin_core::{
    command::{CommandSender, context::command_source::CommandSource},
    content::attributes::{self, AttributeRef},
    entity::{
        EntityBase,
        attributes::{Modifier, ModifierOperation},
        living::LivingEntity,
        r#type::load_entity_from_nbt,
    },
    server::Server,
    world::World,
};
use pumpkin_data::{
    attributes::Attributes,
    dynamic_registries::{self, AttributeDefinition, AttributeRange},
};
use pumpkin_nbt::{compound::NbtCompound, snbt::parse_snbt, tag::NbtTag};
use pumpkin_util::{
    math::{vector2::Vector2, vector3::Vector3},
    text::TextComponent,
};

/// Registers the attributes of the test mod before the server freezes the registries. The zombie
/// has `test:reach`, no entity type has `test:charge`.
static SERVER: LazyLock<&'static Arc<Server>> = LazyLock::new(|| {
    for name in ["test:reach", "test:charge"] {
        dynamic_registries::register_attribute(AttributeDefinition {
            name: name.to_owned(),
            default_value: 1.0,
            range: AttributeRange::Ranged {
                min: 0.0,
                max: 64.0,
            },
            syncable: false,
        })
        .unwrap();
    }
    attributes::add("minecraft:zombie", AttributeRef::named("test:reach"), 1.0).unwrap();
    support::server()
});

fn world() -> Arc<World> {
    SERVER.worlds.load()[0].clone()
}

fn record(entity: &str, saved: &str) -> NbtCompound {
    let tag = parse_snbt(&format!("{{id:\"{entity}\",attributes:[{saved}]}}")).unwrap();
    let mut record = tag.extract_compound().unwrap().clone();
    record.put_list("Pos", [8.5, 64.0, 8.5].map(NbtTag::Double).to_vec());
    record
}

fn load(record: &NbtCompound) -> Arc<dyn EntityBase> {
    load_entity_from_nbt(record, Vector3::default(), &world()).unwrap()
}

fn save(entity: &Arc<dyn EntityBase>) -> NbtCompound {
    let mut saved = NbtCompound::new();
    entity.save_nbt(&mut saved);
    saved
}

fn living(entity: &Arc<dyn EntityBase>) -> &LivingEntity {
    entity.get_living_entity().unwrap()
}

fn entry<'a>(saved: &'a NbtCompound, id: &str) -> Option<&'a NbtCompound> {
    saved
        .get_list("attributes")?
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|entry| entry.get_string("id") == Some(id))
}

fn modifier_ids(saved: &NbtCompound, id: &str) -> Vec<String> {
    let mut ids: Vec<String> = entry(saved, id)
        .and_then(|entry| entry.get_list("modifiers"))
        .into_iter()
        .flatten()
        .filter_map(|modifier| Some(modifier.extract_compound()?.get_string("id")?.to_owned()))
        .collect();
    ids.sort();
    ids
}

fn add_modifier(living: &LivingEntity, attribute: &Attributes, id: &str) {
    living.update_attribute(attribute, |instance| {
        instance.add_or_replace_permanent_modifier(Modifier {
            id: id.to_owned(),
            amount: 1.0,
            operation: ModifierOperation::Add,
        });
    });
}

fn saved_entry(attribute: &str, base: f64) -> String {
    format!(
        "{{id:\"{attribute}\",base:{base:?}d,modifiers:[{{id:\"test:first\",amount:1.0d,operation:\"add_value\"}}]}}"
    )
}

/// The entry of `attribute` is live after a load of `entity`, and a later change keeps it.
fn assert_live_after_a_load(entity: &str, attribute: &str, base: f64) {
    LazyLock::force(&SERVER);
    let kind = Attributes::from_name(attribute).unwrap();
    let loaded = load(&record(entity, &saved_entry(attribute, base)));
    assert_eq!(living(&loaded).get_attribute_value(kind), base + 1.0);

    add_modifier(living(&loaded), kind, "test:second");
    let saved = save(&loaded);
    assert_eq!(
        modifier_ids(&saved, attribute),
        ["test:first", "test:second"]
    );
    assert_eq!(living(&load(&saved)).get_attribute_value(kind), base + 2.0);
}

#[test]
fn a_saved_swim_speed_modifier_survives_a_reload_and_a_change() {
    assert_live_after_a_load("minecraft:zombie", "neoforge:swim_speed", 1.0);
}

#[test]
fn a_saved_creative_flight_modifier_of_a_zombie_stays_inactive() {
    LazyLock::force(&SERVER);
    let saved = saved_entry("neoforge:creative_flight", 0.0);
    let zombie = load(&record("minecraft:zombie", &saved));
    assert_eq!(
        living(&zombie).get_attribute_value(&Attributes::NEOFORGE_CREATIVE_FLIGHT),
        0.0
    );
    assert_eq!(
        modifier_ids(&save(&zombie), "neoforge:creative_flight"),
        ["test:first"]
    );
}

/// The entry is the one that the save holds while the mod is absent: unchanged.
#[test]
fn a_mod_attribute_of_a_returned_mod_is_live_again() {
    assert_live_after_a_load("minecraft:zombie", "test:reach", 3.0);
}

#[test]
fn an_attribute_that_the_type_lacks_stays_unchanged() {
    LazyLock::force(&SERVER);
    for attribute in ["minecraft:attack_damage", "test:charge", "gone:mana"] {
        let cow = record("minecraft:cow", &saved_entry(attribute, 5.0));
        let saved = save(&load(&save(&load(&cow))));
        assert_eq!(
            entry(&saved, attribute),
            entry(&cow, attribute),
            "{attribute}"
        );
    }
}

/// `NeoForge` gives a type a mod attribute only through `EntityAttributeModificationEvent`.
/// `AttributeMap#getInstance` is null otherwise.
#[test]
fn an_attribute_that_neoforge_does_not_give_takes_no_instance() {
    LazyLock::force(&SERVER);
    for name in ["test:charge", "neoforge:creative_flight"] {
        let attribute = Attributes::from_name(name).unwrap();
        let plain = load(&record("minecraft:cow", ""));
        add_modifier(living(&plain), attribute, "test:second");
        living(&plain).set_attribute_base(attribute, 1.0);
        assert_eq!(entry(&save(&plain), name), None, "{name}");

        let cow = record("minecraft:cow", &saved_entry(name, 0.0));
        let kept = load(&cow);
        add_modifier(living(&kept), attribute, "test:second");
        living(&kept).set_attribute_base(attribute, 1.0);
        assert_eq!(entry(&save(&kept), name), entry(&cow, name), "{name}");
    }
}

/// Vanilla `AttributeMap#getInstance` is null for it, so a base value has no instance to go to.
#[test]
fn a_base_value_makes_no_instance_of_an_attribute_that_the_type_lacks() {
    LazyLock::force(&SERVER);
    let cow = record(
        "minecraft:cow",
        &saved_entry("minecraft:attack_damage", 5.0),
    );
    let loaded = load(&cow);
    living(&loaded).set_attribute_base(&Attributes::ATTACK_DAMAGE, 9.0);
    living(&loaded).set_attribute_base(&Attributes::FLYING_SPEED, 9.0);
    let saved = save(&loaded);
    assert_eq!(
        entry(&saved, "minecraft:attack_damage"),
        entry(&cow, "minecraft:attack_damage")
    );
    assert_eq!(entry(&saved, "minecraft:flying_speed"), None);
}

fn console() -> CommandSource {
    CommandSource::new(
        CommandSender::Console,
        world(),
        None,
        Vector3::default(),
        Vector2::default(),
        "Test".to_string(),
        TextComponent::text("Test"),
        Arc::clone(*SERVER),
    )
    .with_silent()
}

/// Runs `/attribute <entity> <arguments>`. Returns the result, or the message of the error.
fn run(entity: &Arc<dyn EntityBase>, arguments: &str) -> Result<i32, String> {
    let uuid = entity.get_entity().entity_uuid;
    SERVER
        .command_dispatcher
        .load()
        .execute_input(&format!("attribute {uuid} {arguments}"), &console())
        .map_err(|error| error.message.get_text())
}

fn spawn_zombie() -> Arc<dyn EntityBase> {
    let zombie = load(&record("minecraft:zombie", ""));
    assert!(world().spawn_entity(zombie.clone()));
    zombie
}

const SUBCOMMANDS: [&str; 7] = [
    "get",
    "base get",
    "base set 5",
    "base reset",
    "modifier add test:one 2 add_value",
    "modifier value get test:one",
    "modifier remove test:one",
];

/// `NeoForge` gives `neoforge:swim_speed` to each living entity and a mod gives `test:reach` to the
/// zombie, so `AttributeMap#hasAttribute` is true before the first change.
#[test]
fn the_attribute_command_takes_the_attributes_of_neoforge_and_of_mods() {
    for name in ["neoforge:swim_speed", "test:reach"] {
        // Each subcommand but the two that read a modifier works on a new entity.
        for subcommand in &SUBCOMMANDS[..5] {
            run(&spawn_zombie(), &format!("{name} {subcommand}"))
                .unwrap_or_else(|error| panic!("{name} {subcommand}: {error}"));
        }
        let zombie = spawn_zombie();
        let results = [
            ("get", 1),
            ("base set 5", 5),
            ("base get", 5),
            ("modifier add test:one 2 add_value", 1),
            ("modifier value get test:one", 2),
            ("get", 7),
            ("modifier remove test:one", 1),
            ("get", 5),
            ("base reset", 1),
            ("get", 1),
        ];
        for (subcommand, result) in results {
            assert_eq!(
                run(&zombie, &format!("{name} {subcommand}")),
                Ok(result),
                "{name} {subcommand}"
            );
        }
    }
}

#[test]
fn the_attribute_command_refuses_an_attribute_that_the_type_lacks() {
    let zombie = spawn_zombie();
    for name in ["neoforge:creative_flight", "test:charge"] {
        for subcommand in SUBCOMMANDS {
            let error = run(&zombie, &format!("{name} {subcommand}")).unwrap_err();
            assert!(error.contains("has no attribute"), "{subcommand}: {error}");
        }
    }
    run(&zombie, "test:unknown get").unwrap_err();
}

#[test]
fn the_attribute_command_suggests_the_attributes_of_neoforge_and_of_mods() {
    let dispatcher = SERVER.command_dispatcher.load();
    for (typed, name) in [
        ("neoforge:sw", "neoforge:swim_speed"),
        ("test:r", "test:reach"),
    ] {
        let names = dispatcher.suggest(&format!("attribute @s {typed}"), &console());
        assert!(names.iter().any(|s| s.suggestion == name), "{name}");
    }
}
