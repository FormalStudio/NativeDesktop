//! The event loop's [`FramePacer`], and the vsync thread that feeds it.
//!
//! The choreographer lives on its own thread rather than the loop's looper because
//! `android-activity` treats every looper source it did not register as an error and logs each
//! delivery; a plain `ALooper_wake` is the one signal it accepts silently. The vsync thread marks
//! a frame due and wakes the loop.

use std::{
    cell::RefCell,
    ptr,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicPtr, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use crate::frame_pacer::FramePacer;

/// The longest the loop blocks with nothing due, so a missed wakeup costs latency, not a frozen
/// app.
const IDLE_POLL_CAP: Duration = Duration::from_secs(1);

/// 60 Hz. A faster display only makes an overrunning frame wait one extra vsync before pacing
/// gives way.
const REFRESH_INTERVAL: Duration = Duration::from_micros(16_667);

thread_local! {
    static PACER: RefCell<Option<FramePacer>> = const { RefCell::new(None) };
}

static MAIN_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(ptr::null_mut());
static VSYNC_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(ptr::null_mut());
/// Spawned once per process; `true` when it found a choreographer.
static VSYNC_THREAD: OnceLock<bool> = OnceLock::new();
static POST_REQUESTED: AtomicBool = AtomicBool::new(false);
static FRAME_DUE: AtomicBool = AtomicBool::new(false);
/// Demand from another thread, turned into [`schedule_frame`] by the loop.
static OFF_THREAD_DEMAND: AtomicBool = AtomicBool::new(false);

/// Installs the pacer on the loop thread, which owns an `ALooper`.
pub(crate) fn install() {
    // SAFETY: plain query of the calling thread's looper.
    MAIN_LOOPER.store(unsafe { ndk_sys::ALooper_forThread() }, Ordering::Release);
    let has_choreographer = *VSYNC_THREAD.get_or_init(spawn_vsync_thread);
    PACER.with(|slot| {
        if slot.borrow().is_some() {
            return;
        }
        let post: Option<crate::frame_pacer::PostVsync> = has_choreographer.then(|| {
            Box::new(|| {
                POST_REQUESTED.store(true, Ordering::Release);
                wake_looper(&VSYNC_LOOPER);
            }) as _
        });
        if post.is_none() {
            log::warn!("no AChoreographer; frames are paced by a clock");
        }
        *slot.borrow_mut() = Some(FramePacer::new(post, REFRESH_INTERVAL));
    });
}

fn spawn_vsync_thread() -> bool {
    let (ready, ready_rx) = mpsc::channel();
    match std::thread::Builder::new().name("gpui-vsync".into()).spawn(move || vsync_thread(ready)) {
        Ok(_) => ready_rx.recv().unwrap_or(false),
        Err(err) => {
            log::warn!("spawning the vsync thread: {err}");
            false
        }
    }
}

fn vsync_thread(ready: mpsc::Sender<bool>) {
    // SAFETY: once on this fresh thread; the choreographer needs the looper to exist first.
    let (looper, choreographer) = unsafe {
        let looper = ndk_sys::ALooper_prepare(0);
        let choreographer = if looper.is_null() { ptr::null_mut() } else { ndk_sys::AChoreographer_getInstance() };
        (looper, choreographer)
    };
    if choreographer.is_null() {
        let _ = ready.send(false);
        return;
    }
    VSYNC_LOOPER.store(looper, Ordering::Release);
    let _ = ready.send(true);
    loop {
        if POST_REQUESTED.swap(false, Ordering::AcqRel) {
            // SAFETY: the choreographer belongs to this thread and lives as long as it.
            unsafe { ndk_sys::AChoreographer_postFrameCallback(choreographer, Some(on_vsync), ptr::null_mut()) };
        }
        // SAFETY: called on the thread that owns this looper.
        unsafe { ndk_sys::ALooper_pollOnce(-1, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
    }
}

unsafe extern "C" fn on_vsync(_frame_time_nanos: std::os::raw::c_long, _data: *mut std::ffi::c_void) {
    FRAME_DUE.store(true, Ordering::Release);
    wake_looper(&MAIN_LOOPER);
}

fn wake_looper(looper: &AtomicPtr<ndk_sys::ALooper>) {
    let looper = looper.load(Ordering::Acquire);
    if !looper.is_null() {
        // SAFETY: `ALooper_wake` is safe from any thread.
        unsafe { ndk_sys::ALooper_wake(looper) };
    }
}

fn with_pacer<R>(f: impl FnOnce(&FramePacer) -> R) -> Option<R> {
    PACER.with(|slot| {
        let slot = slot.borrow();
        let pacer = slot.as_ref()?;
        if FRAME_DUE.swap(false, Ordering::AcqRel) {
            pacer.on_vsync();
        }
        Some(f(pacer))
    })
}

/// Asks for a frame at the next vsync, from any thread.
pub(crate) fn schedule_frame() {
    if with_pacer(|pacer| pacer.schedule(Instant::now())).is_none() {
        OFF_THREAD_DEMAND.store(true, Ordering::Release);
        wake();
    }
}

/// Re-posts the vsync callback after a surface swap or a resume.
pub(crate) fn resume() {
    if with_pacer(|pacer| pacer.resume(Instant::now())).is_none() {
        schedule_frame();
    }
}

/// Whether the loop draws now. Called once per iteration, only while the window can draw.
pub(crate) fn take_frame() -> bool {
    if OFF_THREAD_DEMAND.swap(false, Ordering::AcqRel) {
        schedule_frame();
    }
    with_pacer(|pacer| pacer.take_frame(Instant::now())).unwrap_or(false)
}

/// How long the loop may block on its looper. `can_draw` is whether it would take a frame now:
/// while the window is inactive a due frame stays owed but must not keep the loop awake.
pub(crate) fn poll_timeout(next_delayed_task: Option<Instant>, can_draw: bool) -> Duration {
    let now = Instant::now();
    let mut timeout = IDLE_POLL_CAP;
    if let Some(due) = next_delayed_task {
        timeout = timeout.min(due.saturating_duration_since(now));
    }
    if can_draw && let Some(Some(frame)) = with_pacer(|pacer| pacer.poll_timeout(now)) {
        timeout = timeout.min(frame);
    }
    // `ALooper_pollOnce` takes whole milliseconds; rounding up keeps a sub-millisecond
    // remainder from becoming a zero-timeout spin.
    Duration::from_millis(timeout.as_micros().div_ceil(1000) as u64)
}

/// Wakes the loop from any thread.
pub(crate) fn wake() {
    wake_looper(&MAIN_LOOPER);
}
