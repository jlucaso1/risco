//! Host glue for a separately built application. Only CI includes this file.
use std::ffi::{CStr, c_char, c_void};

use cosmo::{
    sys::{dlopen, dlsym},
    window::WindowOptions,
};
use risco::{Batch, Composition, MetalRenderer, MetalTarget};

type Id = *mut c_void;

pub fn run() {
    let mut window = cosmo::window::open(WindowOptions {
        title: "Portable host",
        width: 320,
        height: 240,
    })
    .expect("open AppKit window");
    let objc = dlopen(c"/usr/lib/libobjc.A.dylib");
    let metal = dlopen(c"/System/Library/Frameworks/Metal.framework/Metal");
    let quartz = dlopen(c"/System/Library/Frameworks/QuartzCore.framework/QuartzCore");
    assert!(!objc.is_null() && !metal.is_null() && !quartz.is_null());
    let resolve = |name: &CStr| {
        let lib = if name == c"MTLCreateSystemDefaultDevice" {
            metal
        } else {
            objc
        };
        // SAFETY: Both handles live for the rest of this process.
        let address = unsafe { dlsym(lib, name) };
        assert!(!address.is_null(), "missing {name:?}");
        address
    };
    // SAFETY: The process owns a single window on the main thread. Keep
    // its view alive until the borrowed layer's renderer has finished.
    let mut target = unsafe {
        let class: extern "C" fn(*const c_char) -> Id =
            std::mem::transmute(resolve(c"objc_getClass"));
        let sel: extern "C" fn(*const c_char) -> Id =
            std::mem::transmute(resolve(c"sel_registerName"));
        let address = resolve(c"objc_msgSend");
        let send: extern "C" fn(Id, Id) -> Id = std::mem::transmute(address);
        let set: extern "C" fn(Id, Id, Id) = std::mem::transmute(address);
        let flag: extern "C" fn(Id, Id, i8) = std::mem::transmute(address);
        let release: extern "C" fn(Id, Id) = std::mem::transmute(address);
        let get = |id: Id, name: &CStr| send(id, sel(name.as_ptr()));
        let app = get(class(c"NSApplication".as_ptr()), c"sharedApplication");
        let mut native = get(app, c"keyWindow");
        if native.is_null() {
            native = get(get(app, c"windows"), c"firstObject");
        }
        let view = get(native, c"contentView");
        let layer = get(get(class(c"CAMetalLayer".as_ptr()), c"alloc"), c"init");
        assert!(!view.is_null() && !layer.is_null());
        set(view, sel(c"setLayer:".as_ptr()), layer);
        flag(view, sel(c"setWantsLayer:".as_ptr()), 1);
        let target = MetalTarget::new(layer, resolve).expect("load Metal");
        release(layer, sel(c"release".as_ptr()));
        target
    };
    let mut renderer = MetalRenderer::<1>::open_flat(&mut target, false).expect("open Metal renderer");
    let mut batch = Batch::default();
    for layer in [risco::Layer::World(&batch), risco::Layer::Backdrop(&batch)] {
        let frame = Composition {
            camera: Default::default(),
            clear: [0; 4],
            layers: [layer],
        };
        assert_eq!(
            renderer.present([320, 240], 1., &frame),
            Err(risco::Error::InvalidGeometry)
        );
    }
    for i in 0..30 {
        window.poll(&mut |_| {}).unwrap();
        let (w, h) = window.size();
        batch.clear();
        batch
            .rect(i as f32, 16., 48., 48., [45, 190, 180, 225])
            .unwrap();
        renderer
            .present(
                [w as i32, h as i32],
                1.,
                &Composition::flat(&batch, [8, 23, 44, 255]),
            )
            .expect("each smoke frame must acquire a drawable and submit");
    }
    renderer.finish().unwrap();
    println!("Metal APE presented 30 frames");
}
