use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

#[global_allocator]
static ALLOCATOR: Meter = Meter;

struct Meter;

thread_local! {
    pub(super) static FAIL_NEXT: Cell<bool> = const { Cell::new(false) };
    static COST: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn charge(size: usize) -> bool {
    if FAIL_NEXT.replace(false) {
        return false;
    }
    let (calls, bytes) = COST.get();
    COST.set((calls.saturating_add(1), bytes.saturating_add(size)));
    true
}

pub(super) fn reset_cost() {
    COST.set((0, 0));
}

pub(super) fn cost() -> (usize, usize) {
    COST.get()
}

// SAFETY: The counter never allocates and System owns every block.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !charge(layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if !charge(size) {
            return std::ptr::null_mut();
        }
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
