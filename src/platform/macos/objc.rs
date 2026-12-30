use crate::{DrawResult, Error};
use std::ffi::{CStr, c_char, c_void};

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Id(pub(super) *mut c_void);
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(super) struct Sel(*mut c_void);
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(super) struct Class(pub(super) *mut c_void);
pub(super) const NIL: Id = Id(std::ptr::null_mut());

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Point {
    pub x: f64,
    pub y: f64,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Size {
    pub width: f64,
    pub height: f64,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Rect {
    pub origin: Point,
    pub size: Size,
}

#[link(name = "AppKit", kind = "framework")]
#[link(name = "QuartzCore", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Class;
    fn sel_registerName(name: *const c_char) -> Sel;
    pub(super) fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    #[cfg(feature = "ime")]
    pub(super) fn objc_allocateClassPair(base: Class, name: *const c_char, extra: usize) -> Class;
    #[cfg(feature = "ime")]
    pub(super) fn objc_registerClassPair(class: Class);
    #[cfg(feature = "ime")]
    pub(super) fn class_addMethod(
        class: Class,
        sel: Sel,
        imp: *const c_void,
        types: *const c_char,
    ) -> i8;
}

pub(super) fn class(name: &CStr) -> Class {
    // SAFETY: The runtime interns class and selector names synchronously.
    unsafe { objc_getClass(name.as_ptr()) }
}
pub(super) fn sel(name: &CStr) -> Sel {
    // SAFETY: The name is a terminated C string.
    unsafe { sel_registerName(name.as_ptr()) }
}

// Only used inside the private AppKit bridge. Each invocation spells out the
// selector's fixed ABI. A CGRect result on Intel goes through rect() instead.
macro_rules! send {
    ($receiver:expr, $name:expr $(, $ty:ty => $arg:expr)* $(;)?) => {{
        send!($receiver, $name $(, $ty => $arg)* ; ())
    }};
    ($receiver:expr, $name:expr $(, $ty:ty => $arg:expr)* ; $ret:ty) => {{
        let receiver = $receiver;
        let selector = sel($name);
        // SAFETY: Objective-C dispatch takes the receiver and selector first.
        // Argument and return types must match the method at this call site.
        let call: extern "C" fn(Id, Sel $(, $ty)*) -> $ret = unsafe {
            std::mem::transmute(objc_msgSend as *const ())
        };
        call(receiver, selector $(, $arg)*)
    }};
}
pub(super) use send;

pub(super) fn rect(receiver: Id, name: &CStr) -> Rect {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: The Intel ABI returns this 32-byte structure indirectly.
        let call: extern "C" fn(Id, Sel) -> Rect =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const ()) };
        call(receiver, sel(name))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        send!(receiver, name; Rect)
    }
}

pub(super) struct Pool(*mut c_void);
impl Pool {
    pub fn new() -> Self {
        // SAFETY: The non-Send guard pops on the creating thread.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        // SAFETY: Pool guards are nested in event dispatch order.
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

pub(super) struct Owned(pub Id);
impl Owned {
    pub fn new(value: Id) -> DrawResult<Self> {
        if value == NIL {
            Err(Error::OutOfMemory)
        } else {
            Ok(Self(value))
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        send!(self.0, c"release");
    }
}
pub(super) fn get(name: &CStr) -> Id {
    Id(class(name).0)
}
pub(super) fn alloc(name: &CStr) -> Id {
    send!(get(name), c"alloc"; Id)
}
pub(super) fn string(text: &CStr) -> Id {
    send!(get(c"NSString"), c"stringWithUTF8String:", *const c_char => text.as_ptr(); Id)
}
pub(super) fn yes(id: Id, name: &CStr) -> bool {
    send!(id,name; i8) != 0
}
pub(super) fn flag(id: Id, name: &CStr, value: bool) {
    send!(id,name,i8=>i8::from(value));
}

#[cfg(any(feature = "input", feature = "metal"))]
pub(super) fn with_text<T>(value: Id, visit: impl FnOnce(&str) -> T) -> Option<T> {
    if value == NIL {
        return None;
    }
    let len = send!(value,c"lengthOfBytesUsingEncoding:",usize=>4;usize);
    let ptr = send!(value,c"UTF8String";*const u8);
    if ptr.is_null() || len > isize::MAX as usize {
        return None;
    }
    // SAFETY: NSString's UTF8String lasts for the surrounding pool. Copy
    // the exact byte count so a zero scalar cannot hide a suffix.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) })
        .ok()
        .map(visit)
}

pub(super) fn responds(id: Id, name: &CStr) -> bool {
    send!(id,c"respondsToSelector:",Sel=>sel(name);i8) != 0
}

#[cfg(feature = "ime")]
pub(super) fn screen_rect(window: Id, bounds: Rect) -> Rect {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: convertRectToScreen: returns a CGRect indirectly on Intel.
        let call: extern "C" fn(Id, Sel, Rect) -> Rect =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const ()) };
        call(window, sel(c"convertRectToScreen:"), bounds)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        send!(window,c"convertRectToScreen:",Rect=>bounds;Rect)
    }
}

#[cfg(any(feature = "metal", feature = "clipboard"))]
pub(super) fn utf8(value: Id) -> Option<String> {
    with_text(value, str::to_owned)
}
