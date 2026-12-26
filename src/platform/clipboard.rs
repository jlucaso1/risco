//! Shared clipboard payload rules for both window backends.
//!
//! One cap, one error and one buffer contract live here so the
//! Wayland and Win32 transfers cannot drift apart: payloads over
//! [`MAX_PAYLOAD`] bytes of UTF-8 and invalid text fail with
//! [`Error::Clipboard`], and a failed or empty read leaves the
//! caller's buffer untouched. The Linux pipe transfer also lives
//! here, bounded in size, idle time and total time, so a silent
//! or flooding selection owner cannot wedge the window thread.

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
    check_payload(text.len())?;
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

#[cfg(target_os = "linux")]
mod pipe {
    use super::{DrawResult, Error, MAX_PAYLOAD};
    use std::{
        ffi::c_void,
        io,
        os::fd::{FromRawFd, OwnedFd},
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

    /// Serve `payload` to one selection request descriptor and
    /// close it. What fits the pipe writes inline without
    /// blocking; a remainder moves to a writer thread, because
    /// the reader may be this same window thread waiting for
    /// this dispatch to return before it drains. The thread is
    /// bounded by an idle timeout, so a reader that never reads
    /// costs one thread for seconds, not forever.
    pub(in crate::platform) fn serve(fd: i32, payload: &[u8]) {
        if !set_nonblocking(fd) {
            // A descriptor that cannot go nonblocking could
            // wedge dispatch on a full pipe. An empty reply
            // beats a hung window thread.
            // SAFETY: This descriptor is ours to close.
            unsafe { close(fd) };
            return;
        }
        let mut offset = 0usize;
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
                let rest = payload[offset..].to_vec();
                let spawned = std::thread::Builder::new()
                    .name("risco-clipboard-writer".into())
                    .spawn(move || write_remainder(fd, &rest))
                    .is_ok();
                if spawned {
                    return;
                }
            }
            break;
        }
        // SAFETY: This descriptor is ours to close on every path
        // that did not hand it to the writer thread. Closing is
        // also the end-of-payload signal for an empty selection.
        unsafe { close(fd) };
    }

    /// Drain one remainder on the writer thread, waiting for
    /// pipe room with an idle bound between progress.
    fn write_remainder(fd: i32, payload: &[u8]) {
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
pub(super) use pipe::into_raw;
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
        for text in ["", "plain", "héllo", "😀 astral 𝄞", "a\0b"] {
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
            assert_eq!(out, "a\0b", "lone surrogates leave the buffer alone");
        }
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
        for payload in [
            Vec::new(),
            b"small".to_vec(),
            // Past any pipe buffer, so the writer thread drains
            // the remainder while this thread reads.
            vec![b'x'; 256 * 1024],
            vec![b'y'; MAX_PAYLOAD],
        ] {
            let (read_end, write_end) = make_pipe().unwrap();
            serve(into_raw(write_end), &payload);
            let got = read_reply(&read_end, idle, total, &mut || true).unwrap();
            assert_eq!(got, payload);
        }
        let (read_end, write_end) = make_pipe().unwrap();
        serve(into_raw(write_end), &vec![b'z'; MAX_PAYLOAD + 1]);
        assert_eq!(
            read_reply(&read_end, idle, total, &mut || true),
            Err(Error::Clipboard)
        );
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
