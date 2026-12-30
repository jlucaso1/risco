use crate::{DrawResult, Error};
use std::ffi::{CStr, c_char, c_void};

// Apple's BOOL uses a signed byte on Intel and C bool on arm64.
#[cfg(target_arch = "aarch64")]
pub(super) type ObjBool = bool;
#[cfg(not(target_arch = "aarch64"))]
pub(super) type ObjBool = i8;
#[cfg(target_arch = "aarch64")]
pub(super) const fn objc_bool(value: bool) -> ObjBool {
    value
}
#[cfg(not(target_arch = "aarch64"))]
pub(super) const fn objc_bool(value: bool) -> ObjBool {
    value as i8
}
pub(super) const NO: ObjBool = objc_bool(false);
#[cfg(all(feature = "window", target_os = "macos"))]
pub(super) const YES: ObjBool = objc_bool(true);

#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Id(pub(super) *mut c_void);
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Sel(*mut c_void);
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(super) struct Class(pub(super) *mut c_void);
pub(super) const NIL: Id = Id(std::ptr::null_mut());

#[cfg(all(target_os = "macos", feature = "window"))]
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
#[cfg(all(target_os = "macos", feature = "window"))]
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Rect {
    pub origin: Point,
    pub size: Size,
}

#[cfg(target_os = "macos")]
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}
#[cfg(all(target_os = "macos", any(feature = "metal", feature = "metal-host")))]
#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}
#[cfg(target_os = "macos")]
#[link(name = "objc")]
unsafe extern "C" {
    #[cfg(feature = "window")]
    fn object_getClass(object: Id) -> Class;
    fn objc_getClass(name: *const c_char) -> Class;
    fn sel_registerName(name: *const c_char) -> Sel;
    pub(super) fn objc_msgSend();
    #[cfg(all(feature = "window", target_arch = "x86_64"))]
    fn objc_msgSend_stret();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    #[cfg(feature = "window")]
    pub(super) fn objc_allocateClassPair(base: Class, name: *const c_char, extra: usize) -> Class;
    #[cfg(feature = "window")]
    pub(super) fn objc_registerClassPair(class: Class);
    #[cfg(feature = "window")]
    pub(super) fn class_addMethod(
        class: Class,
        sel: Sel,
        imp: *const c_void,
        types: *const c_char,
    ) -> ObjBool;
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
            std::mem::transmute(message_address())
        };
        call(receiver, selector $(, $arg)*)
    }};
}
pub(super) use send;

#[cfg(all(target_os = "macos", feature = "window"))]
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
#[cfg(all(target_os = "macos", feature = "window"))]
pub(super) fn yes(id: Id, name: &CStr) -> bool {
    send!(id,name; ObjBool) != NO
}
pub(super) fn flag(id: Id, name: &CStr, value: bool) {
    send!(id,name,ObjBool=>objc_bool(value));
}

#[cfg(any(feature = "input", feature = "metal", feature = "metal-host"))]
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

#[cfg(all(target_os = "macos", feature = "window"))]
pub(super) fn responds(id: Id, name: &CStr) -> bool {
    send!(id,c"respondsToSelector:",Sel=>sel(name);ObjBool) != NO
}

#[cfg(all(target_os = "macos", feature = "ime"))]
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

#[cfg(any(feature = "metal", feature = "metal-host"))]
pub(super) fn utf8(value: Id) -> Option<String> {
    with_text(value, str::to_owned)
}

#[cfg(all(target_os = "macos", feature = "window"))]
pub(super) fn window_class() -> DrawResult<Id> {
    extern "C" fn allow(_: Id, _: Sel) -> ObjBool {
        YES
    }
    let name = c"RiscoApplicationWindow";
    let known = get(name);
    if known != NIL {
        return Ok(known);
    }
    // SAFETY: Registration is serialized on the AppKit thread. Both BOOL
    // methods take only self and _cmd. The restore observer and menu action
    // each take one Objective-C object and return void.
    unsafe {
        let cls = objc_allocateClassPair(class(c"NSWindow"), name.as_ptr(), 0);
        if cls.0.is_null() {
            return Err(Error::InvalidWindow);
        }
        for method in [c"canBecomeKeyWindow", c"canBecomeMainWindow"] {
            if class_addMethod(
                cls,
                sel(method),
                (allow as *const ()).cast(),
                bool_signature().as_ptr(),
            ) == NO
            {
                return Err(Error::InvalidWindow);
            }
        }
        if class_addMethod(
            cls,
            sel(super::RESTORED),
            (super::restored as *const ()).cast(),
            c"v@:@".as_ptr(),
        ) == NO
            || class_addMethod(
                object_getClass(Id(cls.0)),
                sel(super::menu::CLOSE_ACTION),
                (super::menu::request_close as *const ()).cast(),
                c"v@:@".as_ptr(),
            ) == NO
        {
            return Err(Error::InvalidWindow);
        }
        objc_registerClassPair(cls);
        Ok(Id(cls.0))
    }
}

#[cfg(all(target_os = "macos", feature = "window"))]
pub(super) fn bool_signature() -> &'static CStr {
    if cfg!(target_arch = "aarch64") {
        c"B@:"
    } else {
        c"c@:"
    }
}

#[cfg(target_os = "macos")]
pub(super) fn message_address() -> *const () {
    objc_msgSend as *const ()
}

#[cfg(not(target_os = "macos"))]
pub(super) use super::dispatch::message_address;
#[cfg(not(target_os = "macos"))]
use super::dispatch::{
    objc_autoreleasePoolPop, objc_autoreleasePoolPush, objc_getClass, sel_registerName,
};
