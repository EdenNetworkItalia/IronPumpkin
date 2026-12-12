use pumpkin_command::snbt::SnbtParser;
use pumpkin_command::string_reader::StringReader;
use pumpkin_data::translation;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use super::snbt_colorful_display;

/// A root compound and `containers - 1` lists or compounds inside each other, the innermost
/// holding an int.
fn nested(containers: usize, lists: bool) -> NbtTag {
    let mut tag = NbtTag::Int(1);
    for _ in 1..containers {
        tag = if lists {
            NbtTag::List(vec![tag])
        } else {
            let mut compound = NbtCompound::new();
            compound.put("a", tag);
            NbtTag::Compound(compound)
        };
    }
    let mut root = NbtCompound::new();
    root.put("a", tag);
    NbtTag::Compound(root)
}

/// The `/data get entity` output for a player whose creative stack holds custom data 512 levels
/// deep, as the network reader accepts it: the root, `Inventory`, the stack and `components` add
/// four levels. Vanilla `TextComponentTagVisitor` folds below depth 64, so its text stays shallow.
/// The print is built, encoded for the network and printed to the console in three quarters of a
/// 2 MiB Tokio worker stack.
#[test]
fn data_get_of_the_deepest_custom_data_fits_a_worker_stack() {
    std::thread::Builder::new()
        .stack_size(3 * 512 * 1024)
        .spawn(|| {
            for lists in [false, true] {
                let data = nested(pumpkin_nbt::MAX_NBT_DEPTH + 4, lists);
                let print = TextComponent::translate_cross(
                    translation::java::COMMANDS_DATA_STORAGE_QUERY,
                    translation::java::COMMANDS_DATA_STORAGE_QUERY,
                    [TextComponent::text("a"), snbt_colorful_display(&data)],
                );
                assert!(
                    !print
                        .encode_for_version(&JavaMinecraftVersion::V_26_3)
                        .is_empty()
                );
                assert!(print.to_pretty_console().contains("<...>"));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The plain text of the `/data get` print, against vanilla 26.3
/// `TextComponentTagVisitor("").visit` (`NbtUtils.toPrettyComponent`) with sorted keys, run on the
/// same values.
#[test]
fn data_get_prints_like_vanilla() {
    let snbt = |text: &str| SnbtParser::parse_for_commands(&mut StringReader::new(text)).unwrap();
    let cases = [
        (
            snbt("{a:1,b:2b,c:3s,d:4L,e:1.5f,f:2.25d}"),
            "{a: 1, b: 2b, c: 3s, d: 4L, e: 1.5f, f: 2.25d}".to_string(),
        ),
        (
            snbt("{b:[B;1b,2b],i:[I;1,2,3],l:[L;1L,2L],e:[I;]}"),
            "{b: [B; 1b, 2b], e: [I;], i: [I; 1, 2, 3], l: [L; 1L, 2L]}".to_string(),
        ),
        (
            snbt("{n:[1,2,3],s:[\"a\",\"b\"],c:[{a:1},{b:2}],e:[],ll:[[1],[2]]}"),
            "{c: [{a: 1}, {b: 2}], e: [], ll: [[1], [2]], n: [1, 2, 3], s: [\"a\", \"b\"]}"
                .to_string(),
        ),
        (
            snbt("{a:{b:{c:[{d:1}]}},e:{}}"),
            "{a: {b: {c: [{d: 1}]}}, e: {}}".to_string(),
        ),
        // The 65th compound is at depth 64 and folds; an empty one would not.
        (
            nested(64, false),
            format!("{}1{}", "{a: ".repeat(64), "}".repeat(64)),
        ),
        (
            nested(65, false),
            format!("{}{{<...>}}{}", "{a: ".repeat(64), "}".repeat(64)),
        ),
        (
            nested(70, true),
            format!("{{a: {}[<...>]{}}}", "[".repeat(63), "]".repeat(63)),
        ),
    ];
    for (tag, vanilla) in cases {
        assert_eq!(snbt_colorful_display(&tag).get_text(), vanilla);
    }
}
