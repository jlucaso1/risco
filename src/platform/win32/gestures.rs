use super::*;
use crate::platform::{Gesture, GesturePhase, gestures::relative};
#[repr(C)]
#[derive(Default)]
struct Info {
    size: u32,
    flags: u32,
    kind: u32,
    target: Hwnd,
    point: [i16; 2],
    instance: u32,
    sequence: u32,
    arguments: u64,
    extra: u32,
}
#[repr(C)]
struct Config {
    kind: u32,
    want: u32,
    block: u32,
}
#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetGestureInfo(handle: isize, info: *mut Info) -> i32;
    fn CloseGestureInfoHandle(handle: isize) -> i32;
    fn SetGestureConfig(
        hwnd: Hwnd,
        reserved: u32,
        count: u32,
        config: *const Config,
        size: u32,
    ) -> i32;
}

#[derive(Default)]
pub(super) struct Tracker {
    zoom: Cell<f32>,
    rotation: Cell<f32>,
    point: Cell<[i16; 2]>,
}
pub(super) fn enable(hwnd: Hwnd) {
    let config = [3, 4, 5].map(|kind| Config {
        kind,
        want: 1,
        block: 0,
    });
    // SAFETY: SetGestureConfig copies the three complete records.
    unsafe {
        SetGestureConfig(hwnd, 0, 3, config.as_ptr(), size_of::<Config>() as u32);
    }
}
pub(super) fn dispatch(state: &State, handle: isize) -> bool {
    let mut info = Info {
        size: size_of::<Info>() as u32,
        ..Default::default()
    };
    // SAFETY: WM_GESTURE lends a handle. DefWindowProc must receive it if
    // the message is unhandled. Handled messages close it here exactly once.
    unsafe {
        if GetGestureInfo(handle, &mut info) == 0 || !matches!(info.kind, 3..=5) {
            return false;
        }
        CloseGestureInfoHandle(handle);
    }
    let tracker = &state.gestures;
    let phase = if info.flags & 4 != 0 {
        GesturePhase::End
    } else if info.flags & 1 != 0 {
        GesturePhase::Begin
    } else if info.flags & 2 != 0 {
        GesturePhase::Momentum
    } else {
        GesturePhase::Update
    };
    let begin = phase == GesturePhase::Begin;
    let gesture = match info.kind {
        3 => {
            if begin {
                tracker.zoom.set(0.)
            }
            Gesture::Pinch {
                scale: relative(&tracker.zoom, info.arguments as u32 as f32),
                rotation: 0.,
                delta: [0.; 2],
            }
        }
        4 => {
            let previous = tracker.point.replace(info.point);
            Gesture::Swipe {
                delta: if begin {
                    [0.; 2]
                } else {
                    std::array::from_fn(|i| f32::from(info.point[i]) - f32::from(previous[i]))
                },
            }
        }
        _ => {
            let angle = if begin {
                0.
            } else {
                (f32::from(info.arguments as u16) / 65535. * 2. - 1.) * std::f32::consts::TAU
            };
            let old = tracker.rotation.replace(angle);
            Gesture::Pinch {
                scale: 1.,
                rotation: if begin { 0. } else { old - angle },
                delta: [0.; 2],
            }
        }
    };
    state
        .input
        .borrow_mut()
        .queue(InputEvent::Gesture { gesture, phase });
    true
}
