use super::{Connection, Ptr};
use crate::{DrawResult, Error};
use std::{
    io::{self, ErrorKind},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
const _: () = assert!(size_of::<PollFd>() == 8 && align_of::<PollFd>() == 4);

unsafe extern "C" {
    fn eventfd(init: u32, flags: i32) -> i32;
    fn eventfd_read(fd: i32, value: *mut u64) -> i32;
    fn eventfd_write(fd: i32, value: u64) -> i32;
    fn poll(fds: *mut PollFd, count: usize, timeout: i32) -> i32;
    fn wl_display_get_fd(display: Ptr) -> i32;
    fn wl_display_prepare_read(display: Ptr) -> i32;
    fn wl_display_flush(display: Ptr) -> i32;
    fn wl_display_cancel_read(display: Ptr);
    fn wl_display_read_events(display: Ptr) -> i32;
    fn wl_display_dispatch_pending(display: Ptr) -> i32;
}

pub(in crate::platform) struct Signal(OwnedFd);

impl Signal {
    pub(in crate::platform) fn new() -> DrawResult<Self> {
        // SAFETY: A successful eventfd call transfers a fresh fd to us.
        let fd = unsafe { eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK) };
        if fd < 0 {
            return Err(Error::Wake);
        }
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub(in crate::platform) fn set(&self) -> DrawResult {
        // SAFETY: The shared owner keeps the descriptor live through the write.
        while unsafe { eventfd_write(self.0.as_raw_fd(), 1) } < 0 {
            if io::Error::last_os_error().kind() != ErrorKind::Interrupted {
                return Err(Error::Wake);
            }
        }
        Ok(())
    }

    pub(in crate::platform) fn reset(&self) -> DrawResult {
        // SAFETY: Only the window thread reads this fd, once per successful set.
        while unsafe { eventfd_read(self.0.as_raw_fd(), &mut 0) } < 0 {
            if io::Error::last_os_error().kind() != ErrorKind::Interrupted {
                return Err(Error::Disconnected);
            }
        }
        Ok(())
    }

    pub(super) fn dispatch(&self, window: &Connection) -> DrawResult {
        let display = window.display;
        // SAFETY: The connection owns the display throughout dispatch. Every
        // successful prepare is paired with exactly one read or cancellation,
        // including wake-only returns, interrupts and flush failures.
        unsafe {
            if wl_display_prepare_read(display) == 0 {
                match self.wait_ready(window) {
                    Ok(true) => {
                        if wl_display_read_events(display) < 0 {
                            return Err(Error::Disconnected);
                        }
                    }
                    other => {
                        wl_display_cancel_read(display);
                        other?;
                    }
                }
            } else if io::Error::last_os_error().kind() != ErrorKind::WouldBlock {
                return Err(Error::Disconnected);
            }
            if wl_display_dispatch_pending(display) < 0 || window.state.failed.get() {
                return Err(Error::Disconnected);
            }
        }
        Ok(())
    }

    fn wait_ready(&self, window: &Connection) -> DrawResult<bool> {
        let display = window.display;
        // SAFETY: Both descriptors stay open for the whole wait. poll writes
        // only the revents fields of the two supplied entries.
        unsafe {
            let mut events = POLLIN;
            if wl_display_flush(display) < 0 {
                match io::Error::last_os_error().kind() {
                    ErrorKind::WouldBlock => events |= POLLOUT,
                    ErrorKind::Interrupted => return Ok(false),
                    _ => return Err(Error::Disconnected),
                }
            }
            let mut fds = [
                PollFd {
                    fd: wl_display_get_fd(display),
                    events,
                    revents: 0,
                },
                PollFd {
                    fd: self.0.as_raw_fd(),
                    events: POLLIN,
                    revents: 0,
                },
            ];
            if poll(fds.as_mut_ptr(), fds.len(), -1) < 0 {
                return match io::Error::last_os_error().kind() {
                    ErrorKind::Interrupted => Ok(false),
                    _ => Err(Error::Disconnected),
                };
            }
            if fds.iter().any(|p| p.revents & !p.events != 0) {
                return Err(Error::Disconnected);
            }
            if fds[1].revents & POLLIN != 0 {
                window.state.dirty.set(true);
            }
            Ok(fds[0].revents & POLLIN != 0)
        }
    }
}
