use crate::pumpkin;
use crate::state::PluginHostState;
pub use pumpkin::plugin::common::{
    NbtEntry as WitNbtEntry, NbtTag as WitNbtTag, NbtTree as WitNbtTree,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

impl pumpkin::plugin::common::Host for PluginHostState {}

pub fn push_wit_nbt_tag(tag: NbtTag, tags: &mut Vec<WitNbtTag>) -> u32 {
    let index = tags.len() as u32;
    tags.push(WitNbtTag::Byte(0));
    let tag = match tag {
        NbtTag::End => WitNbtTag::Compound(Vec::new()),
        NbtTag::Byte(value) => WitNbtTag::Byte(value),
        NbtTag::Short(value) => WitNbtTag::Short(value),
        NbtTag::Int(value) => WitNbtTag::Int(value),
        NbtTag::Long(value) => WitNbtTag::Long(value),
        NbtTag::Float(value) => WitNbtTag::Float(value),
        NbtTag::Double(value) => WitNbtTag::Double(value),
        NbtTag::ByteArray(value) => WitNbtTag::ByteArray(value.into_vec()),
        NbtTag::String(value) => WitNbtTag::StringTag(value.into()),
        // Plain loops: an iterator adapter adds stack frames to every nesting level.
        NbtTag::List(value) => {
            let mut children = Vec::with_capacity(value.len());
            for value in value {
                children.push(push_wit_nbt_tag(value, tags));
            }
            WitNbtTag::ListTag(children)
        }
        NbtTag::Compound(value) => {
            let mut entries = Vec::with_capacity(value.child_tags.len());
            for (key, value) in value.child_tags {
                let value = push_wit_nbt_tag(value, tags);
                entries.push(WitNbtEntry {
                    key: key.into(),
                    value,
                });
            }
            WitNbtTag::Compound(entries)
        }
        NbtTag::IntArray(value) => WitNbtTag::IntArray(value),
        NbtTag::LongArray(value) => WitNbtTag::LongArray(value),
    };
    tags[index as usize] = tag;
    index
}

#[must_use]
pub fn to_wit_nbt_tree(tag: NbtTag) -> WitNbtTree {
    let mut tags = Vec::new();
    let root = push_wit_nbt_tag(tag, &mut tags);
    WitNbtTree { root, tags }
}

const MAX_WIT_NBT_NODES: usize = 65_536;
const MAX_WIT_NBT_DEPTH: usize = pumpkin_nbt::MAX_NBT_DEPTH;

pub fn from_wit_nbt_tree(tree: &WitNbtTree) -> Result<NbtTag, String> {
    fn read_tag(
        index: u32,
        tags: &[WitNbtTag],
        visiting: &mut Vec<u32>,
        remaining_nodes: &mut usize,
    ) -> Result<NbtTag, String> {
        let Some(tag) = tags.get(index as usize) else {
            return Err(format!("NBT tag index {index} is out of bounds"));
        };
        // Only lists and compounds nest, and they are the levels the NBT reader counts.
        let container = matches!(tag, WitNbtTag::ListTag(_) | WitNbtTag::Compound(_));
        if container && visiting.len() >= MAX_WIT_NBT_DEPTH {
            return Err(format!(
                "NBT tag tree exceeds maximum depth limit of {MAX_WIT_NBT_DEPTH}"
            ));
        }
        if *remaining_nodes == 0 {
            return Err(format!(
                "NBT tag tree exceeds maximum node limit of {MAX_WIT_NBT_NODES}"
            ));
        }
        *remaining_nodes -= 1;
        if container {
            if visiting.contains(&index) {
                return Err(format!("NBT tag tree contains a cycle at index {index}"));
            }
            visiting.push(index);
        }
        let tag = match tag {
            WitNbtTag::Byte(value) => NbtTag::Byte(*value),
            WitNbtTag::Short(value) => NbtTag::Short(*value),
            WitNbtTag::Int(value) => NbtTag::Int(*value),
            WitNbtTag::Long(value) => NbtTag::Long(*value),
            WitNbtTag::Float(value) => NbtTag::Float(*value),
            WitNbtTag::Double(value) => NbtTag::Double(*value),
            WitNbtTag::ByteArray(value) => NbtTag::ByteArray(value.clone().into()),
            WitNbtTag::StringTag(value) => NbtTag::String(value.clone().into()),
            WitNbtTag::ListTag(value) => {
                let mut children = Vec::new();
                for value in value {
                    children.push(read_tag(*value, tags, visiting, remaining_nodes)?);
                }
                NbtTag::List(children)
            }
            WitNbtTag::Compound(value) => {
                let mut compound = NbtCompound::new();
                for entry in value {
                    let value = read_tag(entry.value, tags, visiting, remaining_nodes)?;
                    compound.child_tags.insert(entry.key.clone().into(), value);
                }
                NbtTag::Compound(compound)
            }
            WitNbtTag::IntArray(value) => NbtTag::IntArray(value.clone()),
            WitNbtTag::LongArray(value) => NbtTag::LongArray(value.clone()),
        };
        if container {
            visiting.pop();
        }
        Ok(tag)
    }

    let mut remaining_nodes = MAX_WIT_NBT_NODES;
    read_tag(tree.root, &tree.tags, &mut Vec::new(), &mut remaining_nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_wit_nbt_tree_rejects_cycles() {
        let tree = WitNbtTree {
            root: 0,
            tags: vec![WitNbtTag::ListTag(vec![0])],
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("cycle"), "unexpected error: {err}");
    }

    #[test]
    fn from_wit_nbt_tree_rejects_dag_blowup() {
        let mut tags = vec![WitNbtTag::Byte(1)];
        for i in 0..20 {
            tags.push(WitNbtTag::ListTag(vec![i, i]));
        }
        let tree = WitNbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("node limit"), "unexpected error: {err}");
    }

    /// The deepest tag the NBT reader accepts: `MAX_NBT_DEPTH` lists or compounds, the innermost
    /// holding a value. A plugin gets it and gives it back.
    #[test]
    fn the_deepest_nbt_the_reader_accepts_comes_back_from_a_plugin() {
        // Three quarters of a 2 MiB Tokio worker stack.
        std::thread::Builder::new()
            .stack_size(3 * 512 * 1024)
            .spawn(|| {
                for lists in [false, true] {
                    let mut tag = NbtTag::Int(1);
                    for _ in 0..pumpkin_nbt::MAX_NBT_DEPTH {
                        tag = if lists {
                            NbtTag::List(vec![tag])
                        } else {
                            let mut compound = NbtCompound::new();
                            compound.put("a", tag);
                            NbtTag::Compound(compound)
                        };
                    }
                    let tree = to_wit_nbt_tree(tag.clone());
                    assert_eq!(from_wit_nbt_tree(&tree), Ok(tag), "lists: {lists}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn from_wit_nbt_tree_rejects_excessive_depth() {
        let mut tags = vec![WitNbtTag::Byte(1)];
        for i in 0..=MAX_WIT_NBT_DEPTH {
            tags.push(WitNbtTag::ListTag(vec![i as u32]));
        }
        let tree = WitNbtTree {
            root: (tags.len() - 1) as u32,
            tags,
        };
        let err = from_wit_nbt_tree(&tree).unwrap_err();
        assert!(err.contains("depth limit"), "unexpected error: {err}");
    }
}
