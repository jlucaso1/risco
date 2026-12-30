//! Process-lifetime Objective-C entry points for a portable host.
//! A native Apple build links the same functions directly.
use super::*;
use std::{
    ffi::{c_char, c_void},
    sync::OnceLock,
};

struct Runtime {
    class: unsafe extern "C" fn(*const c_char) -> Class,
    selector: unsafe extern "C" fn(*const c_char) -> Sel,
    send: unsafe extern "C" fn(),
    push: unsafe extern "C" fn() -> *mut c_void,
    pop: unsafe extern "C" fn(*mut c_void),
    device: unsafe extern "C" fn() -> Id,
}
static API: OnceLock<Runtime> = OnceLock::new();

pub(super) unsafe fn load(mut find: impl FnMut(&CStr) -> *mut c_void) -> DrawResult {
    if API.get().is_some() {
        return Ok(());
    }
    macro_rules! entry {
        ($name:expr,$ty:ty) => {{
            let address = find($name);
            if address.is_null() {
                return Err(Error::NoDevice);
            }
            // SAFETY: The host guarantees the named Apple ABI and lifetime.
            unsafe { std::mem::transmute::<*mut c_void, $ty>(address) }
        }};
    }
    let api = Runtime {
        class: entry!(
            c"objc_getClass",
            unsafe extern "C" fn(*const c_char) -> Class
        ),
        selector: entry!(
            c"sel_registerName",
            unsafe extern "C" fn(*const c_char) -> Sel
        ),
        send: entry!(c"objc_msgSend", unsafe extern "C" fn()),
        push: entry!(
            c"objc_autoreleasePoolPush",
            unsafe extern "C" fn() -> *mut c_void
        ),
        pop: entry!(
            c"objc_autoreleasePoolPop",
            unsafe extern "C" fn(*mut c_void)
        ),
        device: entry!(
            c"MTLCreateSystemDefaultDevice",
            unsafe extern "C" fn() -> Id
        ),
    };
    API.get_or_init(|| api);
    Ok(())
}
fn api() -> &'static Runtime {
    API.get().expect("Metal target must load the runtime first")
}
pub(in crate::platform::macos) fn message_address() -> *const () {
    api().send as *const ()
}

macro_rules! forward{
    ($name:ident,$field:ident,($($arg:ident:$ty:ty),*) -> $ret:ty)=>{
        #[allow(non_snake_case)]
        pub(super) unsafe fn $name($($arg:$ty),*)->$ret{
            // SAFETY: Called with the corresponding runtime declaration.
            unsafe{(api().$field)($($arg),*)}
        }
    };
}
forward!(objc_getClass,class,(name:*const c_char)->Class);
forward!(sel_registerName,selector,(name:*const c_char)->Sel);
forward!(objc_autoreleasePoolPush,push,()->*mut c_void);
forward!(objc_autoreleasePoolPop,pop,(pool:*mut c_void)->());
forward!(MTLCreateSystemDefaultDevice,device,()->Id);
