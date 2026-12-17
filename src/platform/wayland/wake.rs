use super::Connection;
use crate::{DrawResult, Error};
use std::{
    io::{self, ErrorKind},
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

const EFD_CLOEXEC: i32 = 0o2000000;
const EFD_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn eventfd(init: u32, flags: i32) -> i32;
    fn eventfd_read(fd: i32, value: *mut u64) -> i32;
    fn eventfd_write(fd: i32, value: u64) -> i32;
}

pub(in crate::platform) struct Signal(OwnedFd);

impl Signal {
    pub(in crate::platform) fn new() -> DrawResult<Self> {
        // SAFETY: A successful eventfd call transfers a fresh fd to us.
        // On failure no descriptor exists, so nothing leaks.
        unsafe {
            let fd = eventfd(0, EFD_CLOEXEC | EFD_NONBLOCK);
            if fd < 0 {
                return Err(Error::Wake);
            }
            Ok(Self(OwnedFd::from_raw_fd(fd)))
        }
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

    pub(super) fn fd(&self) -> i32 {
        self.0.as_raw_fd()
    }

    /// Block until display events or a wake request arrive. The
    /// timed dispatch core is shared with `wait_until`; no timeout
    /// is the unbounded wait `wait` has always done.
    pub(super) fn dispatch(&self, window: &Connection) -> DrawResult {
        window.dispatch_timed(None, Some(self.fd()))
    }
}
