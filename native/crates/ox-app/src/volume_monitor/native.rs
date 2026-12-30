// SPDX-License-Identifier: AGPL-3.0-only
//! Asks `GVfs`'s native volume monitor (`UDisks2`) before GIO does.
//!
//! GIO picks its native monitor while it holds the lock on its table of
//! default classes, and picking one of `GVfs`'s means starting a service
//! over D-Bus and waiting for its answer. Making a file monitor takes the
//! same lock, so the main thread waited for a slow drive service in the
//! first `g_file_monitor` call, although the volume monitor is made on a
//! worker (GIO's `giomodule.c`, `_g_io_module_get_default_type`).
//!
//! [`make`] therefore asks the service itself, holding nothing, and has
//! that answer given to GIO's own question ([`Known`]), so that GIO never
//! waits for the service with its lock held, not even for one that ends or
//! hangs between the two questions. A service that says nothing for as
//! long as GIO would have waited counts as unsupported, as it does for
//! GIO, and is still listened to ([`Unanswered`]).

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

/// GIO's list of native volume monitors, the most preferred first.
const NATIVE_MONITORS: &str = "gio-native-volume-monitor";

/// Where every remote monitor answers, and as what.
const MONITOR_PATH: &str = "/org/gtk/Private/RemoteVolumeMonitor";
const MONITOR_INTERFACE: &str = "org.gtk.Private.RemoteVolumeMonitor";

/// The message bus itself.
const BUS: (&str, &str, &str) = (
    "org.freedesktop.DBus",
    "/org/freedesktop/DBus",
    "org.freedesktop.DBus",
);

/// A bus name nothing owns or provides.
const NOBODY: &str = "io.github.openxplorer.Nobody";

/// How long GIO waits for one answer: D-Bus's usual limit.
const GIO_PATIENCE: Duration = Duration::from_secs(25);

/// A native monitor that runs in a process of its own.
struct Native {
    /// GIO's name for it, which its class is registered under.
    name: String,
    /// The service's name on the session bus.
    service: String,
}

/// A native monitor that has not answered within [`GIO_PATIENCE`].
pub(super) struct Unanswered {
    class: glib::Type,
    answer: Receiver<bool>,
}

impl Unanswered {
    /// Waits for the answer, however long it takes, and makes the monitor.
    /// `None` when the service ended or is not supported after all.
    pub(super) fn wait(self) -> Option<LateMonitor> {
        let supported = self.answer.recv().unwrap_or(false);
        let late = LateMonitor(self.class);
        // Made here first: it reads the drives over D-Bus.
        (supported && late.get().is_some()).then_some(late)
    }
}

/// A native monitor that answered after GIO had gone on without it.
#[derive(Clone, Copy)]
pub(super) struct LateMonitor(glib::Type);

impl LateMonitor {
    /// The monitor. `GVfs` keeps the one it made of each class for ever, so
    /// only the first call reads anything.
    pub(super) fn get(self) -> Option<gio::VolumeMonitor> {
        glib::Object::with_type(self.0)
            .downcast::<gio::VolumeMonitor>()
            .ok()
    }
}

/// Makes GIO's volume monitor without GIO ever waiting for a native
/// monitor's service. Blocks: call it on a worker.
pub(super) fn make() -> (gio::VolumeMonitor, Option<Unanswered>) {
    // The list below is there once GIO has loaded its modules.
    let _ = gio::Vfs::default();
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return (gio::VolumeMonitor::get(), None);
    };
    let mut known = Vec::new();
    let mut unanswered = None;
    // GIO takes the first that is supported, and asks no further.
    for (native, class) in native_monitors(&bus) {
        let Some(answer) = ask(&bus, &native.service) else {
            // No thread could be started: GIO asks, as it always did.
            return (gio::VolumeMonitor::get(), None);
        };
        let supported = match answer.recv_timeout(GIO_PATIENCE) {
            Ok(supported) => supported,
            Err(RecvTimeoutError::Disconnected) => false,
            Err(RecvTimeoutError::Timeout) => {
                unanswered.get_or_insert(Unanswered { class, answer });
                false
            }
        };
        known.push((native.service, supported));
        if supported {
            unanswered = None;
            break;
        }
    }
    if known.is_empty() {
        return (gio::VolumeMonitor::get(), None);
    }
    let filter = Known::tell(&bus, known);
    let monitor = gio::VolumeMonitor::get();
    if let Some(filter) = filter {
        bus.remove_filter(filter);
    }
    (monitor, unanswered)
}

/// Asks `service` whether it works here, then for its drives, which GIO
/// reads next: both have been answered once `true` arrives. The thread
/// waits as long as the service takes; an error, such as a service that
/// cannot be started or that ends, is a `false`, as for GIO.
fn ask(bus: &gio::DBusConnection, service: &str) -> Option<Receiver<bool>> {
    let (sender, answer) = mpsc::channel();
    let (bus, service) = (bus.clone(), service.to_owned());
    std::thread::Builder::new()
        .name("ox-native-monitor".to_owned())
        .spawn(move || {
            let call = |method| {
                bus.call_sync(
                    Some(&service),
                    MONITOR_PATH,
                    MONITOR_INTERFACE,
                    method,
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    i32::MAX,
                    gio::Cancellable::NONE,
                )
            };
            let supported = call("IsSupported")
                .ok()
                .and_then(|reply| reply.get::<(bool,)>())
                .is_some_and(|(supported,)| supported);
            if supported {
                let _ = call("List");
            }
            let _ = sender.send(supported);
        })
        .ok()?;
    Some(answer)
}

/// The native monitors GIO would ask over D-Bus, in the order it asks.
/// Empty without `GVfs`, or where it installs none.
fn native_monitors(bus: &gio::DBusConnection) -> Vec<(Native, glib::Type)> {
    let Some(point) = gio::IOExtensionPoint::lookup(NATIVE_MONITORS) else {
        return Vec::new();
    };
    let classes = point.extensions();
    // GIO's own monitor, which asks nobody, is always among them.
    if classes.len() < 2 {
        return Vec::new();
    }
    let mut installed = listed_by_gvfs(bus).unwrap_or_else(listed_in_files);
    classes
        .iter()
        .filter_map(|class| {
            let at = installed.iter().position(|native| native.name == class.name())?;
            Some((installed.swap_remove(at), class.type_()))
        })
        .collect()
}

/// The native monitors `GVfs`'s daemon lists, which is where `GVfs` itself
/// looks first: a sandbox or another prefix has no files of its own.
fn listed_by_gvfs(bus: &gio::DBusConnection) -> Option<Vec<Native>> {
    let reply = bus
        .call_sync(
            Some("org.gtk.vfs.Daemon"),
            "/org/gtk/vfs/Daemon",
            "org.gtk.vfs.Daemon",
            "ListMonitorImplementations",
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let (listed,) = reply.get::<(Vec<(String, String, bool, i32, glib::VariantDict)>,)>()?;
    let native = listed.into_iter().filter(|(_, _, is_native, _, _)| *is_native);
    Some(
        native
            .map(|(name, service, ..)| Native { name, service })
            .collect(),
    )
}

/// The native monitors in `GVfs`'s `*.monitor` files, read as `GVfs` does
/// when its daemon cannot tell.
fn listed_in_files() -> Vec<Native> {
    let folder = std::env::var_os("GVFS_MONITOR_DIR")
        .filter(|folder| !folder.is_empty())
        .map_or_else(
            || PathBuf::from("/usr/share/gvfs/remote-volume-monitors"),
            PathBuf::from,
        );
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    files
        .flatten()
        .map(|file| file.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "monitor"))
        .filter_map(|path| {
            let file = glib::KeyFile::new();
            file.load_from_file(path, glib::KeyFileFlags::NONE).ok()?;
            let group = "RemoteVolumeMonitor";
            if !file.boolean(group, "IsNative").ok()? {
                return None;
            }
            Some(Native {
                name: file.string(group, "Name").ok()?.into(),
                service: file.string(group, "DBusName").ok()?.into(),
            })
        })
        .collect()
}

/// The answers GIO is about to ask for, and has not yet.
///
/// GIO asks through a D-Bus proxy of `GVfs`: "start this service", then "is
/// it supported?". Both would wait for the service, so [`Known::tell`]
/// sends each to the message bus instead, as a question with the same
/// answer, which the bus gives at once. Everything after that, such as
/// reading the drives, goes to the service: GIO no longer holds its lock.
struct Known {
    answers: Vec<(String, bool)>,
    /// The answer to the next "is it supported?".
    asked: Option<bool>,
}

impl Known {
    /// Answers GIO's questions with `answers` until the filter is removed.
    /// `None` on a bus that would answer otherwise, such as one behind a
    /// sandbox's proxy: GIO then asks the service itself.
    fn tell(bus: &gio::DBusConnection, answers: Vec<(String, bool)>) -> Option<gio::FilterId> {
        let own_name = bus.unique_name()?;
        if !bus_answers_in_place_of_a_service(bus, &own_name) {
            return None;
        }
        let known = Arc::new(Mutex::new(Self { answers, asked: None }));
        Some(bus.add_filter(move |_, message, incoming| {
            if incoming || message.message_type() != gio::DBusMessageType::MethodCall {
                return Some(message.clone());
            }
            let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
            let instead = known.instead_of(message, &own_name);
            Some(instead.unwrap_or_else(|| message.clone()))
        }))
    }

    /// What is sent instead of `message`; `None` for a message that is none
    /// of the questions, which is sent as it is.
    fn instead_of(&mut self, message: &gio::DBusMessage, own_name: &str) -> Option<gio::DBusMessage> {
        let interface = message.interface()?;
        let member = message.member()?;
        let (method, argument) = match (interface.as_str(), member.as_str()) {
            ("org.freedesktop.DBus", "StartServiceByName") => {
                let service = message.arg0()?;
                let at = self.answers.iter().position(|(name, _)| *name == service)?;
                self.asked = Some(self.answers.swap_remove(at).1);
                // Nobody provides that name, which a proxy takes for a
                // service that is not running, and goes on.
                ("StartServiceByName", (NOBODY, 0_u32).to_variant())
            }
            (MONITOR_INTERFACE, "IsSupported") => {
                let owned = if self.asked.take()? { own_name } else { NOBODY };
                ("NameHasOwner", (owned,).to_variant())
            }
            _ => return None,
        };
        let instead = message.copy().ok()?;
        let (service, path, interface) = BUS;
        instead.set_destination(Some(service));
        instead.set_path(Some(path));
        instead.set_interface(Some(interface));
        instead.set_member(Some(method));
        instead.set_body(&argument);
        Some(instead)
    }
}

/// Whether the message bus answers what [`Known::instead_of`] asks it as a
/// drive service would answer GIO: a service that is not running, "yes" for
/// a name with an owner and "no" for one without.
fn bus_answers_in_place_of_a_service(bus: &gio::DBusConnection, own_name: &str) -> bool {
    let ask = |method, argument: glib::Variant| {
        let (service, path, interface) = BUS;
        bus.call_sync(
            Some(service),
            path,
            interface,
            method,
            Some(&argument),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    };
    let has_owner = |name: &str| {
        let reply = ask("NameHasOwner", (name,).to_variant()).ok()?;
        reply.get::<(bool,)>().map(|(owned,)| owned)
    };
    ask("StartServiceByName", (NOBODY, 0_u32).to_variant())
        .is_err_and(|error| error.matches(gio::DBusError::ServiceUnknown))
        && has_owner(own_name) == Some(true)
        && has_owner(NOBODY) == Some(false)
}
