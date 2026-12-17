//! Benchmark-only helpers shared by the instances and Sunward replay
//! binaries. Pure functions over already-collected samples, computed
//! once after a run. Nothing here runs on interactive paths.

/// Fold one byte slice into an FNV-1a hash with the standard offset
/// basis and prime. Callers seed with `0xcbf2_9ce4_8422_2325`.
pub fn fnv1a_update(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub n: usize,
    pub p50: u64,
    pub p95: u64,
    pub p99: u64,
    pub worst: u64,
}

/// Reserved-capacity nanosecond samples. Sorting happens in place, once,
/// when statistics are read after the run.
pub struct Samples(Vec<u64>);

impl Samples {
    pub fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    pub fn push(&mut self, ns: u128) {
        self.0.push(u64::try_from(ns).unwrap_or(u64::MAX));
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn stats(&mut self) -> Stats {
        self.0.sort_unstable();
        let rank = |percent: usize| -> u64 {
            if self.len() == 0 {
                0
            } else {
                let r = (percent * self.len()).div_ceil(100).clamp(1, self.len());
                self.0[r - 1]
            }
        };
        Stats {
            n: self.len(),
            p50: rank(50),
            p95: rank(95),
            p99: rank(99),
            worst: self.0.last().copied().unwrap_or(0),
        }
    }
}

/// Append ` <prefix>_p50_ns=.. <prefix>_p95_ns=.. <prefix>_p99_ns=..
/// <prefix>_worst_ns=..` to a row under construction.
pub fn push_stats(row: &mut String, prefix: &str, stats: Stats) {
    row.push_str(&format!(
        " {prefix}_p50_ns={} {prefix}_p95_ns={} {prefix}_p99_ns={} {prefix}_worst_ns={}",
        stats.p50, stats.p95, stats.p99, stats.worst
    ));
}

/// Strict completeness gate. Both expected counts must match the
/// presented counts, `aborted` must be false (resize, early close or
/// software rendering, folded by the caller) and the expected outcome
/// must be met. Callers pass fixed expected values from their workload
/// definition, never the observed counts, so a shorter or longer run
/// cannot pass itself.
pub fn is_complete(
    expected_warmup: usize,
    warmup_presented: usize,
    expected_frames: usize,
    presented: usize,
    aborted: bool,
    expected_outcome_met: bool,
) -> bool {
    !aborted
        && expected_outcome_met
        && warmup_presented == expected_warmup
        && presented == expected_frames
        && expected_frames > 0
}

pub fn is_software_renderer(sanitized_name: &str) -> bool {
    let name = sanitized_name.to_ascii_lowercase();
    ["llvmpipe", "softpipe", "swrast", "software"]
        .iter()
        .any(|needle| name.contains(needle))
}

/// Keep a renderer name on one whitespace-separated record.
pub fn sanitize_renderer(name: &str) -> String {
    let cleaned: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_') {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "unknown".to_owned()
    } else {
        cleaned
    }
}

/// Resident and peak resident KiB from `/proc/self/status` text.
pub fn memory_kib(text: &str) -> Option<(u64, u64)> {
    let field = |key: &str| {
        let mut tokens = text
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace();
        let value = tokens.next()?.parse::<u64>().ok()?;
        (tokens.next() == Some("kB")).then_some(value)
    };
    Some((field("VmRSS:")?, field("VmHWM:")?))
}

pub fn self_memory_kib() -> Option<(u64, u64)> {
    memory_kib(&std::fs::read_to_string("/proc/self/status").ok()?)
}

/// Row identity. The external runner sets `RISCO_COMMIT` from git. An
/// unset or malformed value stays `unknown`, so a row can never claim
/// a commit it did not run against.
pub fn commit_id() -> String {
    let valid = |value: &str| {
        !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
    };
    match std::env::var("RISCO_COMMIT") {
        Ok(value) if valid(&value) => value,
        _ => "unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_of(samples: &[u64]) -> Stats {
        let mut s = Samples(Vec::from(samples));
        s.stats()
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        assert_eq!(stats_of(&[]).n, 0);
        assert_eq!(stats_of(&[40]).p99, 40);
        let hundred: Vec<u64> = (1..=100).collect();
        let s = stats_of(&hundred);
        assert_eq!((s.n, s.p50, s.p95, s.p99, s.worst), (100, 50, 95, 99, 100));
        let shuffled = stats_of(&[40, 10, 30, 20]);
        assert_eq!((shuffled.p50, shuffled.p95, shuffled.worst), (20, 40, 40));
        let mut row = String::from("x");
        push_stats(&mut row, "frame", shuffled);
        assert_eq!(
            row,
            "x frame_p50_ns=20 frame_p95_ns=40 frame_p99_ns=40 frame_worst_ns=40"
        );
    }

    #[test]
    fn gate_fails_closed_on_every_abort() {
        assert!(is_complete(20, 20, 120, 120, false, true));
        for args in [
            (20, 19, 120, 120, false, true),
            (20, 20, 120, 119, false, true),
            (20, 20, 121, 120, false, true),
            (20, 20, 120, 120, true, true),
            (20, 20, 120, 120, false, false),
            (0, 0, 0, 0, false, true),
        ] {
            let (w, wp, f, p, aborted, outcome) = args;
            assert!(!is_complete(w, wp, f, p, aborted, outcome), "{args:?}");
        }
    }

    #[test]
    fn names_memory_and_software_detection() {
        assert!(is_software_renderer("llvmpipe__LLVM_17_"));
        assert!(is_software_renderer("Gallium_on_swrast"));
        assert!(!is_software_renderer("Mesa_Intel_Arc"));
        assert_eq!(
            sanitize_renderer("llvmpipe (LLVM 17)"),
            "llvmpipe__LLVM_17_"
        );
        assert_eq!(sanitize_renderer(""), "unknown");
        let text = "VmRSS:\t  12345 kB\nVmHWM:\t  23456 kB\n";
        assert_eq!(memory_kib(text), Some((12345, 23456)));
        assert_eq!(memory_kib("VmRSS:\t1 kB\n"), None);
    }
}
