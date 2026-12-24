//! A broken length in a saved file costs no memory: the reader reserves by the data that is there.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    io::Cursor,
};

use pumpkin_nbt::{
    Error, MAX_ARRAY_LENGTH,
    deserializer::{NbtReadHelperJava, NbtStreamReader},
    tag::NbtTag,
};

const BYTE_ARRAY: u8 = 7;
const LIST: u8 = 9;
const INT_ARRAY: u8 = 11;
const LONG_ARRAY: u8 = 12;

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

/// Notes the largest allocation of each thread.
struct Noting;

// SAFETY: every call goes to the system allocator with the same arguments.
unsafe impl GlobalAlloc for Noting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(layout.size())));
        // SAFETY: the caller keeps the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the contract of `GlobalAlloc::dealloc`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Noting = Noting;

/// The result of `read` and the size of its largest allocation.
fn largest_allocation<R>(read: impl FnOnce() -> R) -> (R, usize) {
    LARGEST.set(0);
    let result = read();
    (result, LARGEST.get())
}

#[test]
fn a_broken_length_in_a_file_costs_no_memory() {
    for tag_id in [BYTE_ARRAY, LIST, INT_ARRAY, LONG_ARRAY] {
        let mut bytes = Vec::new();
        if tag_id == LIST {
            bytes.push(3);
        }
        bytes.extend(i32::MAX.to_be_bytes());
        bytes.extend([1; 64]);
        let mut direct = NbtReadHelperJava::from_file(Cursor::new(&bytes[..]));
        let mut stream = NbtReadHelperJava::from_file(NbtStreamReader(Cursor::new(&bytes[..])));
        for (read, largest) in [
            largest_allocation(|| NbtTag::deserialize_data(&mut direct, tag_id)),
            largest_allocation(|| NbtTag::deserialize_data(&mut stream, tag_id)),
        ] {
            assert!(matches!(read, Err(Error::Incomplete(_))), "tag {tag_id}");
            // The reader of network data reserves as much for an array that it accepts.
            assert!(largest <= MAX_ARRAY_LENGTH * 8, "tag {tag_id}: {largest}");
        }
    }
}

/// The check above means something only if the allocator sees the reads.
#[test]
fn the_allocator_notes_an_array() {
    let mut bytes = 1000i32.to_be_bytes().to_vec();
    bytes.extend([0; 8000]);
    let mut reader = NbtReadHelperJava::from_file(Cursor::new(&bytes[..]));
    let (read, largest) = largest_allocation(|| NbtTag::deserialize_data(&mut reader, LONG_ARRAY));
    read.unwrap();
    assert_eq!(largest, 8000);
}
