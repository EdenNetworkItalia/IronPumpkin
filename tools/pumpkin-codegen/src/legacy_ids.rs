//! Maps the numeric ids of an older data version to the ids of this one.
//!
//! `assets/legacy/<data version>.json` holds the id layout of an older version: its blocks in id
//! order with their properties (states follow in that order, the last property varies fastest),
//! its biomes and its fluids. The pump chunk format stores these ids, so a pump chunk of that data
//! version reads through the tables this module generates.

use std::{collections::HashMap, fs, path::Path};

use proc_macro2::{Literal, TokenStream};
use quote::quote;
use serde::Deserialize;
use serde_json::Value;

/// Vanilla `FluidRenameFix` "Remove flowing fluid types fix" (schema 5123 in `DataFixers`).
const FLUID_RENAMES: &[(&str, &str)] = &[("flowing_water", "water"), ("flowing_lava", "lava")];

#[derive(Deserialize)]
#[serde(untagged)]
enum LegacyBlock {
    Plain(String),
    WithProperties(String, Vec<(String, Vec<String>)>),
}

#[derive(Deserialize)]
struct LegacyLayout {
    blocks: Vec<LegacyBlock>,
    biomes: Vec<String>,
    fluids: Vec<String>,
}

/// A block of this version: its id, its first state and its properties with their values.
struct CurrentBlock {
    id: u16,
    first_state: u16,
    default_state: u16,
    properties: Vec<(String, Vec<String>)>,
}

/// The value indices of state `index` of a block: the last property varies fastest.
fn state_values(properties: &[(String, Vec<String>)], mut index: usize) -> Vec<usize> {
    let mut values = vec![0; properties.len()];
    for (slot, (_, property_values)) in values.iter_mut().zip(properties).rev() {
        *slot = index % property_values.len();
        index /= property_values.len();
    }
    values
}

impl CurrentBlock {
    fn state(&self, values: &[usize]) -> u16 {
        let index = values
            .iter()
            .zip(&self.properties)
            .fold(0, |index, (value, (_, property_values))| {
                index * property_values.len() + value
            });
        self.first_state + u16::try_from(index).unwrap()
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap())
        .unwrap_or_else(|err| panic!("Failed to parse {}: {err}", path.display()))
}

fn property_values(property: &Value) -> Vec<String> {
    match property["type"].as_str() {
        Some("boolean") => vec!["true".to_string(), "false".to_string()],
        Some("int") => {
            let min = property["min"].as_i64().unwrap();
            let max = property["max"].as_i64().unwrap();
            (min..=max).map(|value| value.to_string()).collect()
        }
        _ => property["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect(),
    }
}

fn current_blocks() -> HashMap<String, CurrentBlock> {
    let properties: HashMap<i64, Value> = read_json(Path::new("../../assets/properties.json"))
        .as_array()
        .unwrap()
        .iter()
        .map(|property| (property["hash_key"].as_i64().unwrap(), property.clone()))
        .collect();
    read_json(Path::new("../../assets/blocks.json"))["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            let properties = block["properties"]
                .as_array()
                .unwrap()
                .iter()
                .map(|hash| {
                    let property = &properties[&hash.as_i64().unwrap()];
                    (
                        property["serialized_name"].as_str().unwrap().to_string(),
                        property_values(property),
                    )
                })
                .collect();
            let current = CurrentBlock {
                id: block["id"].as_u64().unwrap() as u16,
                first_state: block["states"][0]["id"].as_u64().unwrap() as u16,
                default_state: block["default_state_id"].as_u64().unwrap() as u16,
                properties,
            };
            (block["name"].as_str().unwrap().to_string(), current)
        })
        .collect()
}

/// The biome ids of `biome.rs`: the sorted files of the datapack's `worldgen/biome` folder.
fn current_biomes() -> HashMap<String, u8> {
    let mut paths: Vec<_> = fs::read_dir("../../assets/datapack/data/minecraft/worldgen/biome")
        .expect("Missing worldgen/biome directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .iter()
        .enumerate()
        .map(|(id, path)| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            (name, u8::try_from(id).unwrap())
        })
        .collect()
}

fn current_fluids() -> HashMap<String, u16> {
    read_json(Path::new("../../assets/fluids.json"))
        .as_array()
        .unwrap()
        .iter()
        .map(|fluid| {
            (
                fluid["name"].as_str().unwrap().to_string(),
                fluid["id"].as_u64().unwrap() as u16,
            )
        })
        .collect()
}

fn strip_namespace(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// The tables of one older data version.
fn legacy_tables(
    data_version: i32,
    layout: &LegacyLayout,
    blocks: &HashMap<String, CurrentBlock>,
    biomes: &HashMap<String, u8>,
    fluids: &HashMap<String, u16>,
) -> TokenStream {
    let mut block_ids = Vec::with_capacity(layout.blocks.len());
    let mut state_ids = Vec::new();
    for legacy in &layout.blocks {
        let (name, legacy_properties) = match legacy {
            LegacyBlock::Plain(name) => (name, &[][..]),
            LegacyBlock::WithProperties(name, properties) => (name, &properties[..]),
        };
        let block = blocks.get(strip_namespace(name)).unwrap_or_else(|| {
            panic!("{data_version}: block {name} is not in this version; add its rename")
        });
        block_ids.push(Literal::u16_unsuffixed(block.id));

        let state_count: usize = legacy_properties.iter().map(|(_, v)| v.len()).product();
        let default_values = state_values(
            &block.properties,
            usize::from(block.default_state - block.first_state),
        );
        for index in 0..state_count {
            let legacy_values = state_values(legacy_properties, index);
            // Vanilla `StateDefinition.appendPropertyCodec`: a property the saved state lacks
            // takes the value of the default state; a key the block no longer has is ignored.
            let mut values = default_values.clone();
            for (slot, (property, property_values)) in values.iter_mut().zip(&block.properties) {
                let Some(position) = legacy_properties.iter().position(|(p, _)| p == property)
                else {
                    continue;
                };
                let (_, legacy_property_values) = &legacy_properties[position];
                let value = &legacy_property_values[legacy_values[position]];
                *slot = property_values
                    .iter()
                    .position(|v| v == value)
                    .unwrap_or_else(|| {
                        panic!("{data_version}: {name} {property}={value} is not in this version")
                    });
            }
            state_ids.push(Literal::u16_unsuffixed(block.state(&values)));
        }
    }

    let biome_ids = layout.biomes.iter().map(|name| {
        Literal::u8_unsuffixed(
            *biomes
                .get(strip_namespace(name))
                .unwrap_or_else(|| panic!("{data_version}: biome {name} is not in this version")),
        )
    });
    let fluid_ids = layout.fluids.iter().map(|name| {
        let name = strip_namespace(name);
        let name = FLUID_RENAMES
            .iter()
            .find(|(old, _)| *old == name)
            .map_or(name, |(_, new)| new);
        Literal::u16_unsuffixed(
            *fluids
                .get(name)
                .unwrap_or_else(|| panic!("{data_version}: fluid {name} is not in this version")),
        )
    });
    let data_version = Literal::i32_unsuffixed(data_version);

    quote! {
        LegacyIds {
            data_version: #data_version,
            block_states: &[#(#state_ids),*],
            blocks: &[#(#block_ids),*],
            biomes: &[#(#biome_ids),*],
            fluids: &[#(#fluid_ids),*],
        }
    }
}

pub fn build() -> TokenStream {
    let blocks = current_blocks();
    let biomes = current_biomes();
    let fluids = current_fluids();

    let mut layouts: Vec<(i32, LegacyLayout)> = fs::read_dir("../../assets/legacy")
        .expect("Missing assets/legacy directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            let data_version = path
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .parse()
                .unwrap_or_else(|_| panic!("{} is not named after a data version", path.display()));
            let layout = serde_json::from_str(&fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|err| panic!("Failed to parse {}: {err}", path.display()));
            (data_version, layout)
        })
        .collect();
    layouts.sort_by_key(|(data_version, _)| *data_version);
    let tables = layouts.iter().map(|(data_version, layout)| {
        legacy_tables(*data_version, layout, &blocks, &biomes, &fluids)
    });

    quote! {
        /// The numeric ids of an older data version, each mapped to the id of this version. The
        /// tables cover the generated (vanilla) ids of that version; custom ids followed them.
        pub struct LegacyIds {
            pub data_version: i32,
            pub block_states: &'static [u16],
            pub blocks: &'static [u16],
            pub biomes: &'static [u8],
            pub fluids: &'static [u16],
        }

        pub static LEGACY_IDS: &[LegacyIds] = &[#(#tables),*];
    }
}
