use crate::{DrawResult, Error};
use std::{
    cell::OnceCell,
    sync::{Arc, Mutex, Weak},
};

#[cfg(target_os = "macos")]
use super::macos::Signal;
#[cfg(target_os = "linux")]
use super::wayland::Signal;
#[cfg(target_os = "windows")]
use super::win32::Signal;

/// A thread-safe request to redraw one window. Clones share the same
/// pending request and do not keep the window or its native signal alive.
#[derive(Clone, Debug)]
pub struct RedrawHandle(Weak<Shared>);

enum Status {
    Idle,
    Pending,
    Closed,
}

struct Shared {
    signal: Signal,
    status: Mutex<Status>,
}

impl Shared {
    fn consume(&self, status: &mut Status) -> DrawResult<bool> {
        // Keep the native reset and the transition to Idle together.
        // A racing sender must either join this redraw or arm the next one.
        if matches!(status, Status::Pending) {
            self.signal.reset()?;
            *status = Status::Idle;
            return Ok(true);
        }
        Ok(false)
    }
}

impl RedrawHandle {
    /// Wake an idle window for one [`crate::Event::Redraw`]. Publish data
    /// before calling this and consume it on the window thread. Requests
    /// can share a redraw with each other or with input and animation.
    /// A pending frame callback or a minimized window can delay delivery.
    ///
    /// Returns [`Error::Disconnected`] after close or [`Error::Wake`] on
    /// signal failure. Success does not guarantee the window stays open.
    pub fn request_redraw(&self) -> DrawResult {
        let shared = self.0.upgrade().ok_or(Error::Disconnected)?;
        let mut status = shared.status.lock().unwrap();
        match *status {
            Status::Closed => return Err(Error::Disconnected),
            Status::Pending => return Ok(()),
            Status::Idle => {
                shared.signal.set()?;
                *status = Status::Pending;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Wake(OnceCell<Arc<Shared>>);

impl Wake {
    pub fn handle(&self) -> DrawResult<RedrawHandle> {
        let shared = match self.0.get() {
            Some(shared) => shared,
            None => {
                let signal = Signal::new()?;
                self.0.get_or_init(|| {
                    Arc::new(Shared {
                        signal,
                        status: Mutex::new(Status::Idle),
                    })
                })
            }
        };
        Ok(RedrawHandle(Arc::downgrade(shared)))
    }

    #[cfg(any(test, not(target_os = "macos")))]
    pub fn signal(&self) -> Option<&Signal> {
        self.0.get().map(|s| &s.signal)
    }

    pub fn poll(&self) -> DrawResult<bool> {
        let Some(shared) = self.0.get() else {
            return Ok(false);
        };
        // A sender in progress leaves the signal armed for the next poll or wait.
        #[cfg(not(target_os = "macos"))]
        let Ok(mut status) = shared.status.try_lock() else {
            return Ok(false);
        };
        // AppKit dequeues its one-shot event before the next poll. Wait
        // for a posting sender to publish Pending before going back to sleep.
        #[cfg(target_os = "macos")]
        let mut status = shared.status.lock().unwrap();
        shared.consume(&mut status)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn acknowledge(&self) -> DrawResult {
        if let Some(shared) = self.0.get() {
            shared.consume(&mut shared.status.lock().unwrap())?;
        }
        Ok(())
    }

    pub fn close(&self) {
        if let Some(shared) = self.0.get() {
            *shared.status.lock().unwrap() = Status::Closed;
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_coalesce_and_rearm_until_close() -> DrawResult {
        fn check<T: Clone + Send + Sync + 'static>() {}
        check::<RedrawHandle>();
        let wake = Wake::default();
        assert!(wake.signal().is_none());
        let first = wake.handle()?;
        let second = wake.handle()?;
        first.request_redraw()?;
        second.request_redraw()?;
        assert!(wake.poll()?);
        assert!(!wake.poll()?);
        second.request_redraw()?;
        assert!(wake.poll()?);
        wake.close();
        assert_eq!(first.request_redraw(), Err(Error::Disconnected));
        drop(wake);
        assert_eq!(second.request_redraw(), Err(Error::Disconnected));
        Ok(())
    }

    #[test]
    fn racing_request_is_delivered_once() -> DrawResult {
        let wake = Wake::default();
        let sender = wake.handle()?;
        let (start, go) = std::sync::mpsc::sync_channel(0);
        let (done, finish) = std::sync::mpsc::sync_channel(0);
        let worker = std::thread::spawn(move || {
            for () in go {
                sender.request_redraw().unwrap();
                done.send(()).unwrap();
            }
        });
        for _ in 0..512 {
            start.send(()).unwrap();
            let now = wake.poll()?;
            finish.recv().unwrap();
            assert_ne!(now, wake.poll()?);
        }
        drop(start);
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn concurrent_senders_share_only_their_own_window() -> DrawResult {
        let a = Wake::default();
        let b = Wake::default();
        let stale = a.handle()?;
        let live = b.handle()?;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..512 {
                        stale.request_redraw().unwrap();
                    }
                });
            }
        });
        assert!(!b.poll()?);
        drop(a);
        assert_eq!(stale.request_redraw(), Err(Error::Disconnected));
        live.request_redraw()?;
        assert!(b.poll()?);
        Ok(())
    }
}
