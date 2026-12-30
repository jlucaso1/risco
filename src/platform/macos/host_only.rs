#[path = "objc.rs"]
mod objc;
use crate::{DrawResult, Error};
use objc::*;
use std::ffi::CStr;
#[cfg(not(target_os = "macos"))]
#[path = "dispatch.rs"]
mod dispatch;
#[cfg(not(target_os = "macos"))]
use dispatch::MTLCreateSystemDefaultDevice;

#[path = "host.rs"]
mod host;
#[path = "metal.rs"]
mod metal;
pub use host::{MetalRenderer, MetalTarget};

fn dimensions([width, height]: [i32; 2]) -> Size {
    Size {
        width: f64::from(width),
        height: f64::from(height),
    }
}
