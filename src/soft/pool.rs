//! Strip-parallel rasterization pools.
//!
//! Two backends split one strip job the same way. The `std`
//! backend is a persistent worker pool: workers spawn once at
//! creation and park on a condition variable between jobs. The
//! `soft-executor` backend runs the same job through a
//! caller-supplied [`SoftExecutor`], so an embedder with its own
//! job system never links the `std` thread pool. A job is a
//! runner function plus a caller-owned context pointer. `run`
//! returns only after every participant finished, so the
//! context outlives the job. Participants grab disjoint row
//! chunks from an atomic counter. Dense row bands cannot strand
//! one participant with the whole horizon, and no job allocates
//! after creation because chunks are arithmetic on the job
//! bounds and the result buffers are reused. Chunk grabbing
//! order may vary with scheduling, but chunks partition the
//! range and each strip writes disjoint rows in batch order,
//! so the output bytes do not depend on who grabbed what.

#[cfg(feature = "soft-executor")]
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(feature = "std")]
use std::sync::{Condvar, Mutex};

/// Maximum worker count including the calling thread. Bounds the
/// reused result buffers and keeps strip setup trivial.
pub(crate) const MAX_THREADS: usize = 64;

/// One strip job. The runner receives the context pointer given
/// to `StripPool::run`, its absolute row range and its worker
/// index (0 is the calling thread).
pub(crate) type StripRun = fn(*mut core::ffi::c_void, u32, u32, usize);

#[cfg(feature = "std")]
#[derive(Clone, Copy)]
struct Job {
    run: StripRun,
    ctx: *mut core::ffi::c_void,
    y0: u32,
    y1: u32,
    chunk: u32,
}

// SAFETY: A Job is only published to workers while the creating
// call is inside `run`, which blocks until every worker reports
// done. The context pointer therefore stays valid and unaliased
// by the caller for the whole job.
#[cfg(feature = "std")]
unsafe impl Send for Job {}
#[cfg(feature = "std")]
unsafe impl Sync for Job {}

#[cfg(feature = "std")]
struct PoolState {
    phase: Phase,
    last_done: Option<std::time::Instant>,
}

/// Pool lifecycle for one generation. A job exists only while
/// its generation runs, and shutdown replaces both, so no state
/// pairs a live job with a stale generation or a shutdown flag
/// with work still published.
#[cfg(feature = "std")]
#[derive(Clone, Copy)]
enum Phase {
    Idle { generation: u64 },
    Running { generation: u64, job: Job },
    Shutdown,
}

#[cfg(feature = "std")]
struct Shared {
    state: Mutex<PoolState>,
    work: Condvar,
    done: Condvar,
    next: AtomicUsize,
    // Published generation, spun on by workers before they take
    // the mutex to copy the job. The mutex state stays the
    // authority for the job payload and the parked paths.
    generation: AtomicU64,
    // Finished-worker count for the current generation, spun on
    // by the caller at the join. Reset at publish only, and the
    // previous join proved every increment of the old count.
    done_count: AtomicUsize,
    // Spawned worker count. Pool-invariant, so it lives here
    // instead of in every job.
    workers: usize,
    // Spin budget per worker fixed at creation. Zero when the
    // pool saturates the available cores, since spinning then
    // only contends on the generation word while the caller
    // runs serial phases between jobs.
    spin_budget: usize,
}

/// Worker spin budget in atomic-load iterations. Jobs inside
/// one frame follow within microseconds, so a short spin
/// covers the gap. A caller that presents and waits for the
/// next frame exhausts it once, bounding waste to this many
/// loads per worker per frame. Pools at core saturation use
/// zero instead, fixed in `WorkerPool::new`.
#[cfg(feature = "std")]
const SPIN_BUDGET: usize = 2000;

/// Caller spin budget at the join, in atomic-load iterations.
/// The caller arrives while the slowest worker finishes its
/// last chunk. A short spin would only add wake latency on
/// top of the condvar wait, so this covers most tails
/// outright. The caller has no other work at the join,
/// unlike workers between jobs.
#[cfg(feature = "std")]
const JOIN_SPIN_BUDGET: usize = 200_000;

/// Idle time after the last completed job past which workers
/// count as parked. The worker spin covers tens of
/// microseconds, so one millisecond puts every worker past
/// it while intra-frame gaps stay on the spinning side.
/// Dispatch gates price the futex wake latency of a parked
/// pool through [`WorkerPool::workers_parked`].
#[cfg(feature = "std")]
const PARKED_AFTER: std::time::Duration = std::time::Duration::from_millis(1);

#[cfg(feature = "std")]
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
/// `[y0, y1)`. Returns `None` past the end. Grabbing in
/// offset order partitions the range with no overlap or gap.
pub(crate) fn chunk_range(y0: u32, y1: u32, chunk: u32, offset: usize) -> Option<(u32, u32)> {
    let start = y0.checked_add(u32::try_from(offset).ok()?)?;
    if start >= y1 {
        return None;
    }
    Some((start, start.saturating_add(chunk).min(y1)))
}

/// Chunk height for one job. Aim for roughly
/// `chunks_per_thread` grabs per participant so dense bands
/// settle on whoever frees up first. BatchZ passes coarser
/// chunks because its per-chunk scans dominate at fine
/// granularity. Both backends size chunks through here, so a
/// job splits identically whichever pool runs it.
fn chunk_size(y0: u32, y1: u32, threads: usize, chunks_per_thread: u32, min_chunk: u32) -> u32 {
    ((y1 - y0) / (threads as u32 * chunks_per_thread)).clamp(min_chunk, 64)
}

/// Per-strip result buffers shared by both backends: depth
/// minima and guard flags, one slot per participant, written
/// by the strip runners through raw pointers during a job and
/// read by the calling thread after the join. Slots reset to
/// neutral values before each job, so idle participants cannot
/// move the merge and a participant finishing several chunks
/// accumulates with min and AND.
struct StripResults {
    mins: core::cell::UnsafeCell<Vec<f32>>,
    oks: core::cell::UnsafeCell<Vec<bool>>,
}

impl StripResults {
    fn new(threads: usize) -> Self {
        Self {
            mins: core::cell::UnsafeCell::new(alloc::vec![f32::INFINITY; threads]),
            oks: core::cell::UnsafeCell::new(alloc::vec![true; threads]),
        }
    }

    /// Reset every slot to its neutral value. The previous job
    /// joined and participants write only their own slot, so
    /// resetting cannot race.
    fn reset(&self) {
        // SAFETY: The contract above keeps this write disjoint
        // from every participant write.
        unsafe {
            (*self.mins.get()).fill(f32::INFINITY);
            (*self.oks.get()).fill(true);
        }
    }

    fn mins(&self) -> &[f32] {
        // SAFETY: Writes happen only through `ptrs` during a
        // job and reads after the join.
        unsafe { &*self.mins.get() }
    }

    fn oks(&self) -> &[bool] {
        // SAFETY: Same storage contract as `mins`.
        unsafe { &*self.oks.get() }
    }

    /// Writable pointers to the result buffers.
    ///
    /// # Safety
    ///
    /// The caller must be the only publisher of jobs on the
    /// owning pool, must not read the buffers while a job runs,
    /// and each participant may write only its own index.
    /// Dispatch in `soft::target` upholds all three.
    fn ptrs(&self) -> (*mut f32, *mut bool) {
        // SAFETY: The contract above keeps the writes race-free
        // through this interior-mutability path.
        unsafe {
            (
                (*self.mins.get()).as_mut_ptr(),
                (*self.oks.get()).as_mut_ptr(),
            )
        }
    }
}

/// A persistent pool of `threads - 1` worker threads plus the
/// calling thread, which always runs strip zero itself.
#[cfg(feature = "std")]
pub(crate) struct WorkerPool {
    shared: Arc<Shared>,
    threads: usize,
    workers: Vec<std::thread::JoinHandle<()>>,
    results: StripResults,
}

#[cfg(feature = "std")]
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
                phase: Phase::Idle { generation: 0 },
                last_done: None,
            }),
            work: Condvar::new(),
            done: Condvar::new(),
            next: AtomicUsize::new(0),
            generation: AtomicU64::new(0),
            done_count: AtomicUsize::new(0),
            workers: threads - 1,
            spin_budget,
        });
        let mut pool = Self {
            shared,
            threads,
            workers: Vec::with_capacity(threads - 1),
            results: StripResults::new(threads),
        };
        for id in 1..threads {
            let shared = Arc::clone(&pool.shared);
            let spawned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                std::thread::spawn(move || worker_loop(shared, id))
            }));
            match spawned {
                Ok(handle) => pool.workers.push(handle),
                Err(error) => {
                    // Join workers already spawned so none leak
                    // parked on an unowned pool, then propagate.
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
            state.phase = Phase::Shutdown;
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

    /// Whether workers count as parked: no job completed yet,
    /// or the last one finished more than [`PARKED_AFTER`] ago.
    /// Cold dispatch gates price the futex wake behind this.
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
        self.results.mins()
    }

    /// Per-strip guard flags written by the last job.
    pub(crate) fn oks(&self) -> &[bool] {
        self.results.oks()
    }

    /// Writable pointers to the per-strip result buffers.
    ///
    /// # Safety
    ///
    /// The caller must be the only publisher of jobs on this
    /// pool, must not read the buffers while a job runs, and
    /// each worker may write only its own index. Dispatch in
    /// `soft::target` upholds all three.
    pub(crate) fn result_ptrs(&self) -> (*mut f32, *mut bool) {
        self.results.ptrs()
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
        let chunk = chunk_size(y0, y1, self.threads, chunks_per_thread, min_chunk);
        self.results.reset();
        let generation = {
            let mut state = self.shared.state.lock().unwrap();
            let Phase::Idle {
                generation: current,
            } = state.phase
            else {
                unreachable!("publish requires an idle pool: the previous join closed its job")
            };
            // Zero means no job published yet to a spinning
            // worker, so the sequence skips it. No worker can
            // lag a cycle: publish waits for the previous join.
            let next = current.wrapping_add(1);
            let generation = if next == 0 { 1 } else { next };
            state.phase = Phase::Running {
                generation,
                job: Job {
                    run,
                    ctx,
                    y0,
                    y1,
                    chunk,
                },
            };
            self.shared.next.store(0, Ordering::SeqCst);
            self.shared.done_count.store(0, Ordering::Release);
            self.shared.generation.store(generation, Ordering::Release);
            self.shared.work.notify_all();
            generation
        };
        loop {
            let offset = self.shared.next.fetch_add(chunk as usize, Ordering::AcqRel);
            let Some((top, bottom)) = chunk_range(y0, y1, chunk, offset) else {
                break;
            };
            run(ctx, top, bottom, 0);
        }
        // Spin on the done count before parking. The condvar
        // wait rechecks the same count under the lock, so a
        // missed wakeup only costs the spin, never correctness.
        let _ = spin_until_budget(
            || self.shared.done_count.load(Ordering::Acquire) >= self.threads - 1,
            JOIN_SPIN_BUDGET,
        );
        let mut state = self.shared.state.lock().unwrap();
        while matches!(state.phase, Phase::Running { generation: running, .. } if running == generation)
            && self.shared.done_count.load(Ordering::Acquire) < self.threads - 1
        {
            state = self.shared.done.wait(state).unwrap();
        }
        if matches!(state.phase, Phase::Running { generation: running, .. } if running == generation)
        {
            state.phase = Phase::Idle { generation };
        }
        state.last_done = Some(std::time::Instant::now());
    }
}

#[cfg(feature = "std")]
impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.shutdown_and_join();
    }
}

#[cfg(feature = "std")]
fn worker_loop(shared: Arc<Shared>, id: usize) {
    let mut seen = 0u64;
    loop {
        // Spin on the published generation before parking. The
        // job payload still copies under the mutex, so the
        // spin only skips the futex sleep and wake.
        let _ = spin_until_budget(
            || shared.generation.load(Ordering::Acquire) != seen,
            shared.spin_budget,
        );
        let (job, generation) = {
            let mut state = shared.state.lock().unwrap();
            loop {
                match state.phase {
                    Phase::Shutdown => return,
                    Phase::Running {
                        generation: running,
                        job,
                    } if running != seen => break (job, running),
                    _ => state = shared.work.wait(state).unwrap(),
                }
            }
        };
        seen = generation;
        loop {
            let offset = shared.next.fetch_add(job.chunk as usize, Ordering::AcqRel);
            let Some((top, bottom)) = chunk_range(job.y0, job.y1, job.chunk, offset) else {
                break;
            };
            (job.run)(job.ctx, top, bottom, id);
        }
        // Only the last worker takes the lock, to notify a
        // parked caller. Publish waits for the full count, so
        // no increment here can be tardy.
        if shared.done_count.fetch_add(1, Ordering::AcqRel) == shared.workers - 1 {
            let _state = shared.state.lock().unwrap();
            shared.done.notify_one();
        }
    }
}

/// A caller-supplied executor for strip-parallel draws,
/// behind the `soft-executor` feature. Install one with
/// `Offscreen::set_executor`, `SurfaceMut::set_executor` or
/// `SoftState::set_executor` and risco splits each dispatched
/// draw over the executor instead of spawning its own worker
/// threads. The `std` pool stays available through
/// `set_threads` when the `std` feature is on; whichever is
/// installed last wins. With only `soft-executor` and no
/// `std`, no thread pool code is compiled at all, so an
/// embedder with its own job system links no `std` thread
/// spawning or core-count probing from risco.
///
/// The contract is deliberately small. Risco hands the
/// executor one participant closure per strip job and the
/// executor runs it once per participant index, concurrently
/// on whatever threads it owns. Participants grab disjoint
/// row chunks from a shared counter, so scheduling order
/// cannot change the output bytes: strips write disjoint rows
/// and keep batch order inside each strip, exactly as on the
/// `std` pool, and the result is byte-identical to the
/// single-thread path and to every other participant count.
///
/// Implementations must be safe to call from any thread that
/// draws, and one executor may be shared across targets
/// through [`Arc`], which itself implements this trait.
#[cfg(feature = "soft-executor")]
pub trait SoftExecutor: Send + Sync {
    /// Total participant count, including the calling thread
    /// when it runs a participant itself. An executor that
    /// runs participant zero inline and submits the rest to
    /// `n` workers reports `n + 1`; one that submits every
    /// participant and blocks the caller reports its worker
    /// count. Risco reads this once when the executor is
    /// installed and sizes its strip buffers from it, clamping
    /// to 64. A count of 0 or 1 installs nothing and draws stay
    /// single-threaded. To change the count, install the
    /// executor again.
    fn threads(&self) -> usize;

    /// Run one strip job: invoke `participant(id)` exactly
    /// once for each `id` in `0..threads`, concurrently where
    /// possible, and return only after every invocation has
    /// returned. Invocations may run on any threads, including
    /// the calling thread, in any order. A panic inside a
    /// participant invocation must propagate out of `execute`,
    /// not be swallowed; the draw is partial in that case, as
    /// with any draw panic.
    ///
    /// Risco defends the output against a misbehaving
    /// executor: duplicate or out-of-range ids are ignored,
    /// and chunks no participant grabbed run on the calling
    /// thread after `execute` returns, so missing invocations
    /// cost parallelism, never pixels. Returning while an
    /// invocation still runs breaks the contract; the borrowed
    /// closure makes that impossible from safe code.
    fn execute(&self, participant: &(dyn Fn(usize) + Sync));

    /// Whether the executor's workers are parked, so waking
    /// them costs real latency. Dispatch gates price that wake
    /// for medium batches: a parked executor keeps them on the
    /// calling thread, a hot one dispatches sooner. The
    /// default reports hot, which suits a job system that is
    /// already running; override it when the workers sleep
    /// between frames.
    fn workers_parked(&self) -> bool {
        false
    }
}

#[cfg(feature = "soft-executor")]
impl<T: SoftExecutor + ?Sized> SoftExecutor for Arc<T> {
    fn threads(&self) -> usize {
        (**self).threads()
    }

    fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
        (**self).execute(participant)
    }

    fn workers_parked(&self) -> bool {
        (**self).workers_parked()
    }
}

#[cfg(feature = "soft-executor")]
impl<T: SoftExecutor + ?Sized> SoftExecutor for Box<T> {
    fn threads(&self) -> usize {
        (**self).threads()
    }

    fn execute(&self, participant: &(dyn Fn(usize) + Sync)) {
        (**self).execute(participant)
    }

    fn workers_parked(&self) -> bool {
        (**self).workers_parked()
    }
}

/// Strip pool over a caller-supplied [`SoftExecutor`]. Holds
/// the same result buffers and chunk counter as the `std`
/// pool, so a job splits, grabs and merges identically; only
/// who runs the participants differs.
#[cfg(feature = "soft-executor")]
pub(crate) struct ExecutorPool {
    executor: Box<dyn SoftExecutor>,
    threads: usize,
    next: AtomicUsize,
    // Participant ids already claimed in the current job, one
    // bit each. A duplicate or out-of-range invocation from a
    // misbehaving executor returns without touching a result
    // slot another participant owns.
    claimed: AtomicU64,
    results: StripResults,
}

#[cfg(feature = "soft-executor")]
impl ExecutorPool {
    /// Wrap `executor`, snapshotting its participant count.
    /// Returns `None` for a count of 0 or 1, which keeps the
    /// single-thread path and drops the executor.
    pub(crate) fn new<E: SoftExecutor + 'static>(executor: E) -> Option<Self> {
        let threads = executor.threads();
        if threads <= 1 {
            return None;
        }
        let threads = threads.min(MAX_THREADS);
        Some(Self {
            executor: Box::new(executor),
            threads,
            next: AtomicUsize::new(0),
            claimed: AtomicU64::new(0),
            results: StripResults::new(threads),
        })
    }

    pub(crate) fn threads(&self) -> usize {
        self.threads
    }

    pub(crate) fn workers_parked(&self) -> bool {
        self.executor.workers_parked()
    }

    pub(crate) fn mins(&self) -> &[f32] {
        self.results.mins()
    }

    pub(crate) fn oks(&self) -> &[bool] {
        self.results.oks()
    }

    pub(crate) fn result_ptrs(&self) -> (*mut f32, *mut bool) {
        self.results.ptrs()
    }

    /// Run one strip job through the executor. The context
    /// contract matches `WorkerPool::run`: `ctx` stays valid
    /// until this returns because `execute` blocks until every
    /// participant invocation returned.
    pub(crate) fn run(
        &self,
        ctx: *mut core::ffi::c_void,
        run: StripRun,
        y0: u32,
        y1: u32,
        chunks_per_thread: u32,
        min_chunk: u32,
    ) {
        let chunk = chunk_size(y0, y1, self.threads, chunks_per_thread, min_chunk);
        self.results.reset();
        self.next.store(0, Ordering::SeqCst);
        self.claimed.store(0, Ordering::SeqCst);
        // The participant closure crosses to executor threads,
        // so it carries the context as an address word instead
        // of a raw pointer. The address stays valid for the
        // whole call under the contract above.
        let ctx_addr = ctx as usize;
        // Capture the counter, claim mask and count alone: the
        // result buffers behind the pool are not `Sync`, and
        // participants reach them only through the raw pointers
        // the strip context carries.
        let (next, claimed, threads) = (&self.next, &self.claimed, self.threads);
        let participant = |id: usize| {
            if id >= threads {
                return;
            }
            let bit = 1u64 << id;
            if claimed.fetch_or(bit, Ordering::AcqRel) & bit != 0 {
                return;
            }
            grab_chunks(
                next,
                ctx_addr as *mut core::ffi::c_void,
                run,
                y0,
                y1,
                chunk,
                id,
            );
        };
        self.executor.execute(&participant);
        // Drain whatever no participant grabbed. Missing
        // invocations then cost parallelism, never pixels.
        // Slot zero accumulates with min and AND, and every
        // invocation has returned by now, so reusing it here
        // cannot race or lose a result.
        grab_chunks(&self.next, ctx, run, y0, y1, chunk, 0);
    }
}

/// Grab chunks from the shared counter until the range is
/// exhausted, running each as participant `id`.
#[cfg(feature = "soft-executor")]
fn grab_chunks(
    next: &AtomicUsize,
    ctx: *mut core::ffi::c_void,
    run: StripRun,
    y0: u32,
    y1: u32,
    chunk: u32,
    id: usize,
) {
    loop {
        let offset = next.fetch_add(chunk as usize, Ordering::AcqRel);
        let Some((top, bottom)) = chunk_range(y0, y1, chunk, offset) else {
            break;
        };
        run(ctx, top, bottom, id);
    }
}

/// The strip pool a target draws through: the `std` worker
/// pool, a caller-supplied executor, or whichever of the two
/// the compiled features allow. One typed state, so a target
/// never holds both and the last install wins.
pub(crate) enum StripPool {
    #[cfg(feature = "std")]
    Std(WorkerPool),
    #[cfg(feature = "soft-executor")]
    Executor(ExecutorPool),
}

impl StripPool {
    /// The `std` worker pool with `threads` participants.
    #[cfg(feature = "std")]
    pub(crate) fn std(threads: usize) -> Self {
        Self::Std(WorkerPool::new(threads))
    }

    /// A caller-supplied executor, or `None` when it reports
    /// at most one participant and draws stay single-threaded.
    #[cfg(feature = "soft-executor")]
    pub(crate) fn executor<E: SoftExecutor + 'static>(executor: E) -> Option<Self> {
        ExecutorPool::new(executor).map(Self::Executor)
    }

    /// Participant count of the installed `std` pool, or
    /// `None` when an executor is installed instead.
    /// `set_threads` keeps a matching pool instead of
    /// respawning its workers.
    #[cfg(feature = "std")]
    pub(crate) fn std_threads(&self) -> Option<usize> {
        match self {
            Self::Std(pool) => Some(pool.threads()),
            #[cfg(feature = "soft-executor")]
            Self::Executor(_) => None,
        }
    }

    /// Total participants including the caller.
    pub(crate) fn threads(&self) -> usize {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.threads(),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.threads(),
        }
    }

    /// Whether the pool workers count as parked. Dispatch
    /// gates price the wake latency behind this.
    pub(crate) fn workers_parked(&self) -> bool {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.workers_parked(),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.workers_parked(),
        }
    }

    /// Per-strip depth minima written by the last job.
    pub(crate) fn mins(&self) -> &[f32] {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.mins(),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.mins(),
        }
    }

    /// Per-strip guard flags written by the last job.
    pub(crate) fn oks(&self) -> &[bool] {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.oks(),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.oks(),
        }
    }

    /// Writable pointers to the per-strip result buffers. The
    /// safety contract matches the backend pools: one
    /// publisher, no reads during a job, one slot per
    /// participant.
    pub(crate) fn result_ptrs(&self) -> (*mut f32, *mut bool) {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.result_ptrs(),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.result_ptrs(),
        }
    }

    /// Run one strip job over `[y0, y1)`. The context must
    /// stay valid until this returns; both backends block
    /// until every participant finished.
    pub(crate) fn run(
        &self,
        ctx: *mut core::ffi::c_void,
        run: StripRun,
        y0: u32,
        y1: u32,
        chunks_per_thread: u32,
        min_chunk: u32,
    ) {
        match self {
            #[cfg(feature = "std")]
            Self::Std(pool) => pool.run(ctx, run, y0, y1, chunks_per_thread, min_chunk),
            #[cfg(feature = "soft-executor")]
            Self::Executor(pool) => pool.run(ctx, run, y0, y1, chunks_per_thread, min_chunk),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::chunk_range;
    #[cfg(feature = "std")]
    use super::{PARKED_AFTER, WorkerPool};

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

    #[cfg(feature = "std")]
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

    // Empty-job dispatch floor with no strip work. Ignored
    // because it measures wall time on the current machine.
    #[cfg(feature = "std")]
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
