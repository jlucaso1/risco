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
#[cfg(any(target_os = "linux", target_os = "windows", test))]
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
#[cfg(any(target_os = "linux", test))]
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

/// Incomplete deliveries of this window's own selection, keyed
/// to the source generation that served them. A serve that
/// cannot deliver the whole payload still closes its
/// descriptor, so the reader sees end of file after a prefix
/// and would accept a truncated paste; recording the failure
/// here lets the same window's paste path refuse that prefix
/// instead. Generations start at 1 and advance on every new
/// source and every loss of the old one, so a writer thread
/// still draining a replaced selection cannot poison a paste
/// of its successor, and the count lets a paste tell a failure
/// during its own transfer from one an earlier reader caused.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
pub(super) struct ServeFailures {
    state: std::sync::Mutex<ServeFailureState>,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct ServeFailureState {
    current: u64,
    failed_generation: u64,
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

    /// Make `generation` the one whose failures count. The
    /// previous record stays readable, so a paste that started
    /// under the old generation can still see its failure.
    pub(super) fn advance(&self, generation: u64) {
        self.lock().current = generation;
    }

    /// Record one incomplete delivery by `generation`. A stale
    /// generation's writer finishing late records nothing.
    pub(super) fn mark(&self, generation: u64) {
        let mut state = self.lock();
        if generation == 0 || generation != state.current {
            return;
        }
        if state.failed_generation == generation {
            state.failures += 1;
        } else {
            state.failed_generation = generation;
            state.failures = 1;
        }
    }

    /// Incomplete deliveries recorded for `generation` so far.
    pub(super) fn count(&self, generation: u64) -> u64 {
        let state = self.lock();
        if generation != 0 && state.failed_generation == generation {
            state.failures
        } else {
            0
        }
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

    unsafe extern "C" {
        fn pipe2(fds: *mut i32, flags: i32) -> i32;
        fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
        fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
        fn close(fd: i32) -> i32;
        fn poll(fds: *mut PollFd, count: usize, timeout_ms: i32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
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
    /// records the failure against `generation`, so this
    /// window's own paste refuses the truncated prefix the
    /// close would otherwise present as a complete reply.
    pub(in crate::platform) fn serve(
        fd: i32,
        payload: &[u8],
        failures: &Arc<ServeFailures>,
        generation: u64,
    ) {
        serve_with(
            fd,
            payload,
            failures,
            generation,
            &WRITER_BUDGET,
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
        generation: u64,
        budget: &'static WriterBudget,
        spawn: Spawner<'_>,
    ) {
        if !set_nonblocking(fd) {
            // A descriptor that cannot go nonblocking could
            // wedge dispatch on a full pipe. An empty reply
            // beats a hung window thread, and a non-empty
            // payload records why the reply is short.
            if !payload.is_empty() {
                failures.mark(generation);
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
                        if !write_remainder(fd, &rest) {
                            failures.mark(generation);
                        }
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
                failures.mark(generation);
                recorded = true;
            }
            break;
        }
        if offset < payload.len() && !recorded {
            // A plain write error after a prefix is the same
            // truncated reply as the spawn and budget paths
            // above, and records the same way.
            failures.mark(generation);
        }
        // SAFETY: This descriptor is ours to close on every path
        // that did not hand it to the writer thread. Closing is
        // also the end-of-payload signal for an empty selection.
        unsafe { close(fd) };
    }

    /// Drain one remainder on the writer thread, waiting for
    /// pipe room with an idle bound between progress, and
    /// report whether the whole remainder reached the reader.
    fn write_remainder(fd: i32, payload: &[u8]) -> bool {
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
            if last_progress.elapsed() >= Duration::from_secs(5) {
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
        // SAFETY: The writer thread owns this descriptor.
        unsafe { close(fd) };
        offset == payload.len()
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
pub(super) use pipe::{make_pipe, read_reply, serve};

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
    fn serve_failures_count_only_the_current_generation() {
        let failures = ServeFailures::default();
        failures.mark(1);
        assert_eq!(failures.count(1), 0, "no generation is current yet");
        failures.advance(1);
        failures.mark(1);
        failures.mark(1);
        assert_eq!(failures.count(1), 2, "repeated failures keep counting");
        failures.advance(2);
        assert_eq!(failures.count(2), 0);
        assert_eq!(failures.count(1), 2, "the old record stays readable");
        // A writer from the replaced generation finishing late
        // records nothing against its successor.
        failures.mark(1);
        assert_eq!(failures.count(1), 2);
        assert_eq!(failures.count(2), 0);
        failures.mark(2);
        assert_eq!(failures.count(2), 1);
        assert_eq!(failures.count(0), 0);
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
        failures.advance(1);
        for payload in [
            Vec::new(),
            b"small".to_vec(),
            // Past any pipe buffer, so the writer thread drains
            // the remainder while this thread reads.
            vec![b'x'; 256 * 1024],
            vec![b'y'; MAX_PAYLOAD],
        ] {
            let (read_end, write_end) = make_pipe().unwrap();
            serve(into_raw(write_end), &payload, &failures, 1);
            let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
            assert_eq!(got, payload);
        }
        assert_eq!(failures.count(1), 0, "complete deliveries record nothing");
        let (read_end, write_end) = make_pipe().unwrap();
        serve(
            into_raw(write_end),
            &vec![b'z'; MAX_PAYLOAD + 1],
            &failures,
            1,
        );
        assert_eq!(
            read_reply(&read_end, idle, total, &mut || true),
            Err(Error::Clipboard)
        );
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
            failures.advance(1);
            let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
            let (read_end, write_end) = make_pipe().unwrap();
            // The spawn fails after the prefix is in the pipe:
            // the reader sees end of file on a truncated reply,
            // and the recorded failure is what lets the paste
            // path refuse it instead of accepting the prefix.
            serve_with(
                into_raw(write_end),
                &payload,
                &failures,
                1,
                budget,
                &mut |_job| false,
            );
            let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
            assert!(
                !got.is_empty() && got.len() < payload.len(),
                "cycle {cycle}: only the prefix arrived"
            );
            assert_eq!(failures.count(1), 1, "cycle {cycle}");
            // The failed spawn released its reservation, so the
            // budget admits a full set of writers again.
            let held: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
            drop(held);
        }
        // An exhausted budget closes the excess request without
        // retaining its remainder, and records the same short
        // delivery.
        let failures = std::sync::Arc::new(ServeFailures::default());
        failures.advance(1);
        let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
        let held: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
        let (read_end, write_end) = make_pipe().unwrap();
        serve_with(
            into_raw(write_end),
            &payload,
            &failures,
            1,
            budget,
            &mut |_job| panic!("an excess request must not spawn"),
        );
        let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
        assert!(!got.is_empty() && got.len() < payload.len());
        assert_eq!(failures.count(1), 1);
        drop(held);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn writer_thread_short_delivery_records_the_failure() {
        use std::time::{Duration, Instant};
        let failures = std::sync::Arc::new(ServeFailures::default());
        failures.advance(1);
        let budget: &'static WriterBudget = Box::leak(Box::new(WriterBudget::new()));
        let payload = vec![b'x'; 256 * 1024];
        let (read_end, write_end) = make_pipe().unwrap();
        serve_with(
            into_raw(write_end),
            &payload,
            &failures,
            1,
            budget,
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
        while failures.count(1) == 0 {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "writer never recorded its short delivery"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Its reservation released with the thread.
        let held: Vec<_> = (0..4).map(|_| budget.reserve(1).unwrap()).collect();
        drop(held);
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
