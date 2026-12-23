//! The log lines for the parts of a saved item that do not load.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use std::sync::{Arc, Mutex};

use pumpkin_data::data_component_impl::{ChargedProjectilesImpl, DataComponentImpl, LockImpl};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::snbt::parse_snbt;
use pumpkin_nbt::tag::NbtTag;

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl tracing::field::Visit for Log {
    fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.lock().unwrap().push(format!("{value:?}"));
    }
}

impl tracing::Subscriber for Log {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut self.clone());
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

fn logged<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let log = Log::default();
    let value = tracing::subscriber::with_default(log.clone(), f);
    let lines = log.0.lock().unwrap().clone();
    (value, lines)
}

fn read(snbt: &str) -> ItemStack {
    let NbtTag::Compound(item) = parse_snbt(snbt).unwrap() else {
        panic!("{snbt} is not a compound");
    };
    ItemStack::read_item_stack(&item).unwrap()
}

#[test]
fn a_projectile_that_does_not_load_in_full_is_logged_at_the_load_only() {
    let (stack, load) = logged(|| {
        read(
            r#"{id:"crossbow",components:{charged_projectiles:[{id:"arrow",components:{damage:-1}}]}}"#,
        )
    });
    assert_eq!(load.len(), 1, "{load:?}");
    let charged = stack
        .get_data_component::<ChargedProjectilesImpl>()
        .unwrap();
    let (_, uses) = logged(|| (charged.get_hash(), charged.write_data()));
    assert!(uses.is_empty(), "{uses:?}");
}

#[test]
fn an_invalid_lock_is_logged_at_the_load_only_and_opens_for_no_item() {
    let lock = parse_snbt(r#"{items:["stone","nope:x"]}"#).unwrap();
    let (lock, load) = logged(|| LockImpl::read_data(&lock).unwrap());
    assert_eq!(load.len(), 1, "{load:?}");
    let key = read(r#"{id:"stone"}"#);
    let (opens, tries) = logged(|| lock.unlocks_with(&key));
    assert!(!opens);
    assert!(tries.is_empty(), "{tries:?}");
}

/// One line for each loss, with the item and the component.
#[test]
fn each_part_of_an_item_that_does_not_load_is_logged() {
    let mut failures = Vec::new();
    for (component, value) in [
        ("tooltip_display", r#"{hidden_components:["nope"]}"#),
        ("potion_contents", r#"{potion:"nope"}"#),
        ("potion_contents", "{custom_effects:[{id:3}]}"),
        ("writable_book_content", "{pages:[3]}"),
        (
            "written_book_content",
            r#"{title:"a",author:"b",pages:[3]}"#,
        ),
        ("death_protection", r#"{death_effects:[{type:"nope"}]}"#),
        ("suspicious_stew_effects", "[{x:1}]"),
        ("suspicious_stew_effects", r#"[{id:"nope"}]"#),
        (
            "kinetic_weapon",
            "{damage_conditions:{max_duration_ticks:-1}}",
        ),
        ("pot_decorations", r#"{back:"nope"}"#),
        ("mymod:gone", "1"),
        ("creative_slot_lock", "{}"),
        ("damage", "-1"),
        ("container", r#"[{slot:0,item:{id:"nope"}}]"#),
        ("bundle_contents", r#"[{id:"nope"}]"#),
        ("lore", r#"["a",3]"#),
        ("custom_model_data", r#"{floats:["x"]}"#),
        ("can_break", r##"{blocks:"#nope:gone"}"##),
        ("can_break", r#"[{blocks:"stone"},{blocks:"nope"}]"#),
        ("lock", r#"{items:"nope"}"#),
    ] {
        let item = format!(r#"{{id:"stone",components:{{"{component}":{value}}}}}"#);
        let (_, log) = logged(|| read(&item));
        if log.len() != 1 || !log[0].contains("stone") || !log[0].contains(component) {
            failures.push(format!("{component}:{value}: {log:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
