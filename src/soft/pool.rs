//! Persistent worker pool for strip-parallel rasterization.
//!
//! Workers are spawned once when the pool is created and park on
//! a condition variable between jobs. A job is a strip runner
//! function plus an opaque context pointer owned by the caller.
//! The caller guarantees the context outlives the job: `run`
//! returns only after every worker finished its chunks, and the
//! calling thread grabs chunks itself while the spawned workers
//! grab theirs. Chunks are disjoint row ranges from
//! [`chunk_range`] handed out by an atomic counter, so workers
//! write disjoint pixels and depths by construction and dense
//! row bands cannot strand one worker with the whole horizon.
//!
//! No allocation happens per job after creation. The strip
//! computation is arithmetic on the job bounds, and the result
//! buffers (per-worker depth minima and guard flags) are reused
//! across jobs.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

/// Maximum worker count including the calling thread. Bounds the
/// reused result buffers and keeps strip setup trivial.
pub(crate) const MAX_THREADS: usize = 64;

/// One strip job. The runner receives the context pointer given
/// to [`WorkerPool::run`], its absolute row range and its worker
/// index (0 is the calling thread).
pub(crate) type StripRun = fn(*mut core::ffi::c_void, u32, u32, usize);

#[derive(Clone, Copy)]
struct Job {
    generation: u64,
    run: StripRun,
    ctx: *mut core::ffi::c_void,
    y0: u32,
    y1: u32,
    threads: usize,
    chunk: u32,
}

// SAFETY: A Job is only published to workers while the creating
// call is inside `run`, which blocks until every worker reports
// done. The context pointer therefore stays valid and unaliased
// by the caller for the whole job.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

struct PoolState {
    generation: u64,
    job: Option<Job>,
    workers_done: usize,
    shutdown: bool,
    last_done: Option<std::time::Instant>,
}

struct Shared {
    state: Mutex<PoolState>,
    work: Condvar,
    done: Condvar,
    next: AtomicUsize,
    // Lock-free mirror packing the published generation in the
    // high word and the finished-worker count for that
    // generation in the low word. Workers and the caller spin
    // briefly on it before parking on the condition variables,
    // so a job that follows the previous one within a frame
    // does not pay a futex sleep and wake round trip. Packing
    // generation and count in one word lets the publisher reset
    // the count and bump the generation with a single store, so
    // a tardy increment from the previous job can never land in
    // the next job's count: the compare-exchange below only
    // increments while the generation still matches. The mutex
    // state stays the authority for the job payload and for
    // the parked completion path.
    mirror: AtomicU64,
    // Per-worker spin budget for the next job, fixed at pool
    // creation. Zero when the pool saturates the cores this
    // process may run on, because spinning workers then only
    // contend on the mirror cache line and burn package power
    // while the caller runs serial work between jobs.
    spin_budget: usize,
}

/// Spin budget for the lock-free wait front-end, in atomic-load
/// iterations. Jobs inside one frame follow each other within
/// microseconds, so a short spin covers the usual gap; a caller
/// that presents and then waits for the next frame exhausts the
/// budget once and parks, which bounds the wasted work to this
/// many loads per worker per frame. A pool whose thread count
/// reaches the cores available to this process uses a zero
/// budget instead, fixed once at creation in
/// `WorkerPool::new`: there the spin only delays the publisher
/// and the completing workers on the shared mirror word.
const SPIN_BUDGET: usize = 2000;

/// Spin budget for the caller joining a job, in atomic-load
/// iterations. The caller reaches the join when its own chunk
/// grabs run out, which is usually while the slowest worker is
/// still finishing its last chunk, so a short spin here would
/// only trade places with the condvar wait below and pay its
/// wake latency on top. A longer caller spin covers most of
/// those tails outright. Workers keep the short budget above:
/// spinning workers burn cores the caller could be using for
/// serial phases between jobs, while the caller at the join
/// has no other work to switch to.
const JOIN_SPIN_BUDGET: usize = 200_000;

/// Idle time after the last completed job past which workers are
/// treated as parked on the condition variable. The worker spin
/// budget above covers only tens of microseconds, so one
/// millisecond of idle puts every worker past its spin with
/// margin, while jobs that follow each other inside one frame
/// (microseconds apart) stay on the spinning side. Dispatch
/// gates read this through [`WorkerPool::workers_parked`]: a
/// parked pool pays the full futex wake latency on the next job,
/// which measured above the parallel saving for small scenes.
const PARKED_AFTER: std::time::Duration = std::time::Duration::from_millis(1);

/// Generation half of the packed mirror word.
fn mirror_gen(mirror: u64) -> u64 {
    (mirror >> 32) as u32 as u64
}

fn spin_until_budget(mut ready: impl FnMut() -> bool, budget: usize) -> bool {
    for _ in 0..budget {
        if ready() {
            return true;
        }
        core::hint::spin_loop();
    }
    ready()
}

/// Row range of the chunk starting `offset` rows into
/// `[y0, y1)`, `chunk` rows at a time and clipped at `y1`.
/// Returns `None` once the offset reaches the end, which is
/// how grabbing workers learn the job is exhausted. Grabbing
/// in offset order partitions the range with no overlap and
/// no gap.
pub(crate) fn chunk_range(y0: u32, y1: u32, chunk: u32, offset: usize) -> Option<(u32, u32)> {
    let start = y0.checked_add(u32::try_from(offset).ok()?)?;
    if start >= y1 {
        return None;
    }
    Some((start, start.saturating_add(chunk).min(y1)))
}

/// A persistent pool of `threads - 1` worker threads plus the
/// calling thread, which always runs strip zero itself.
pub(crate) struct WorkerPool {
    shared: Arc<Shared>,
    threads: usize,
    workers: Vec<std::thread::JoinHandle<()>>,
    mins: core::cell::UnsafeCell<Vec<f32>>,
    oks: core::cell::UnsafeCell<Vec<bool>>,
}

impl WorkerPool {
    /// Spawn a pool with `threads` total participants, counting
    /// the calling thread. Values above [`MAX_THREADS`] clamp.
    pub(crate) fn new(threads: usize) -> Self {
        let threads = threads.clamp(2, MAX_THREADS);
        let spin_budget = match std::thread::available_parallelism() {
            Ok(cores) if threads >= cores.get() => 0,
            _ => SPIN_BUDGET,
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(PoolState {
                generation: 0,
                job: None,
                workers_done: 0,
                shutdown: false,
                last_done: None,
            }),
            work: Condvar::new(),
            done: Condvar::new(),
            next: AtomicUsize::new(0),
            mirror: AtomicU64::new(0),
            spin_budget,
        });
        let mut pool = Self {
            shared,
            threads,
            workers: Vec::with_capacity(threads - 1),
            mins: core::cell::UnsafeCell::new(vec![f32::INFINITY; threads]),
            oks: core::cell::UnsafeCell::new(vec![true; threads]),
        };
        for id in 1..threads {
            let shared = Arc::clone(&pool.shared);
            let spawned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                std::thread::spawn(move || worker_loop(shared, id))
            }));
            match spawned {
                Ok(handle) => pool.workers.push(handle),
                Err(error) => {
                    // A failed spawn panics. Stop and join the
                    // workers already running so none of them
                    // leak parked on a pool nobody owns, then
                    // propagate the original panic.
                    pool.shutdown_and_join();
                    std::panic::resume_unwind(error);
                }
            }
        }
        pool
    }

    fn shutdown_and_join(&mut self) {
        {
            let mut state = self.shared.state.lock().unwrap();
            state.shutdown = true;
            self.shared.work.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }

    /// Total participants including the caller.
    pub(crate) fn threads(&self) -> usize {
        self.threads
    }

    /// Whether workers count as parked on the condition
    /// variable: no job has completed yet, or the last completed
    /// job finished more than [`PARKED_AFTER`] ago. The next job
    /// then pays the futex wake latency on top of its work,
    /// which is the cost the cold dispatch gates price in.
    pub(crate) fn workers_parked(&self) -> bool {
        let state = self.shared.state.lock().unwrap();
        state
            .last_done
            .is_none_or(|done| done.elapsed() > PARKED_AFTER)
    }

    /// Per-strip depth minima written by the last job. Index by
    /// worker id; strip zero is the calling thread. Read only
    /// after `run` returns.
    pub(crate) fn mins(&self) -> &[f32] {
        // SAFETY: Interior mutability storage. Writes happen
        // only through `result_ptrs` during a job, and reads
        // happen after the job joins.
        unsafe { &*self.mins.get() }
    }

    /// Per-strip guard flags written by the last job.
    pub(crate) fn oks(&self) -> &[bool] {
        // SAFETY: Same storage contract as `mins`.
        unsafe { &*self.oks.get() }
    }

    /// Writable pointers to the per-strip result buffers.
    ///
    /// # Safety
    ///
    /// The caller must be the only publisher of jobs on this
    /// pool, must not read the buffers while a job runs, and
    /// each worker may write only its own index. The dispatch
    /// in `soft::target` upholds all three: one caller owns the
    /// pool, strips write disjoint indices, and reads happen
    /// after `run` returns.
    pub(crate) fn result_ptrs(&self) -> (*mut f32, *mut bool) {
        // SAFETY: The buffers live in `UnsafeCell`, so obtaining
        // writable pointers from a shared pool reference is the
        // sanctioned interior-mutability path. The caller-side
        // contract above is what keeps the writes race-free.
        unsafe {
            (
                (*self.mins.get()).as_mut_ptr(),
                (*self.oks.get()).as_mut_ptr(),
            )
        }
    }

    /// Run `run` over the row range `[y0, y1)` split across the
    /// pool. `ctx` must stay valid and unmutated by the caller
    /// until this returns; workers only read it through the
    /// runner function, which owns the sync contract for the
    /// strips it writes.
    pub(crate) fn run(
        &self,
        ctx: *mut core::ffi::c_void,
        run: StripRun,
        y0: u32,
        y1: u32,
        chunks_per_thread: u32,
        min_chunk: u32,
    ) {
        // Aim for roughly `chunks_per_thread` chunks per
        // participant so a dense band settles on whoever frees
        // up first, without turning small jobs into a stream of
        // tiny grabs. BatchZ span jobs pass fewer, larger
        // chunks: their per-chunk entry scans dominate at fine
        // granularity while their work is uniform enough that
        // coarse chunks still balance.
        let chunk = ((y1 - y0) / (self.threads as u32 * chunks_per_thread)).clamp(min_chunk, 64);
        // SAFETY: The previous job joined before this call, and
        // workers write only their own slot during a job, so
        // resetting every slot here cannot race. Slots start
        // neutral so workers accumulate minima over their
        // chunks with plain min and AND.
        unsafe {
            for slot in (*self.mins.get()).iter_mut() {
                *slot = f32::INFINITY;
            }
            for slot in (*self.oks.get()).iter_mut() {
                *slot = true;
            }
        }
        let generation = {
            let mut state = self.shared.state.lock().unwrap();
            // Generations live in the mirror's high word, so
            // they cycle through its low 32 bits and never take
            // the value zero (zero means no job published yet
            // to a spinning worker). A worker cannot lag a full
            // cycle behind: every publish waits for the previous
            // job's workers to report done first.
            let next = (state.generation as u32).wrapping_add(1);
            state.generation = u64::from(if next == 0 { 1 } else { next });
            state.job = Some(Job {
                generation: state.generation,
                run,
                ctx,
                y0,
                y1,
                threads: self.threads,
                chunk,
            });
            state.workers_done = 0;
            self.shared.next.store(0, Ordering::SeqCst);
            let generation = state.generation;
            // Publish the generation and reset the finished
            // count in one store. Workers still completing the
            // previous job see the new generation and skip
            // their increment instead of corrupting this count.
            self.shared
                .mirror
                .store((generation as u32 as u64) << 32, Ordering::Release);
            self.shared.work.notify_all();
            generation
        };
        // This thread grabs chunks while workers grab theirs.
        loop {
            let offset = self.shared.next.fetch_add(chunk as usize, Ordering::AcqRel);
            let Some((top, bottom)) = chunk_range(y0, y1, chunk, offset) else {
                break;
            };
            run(ctx, top, bottom, 0);
        }
        // Spin briefly on the mirror count before parking.
        // Workers increment the mutex count before the mirror,
        // so a completed mirror also proves the mutex count is
        // complete and the lock below does not sleep on the
        // condvar. The condvar wait stays for a caller whose
        // spin budget ran out while a worker held a long tail
        // chunk; it rechecks the mutex state, so a missed
        // mirror update only costs the spin, never correctness.
        let generation_word = (generation as u32 as u64) << 32;
        let _ = spin_until_budget(
            || {
                let mirror = self.shared.mirror.load(Ordering::Acquire);
                mirror >= generation_word + (self.threads - 1) as u64
                    && (mirror & 0xffff_ffff_0000_0000) == generation_word
            },
            JOIN_SPIN_BUDGET,
        );
        let mut state = self.shared.state.lock().unwrap();
        while state.generation == generation && state.workers_done < self.threads - 1 {
            state = self.shared.done.wait(state).unwrap();
        }
        debug_assert_eq!(state.job.map(|job| job.generation), Some(generation));
        state.job = None;
        state.last_done = Some(std::time::Instant::now());
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.shutdown_and_join();
    }
}

fn worker_loop(shared: Arc<Shared>, id: usize) {
    let mut seen = 0u64;
    loop {
        // Spin briefly on the mirrored generation before parking
        // on the condition variable. A spinning worker still
        // takes the mutex to copy the job, which keeps the job
        // payload under its existing publication contract; the
        // spin only skips the futex sleep and wake.
        let _ = spin_until_budget(
            || mirror_gen(shared.mirror.load(Ordering::Acquire)) != seen,
            shared.spin_budget,
        );
        let job = {
            let mut state = shared.state.lock().unwrap();
            loop {
                if state.shutdown {
                    return;
                }
                if state.generation != seen {
                    break state.job.expect("generation bump publishes a job");
                }
                state = shared.work.wait(state).unwrap();
            }
        };
        seen = job.generation;
        loop {
            let offset = shared.next.fetch_add(job.chunk as usize, Ordering::AcqRel);
            let Some((top, bottom)) = chunk_range(job.y0, job.y1, job.chunk, offset) else {
                break;
            };
            (job.run)(job.ctx, top, bottom, id);
        }
        // Count completion under the mutex first, then mirror
        // it. The mirrored count therefore only reaches the
        // worker total after every worker incremented the mutex
        // count, so a caller leaving its spin on the mirror
        // finds the mutex count already complete instead of
        // sleeping on the condvar for the queued increments.
        // The generation check keeps a tardy completion from
        // counting toward a job the caller already replaced
        // through the parked path.
        {
            let mut state = shared.state.lock().unwrap();
            if state.generation == job.generation {
                state.workers_done += 1;
                if state.workers_done == job.threads - 1 {
                    shared.done.notify_one();
                }
            }
        }
        loop {
            let mirror = shared.mirror.load(Ordering::Acquire);
            if mirror_gen(mirror) != job.generation {
                break;
            }
            let bumped = (mirror & 0xffff_ffff_0000_0000) | (mirror as u32 as u64).wrapping_add(1);
            if shared
                .mirror
                .compare_exchange_weak(mirror, bumped, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PARKED_AFTER, WorkerPool, chunk_range};

    #[test]
    fn chunks_partition_the_range() {
        for len in [0u32, 1, 7, 64, 520, 101] {
            for chunk in [1u32, 3, 16, 64] {
                let mut covered = vec![false; len as usize];
                let mut offset = 0usize;
                while let Some((top, bottom)) = chunk_range(10, 10 + len, chunk, offset) {
                    assert_eq!(top, 10 + offset as u32, "len={len} chunk={chunk}");
                    assert!(bottom > top && bottom <= 10 + len);
                    for y in top..bottom {
                        assert!(
                            !covered[(y - 10) as usize],
                            "overlap len={len} chunk={chunk}"
                        );
                        covered[(y - 10) as usize] = true;
                    }
                    offset += chunk as usize;
                }
                assert!(covered.iter().all(|&c| c), "gap len={len} chunk={chunk}");
            }
        }
    }

    #[test]
    fn workers_parked_tracks_job_completion_and_idle() {
        fn noop(_ctx: *mut core::ffi::c_void, _top: u32, _bottom: u32, _id: usize) {}
        let pool = WorkerPool::new(2);
        assert!(pool.workers_parked(), "fresh pool starts parked");
        // Right after a completed job the workers still spin.
        // Retry so a preemption past the idle threshold cannot
        // flake the hot check.
        let mut hot = false;
        for _ in 0..10 {
            pool.run(core::ptr::null_mut(), noop, 0, 64, 8, 8);
            if !pool.workers_parked() {
                hot = true;
                break;
            }
        }
        assert!(hot, "pool must read hot right after a job");
        std::thread::sleep(PARKED_AFTER + std::time::Duration::from_millis(2));
        assert!(pool.workers_parked(), "idle pool must read parked");
    }

    // Empty-job dispatch cost: publish, wake, grab exhausted
    // chunks and join, with no strip work. This is the floor
    // every real job pays on top of its raster work, and the
    // number the spin front-end exists to cut. Ignored because
    // it measures wall time on the current machine.
    #[test]
    #[ignore]
    fn pool_sync_bench() {
        fn noop(_ctx: *mut core::ffi::c_void, _top: u32, _bottom: u32, _id: usize) {}
        for threads in [2usize, 4, 8, 12, 16, 24] {
            let pool = WorkerPool::new(threads);
            let jobs = 20_000usize;
            // Warmup published once per worker.
            pool.run(core::ptr::null_mut(), noop, 0, 720, 8, 8);
            let start = std::time::Instant::now();
            for _ in 0..jobs {
                pool.run(core::ptr::null_mut(), noop, 0, 720, 8, 8);
            }
            let elapsed = start.elapsed();
            println!(
                "pool_sync threads={threads} jobs={jobs} ns_per_job={:.0}",
                elapsed.as_nanos() as f64 / jobs as f64
            );
        }
    }
}
