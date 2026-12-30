//! Shared clipboard payload rules for both window backends.
//!
//! One cap, one error and one buffer contract live here so the
//! Wayland and Win32 transfers cannot drift apart: payloads over
//! [`MAX_PAYLOAD`] bytes of UTF-8, text with an embedded NUL and
//! invalid text fail with [`Error::Clipboard`], and a failed or
//! empty read leaves the caller's buffer untouched. The Linux
//! pipe transfer also lives here, bounded in size, idle time,
//! total time and pending writers, so a silent or flooding
//! selection owner cannot wedge the window thread or make it
//! retain unbounded payload copies.

use crate::{DrawResult, Error};

#[cfg(all(feature = "clipboard-image", any(target_os = "linux", windows, test)))]
pub(super) mod bitmap;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Default)]
pub(super) struct Formats {
    pub text: Option<u8>,
    #[cfg(feature = "clipboard-image")]
    pub bitmap: bool,
}
#[cfg(target_os = "linux")]
impl Formats {
    pub fn add(mut self, mime: &[u8]) -> Self {
        self.text = better_mime(self.text, mime);
        #[cfg(feature = "clipboard-image")]
        {
            self.bitmap |= mime == b"image/bmp";
        }
        self
    }
}

#[cfg(target_os = "linux")]
pub(super) enum Payload {
    Text(String),
    #[cfg(feature = "clipboard-image")]
    Bitmap(Vec<u8>),
}
#[cfg(target_os = "linux")]
impl Default for Payload {
    fn default() -> Self {
        Self::Text(String::new())
    }
}
#[cfg(target_os = "linux")]
impl Payload {
    pub fn clear(&mut self) {
        match self {
            Self::Text(text) => text.clear(),
            #[cfg(feature = "clipboard-image")]
            Self::Bitmap(_) => *self = Self::default(),
        }
    }
    pub fn mimes(&self) -> &'static [&'static std::ffi::CStr] {
        match self {
            Self::Text(_) => &OFFERED_MIMES,
            #[cfg(feature = "clipboard-image")]
            Self::Bitmap(_) => &[c"image/bmp"],
        }
    }
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(s) => s.as_bytes(),
            #[cfg(feature = "clipboard-image")]
            Self::Bitmap(b) => b,
        }
    }
}

/// Largest clipboard payload, in UTF-8 bytes, either direction.
pub(super) const MAX_PAYLOAD: usize = 4 * 1024 * 1024;

/// Reject an oversized payload before any allocation or transfer.
pub(super) fn check_payload(len: usize) -> DrawResult {
    if len > MAX_PAYLOAD {
        Err(Error::Clipboard)
    } else {
        Ok(())
    }
}

/// Reject text this window may not publish, before either
/// backend touches the clipboard. An embedded NUL would
/// truncate at the Windows reader, which stops at the first
/// NUL, so both backends refuse it for one contract instead of
/// publishing text that pastes back shorter on one platform.
pub(super) fn check_set_text(text: &str) -> DrawResult {
    check_payload(text.len())?;
    if text.contains('\0') {
        Err(Error::Clipboard)
    } else {
        Ok(())
    }
}

/// Replace `out` with the UTF-8 payload in `bytes`. Invalid or
/// oversized input fails and leaves `out` unchanged.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(super) fn decode_utf8_into(out: &mut String, bytes: &[u8]) -> DrawResult {
    check_payload(bytes.len())?;
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Clipboard)?;
    out.clear();
    out.push_str(text);
    Ok(())
}

/// Encode `text` as NUL-terminated UTF-16 for `CF_UNICODETEXT`.
/// The cap applies to the UTF-8 form, matching the Wayland side.
#[cfg(any(target_os = "windows", test))]
pub(super) fn encode_utf16(text: &str) -> DrawResult<Vec<u16>> {
    check_set_text(text)?;
    let mut units: Vec<u16> = text.encode_utf16().collect();
    units.push(0);
    Ok(units)
}

/// Replace `out` with the text in `units`, which the caller has
/// already cut at the first NUL. A lone surrogate or a payload
/// over the cap fails and leaves `out` unchanged. The first pass
/// validates and measures, so the second pass into the reused
/// buffer cannot fail halfway.
#[cfg(any(target_os = "windows", test))]
pub(super) fn decode_utf16_into(out: &mut String, units: &[u16]) -> DrawResult {
    // Every unit contributes at least one UTF-8 byte (a surrogate
    // pair contributes four bytes for two units), so more units
    // than the cap is oversized before any decoding work.
    check_payload(units.len())?;
    let mut bytes = 0usize;
    for scalar in char::decode_utf16(units.iter().copied()) {
        let scalar = scalar.map_err(|_| Error::Clipboard)?;
        bytes += scalar.len_utf8();
        check_payload(bytes)?;
    }
    out.clear();
    out.reserve(bytes);
    // Validated above; flatten only drops what cannot occur.
    for scalar in char::decode_utf16(units.iter().copied()).flatten() {
        out.push(scalar);
    }
    Ok(())
}

/// Replace `out` with the text in one `CF_UNICODETEXT` block.
/// `words` is the block's capacity in units, which may run past
/// the text: `GlobalSize` reports the allocation, not the
/// string, so capacity past the terminator is padding and never
/// makes a valid selection oversized. The scan for the NUL is
/// bounded to one unit past the cap, the terminator of a payload
/// exactly at the cap; no terminator inside that bound is an
/// oversized or unterminated block and fails with `out`
/// unchanged, as does the cap [`decode_utf16_into`] enforces on
/// the text itself.
#[cfg(any(target_os = "windows", test))]
pub(super) fn decode_utf16_block_into(out: &mut String, words: &[u16]) -> DrawResult {
    let scan = &words[..words.len().min(MAX_PAYLOAD + 1)];
    let end = scan
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(Error::Clipboard)?;
    decode_utf16_into(out, &scan[..end])
}

/// MIME types offered for our own selection, best first. Both are
/// UTF-8 text; the plain form serves owners that match literally.
#[cfg(target_os = "linux")]
pub(super) const OFFERED_MIMES: [&std::ffi::CStr; 2] = [c"text/plain;charset=utf-8", c"text/plain"];

/// Rank of one advertised MIME type, lower is better, or `None`
/// when it is not text this backend can read. `UTF8_STRING` is
/// the legacy X11 name some owners still advertise alone.
#[cfg(any(target_os = "linux", test))]
pub(super) fn mime_rank(mime: &[u8]) -> Option<u8> {
    match mime {
        b"text/plain;charset=utf-8" => Some(0),
        b"text/plain" => Some(1),
        b"UTF8_STRING" => Some(2),
        _ => None,
    }
}

/// The MIME type to request for one rank from [`mime_rank`].
#[cfg(any(target_os = "linux", test))]
pub(super) fn mime_for_rank(rank: u8) -> &'static std::ffi::CStr {
    match rank {
        0 => c"text/plain;charset=utf-8",
        1 => c"text/plain",
        _ => c"UTF8_STRING",
    }
}

/// Keep the better of the rank already held and one newly
/// advertised type. Advertisement order never downgrades a
/// selection that already offered a preferred type.
#[cfg(any(target_os = "linux", test))]
pub(super) fn better_mime(held: Option<u8>, advertised: &[u8]) -> Option<u8> {
    match (held, mime_rank(advertised)) {
        (Some(held), Some(rank)) => Some(held.min(rank)),
        (held, rank) => held.or(rank),
    }
}

/// Incomplete delivery of the one transfer a paste is reading.
/// A serve that cannot deliver the whole payload still closes
/// its descriptor, so the reader sees end of file after a
/// prefix and would accept a truncated paste; recording the
/// failure here lets the paste refuse that prefix instead.
///
/// The failure is keyed to the transfer itself, identified by
/// the pipe token both ends of the paste pipe share (see
/// `transfer_token`), never to the source that served it:
/// another client's cancelled or short read of the same source
/// during this window's paste is a different pipe and must not
/// reject a complete local paste, and a writer still draining
/// an earlier transfer cannot poison its successor. The paste
/// watches its token before asking for the transfer, so the
/// only serve that can record against the watch is its own;
/// serves with no watch running record nothing and retain
/// nothing. Token 0 means the pipe could not be identified, on
/// either side: an unidentified serve records against any
/// watch and an unidentified watch accepts any serve, which
/// can refuse a complete paste but never accept a truncated
/// one.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
pub(super) struct ServeFailures {
    state: std::sync::Mutex<ServeFailureState>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct ServeFailureState {
    watching: bool,
    token: u64,
    failures: u64,
}

#[cfg(any(target_os = "linux", test))]
impl ServeFailures {
    fn lock(&self) -> std::sync::MutexGuard<'_, ServeFailureState> {
        // A poisoned lock still holds the counters; a writer
        // thread panicking elsewhere must not wedge the paste
        // path behind it.
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Watch the transfer identified by `token`, forgetting any
    /// earlier watch. Called before the transfer is requested,
    /// so no serve of it can precede the watch.
    pub(super) fn watch(&self, token: u64) {
        let mut state = self.lock();
        state.watching = true;
        state.token = token;
        state.failures = 0;
    }

    /// Record one incomplete delivery of the transfer
    /// identified by `token`. A transfer nobody watches, or one
    /// the current watch does not name, records nothing.
    pub(super) fn mark(&self, token: u64) {
        let mut state = self.lock();
        if state.watching && (state.token == 0 || token == 0 || token == state.token) {
            state.failures += 1;
        }
    }

    /// Whether the watched transfer has recorded an incomplete
    /// delivery. The record is made before the serving
    /// descriptor closes, so a reader that has seen end of
    /// file always sees the failure that truncated it.
    pub(super) fn failed(&self) -> bool {
        self.lock().failures > 0
    }

    /// End the watch. A writer finishing after its paste has
    /// already answered records nothing against the next one.
    pub(super) fn finish(&self) {
        let mut state = self.lock();
        state.watching = false;
        state.token = 0;
        state.failures = 0;
    }
}

#[cfg(target_os = "linux")]
mod pipe {
    use super::{DrawResult, Error, MAX_PAYLOAD, ServeFailures};
    use std::{
        ffi::c_void,
        io,
        os::fd::{FromRawFd, OwnedFd},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    const POLLIN: i16 = 1;
    const POLLOUT: i16 = 4;
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0o4000;
    const O_CLOEXEC: i32 = 0o2000000;

    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    /// The head of `struct stat` on 64-bit Linux, where the
    /// device and inode lead and the whole structure is 144
    /// bytes under both glibc and musl. Only the inode is read:
    /// both ends of one pipe share it, and no other live pipe
    /// does, which makes it the transfer identity
    /// [`ServeFailures`] keys on. The opaque tail is sized so
    /// the kernel never writes past the buffer.
    #[repr(C)]
    struct Stat {
        dev: u64,
        ino: u64,
        rest: [u64; 16],
    }

    const _: () = {
        assert!(size_of::<Stat>() == 144);
        assert!(std::mem::offset_of!(Stat, ino) == 8);
    };

    unsafe extern "C" {
        fn pipe2(fds: *mut i32, flags: i32) -> i32;
        fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
        fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
        fn poll(fds: *mut PollFd, count: usize, timeout_ms: i32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn fstat(fd: i32, stat: *mut Stat) -> i32;
    }

    /// Identity of the pipe one descriptor belongs to, shared
    /// by its read and write ends and by no other live pipe,
    /// or 0 when the descriptor cannot be identified.
    fn pipe_token(fd: i32) -> u64 {
        let mut stat = Stat {
            dev: 0,
            ino: 0,
            rest: [0; 16],
        };
        // SAFETY: stat is owned storage of the full structure
        // size the kernel writes.
        if unsafe { fstat(fd, &mut stat) } != 0 {
            0
        } else {
            stat.ino
        }
    }

    /// Identity of the transfer a paste reads from `fd`, for
    /// [`ServeFailures::watch`]. The serving end of the same
    /// pipe reports the same token however the compositor
    /// duplicated the descriptor on its way back.
    pub(in crate::platform) fn transfer_token(fd: &OwnedFd) -> u64 {
        use std::os::fd::AsRawFd;
        pipe_token(fd.as_raw_fd())
    }

    /// One close-on-exec pipe as owned read and write ends.
    pub(in crate::platform) fn make_pipe() -> Option<(OwnedFd, OwnedFd)> {
        let mut fds = [0i32; 2];
        // SAFETY: pipe2 writes two descriptors into owned storage.
        if unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC) } != 0 {
            return None;
        }
        // SAFETY: Both descriptors are fresh from pipe2 and each
        // is owned exactly once from here.
        unsafe { Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
    }

    fn set_nonblocking(fd: i32) -> bool {
        // SAFETY: fcntl reads and sets this descriptor's flags.
        unsafe {
            let flags = fcntl(fd, F_GETFL);
            flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) >= 0
        }
    }

    /// Pending writer threads and the payload bytes they
    /// retain, shared by every window in the process. A
    /// selection owner can be asked to serve the same payload
    /// without bound, and each remainder that does not fit its
    /// pipe would otherwise copy up to [`MAX_PAYLOAD`] bytes
    /// and spawn a thread, so the budget is reserved before
    /// either happens and an excess request is closed without
    /// retaining anything. The byte bound is the memory bound
    /// even if the payload cap grows; the writer bound is the
    /// thread bound even for small remainders.
    pub(in crate::platform) struct WriterBudget {
        writers: AtomicUsize,
        queued_bytes: AtomicUsize,
    }

    const MAX_WRITERS: usize = 4;
    const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
    static WRITER_BUDGET: WriterBudget = WriterBudget::new();

    /// One reserved writer slot and its queued bytes, released
    /// when the writer thread exits or the spawn that would
    /// have owned it fails.
    pub(in crate::platform) struct WriterReservation {
        budget: &'static WriterBudget,
        bytes: usize,
    }

    impl WriterBudget {
        pub(in crate::platform) const fn new() -> Self {
            Self {
                writers: AtomicUsize::new(0),
                queued_bytes: AtomicUsize::new(0),
            }
        }

        /// Reserve one writer retaining `bytes`, or refuse
        /// without changing either counter.
        pub(in crate::platform) fn reserve(
            &'static self,
            bytes: usize,
        ) -> Option<WriterReservation> {
            if bytes > MAX_QUEUED_BYTES {
                return None;
            }
            // Claim the slot first, then the bytes, rolling the
            // slot back when the bytes do not fit, so a refused
            // reservation leaves both counters as they were.
            let mut writers = self.writers.load(Ordering::Relaxed);
            loop {
                if writers >= MAX_WRITERS {
                    return None;
                }
                match self.writers.compare_exchange_weak(
                    writers,
                    writers + 1,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(current) => writers = current,
                }
            }
            let mut queued = self.queued_bytes.load(Ordering::Relaxed);
            loop {
                if queued > MAX_QUEUED_BYTES - bytes {
                    self.writers.fetch_sub(1, Ordering::AcqRel);
                    return None;
                }
                match self.queued_bytes.compare_exchange_weak(
                    queued,
                    queued + bytes,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        return Some(WriterReservation {
                            budget: self,
                            bytes,
                        });
                    }
                    Err(current) => queued = current,
                }
            }
        }
    }

    impl Drop for WriterReservation {
        fn drop(&mut self) {
            self.budget
                .queued_bytes
                .fetch_sub(self.bytes, Ordering::AcqRel);
            self.budget.writers.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// How one remainder reaches its writer thread. The seam
    /// exists so tests can fail the spawn and watch the
    /// truncated prefix get refused instead of accepted.
    pub(in crate::platform) type Spawner<'a> = &'a mut dyn FnMut(Box<dyn FnOnce() + Send>) -> bool;

    /// Serve `payload` to one selection request descriptor and
    /// close it. What fits the pipe writes inline without
    /// blocking; a remainder moves to a writer thread, because
    /// the reader may be this same window thread waiting for
    /// this dispatch to return before it drains. The thread is
    /// bounded by an idle timeout, so a reader that never reads
    /// costs one thread for seconds, not forever, and pending
    /// writers are bounded by [`WRITER_BUDGET`]. Every path
    /// that closes the descriptor short of the whole payload
    /// records the failure against this transfer's pipe token
    /// before the close, so a paste reading this transfer
    /// refuses the truncated prefix the close would otherwise
    /// present as a complete reply, while a paste reading any
    /// other transfer is untouched by it.
    pub(in crate::platform) fn serve(fd: i32, payload: &[u8], failures: &Arc<ServeFailures>) {
        serve_with(
            fd,
            payload,
            failures,
            &WRITER_BUDGET,
            Duration::from_secs(5),
            &mut |job| {
                std::thread::Builder::new()
                    .name("risco-clipboard-writer".into())
                    .spawn(job)
                    .is_ok()
            },
        );
    }

    pub(in crate::platform) fn serve_with(
        fd: i32,
        payload: &[u8],
        failures: &Arc<ServeFailures>,
        budget: &'static WriterBudget,
        idle: Duration,
        spawn: Spawner<'_>,
    ) {
        // The transfer identity is read while the descriptor is
        // certainly open; every short-delivery record below
        // names it, and the writer thread carries it with the
        // remainder.
        let token = pipe_token(fd);
        if !set_nonblocking(fd) {
            // A descriptor that cannot go nonblocking could
            // wedge dispatch on a full pipe. An empty reply
            // beats a hung window thread, and a non-empty
            // payload records why the reply is short, before
            // the close presents it as end of file.
            if !payload.is_empty() {
                failures.mark(token);
            }
            // SAFETY: This descriptor is ours to close.
            unsafe { close(fd) };
            return;
        }
        let mut offset = 0usize;
        // Whether this call already recorded its short delivery,
        // so the close below records the plain write-error path
        // exactly once and never double-counts the others.
        let mut recorded = false;
        while offset < payload.len() {
            // SAFETY: The slice is live for the call and the
            // descriptor is the request's write end.
            let written = unsafe {
                write(
                    fd,
                    payload[offset..].as_ptr().cast(),
                    payload.len() - offset,
                )
            };
            if written > 0 {
                offset += written as usize;
                continue;
            }
            if written < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if written < 0 && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock {
                // Reserve before copying the remainder or
                // spawning, so an excess request retains
                // nothing; it closes below with the prefix
                // already written and the failure recorded.
                if let Some(reservation) = budget.reserve(payload.len() - offset) {
                    let rest = payload[offset..].to_vec();
                    let failures = Arc::clone(failures);
                    let job = Box::new(move || {
                        // The reservation lives exactly as
                        // long as the retained remainder it
                        // bounds.
                        let _reservation = reservation;
                        write_remainder(fd, &rest, &failures, token, idle);
                    });
                    if spawn(job) {
                        return;
                    }
                    // The failed spawn dropped the job,
                    // releasing the reservation and the copy
                    // with it. The prefix already in the pipe
                    // is all the reader will see, so record
                    // the short delivery before the close
                    // below presents it as end of file.
                }
                failures.mark(token);
                recorded = true;
            }
            break;
        }
        if offset < payload.len() && !recorded {
            // A plain write error after a prefix is the same
            // truncated reply as the spawn and budget paths
            // above, and records the same way, before the
            // close below.
            failures.mark(token);
        }
        // SAFETY: This descriptor is ours to close on every path
        // that did not hand it to the writer thread. Closing is
        // also the end-of-payload signal for an empty selection.
        unsafe { close(fd) };
    }

    /// Drain one remainder on the writer thread, waiting for
    /// pipe room with an idle bound between progress. A short
    /// delivery records its failure before the descriptor
    /// closes: closing first would let the reader see end of
    /// file, check the record and accept the truncated prefix
    /// in the gap before the record landed.
    fn write_remainder(
        fd: i32,
        payload: &[u8],
        failures: &ServeFailures,
        token: u64,
        idle: Duration,
    ) {
        let mut offset = 0usize;
        let mut last_progress = Instant::now();
        while offset < payload.len() {
            // SAFETY: The slice is live for the call.
            let written = unsafe {
                write(
                    fd,
                    payload[offset..].as_ptr().cast(),
                    payload.len() - offset,
                )
            };
            if written > 0 {
                offset += written as usize;
                last_progress = Instant::now();
                continue;
            }
            match io::Error::last_os_error().kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => {}
                _ => break,
            }
            if last_progress.elapsed() >= idle {
                break;
            }
            let mut pfd = PollFd {
                fd,
                events: POLLOUT,
                revents: 0,
            };
            // SAFETY: pfd is owned storage the kernel fills.
            if unsafe { poll(&mut pfd, 1, 100) } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
            {
                break;
            }
        }
        if offset < payload.len() {
            failures.mark(token);
        }
        // SAFETY: The writer thread owns this descriptor.
        unsafe { close(fd) };
    }

    /// Read one paste reply to end of file, bounded by the
    /// payload cap, an idle gap and a total deadline. `dispatch`
    /// runs between polls so the display keeps moving while a
    /// foreign owner writes, and so our own selection's send
    /// event is served by the same thread that reads it; it
    /// returns false when the display is gone. Oversized,
    /// stalled and disconnected transfers fail whole.
    pub(in crate::platform) fn read_reply(
        fd: &OwnedFd,
        idle: Duration,
        total: Duration,
        dispatch: &mut dyn FnMut() -> bool,
    ) -> DrawResult<Vec<u8>> {
        use std::os::fd::AsRawFd;
        let raw = fd.as_raw_fd();
        if !set_nonblocking(raw) {
            return Err(Error::Clipboard);
        }
        let started = Instant::now();
        let mut last_progress = started;
        let mut bytes = Vec::new();
        loop {
            if !dispatch() {
                return Err(Error::Clipboard);
            }
            let mut progressed = false;
            loop {
                // Read at most one byte past the cap, so an
                // oversized reply is detected without allocating
                // against whatever the owner sends.
                let room = MAX_PAYLOAD + 1 - bytes.len();
                let mut chunk = [0u8; 8192];
                let want = room.min(chunk.len());
                // SAFETY: chunk is owned writable storage.
                let read_now = unsafe { read(raw, chunk.as_mut_ptr().cast(), want) };
                if read_now > 0 {
                    progressed = true;
                    bytes.extend_from_slice(&chunk[..read_now as usize]);
                    if bytes.len() > MAX_PAYLOAD {
                        return Err(Error::Clipboard);
                    }
                    continue;
                }
                if read_now == 0 {
                    return Ok(bytes);
                }
                match io::Error::last_os_error().kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => break,
                    _ => return Err(Error::Clipboard),
                }
            }
            if progressed {
                last_progress = Instant::now();
            }
            if last_progress.elapsed() >= idle || started.elapsed() >= total {
                return Err(Error::Clipboard);
            }
            let mut pfd = PollFd {
                fd: raw,
                events: POLLIN,
                revents: 0,
            };
            // SAFETY: pfd is owned storage the kernel fills. The
            // short poll bounds how long a display event can wait
            // behind this read; the next loop dispatches it.
            if unsafe { poll(&mut pfd, 1, 10) } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
            {
                return Err(Error::Clipboard);
            }
        }
    }

    /// Release one descriptor without closing it, for tests
    /// that hand a pipe end to `serve` exactly as a selection
    /// request would.
    #[cfg(test)]
    pub(in crate::platform) fn into_raw(fd: OwnedFd) -> i32 {
        use std::os::fd::IntoRawFd;
        fd.into_raw_fd()
    }
}

#[cfg(all(target_os = "linux", test))]
pub(super) use pipe::{WriterBudget, into_raw, serve_with};
#[cfg(target_os = "linux")]
pub(super) use pipe::{make_pipe, read_reply, serve, transfer_token};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_roundtrip_reuses_and_preserves_on_failure() {
        let mut out = String::from("previous");
        let capacity = out.capacity();
        decode_utf8_into(&mut out, "héllo 😀".as_bytes()).unwrap();
        assert_eq!(out, "héllo 😀");
        assert!(out.capacity() >= capacity);
        decode_utf8_into(&mut out, b"").unwrap();
        assert_eq!(out, "");
        assert_eq!(
            decode_utf8_into(&mut out, &[0xff, 0xfe]),
            Err(Error::Clipboard)
        );
        assert_eq!(out, "", "invalid input leaves the buffer alone");
    }

    #[test]
    fn payload_cap_is_exact_in_both_directions() {
        let at_cap = "a".repeat(MAX_PAYLOAD);
        let mut out = String::new();
        decode_utf8_into(&mut out, at_cap.as_bytes()).unwrap();
        assert_eq!(out.len(), MAX_PAYLOAD);
        assert_eq!(encode_utf16(&at_cap).unwrap().len(), MAX_PAYLOAD + 1);
        let over = "a".repeat(MAX_PAYLOAD + 1);
        assert_eq!(
            decode_utf8_into(&mut out, over.as_bytes()),
            Err(Error::Clipboard)
        );
        assert_eq!(out.len(), MAX_PAYLOAD, "oversized input keeps the old text");
        assert_eq!(encode_utf16(&over), Err(Error::Clipboard));
        // A multi-byte scalar straddling the cap counts by bytes.
        let mut straddle = "a".repeat(MAX_PAYLOAD - 1);
        straddle.push('é');
        assert_eq!(encode_utf16(&straddle), Err(Error::Clipboard));
    }

    #[test]
    fn utf16_roundtrip_surrogates_and_lone_rejection() {
        let mut out = String::from("previous");
        for text in ["", "plain", "héllo", "😀 astral 𝄞"] {
            let units = encode_utf16(text).unwrap();
            assert_eq!(units.last(), Some(&0));
            decode_utf16_into(&mut out, &units[..units.len() - 1]).unwrap();
            assert_eq!(out, text);
        }
        for lone in [
            &[0xD800][..],
            &[0xDC00][..],
            &[b'a' as u16, 0xD83D][..],
            &[0xDE00, b'a' as u16][..],
            &[0xD800, 0xD800, 0xDC00][..],
        ] {
            assert_eq!(decode_utf16_into(&mut out, lone), Err(Error::Clipboard));
            assert_eq!(out, "😀 astral 𝄞", "lone surrogates leave the buffer alone");
        }
    }

    #[test]
    fn embedded_nul_is_refused_before_publishing() {
        // The shared set rule both backends run: an embedded
        // NUL would paste back truncated through the Windows
        // reader, so it fails here instead of publishing.
        for text in ["a\0b", "\0", "tail\0", "\0head"] {
            assert_eq!(check_set_text(text), Err(Error::Clipboard), "{text:?}");
            assert_eq!(encode_utf16(text), Err(Error::Clipboard), "{text:?}");
        }
        assert_eq!(check_set_text(""), Ok(()));
        assert_eq!(check_set_text("plain text"), Ok(()));
        // A foreign selection carrying one still decodes whole
        // on the path that can represent it; only publishing
        // refuses.
        let mut out = String::new();
        decode_utf16_into(&mut out, &[b'a' as u16, 0, b'b' as u16]).unwrap();
        assert_eq!(out, "a\0b");
    }

    #[test]
    fn utf16_block_capacity_past_the_terminator_is_padding() {
        let mut out = String::from("previous");
        // Capacity far past the text, as GlobalSize reports for
        // an over-allocated block: the valid selection reads.
        let mut block = encode_utf16("héllo").unwrap();
        block.resize(MAX_PAYLOAD + 64, 0xFFFF);
        decode_utf16_block_into(&mut out, &block).unwrap();
        assert_eq!(out, "héllo");
        // An empty selection in a padded block is empty, not
        // broken.
        decode_utf16_block_into(&mut out, &[0, 0xFFFF, 0xFFFF]).unwrap();
        assert_eq!(out, "");
        // Text exactly at the cap with its terminator inside
        // the scan, then padding.
        let mut at_cap = vec![b'a' as u16; MAX_PAYLOAD];
        at_cap.push(0);
        at_cap.resize(MAX_PAYLOAD + 64, 0xFFFF);
        decode_utf16_block_into(&mut out, &at_cap).unwrap();
        assert_eq!(out.len(), MAX_PAYLOAD);
        // No terminator inside the bounded scan: unterminated
        // and oversized blocks fail whole, buffer intact, even
        // when a terminator sits past the scan in the padding.
        out = String::from("previous");
        for block in [
            Vec::new(),
            vec![b'a' as u16; 8],
            vec![b'a' as u16; MAX_PAYLOAD + 1],
            {
                let mut block = vec![b'a' as u16; MAX_PAYLOAD + 1];
                block.push(0);
                block
            },
        ] {
            assert_eq!(
                decode_utf16_block_into(&mut out, &block),
                Err(Error::Clipboard)
            );
            assert_eq!(out, "previous", "failed block leaves the buffer alone");
        }
        // Multi-byte text whose units fit the scan but whose
        // UTF-8 form crosses the cap still fails in the decoder.
        let mut wide = vec![0x00E9u16; MAX_PAYLOAD / 2 + 1];
        wide.push(0);
        assert_eq!(
            decode_utf16_block_into(&mut out, &wide),
            Err(Error::Clipboard)
        );
        assert_eq!(out, "previous");
    }

    #[test]
    fn serve_failures_key_on_the_watched_transfer() {
        let failures = ServeFailures::default();
        failures.mark(7);
        assert!(!failures.failed(), "no watch is running yet");
        for cycle in 0..3 {
            failures.watch(7);
            assert!(!failures.failed(), "cycle {cycle}: a fresh watch is clean");
            // Another transfer of the same source failing during
            // this paste records nothing against it.
            failures.mark(9);
            assert!(
                !failures.failed(),
                "cycle {cycle}: foreign transfer ignored"
            );
            failures.mark(7);
            assert!(failures.failed(), "cycle {cycle}: own transfer records");
            failures.finish();
            // A writer from the finished transfer landing late
            // records nothing against the next watch.
            failures.mark(7);
            assert!(!failures.failed(), "cycle {cycle}: late writer ignored");
        }
        // An unidentified serve can refuse a watched paste but
        // an unidentified watch accepts any serve: both err
        // toward refusing, never toward accepting a prefix.
        failures.watch(7);
        failures.mark(0);
        assert!(failures.failed());
        failures.watch(0);
        failures.mark(9);
        assert!(failures.failed());
        failures.finish();
    }

    #[test]
    fn repeated_set_paste_cycles_stay_exact() {
        // The mechanism cycle both backends run: encode on set,
        // decode into the reused buffer on paste, over and over
        // with changing sizes, including empty in between.
        let mut out = String::new();
        for cycle in 0..64 {
            let text = match cycle % 4 {
                0 => String::new(),
                1 => format!("cycle {cycle}"),
                2 => "é😀".repeat(cycle + 1),
                _ => "x".repeat(cycle * 1024),
            };
            let units = encode_utf16(&text).unwrap();
            decode_utf16_into(&mut out, &units[..units.len() - 1]).unwrap();
            assert_eq!(out, text, "cycle {cycle}");
            decode_utf8_into(&mut out, text.as_bytes()).unwrap();
            assert_eq!(out, text, "cycle {cycle}");
        }
    }

    #[test]
    fn mime_preference_ignores_advertisement_order() {
        for order in [
            [&b"text/plain"[..], b"text/plain;charset=utf-8"],
            [b"text/plain;charset=utf-8", b"text/plain"],
            [b"UTF8_STRING", b"text/plain"],
            [b"image/png", b"UTF8_STRING"],
        ] {
            let held = order
                .iter()
                .fold(None, |held, mime| better_mime(held, mime));
            let expected = if order.contains(&&b"text/plain;charset=utf-8"[..]) {
                Some(0)
            } else if order.contains(&&b"text/plain"[..]) {
                Some(1)
            } else {
                Some(2)
            };
            assert_eq!(held, expected, "{order:?}");
        }
        assert_eq!(better_mime(None, b"image/png"), None);
        assert_eq!(mime_for_rank(0).to_bytes(), b"text/plain;charset=utf-8");
        assert_eq!(mime_for_rank(2).to_bytes(), b"UTF8_STRING");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pipe_transfer_cycles_empty_large_and_oversized() {
        use std::time::Duration;
        let idle = Duration::from_secs(2);
        let total = Duration::from_secs(10);
        let failures = std::sync::Arc::new(ServeFailures::default());
        for payload in [
            Vec::new(),
            b"small".to_vec(),
            // Past any pipe buffer, so the writer thread drains
            // the remainder while this thread reads.
            vec![b'x'; 256 * 1024],
            vec![b'y'; MAX_PAYLOAD],
        ] {
            let (read_end, write_end) = make_pipe().unwrap();
            // Both ends of one pipe name the same transfer, and
            // no other live pipe shares the name.
            assert_ne!(transfer_token(&read_end), 0);
            assert_eq!(transfer_token(&read_end), transfer_token(&write_end));
            let (other_read, _other_write) = make_pipe().unwrap();
            assert_ne!(transfer_token(&read_end), transfer_token(&other_read));
            failures.watch(transfer_token(&read_end));
            serve(into_raw(write_end), &payload, &failures);
            let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
            assert_eq!(got, payload);
            assert!(!failures.failed(), "complete deliveries record nothing");
            failures.finish();
        }
        let (read_end, write_end) = make_pipe().unwrap();
        failures.watch(transfer_token(&read_end));
        serve(into_raw(write_end), &vec![b'z'; MAX_PAYLOAD + 1], &failures);
        assert_eq!(
            read_reply(&read_end, idle, total, &mut || true),
            Err(Error::Clipboard)
        );
        failures.finish();
    }

    /// Reserve a full set of writer slots, waiting bounded for
    /// a writer thread that has recorded its failure but not
    /// yet released its reservation to exit. Recording happens
    /// before the descriptor closes and the reservation drops
    /// only as the thread returns, so reserving immediately
    /// after the record races the release.
    #[cfg(target_os = "linux")]
    fn wait_for_writer_budget(budget: &'static WriterBudget) {
        use std::time::{Duration, Instant};
        let started = Instant::now();
        loop {
            let mut held = Vec::new();
            while held.len() < 4 {
                match budget.reserve(1) {
                    Some(reservation) => held.push(reservation),
                    None => break,
                }
            }
            if held.len() == 4 {
                return;
            }
            drop(held);
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "writer reservation never released"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writer_budget_bounds_writers_and_queued_bytes() {
        let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
        // The writer bound: four reservations hold, the fifth
        // refuses, and releasing one admits the next.
        let held: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
        assert!(budget.reserve(1).is_none(), "fifth writer refuses");
        drop(held);
        let held = budget.reserve(1).unwrap();
        drop(held);
        // The byte bound: one reservation may queue the whole
        // budget, then even one more byte refuses and rolls
        // its writer slot back, which the next reservation
        // proves by succeeding once the bytes are released.
        let whole = budget.reserve(16 * 1024 * 1024).unwrap();
        assert!(budget.reserve(1).is_none(), "queued bytes are bounded");
        assert!(
            budget.reserve(16 * 1024 * 1024 + 1).is_none(),
            "one reservation past the budget refuses outright"
        );
        drop(whole);
        // Four payload-sized remainders exactly fill the byte
        // budget together; the next byte refuses on bytes and
        // writers alike.
        let quarters: Vec<_> = (0..4)
            .map(|_| budget.reserve(4 * 1024 * 1024).unwrap())
            .collect();
        assert!(budget.reserve(1).is_none());
        drop(quarters);
        // Released reservations leave the budget whole again
        // for the next cycle.
        let again: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
        drop(again);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_spawn_and_excess_writer_refuse_the_truncated_prefix() {
        use std::time::Duration;
        let idle = Duration::from_secs(2);
        let total = Duration::from_secs(10);
        // Past any pipe buffer, so a prefix writes inline and
        // the remainder needs the writer thread.
        let payload = vec![b'x'; 256 * 1024];
        for cycle in 0..3 {
            let failures = std::sync::Arc::new(ServeFailures::default());
            let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
            let (read_end, write_end) = make_pipe().unwrap();
            failures.watch(transfer_token(&read_end));
            // The spawn fails after the prefix is in the pipe:
            // the reader sees end of file on a truncated reply,
            // and the failure recorded before the close is what
            // lets the paste path refuse it instead of accepting
            // the prefix. It is already recorded when end of
            // file is observed, with no polling.
            serve_with(
                into_raw(write_end),
                &payload,
                &failures,
                budget,
                Duration::from_secs(5),
                &mut |_job| false,
            );
            let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
            assert!(
                !got.is_empty() && got.len() < payload.len(),
                "cycle {cycle}: only the prefix arrived"
            );
            assert!(failures.failed(), "cycle {cycle}");
            failures.finish();
            // The failed spawn released its reservation, so the
            // budget admits a full set of writers again.
            wait_for_writer_budget(budget);
        }
        // An exhausted budget closes the excess request without
        // retaining its remainder, and records the same short
        // delivery before the close.
        let failures = std::sync::Arc::new(ServeFailures::default());
        let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
        let held: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
        let (read_end, write_end) = make_pipe().unwrap();
        failures.watch(transfer_token(&read_end));
        serve_with(
            into_raw(write_end),
            &payload,
            &failures,
            budget,
            Duration::from_secs(5),
            &mut |_job| panic!("an excess request must not spawn"),
        );
        let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
        assert!(!got.is_empty() && got.len() < payload.len());
        assert!(failures.failed());
        failures.finish();
        drop(held);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writer_thread_short_delivery_records_the_failure() {
        use std::time::{Duration, Instant};
        let failures = std::sync::Arc::new(ServeFailures::default());
        let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
        let payload = vec![b'x'; 256 * 1024];
        let (read_end, write_end) = make_pipe().unwrap();
        failures.watch(transfer_token(&read_end));
        serve_with(
            into_raw(write_end),
            &payload,
            &failures,
            budget,
            Duration::from_secs(5),
            &mut |job| {
                std::thread::Builder::new()
                    .name("risco-clipboard-writer-test".into())
                    .spawn(job)
                    .is_ok()
            },
        );
        // The reader vanishes with the remainder still queued,
        // so the writer's next write fails short of the whole
        // payload and records it.
        drop(read_end);
        let started = Instant::now();
        while !failures.failed() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "writer never recorded its short delivery"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        failures.finish();
        // Its reservation releases as the thread returns, which
        // can trail the record, so wait for the budget instead
        // of reserving against the still-live reservation.
        wait_for_writer_budget(budget);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writer_idle_timeout_records_before_end_of_file() {
        use std::time::Duration;
        // The ordering the paste relies on, over repeated
        // cycles: when the reader observes end of file on a
        // truncated reply, the failure is already recorded,
        // with no polling or settling after the read. The
        // reader stalls in dispatch while the writer's idle
        // bound expires, so the writer closes short of the
        // whole payload.
        let payload = vec![b'x'; 256 * 1024];
        for cycle in 0..4 {
            let failures = std::sync::Arc::new(ServeFailures::default());
            let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
            let (read_end, write_end) = make_pipe().unwrap();
            failures.watch(transfer_token(&read_end));
            serve_with(
                into_raw(write_end),
                &payload,
                &failures,
                budget,
                Duration::from_millis(20),
                &mut |job| {
                    std::thread::Builder::new()
                        .name("risco-clipboard-writer-test".into())
                        .spawn(job)
                        .is_ok()
                },
            );
            let mut stalled = false;
            let got = read_reply(
                &read_end,
                Duration::from_secs(2),
                Duration::from_secs(10),
                &mut || {
                    if !stalled {
                        stalled = true;
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    true
                },
            )
            .unwrap();
            assert!(
                !got.is_empty() && got.len() < payload.len(),
                "cycle {cycle}: only the prefix arrived"
            );
            assert!(
                failures.failed(),
                "cycle {cycle}: failure recorded before end of file"
            );
            failures.finish();
            wait_for_writer_budget(budget);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn foreign_short_delivery_does_not_reject_own_paste() {
        use std::time::Duration;
        // Repeated cycles of the two transfers sharing one
        // source: another client's short read during this
        // window's paste must not reject its complete reply,
        // and this window's own short read must refuse its
        // truncated prefix even while a foreign transfer
        // completes beside it.
        let payload = vec![b'x'; 256 * 1024];
        for cycle in 0..3 {
            let failures = std::sync::Arc::new(ServeFailures::default());
            let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
            // Own paste watches its pipe before either serve.
            let (own_read, own_write) = make_pipe().unwrap();
            failures.watch(transfer_token(&own_read));
            // The foreign transfer fails short the way a
            // cancelled read does: its reader vanishes with the
            // remainder still queued on the writer thread, which
            // records the failure against the foreign pipe while
            // the own paste is still being read.
            let (foreign_read, foreign_write) = make_pipe().unwrap();
            serve_with(
                into_raw(foreign_write),
                &payload,
                &failures,
                budget,
                Duration::from_secs(5),
                &mut |job| {
                    std::thread::Builder::new()
                        .name("risco-clipboard-writer-test".into())
                        .spawn(job)
                        .is_ok()
                },
            );
            drop(foreign_read);
            // The budget returning whole proves the writer ran
            // to its short delivery and recorded it.
            wait_for_writer_budget(budget);
            assert!(
                !failures.failed(),
                "cycle {cycle}: foreign failure must not reject own paste"
            );
            // Own transfer then completes whole and is accepted.
            serve(into_raw(own_write), b"own text", &failures);
            let own = read_reply(
                &own_read,
                Duration::from_secs(2),
                Duration::from_secs(10),
                &mut || true,
            )
            .unwrap();
            assert_eq!(own, b"own text", "cycle {cycle}");
            assert!(!failures.failed(), "cycle {cycle}");
            failures.finish();

            // The mirror cycle: own transfer fails short while
            // a foreign one completes, and the truncated prefix
            // is refused.
            let (own_read, own_write) = make_pipe().unwrap();
            failures.watch(transfer_token(&own_read));
            let (foreign_read, foreign_write) = make_pipe().unwrap();
            serve(into_raw(foreign_write), b"foreign text", &failures);
            serve_with(
                into_raw(own_write),
                &payload,
                &failures,
                budget,
                Duration::from_secs(5),
                &mut |_job| false,
            );
            let own = read_reply(
                &own_read,
                Duration::from_secs(2),
                Duration::from_secs(10),
                &mut || true,
            )
            .unwrap();
            assert!(own.len() < payload.len(), "cycle {cycle}");
            assert!(
                failures.failed(),
                "cycle {cycle}: own failure refuses the prefix"
            );
            let foreign = read_reply(
                &foreign_read,
                Duration::from_secs(2),
                Duration::from_secs(10),
                &mut || true,
            )
            .unwrap();
            assert_eq!(foreign, b"foreign text", "cycle {cycle}");
            failures.finish();
            wait_for_writer_budget(budget);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn silent_owner_times_out_instead_of_wedging() {
        use std::time::{Duration, Instant};
        let (read_end, write_end) = make_pipe().unwrap();
        let started = Instant::now();
        assert_eq!(
            read_reply(
                &read_end,
                Duration::from_millis(50),
                Duration::from_secs(10),
                &mut || true
            ),
            Err(Error::Clipboard)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(write_end);
        // A display failure during the wait also fails whole.
        let (read_end, write_end) = make_pipe().unwrap();
        assert_eq!(
            read_reply(
                &read_end,
                Duration::from_secs(10),
                Duration::from_secs(10),
                &mut || false
            ),
            Err(Error::Clipboard)
        );
        drop(write_end);
    }
}
