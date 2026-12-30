// SPDX-License-Identifier: AGPL-3.0-only
//! The desktop's volume monitor, made on a thread of its own.
//!
//! GIO makes its one volume monitor the first time anything asks for it,
//! and that asks every remote monitor `GVfs` installs (`UDisks2`, gphoto2,
//! MTP, AFC, GNOME Online Accounts) over D-Bus, one after another, and
//! waits for each: starting a monitor that probes a camera or an iPad has
//! taken 24 seconds after a boot. Asked on the main thread, that held up
//! the first window, and the first Open or Save dialog the desktop portal
//! asked for, with the application that called the portal waiting on it.
//!
//! So the monitor is made on a worker thread as soon as the app starts
//! ([`start`]). Until it is ready nothing waits for it: windows show at
//! once without the drives and devices it reports, and add them, and
//! follow its signals, when it is ready ([`when_ready`]). GIO keeps the
//! monitor while a reference to it is held; the worker keeps its own until
//! the main thread holds one, so the monitor is made once. Its signals are
//! delivered on the main loop: the worker has no main context of its own.
//!
//! GIO asks its *native* monitor, `GVfs`'s for `UDisks2`, while it holds a lock
//! the main thread needs for every file monitor, so that one is asked
//! before GIO asks it ([`native`]). When it takes longer than GIO would
//! have waited, the monitor is made without it, as GIO makes it, and its
//! drives are added whenever it answers ([`when_late`]).

mod native;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, OnceLock};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

/// Something that waits for the monitor on the main thread.
type Then = Box<dyn FnOnce(&gio::VolumeMonitor)>;

/// What waits for the monitor on the main thread.
type Waiting = Vec<Then>;

/// Where making the monitor is.
enum State {
    /// Nothing asked for it yet.
    NotStarted,
    /// The worker is making it; these run once it is ready.
    Starting(Waiting),
    /// Made, and held on the main thread.
    Ready(gio::VolumeMonitor),
}

/// The native monitor that answered after the monitor was made.
enum Late {
    /// None, so far; these run once there is one.
    Awaited(Waiting),
    /// Its drives are shown beside the monitor's.
    Ready(gio::VolumeMonitor),
    /// There is none to come.
    Never,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State::NotStarted) };
    static LATE: RefCell<Late> = const { RefCell::new(Late::Awaited(Vec::new())) };
}

/// Whether the monitor is being made, and set once it is made: for
/// [`wait_on_worker`], on any thread.
static STARTED: AtomicBool = AtomicBool::new(false);
static MADE: OnceLock<()> = OnceLock::new();

/// Starts making the monitor on a worker thread, unless that started
/// already. Call it on the main thread.
pub(crate) fn start() {
    let starts = STATE.with_borrow_mut(|state| {
        if matches!(state, State::NotStarted) {
            *state = State::Starting(Vec::new());
            true
        } else {
            false
        }
    });
    if !starts {
        return;
    }
    STARTED.store(true, Ordering::Release);
    let (made, ready) = async_channel::bounded::<Option<native::LateMonitor>>(2);
    let (held, holding) = mpsc::channel::<()>();
    let spawned = std::thread::Builder::new()
        .name("ox-volume-monitor".to_owned())
        .spawn(move || {
            let (monitor, unanswered) = native::make();
            let _ = MADE.set(());
            let _ = made.send_blocking(None);
            // GIO drops the monitor with its last reference: this one is
            // kept until the main thread holds its own, or gives up.
            let _ = holding.recv();
            drop(monitor);
            if let Some(late) = unanswered.and_then(native::Unanswered::wait) {
                let _ = made.send_blocking(Some(late));
            }
        });
    if spawned.is_err() {
        // No thread could be started: the monitor is made here instead.
        become_ready(&gio::VolumeMonitor::get());
        let _ = MADE.set(());
        return;
    }
    glib::spawn_future_local(async move {
        // The worker has made it (or ended), so this only takes a
        // reference to the monitor GIO keeps.
        let _ = ready.recv().await;
        let monitor = gio::VolumeMonitor::get();
        let _ = held.send(());
        become_ready(&monitor);
        // The worker ends without another word unless a native monitor
        // answers late.
        let late = ready.recv().await.ok().flatten();
        become_late(late.and_then(native::LateMonitor::get));
    });
}

/// Keeps the native monitor that answered late, if one did, and runs what
/// waited for it.
fn become_late(monitor: Option<gio::VolumeMonitor>) {
    let now = monitor.clone().map_or(Late::Never, Late::Ready);
    let before = LATE.with_borrow_mut(|late| std::mem::replace(late, now));
    if let (Some(monitor), Late::Awaited(waiting)) = (monitor, before) {
        for run in waiting {
            run(&monitor);
        }
    }
}

/// Runs `then` with the native monitor that answered after the monitor was
/// ready: now when it has, else if it ever does. The monitor's signals say
/// nothing of its drives, so who follows the monitor follows it too.
pub(crate) fn when_late(then: impl FnOnce(&gio::VolumeMonitor) + 'static) {
    let mut then: Option<Then> = Some(Box::new(then));
    let now = LATE.with_borrow_mut(|late| match late {
        Late::Ready(monitor) => Some(monitor.clone()),
        Late::Awaited(waiting) => {
            waiting.extend(then.take());
            None
        }
        Late::Never => None,
    });
    if let (Some(monitor), Some(then)) = (now, then) {
        then(&monitor);
    }
}

/// Waits until the monitor is made. A worker calls this before it asks GIO
/// for the mount a local file is on: GIO would ask the native monitor for
/// that, with the lock held that [`native`] keeps free. Never call it on
/// the main thread.
pub(crate) fn wait_on_worker() {
    if STARTED.load(Ordering::Acquire) {
        MADE.wait();
    }
}

/// Keeps `monitor` and runs what waited for it.
fn become_ready(monitor: &gio::VolumeMonitor) {
    let waiting =
        STATE.with_borrow_mut(
            |state| match std::mem::replace(state, State::Ready(monitor.clone())) {
                State::Starting(waiting) => waiting,
                State::NotStarted | State::Ready(_) => Vec::new(),
            },
        );
    crate::startup_trace::mark("volumes");
    for run in waiting {
        run(monitor);
    }
}

/// The monitor when it is ready, else `None` (and it is started).
pub(crate) fn ready() -> Option<gio::VolumeMonitor> {
    start();
    STATE.with_borrow(|state| match state {
        State::Ready(monitor) => Some(monitor.clone()),
        State::NotStarted | State::Starting(_) => None,
    })
}

/// Runs `then` with the monitor: now when it is ready, else once it is.
pub(crate) fn when_ready(then: impl FnOnce(&gio::VolumeMonitor) + 'static) {
    start();
    let mut then: Option<Then> = Some(Box::new(then));
    let now = STATE.with_borrow_mut(|state| match state {
        State::Ready(monitor) => Some(monitor.clone()),
        State::Starting(waiting) => {
            waiting.extend(then.take());
            None
        }
        State::NotStarted => None,
    });
    if let (Some(monitor), Some(then)) = (now, then) {
        then(&monitor);
    }
}

/// The mounts the monitor knows, none before it is ready.
pub(crate) fn mounts() -> Vec<gio::Mount> {
    known(VolumeMonitorExt::mounts)
}

/// The volumes the monitor knows, none before it is ready.
pub(crate) fn volumes() -> Vec<gio::Volume> {
    known(VolumeMonitorExt::volumes)
}

/// What `read` gives of the monitor, and of the native one that answered
/// late. GIO's stand-in for that one lists the same drives, so what it
/// lists is left out then.
fn known<T: IsA<glib::Object>>(read: impl Fn(&gio::VolumeMonitor) -> Vec<T>) -> Vec<T> {
    let mut all = ready().map(|monitor| read(&monitor)).unwrap_or_default();
    let late = LATE.with_borrow(|late| match late {
        Late::Ready(monitor) => Some(monitor.clone()),
        Late::Awaited(_) | Late::Never => None,
    });
    if let Some(late) = late {
        all.retain(|item| !item.type_().name().starts_with(STAND_IN));
        all.extend(read(&late));
    }
    all
}

/// How GIO names the classes of its own mounts and volumes, those it reads
/// from the system's tables when no native monitor is supported.
const STAND_IN: &str = "GUnix";

/// The monitor, waiting at most `patience` for it to be ready.
pub(crate) async fn within(patience: Duration) -> Option<gio::VolumeMonitor> {
    if let Some(monitor) = ready() {
        return Some(monitor);
    }
    let (sender, receiver) = async_channel::bounded::<gio::VolumeMonitor>(1);
    when_ready(move |monitor| {
        let _ = sender.try_send(monitor.clone());
    });
    glib::future_with_timeout(patience, receiver.recv())
        .await
        .ok()?
        .ok()
}
