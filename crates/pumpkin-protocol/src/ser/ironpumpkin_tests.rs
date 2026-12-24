use super::{NetworkReadSliceExt, NetworkWriteExt};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_util::text::{TextComponent, color::NamedColor};

#[test]
fn translate_with_mixed_arguments_round_trips() {
    #[allow(deprecated)]
    let component = TextComponent::translate(
        "chat.type.text",
        [
            TextComponent::text("a"),
            TextComponent::text("b").color_named(NamedColor::Red),
        ],
    );
    let mut data = Vec::new();
    data.write_component(&component, &CURRENT_MC_VERSION)
        .unwrap();
    let mut read = data.as_slice();
    assert_eq!(read.get_component(&CURRENT_MC_VERSION).unwrap(), component);
    assert!(read.is_empty());
}

/// A component that the network reader takes holds at most `MAX_TEXT_NBT_DEPTH` NBT lists and
/// compounds, and a deeper one fails.
#[test]
fn component_nbt_deeper_than_the_text_limit_fails() {
    use pumpkin_util::text::{MAX_TEXT_NBT_DEPTH, hover::HoverEvent};
    // Each hover level is the text compound and its `hover_event` compound.
    let nested = |levels: usize| {
        let mut text = TextComponent::text("x").bold();
        for _ in 1..levels {
            text = TextComponent::text("x").hover_event(HoverEvent::show_text(text));
        }
        text
    };
    let write = |component: &TextComponent| {
        let mut data = Vec::new();
        data.write_component(component, &CURRENT_MC_VERSION)
            .unwrap();
        data
    };
    let within = nested(MAX_TEXT_NBT_DEPTH / 2);
    let bytes = write(&within);
    // A Tokio worker has a 2 MiB stack: the deepest component reads in three quarters of it.
    let read = std::thread::Builder::new()
        .stack_size(3 * 512 * 1024)
        .spawn(move || bytes.as_slice().get_component(&CURRENT_MC_VERSION).unwrap())
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(read, within);
    let too_deep = write(&nested(MAX_TEXT_NBT_DEPTH / 2 + 1));
    assert!(
        too_deep
            .as_slice()
            .get_component(&CURRENT_MC_VERSION)
            .is_err()
    );
}

/// Vanilla `FriendlyByteBuf.readNbt`: the single byte 0 is no tag, and a compound needs its end tag.
#[test]
fn a_network_tag_ends_with_its_end_tag() {
    use crate::ser::NetworkReadExt;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    let read = |bytes: &[u8]| {
        let mut slice = bytes;
        [
            std::io::Cursor::new(bytes).get_nbt_with_version(&CURRENT_MC_VERSION),
            NetworkReadSliceExt::get_nbt_borrowed(&mut slice, &CURRENT_MC_VERSION),
        ]
    };
    for tag in read(&[0]) {
        assert_eq!(tag.unwrap(), None);
    }
    for tag in read(&[10, 0]) {
        assert_eq!(tag.unwrap(), Some(NbtTag::Compound(NbtCompound::new())));
    }
    // A compound, one in a list, and an entry without the end tag of its compound.
    for broken in [&[10][..], &[9, 10, 0, 0, 0, 2, 0], &[10, 1, 0, 1, b'a', 7]] {
        for tag in read(broken) {
            assert!(tag.is_err(), "{broken:?}");
        }
    }
}
