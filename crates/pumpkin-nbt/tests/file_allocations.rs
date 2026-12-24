//! A false length in a saved file costs no memory and no time: the reader works by the data that is
//! there.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    io::Cursor,
    time::{Duration, Instant},
};

use pumpkin_nbt::{
    BYTE_ARRAY_ID, BYTE_ID, COMPOUND_ID, DOUBLE_ID, END_ID, Error, FLOAT_ID, INT_ARRAY_ID, INT_ID,
    LIST_ID, LONG_ARRAY_ID, LONG_ID, MAX_ARRAY_LENGTH, MAX_NBT_DEPTH, SHORT_ID, STRING_ID,
    deserializer::{NbtReadHelper, NbtReadHelperJava, NbtStreamReader},
    tag::NbtTag,
};

/// Above the limit of the network readers. A reader that makes an element out of nothing meets
/// [`MEMORY_LIMIT`] before the machine has a problem.
const FALSE_LENGTH: i32 = 1 << 24;
const _: () = assert!(FALSE_LENGTH as usize > MAX_ARRAY_LENGTH);

const MEMORY_LIMIT: usize = 64 << 20;

/// Every type that can be the element of a list.
const ELEMENTS: [u8; 12] = [
    BYTE_ID,
    SHORT_ID,
    INT_ID,
    LONG_ID,
    FLOAT_ID,
    DOUBLE_ID,
    BYTE_ARRAY_ID,
    STRING_ID,
    LIST_ID,
    COMPOUND_ID,
    INT_ARRAY_ID,
    LONG_ARRAY_ID,
];

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

/// Notes the memory that each thread holds.
struct Noting;

// SAFETY: every call goes to the system allocator with the same arguments, or fails.
unsafe impl GlobalAlloc for Noting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.try_with(|live| {
            live.set(live.get().saturating_add(layout.size()));
            live.get()
        });
        let live = live.unwrap_or(0);
        if live > MEMORY_LIMIT {
            return std::ptr::null_mut();
        }
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(live)));
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(layout.size())));
        // SAFETY: the caller keeps the contract of `GlobalAlloc::dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Noting = Noting;

/// The result of `read` and the most memory that it held.
fn peak_memory<R>(read: impl FnOnce() -> R) -> (R, usize) {
    let before = LIVE.get();
    PEAK.set(before);
    let result = read();
    (result, PEAK.get() - before)
}

/// Reads and skips the payload of `tag_id` with every byte source. Each one must fail at the end of
/// `bytes` with less than `most_memory`.
fn assert_ends_with_the_data(what: &str, bytes: &[u8], tag_id: u8, most_memory: usize) {
    fn both<'a>(reader: impl Fn() -> NbtReadHelperJava<Cursor<&'a [u8]>>, tag_id: u8) -> [Read; 2] {
        [
            measure(|| NbtTag::deserialize_data(&mut reader(), tag_id).map(drop)),
            measure(|| NbtTag::skip_data(&mut reader(), tag_id)),
        ]
    }
    type Read = (Result<(), Error>, usize, Duration);
    fn measure(read: impl FnOnce() -> Result<(), Error>) -> Read {
        let start = Instant::now();
        let (result, memory) = peak_memory(read);
        (result, memory, start.elapsed())
    }
    let stream = || NbtReadHelperJava::from_file(NbtStreamReader(Cursor::new(bytes)));
    let owned = bytes.to_vec();
    let mut owned = NbtReadHelperJava::from_file(Cursor::new(owned));
    let [read, skip] = both(|| NbtReadHelperJava::from_file(Cursor::new(bytes)), tag_id);
    for (how, (result, memory, time)) in [
        ("read", read),
        ("skip", skip),
        (
            "stream read",
            measure(|| NbtTag::deserialize_data(&mut stream(), tag_id).map(drop)),
        ),
        (
            "stream skip",
            measure(|| NbtTag::skip_data(&mut stream(), tag_id)),
        ),
        (
            "owned read",
            measure(|| NbtTag::deserialize_data(&mut owned, tag_id).map(drop)),
        ),
    ] {
        assert!(
            matches!(result, Err(Error::Incomplete(_))),
            "{what}, {how}: {result:?}"
        );
        assert!(memory < most_memory, "{what}, {how}: {memory} bytes");
        assert!(time < Duration::from_secs(1), "{what}, {how}: {time:?}");
    }
}

/// The payload of a list with a false length.
fn list_of(element: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![element];
    bytes.extend(FALSE_LENGTH.to_be_bytes());
    bytes.extend(data);
    bytes
}

#[test]
fn a_false_array_length_ends_with_the_data() {
    for array in [BYTE_ARRAY_ID, INT_ARRAY_ID, LONG_ARRAY_ID] {
        for length in [FALSE_LENGTH, i32::MAX] {
            let mut bytes = length.to_be_bytes().to_vec();
            bytes.extend([1; 64]);
            assert_ends_with_the_data(&format!("array {array}"), &bytes, array, 64 << 10);
        }
    }
}

/// 64 zero bytes are elements of every type: empty strings, arrays, lists and compounds too.
#[test]
fn a_false_list_length_ends_with_the_data() {
    for element in ELEMENTS {
        for data in [&[][..], &[0; 64]] {
            let what = format!("list of {element} with {} bytes", data.len());
            let bytes = list_of(element, data);
            assert_ends_with_the_data(&what, &bytes, LIST_ID, 64 << 10);
        }
    }
}

#[test]
fn a_false_length_inside_others_ends_with_the_data() {
    for element in ELEMENTS {
        // The deepest list that reads, with a false length at each level.
        let mut bytes = list_of(LIST_ID, &[]).repeat(MAX_NBT_DEPTH - 2);
        bytes.extend(list_of(element, &[0; 64]));
        let what = format!("nested list of {element}");
        assert_ends_with_the_data(&what, &bytes, LIST_ID, 4 << 20);

        // A list in a compound in a list.
        let mut entry = vec![LIST_ID, 0, 1, b'a'];
        entry.extend(list_of(element, &[0; 64]));
        let bytes = list_of(COMPOUND_ID, &entry);
        let what = format!("list of {element} in a compound");
        assert_ends_with_the_data(&what, &bytes, LIST_ID, 64 << 10);
    }
}

/// Vanilla `CompoundTag.loadCompound` reads the end tag with `readByte`, which fails at the end.
#[test]
fn a_compound_needs_its_end_tag() {
    let entry = [BYTE_ID, 0, 1, b'a', 7];
    for data in [&[][..], &entry] {
        assert_ends_with_the_data("compound", data, COMPOUND_ID, 64 << 10);
        let mut whole = data.to_vec();
        whole.push(END_ID);
        let mut reader = NbtReadHelperJava::from_file(Cursor::new(&whole[..]));
        NbtTag::deserialize_data(&mut reader, COMPOUND_ID).unwrap();
        let mut reader = NbtReadHelperJava::from_file(Cursor::new(&whole[..]));
        NbtTag::skip_data(&mut reader, COMPOUND_ID).unwrap();
        assert_eq!(reader.reader().position() as usize, whole.len());
    }
}

/// The skip path ends where the read path ends.
#[test]
fn a_skip_goes_past_the_whole_tag() {
    let mut list = vec![LONG_ID, 0, 0, 0, 3];
    list.extend([5; 24]);
    let mut array = 3i32.to_be_bytes().to_vec();
    array.extend([5; 12]);
    for (tag_id, bytes) in [
        (LIST_ID, list),
        (INT_ARRAY_ID, array.clone()),
        (STRING_ID, vec![0, 2, b'o', b'k']),
        (STRING_ID, vec![0, 0]),
        (BYTE_ARRAY_ID, vec![0; 4]),
    ] {
        let mut data = bytes.clone();
        data.push(9);
        let mut reader = NbtReadHelperJava::from_file(Cursor::new(&data[..]));
        NbtTag::skip_data(&mut reader, tag_id).unwrap();
        assert_eq!(reader.reader().position() as usize, bytes.len());
        let short = &bytes[..bytes.len() - 1];
        assert_ends_with_the_data("one byte less", short, tag_id, 64 << 10);
    }
}

#[test]
fn end_lists_and_depth_are_refused() {
    let ends = list_of(END_ID, &[]);
    let mut reader = NbtReadHelperJava::from_file(Cursor::new(&ends[..]));
    assert!(matches!(
        NbtTag::deserialize_data(&mut reader, LIST_ID),
        Err(Error::InvalidListTag(0))
    ));
    let deep: Vec<u8> = [9, 0, 0, 0, 1].repeat(1_000);
    let mut reader = NbtReadHelperJava::from_file(Cursor::new(&deep[..]));
    assert!(matches!(
        NbtTag::deserialize_data(&mut reader, LIST_ID),
        Err(Error::MaxDepthExceeded)
    ));
}

/// The checks above mean something only if the allocator sees the reads.
#[test]
fn the_allocator_notes_an_array() {
    let mut bytes = 1000i32.to_be_bytes().to_vec();
    bytes.extend([0; 8000]);
    let mut reader = NbtReadHelperJava::from_file(Cursor::new(&bytes[..]));
    let (read, memory) = peak_memory(|| NbtTag::deserialize_data(&mut reader, LONG_ARRAY_ID));
    read.unwrap();
    assert_eq!(memory, 8000);
}
