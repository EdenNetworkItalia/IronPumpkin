//! The parts of a stack that do not load never reach a client, and a client that sends a stack back
//! does not remove them. The registries freeze once per process, so this file is its own test
//! binary.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use std::borrow::Cow;
use std::sync::Once;

use pumpkin_data::dynamic::{self, ContentIds};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_nbt::snbt::parse_snbt;
use pumpkin_protocol::EncodingKey;
use pumpkin_protocol::codec::item_stack_seralizer::{ItemStackSerializer, OptionalItemStackHash};
use pumpkin_protocol::java::client::play::MerchantOffer;

const BACKPACK: &str = r#"{id:"gone:backpack",count:3,components:{"gone:charge":5}}"#;

fn read(snbt: &str) -> ItemStack {
    static FREEZE: Once = Once::new();
    FREEZE.call_once(|| {
        dynamic::freeze().unwrap();
    });
    let saved = parse_snbt(snbt).unwrap();
    ItemStack::read_item_stack(saved.extract_compound().unwrap()).unwrap()
}

fn forms(stack: &ItemStack, ids: ContentIds) -> [Vec<u8>; 3] {
    let key = EncodingKey::new(CURRENT_MC_VERSION, ids);
    let stack = ItemStackSerializer(Cow::Borrowed(stack));
    let mut forms = [Vec::new(), Vec::new(), Vec::new()];
    stack.write_with_version(&mut forms[0], &key).unwrap();
    stack
        .write_length_prefixed_with_version(&mut forms[1], &key)
        .unwrap();
    stack
        .write_template_with_version(&mut forms[2], &key)
        .unwrap();
    forms
}

/// A stack with parts that do not load, and the stack that a client has for it.
fn pairs() -> [(ItemStack, ItemStack); 5] {
    let bee =
        |entity: &str| format!("{{entity_data:{{{entity}}},ticks_in_hive:1,min_ticks_in_hive:2}}");
    let hive = |bees: &str| {
        read(&format!(
            r#"{{id:"bee_nest",components:{{bees:[{bees}]}}}}"#
        ))
    };
    let egg = |effects: &str| {
        read(&format!(
            r#"{{id:"pig_spawn_egg",components:{{entity_data:{{id:"pig",active_effects:[{effects}]}}}}}}"#
        ))
    };
    [
        (
            hive(&format!(
                "{},{}",
                bee(r#"id:"gone:bee""#),
                bee(r#"id:"bee",active_effects:[{id:"gone:glow"}]"#)
            )),
            hive(&bee(r#"id:"bee",active_effects:[]"#)),
        ),
        (egg(r#"{id:"gone:glow"}"#), egg("")),
        (read(BACKPACK), ItemStack::new(1, &Item::DEBUG_STICK)),
        (
            read(r#"{id:"stone",count:5,components:{"gone:charge":5,damage:-1,repair_cost:4}}"#),
            read(r#"{id:"stone",count:5,components:{repair_cost:4}}"#),
        ),
        (
            read(&format!(
                r#"{{id:"bundle",components:{{bundle_contents:[{BACKPACK},{{id:"dirt",components:{{"gone:charge":1}}}}]}}}}"#
            )),
            read(r#"{id:"bundle",components:{bundle_contents:[{id:"debug_stick"},{id:"dirt"}]}}"#),
        ),
    ]
}

#[test]
fn raw_parts_never_reach_a_client() {
    for (stack, shown) in pairs() {
        for ids in [ContentIds::Real, ContentIds::Display] {
            assert_eq!(forms(&stack, ids), forms(&shown, ids));

            // A click sends the hash of the stack that the client has.
            let mut hash = vec![1];
            let mut write = |value: i32| {
                let mut value = value.cast_unsigned();
                while value >= 0x80 {
                    hash.push(value as u8 | 0x80);
                    value >>= 7;
                }
                hash.push(value as u8);
            };
            write(i32::from(shown.item.id));
            write(i32::from(shown.item_count));
            write(i32::try_from(shown.patch.len()).unwrap());
            for (id, value) in &shown.patch {
                let mut id = i32::from(id.to_id());
                while id >= 0x80 {
                    hash.push(id as u8 | 0x80);
                    id >>= 7;
                }
                hash.push(id as u8);
                hash.extend(value.as_ref().unwrap().get_hash().to_be_bytes());
            }
            hash.push(0);
            let hash = OptionalItemStackHash::read(&mut &*hash).unwrap();
            assert!(hash.hash_equals(&stack, ids));
        }
    }
}

#[test]
fn a_creative_client_that_sends_back_the_stack_keeps_its_raw_parts() {
    for (stack, shown) in pairs() {
        for ids in [ContentIds::Real, ContentIds::Display] {
            let kept = ItemStackSerializer::restore_from_client(&stack, &shown, ids).unwrap();
            assert!(kept.are_equal(&stack));
            let mut changed = shown.clone();
            changed.set_custom_name("other".to_owned());
            assert!(ItemStackSerializer::restore_from_client(&stack, &changed, ids).is_none());
        }
    }
}

/// An offer of a merchant stays in the save with its unknown item, and nobody can use it.
#[test]
fn an_offer_with_an_unknown_item_is_closed() {
    let offer = |cost: ItemStack, output: ItemStack| MerchantOffer {
        base_cost_a: cost.into(),
        output: output.into(),
        cost_b: None,
        reward_exp: true,
        uses: 0,
        max_uses: 12,
        xp: 1,
        special_price: 0,
        price_multiplier: 0.0,
        demand: 0,
    };
    let emerald = || ItemStack::new(1, &Item::EMERALD);
    assert!(!offer(emerald(), ItemStack::new(1, &Item::BREAD)).is_out_of_stock());
    assert!(offer(emerald(), read(BACKPACK)).is_out_of_stock());
    assert!(offer(read(BACKPACK), emerald()).is_out_of_stock());
}
