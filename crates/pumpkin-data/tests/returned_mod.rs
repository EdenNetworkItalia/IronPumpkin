//! An item and a component of a mod that is gone for one run and back for the next one. The
//! registries freeze once per process, so the run without the mod is a child process.
#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "test assertions, and the output of the child process"
)]

use std::process::Command;

use pumpkin_data::dynamic::{self, ItemDefinition};
use pumpkin_data::dynamic_registries::{self, DataComponentTypeDefinition};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;

const WITHOUT_MOD: &str = "IRONPUMPKIN_TEST_WITHOUT_MOD";
const SAVED: [&str; 2] = [
    r#"{id:"gone:backpack",count:3,components:{"gone:charge":5,"minecraft:damage":2}}"#,
    r#"{id:"minecraft:stone",count:2,components:{"gone:charge":7}}"#,
];

fn load_and_save(saved: &str) -> (ItemStack, String) {
    let saved = parse_snbt(saved).unwrap();
    let stack = ItemStack::read_item_stack(saved.extract_compound().unwrap()).unwrap();
    let saved = to_snbt(&NbtTag::Compound(stack.to_nbt().unwrap()));
    (stack, saved)
}

#[test]
fn a_returned_mod_reads_its_item() {
    if std::env::var_os(WITHOUT_MOD).is_some() {
        dynamic::freeze().unwrap();
        let (backpack, saved) = load_and_save(SAVED[0]);
        assert!(backpack.is_unknown());
        assert_eq!(backpack.item_count, 1);
        assert_eq!(parse_snbt(&saved), parse_snbt(SAVED[0]));
        let (stone, saved) = load_and_save(SAVED[1]);
        assert_eq!(stone.item, &Item::STONE);
        assert!(stone.custom_components.is_empty());
        assert_eq!(parse_snbt(&saved), parse_snbt(SAVED[1]));
        for saved in SAVED {
            println!("SAVED {}", load_and_save(saved).1);
        }
        return;
    }

    let child = Command::new(std::env::current_exe().unwrap())
        .args(["a_returned_mod_reads_its_item", "--exact", "--nocapture"])
        .env(WITHOUT_MOD, "1")
        .output()
        .unwrap();
    let output = String::from_utf8(child.stdout).unwrap();
    assert!(child.status.success(), "{output}");
    let saved: Vec<_> = output
        .lines()
        .filter_map(|line| Some(line.split_once("SAVED ")?.1))
        .collect();
    assert_eq!(saved.len(), SAVED.len());

    dynamic::register_item(ItemDefinition {
        name: "gone:backpack".to_owned(),
        display: &Item::BUNDLE,
        block: None,
        tags: Vec::new(),
    })
    .unwrap();
    dynamic_registries::register_data_component_type(DataComponentTypeDefinition {
        name: "gone:charge".to_owned(),
        persistent: true,
        validate: |_| true,
        raw: None,
    })
    .unwrap();
    dynamic::freeze().unwrap();
    let charge = dynamic_registries::data_component_type_by_name("gone:charge")
        .unwrap()
        .id;
    let (backpack, _) = load_and_save(saved[0]);
    assert_eq!(backpack.item.registry_key, "gone:backpack");
    assert_eq!(backpack.item_count, 3);
    assert_eq!(backpack.get_damage(), 2);
    assert_eq!(backpack.get_custom_component(charge), Some(&NbtTag::Int(5)));
    let (stone, _) = load_and_save(saved[1]);
    assert_eq!(stone.get_custom_component(charge), Some(&NbtTag::Int(7)));
}
