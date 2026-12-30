use super::*;
use crate::platform::{Gesture, GesturePhase, gestures::relative};

// The third argument of both begin events is a wl_surface. The remaining
// entries correspond to primitive arguments and libwayland ignores them.
static BEGIN_TYPES: [&Interface; 4] = [SURFACE_IFACE; 4];
const BEGIN: Message = Message {
    types: BEGIN_TYPES.as_ptr().cast(),
    ..msg(c"begin", c"uuou")
};
const END: Message = msg(c"end", c"uui");
pub(super) static SWIPE: Interface = interface(
    c"zwp_pointer_gesture_swipe_v1",
    &[DESTROY],
    &[BEGIN, msg(c"update", c"uff"), END],
);
static PINCH: Interface = interface(
    c"zwp_pointer_gesture_pinch_v1",
    &[DESTROY],
    &[BEGIN, msg(c"update", c"uffff"), END],
);
// SAFETY: wl_pointer_interface is a process-lifetime libwayland descriptor.
static POINTER: &Interface = unsafe { &wl_pointer_interface };
static SWIPE_TYPES: [&Interface; 2] = [&SWIPE, POINTER];
static PINCH_TYPES: [&Interface; 2] = [&PINCH, POINTER];
pub(super) static MANAGER: Interface = interface(
    c"zwp_pointer_gestures_v1",
    &[
        Message {
            types: SWIPE_TYPES.as_ptr().cast(),
            ..msg(c"get_swipe_gesture", c"no")
        },
        Message {
            types: PINCH_TYPES.as_ptr().cast(),
            ..msg(c"get_pinch_gesture", c"no")
        },
    ],
    &[],
);

#[derive(Default)]
pub(super) struct Devices {
    pub manager: Cell<Ptr>,
    pub global: Cell<u32>,
    pub swipe: Cell<Ptr>,
    pub pinch: Cell<Ptr>,
    active: Cell<Ptr>,
    scale: Cell<f32>,
}
impl Devices {
    pub fn bind(&self, state: &State) {
        let manager = self.manager.get();
        let pointer = state.pointer.get();
        if manager.is_null() || pointer.is_null() {
            return;
        }
        for (slot, op, api) in [(&self.swipe, 0, &SWIPE), (&self.pinch, 1, &PINCH)] {
            if slot.get().is_null() {
                // SAFETY: Both proxies belong to this state, version one.
                unsafe {
                    bind_new(state, slot, manager, op, api, 1, Some(pointer));
                }
            }
        }
    }
    pub fn clear(&self, state: &State) {
        let active = self.active.replace(null_mut());
        if !active.is_null() {
            state.input.borrow_mut().queue(InputEvent::Gesture {
                phase: GesturePhase::Cancel,
                gesture: self.gesture(active, [0.; 2], 1., 0.),
            });
        }
        for slot in [&self.swipe, &self.pinch] {
            let proxy = slot.replace(null_mut());
            if !proxy.is_null() {
                // SAFETY: Both gesture interfaces have a v1 destroy at opcode zero.
                unsafe {
                    wl_proxy_marshal_flags(proxy, 0, null(), 1, 1);
                }
            }
        }
    }
    pub fn remove(&self, state: &State, id: u32) {
        if self.global.get() == id && id != 0 {
            self.clear(state);
            self.global.set(0);
            let manager = self.manager.replace(null_mut());
            if !manager.is_null() {
                // SAFETY: v1 has no server-side release request.
                unsafe { wl_proxy_destroy(manager) }
            }
        }
    }
    pub unsafe fn dispatch(
        &self,
        state: &State,
        object: Ptr,
        op: u32,
        args: *const Argument,
    ) -> bool {
        if object.is_null() || (object != self.swipe.get() && object != self.pinch.get()) {
            return false;
        }
        let mut scale = 1.;
        let mut rotation = 0.;
        let mut delta = [0.; 2];
        // SAFETY: The two registered descriptors share begin/end layouts.
        // Only the pinch update has the two additional fixed arguments.
        let phase = unsafe {
            match op {
                0 if (*args.add(2)).object == state.surface.get() => {
                    self.active.set(object);
                    self.scale.set(1.);
                    GesturePhase::Begin
                }
                1 if self.active.get() == object => {
                    delta = state.surface_point([(*args.add(1)).fixed, (*args.add(2)).fixed]);
                    if object == self.pinch.get() {
                        scale = relative(&self.scale, fixed((*args.add(3)).fixed));
                        rotation = fixed((*args.add(4)).fixed).to_radians();
                    }
                    GesturePhase::Update
                }
                2 if self.active.get() == object => {
                    self.active.set(null_mut());
                    if (*args.add(2)).int == 0 {
                        GesturePhase::End
                    } else {
                        GesturePhase::Cancel
                    }
                }
                _ => return true,
            }
        };
        let gesture = self.gesture(object, delta, scale, rotation);
        state
            .input
            .borrow_mut()
            .queue(InputEvent::Gesture { phase, gesture });
        true
    }
    fn gesture(&self, object: Ptr, delta: [f32; 2], scale: f32, rotation: f32) -> Gesture {
        if object == self.pinch.get() {
            Gesture::Pinch {
                scale,
                rotation,
                delta,
            }
        } else {
            Gesture::Swipe { delta }
        }
    }
}
