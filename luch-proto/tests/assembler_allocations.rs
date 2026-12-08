//! The receiver joins every picture from its shards (PROTOCOL.md 4): a 1080p key frame is a hundred and more of them,
//! sixty frames a second. Joining one must cost a fixed handful of allocations, not one per shard and more.

use luch_proto::wire::{shards, Assembler, Header, F_IDR, KIND_VIDEO, SHARD};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call goes to the system allocator; the count is a thread-local Cell that never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static A: Counting = Counting;

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

#[test]
fn a_frame_is_joined_with_a_fixed_number_of_allocations() {
    let mut a = Assembler::new();
    for (seq, len) in [(1u32, SHARD * 3 + 5), (2, SHARD * 150 + 77)] {
        let frame: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
        let datagrams: Vec<Vec<u8>> = shards(KIND_VIDEO, F_IDR, seq, 0, 0, &frame)
            .map(|(h, c)| [&h[..], c].concat())
            .collect();
        let before = allocs();
        let mut out = None;
        for d in &datagrams {
            let (h, rest) = Header::parse(d).unwrap();
            if let Some(f) = a.push(&h, rest).frame {
                out = Some(f);
            }
        }
        let used = allocs() - before;
        let f = out.expect("the frame is joined");
        assert_eq!(f.data, frame);
        assert!(
            used <= 3,
            "{} shards took {used} allocations",
            datagrams.len()
        );
    }
}
