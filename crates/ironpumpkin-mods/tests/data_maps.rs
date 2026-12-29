//! The scenarios of the spec `neoforge-data-maps`
//! (`openspec/changes/neoforge-shaped-plugin-api`) that need a server: a mod registers a data map
//! type and `/reload` reads the files of the world data packs. The types register once per
//! process, so this file is its own test binary.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex, OnceLock};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    data_maps::{DataMapType, DataMapsUpdatedEvent, RegisterDataMapTypesEvent, UpdateCause},
    event::{BoxFuture, EventHandler, EventPriority},
    pumpkin_core::{plugin::startup::STARTUP_HOOK, server::Server},
    pumpkin_util::identifier::Identifier,
    register_mod,
};

static WEIGHT: OnceLock<DataMapType<i32>> = OnceLock::new();

fn weight() -> &'static DataMapType<i32> {
    WEIGHT.get_or_init(|| {
        DataMapType::builder(
            Identifier::parse_static("mapmod:weight"),
            Identifier::parse_static("minecraft:item"),
        )
        .build()
    })
}

struct MapMod;

impl NativeMod for MapMod {
    fn id(&self) -> &'static str {
        "mapmod"
    }

    fn display_name(&self) -> &'static str {
        "Map mod"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, _cx: &mut ModInit) {}

    fn register_data_map_types(&self, event: &mut RegisterDataMapTypesEvent) {
        event.register(weight()).unwrap();
    }
}

register_mod!(MapMod);

/// The registry, the cause and the value of a stick at each event of the items.
type Seen = Arc<Mutex<Vec<(String, UpdateCause, Option<i32>)>>>;

struct Record(Seen);

impl EventHandler<DataMapsUpdatedEvent> for Record {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut DataMapsUpdatedEvent,
    ) -> BoxFuture<'a, ()> {
        if event.registry_key().to_string() == "minecraft:item" {
            let stick = weight().get_data(&Identifier::parse_static("minecraft:stick"));
            self.0.lock().unwrap().push((
                event.registry_key().to_string(),
                event.cause(),
                stick.map(|value| *value),
            ));
        }
        Box::pin(async {})
    }
}

/// Scenario "A reload": `DataMapLoader.apply` posts `DataMapsUpdatedEvent` with the cause
/// `SERVER_RELOAD` after the values of the registry are in place.
#[test]
fn a_reload_fires_the_updated_event_with_the_new_values() {
    STARTUP_HOOK.set(ironpumpkin_mods::init_mods).unwrap();
    let server = support::server();
    let pack = server
        .basic_config
        .get_world_path()
        .join("datapacks/weights");
    let file = pack.join("data/mapmod/data_maps/item/weight.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack": {"pack_format": 94, "description": "data maps"}}"#,
    )
    .unwrap();
    std::fs::write(&file, r#"{"values": {"minecraft:stick": 4}}"#).unwrap();
    let mut level = (**server.level_info.load()).clone();
    level.data_packs.enabled.push("file/weights".to_owned());
    server.level_info.store(Arc::new(level));

    let seen = Seen::default();
    server.plugin_manager.register::<DataMapsUpdatedEvent, _>(
        Arc::new(Record(seen.clone())),
        EventPriority::Normal,
        true,
    );
    server.reload_datapacks(server);
    std::fs::write(&file, r#"{"values": {"minecraft:stick": 9}}"#).unwrap();
    server.reload_datapacks(server);

    // The built-in maps of the items have values too, so each load has one event of the items.
    let items = "minecraft:item".to_owned();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            (items.clone(), UpdateCause::ServerReload, Some(4)),
            (items, UpdateCause::ServerReload, Some(9)),
        ]
    );
}
