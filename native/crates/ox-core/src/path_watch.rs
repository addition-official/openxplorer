// SPDX-License-Identifier: AGPL-3.0-only
//! Learning that an open folder is no longer where it was, because it or a
//! folder further up was renamed, moved or deleted (NAV-039).
//!
//! A monitor of the folder's own contents hears nothing when a folder
//! further up is renamed. Here the kernel is asked about each folder on the
//! way to it, but only for `IN_MOVE_SELF` and `IN_DELETE_SELF`: files that
//! come, go and change in them, as in the home folder all day, send no
//! event, so nothing wakes up and nothing is read until a folder on the way
//! really moves. One inotify instance and one sleeping thread serve every
//! open folder, and folders that share a way share its watches.
//!
//! A folder on a network mount is left out: the server says nothing about
//! its changes, and asking one that stopped answering would wait. The local
//! folders on the way to the mount are watched all the same.

use std::collections::{BTreeSet, HashMap};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::drive::is_on_network_mount;

/// Bytes read from inotify at once; these events carry no names.
const READ_BUFFER_BYTES: usize = 4096;

/// Called on the reader thread once a folder on the way moved.
type Callback = Arc<dyn Fn() + Send + Sync>;

/// Who hears of each watched folder: the callbacks by watch, for each
/// descriptor of the kernel.
#[derive(Default)]
struct Table {
    by_descriptor: HashMap<i32, HashMap<u64, Callback>>,
    next_id: u64,
}

/// The one inotify instance of the process and its table.
struct Shared {
    inotify: OwnedFd,
    table: Mutex<Table>,
}

impl Shared {
    /// The process's instance, started with its reader thread when first
    /// asked for; `None` when the kernel refuses one.
    fn get() -> Option<&'static Self> {
        static SHARED: OnceLock<Option<Shared>> = OnceLock::new();
        static READER: OnceLock<bool> = OnceLock::new();
        let shared = SHARED
            .get_or_init(|| {
                Some(Shared {
                    inotify: inotify::init(CreateFlags::CLOEXEC).ok()?,
                    table: Mutex::default(),
                })
            })
            .as_ref()?;
        let reads = *READER.get_or_init(|| {
            std::thread::Builder::new()
                .name("path-watch".to_owned())
                .spawn(|| shared.read_events())
                .is_ok()
        });
        reads.then_some(shared)
    }

    /// The table. A panic while it was held leaves at worst a stale watch.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sleeps until the kernel reports a folder, and tells who watches it.
    fn read_events(&self) {
        let mut buffer = [MaybeUninit::<u8>::uninit(); READ_BUFFER_BYTES];
        let mut events = inotify::Reader::new(&self.inotify, &mut buffer);
        loop {
            match events.next() {
                Ok(event) => self.handle(event.wd(), event.events()),
                Err(rustix::io::Errno::INTR) => {}
                Err(_) => return,
            }
        }
    }

    /// Tells who watches the folder of `descriptor`, or everyone when the
    /// kernel lost events, and forgets a watch the kernel ended.
    fn handle(&self, descriptor: i32, flags: ReadFlags) {
        let callbacks: Vec<Callback> = {
            let mut table = self.table();
            if flags.contains(ReadFlags::IGNORED) {
                table.by_descriptor.remove(&descriptor);
                return;
            }
            if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                let all = table.by_descriptor.values().flatten();
                all.map(|(id, callback)| (*id, Arc::clone(callback)))
                    .collect::<HashMap<_, _>>()
                    .into_values()
                    .collect()
            } else if flags.intersects(ReadFlags::MOVE_SELF | ReadFlags::DELETE_SELF) {
                let watching = table.by_descriptor.get(&descriptor);
                watching
                    .into_iter()
                    .flatten()
                    .map(|(_, callback)| Arc::clone(callback))
                    .collect()
            } else {
                Vec::new()
            }
        };
        for callback in callbacks {
            callback();
        }
    }
}

/// Watches the way to one folder until it is dropped.
#[derive(Debug)]
pub struct PathWatch {
    id: u64,
    descriptors: Vec<i32>,
}

impl PathWatch {
    /// Calls `on_moved`, on another thread, whenever the folder at `path`,
    /// a folder further up or a link on the way is renamed, moved or
    /// deleted. `None` when nothing on the way can be watched.
    ///
    /// It looks at the folders on the way, and dropping the watch may wait
    /// for another one being set up, so do both off the GTK thread.
    pub fn new(path: &Path, on_moved: impl Fn() + Send + Sync + 'static) -> Option<Self> {
        let shared = Shared::get()?;
        let on_the_way = folders_on_the_way(path);
        let callback: Callback = Arc::new(on_moved);
        let mut table = shared.table();
        let id = table.next_id;
        table.next_id += 1;
        let mut descriptors = Vec::new();
        for folder in on_the_way {
            // Links were resolved: a link here is watched as itself. The
            // same flags for every watch, as the kernel keeps one for each
            // folder. A folder the user may not read cannot be watched.
            let flags = WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF | WatchFlags::DONT_FOLLOW;
            let Ok(descriptor) = inotify::add_watch(&shared.inotify, &folder, flags) else {
                continue;
            };
            let watching = table.by_descriptor.entry(descriptor).or_default();
            watching.insert(id, Arc::clone(&callback));
            descriptors.push(descriptor);
        }
        // Not made for nothing to watch: dropping it takes the table, which
        // this holds.
        if descriptors.is_empty() {
            return None;
        }
        Some(Self { id, descriptors })
    }
}

impl Drop for PathWatch {
    fn drop(&mut self) {
        let Some(shared) = Shared::get() else { return };
        let mut table = shared.table();
        for descriptor in &self.descriptors {
            let Some(watching) = table.by_descriptor.get_mut(descriptor) else {
                continue;
            };
            watching.remove(&self.id);
            if watching.is_empty() {
                table.by_descriptor.remove(descriptor);
                // The folder may be gone already, which ended its watch.
                let _ = inotify::remove_watch(&shared.inotify, *descriptor);
            }
        }
    }
}

/// The folders whose move takes the folder at `path` elsewhere: itself and
/// each one above it but the root, the links among them, and the folders
/// those lead through. What is on a network mount is left out, unread.
fn folders_on_the_way(path: &Path) -> BTreeSet<PathBuf> {
    let mut folders = BTreeSet::new();
    let mut follows_a_link = false;
    let named = |path: &Path| -> Vec<PathBuf> {
        let above = path.ancestors().filter(|folder| folder.parent().is_some());
        above.map(Path::to_path_buf).collect()
    };
    // From the top, to stop where a network mount begins.
    for folder in named(path).into_iter().rev() {
        if is_on_network_mount(&folder) {
            break;
        }
        follows_a_link |= folder.is_symlink();
        folders.insert(folder);
        if follows_a_link {
            break;
        }
    }
    if follows_a_link {
        // Resolved on this thread, which holds nothing, should the link
        // lead to a share.
        if let Ok(real) = std::fs::canonicalize(path) {
            let real = named(&real);
            folders.extend(real.into_iter().filter(|folder| !is_on_network_mount(folder)));
        }
        let links = named(path).into_iter().filter(|folder| folder.is_symlink());
        folders.extend(links);
    }
    folders
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    use super::*;

    /// How long the tests wait for the kernel's events.
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
    /// How long they wait to see that none comes.
    const QUIET: Duration = Duration::from_millis(200);

    fn watch(path: &Path) -> (PathWatch, Receiver<()>) {
        let (sender, moved) = channel();
        let watch = PathWatch::new(path, move || {
            let _ = sender.send(());
        });
        (watch.expect("inotify"), moved)
    }

    /// parity: NAV-039
    #[test]
    fn a_folder_further_up_that_is_renamed_or_deleted_is_reported() {
        let root = tempfile::tempdir().expect("a folder");
        let at = |name: &str| root.path().join(name);
        fs::create_dir_all(at("P/Q/R")).expect("folders");
        let (_first, first) = watch(&at("P/Q/R"));
        let (_second, second) = watch(&at("P/Q"));
        fs::rename(at("P"), at("PP")).expect("renamed");
        first.recv_timeout(EVENT_TIMEOUT).expect("reported");
        second.recv_timeout(EVENT_TIMEOUT).expect("reported to both");
        fs::remove_dir_all(at("PP")).expect("deleted");
        first.recv_timeout(EVENT_TIMEOUT).expect("reported");
    }

    /// Files that come and go on the way send nothing, and a dropped watch
    /// is told nothing while another of the same folder still is.
    ///
    /// parity: NAV-039
    #[test]
    fn changes_inside_the_folders_on_the_way_are_not_reported() {
        let root = tempfile::tempdir().expect("a folder");
        let at = |name: &str| root.path().join(name);
        fs::create_dir_all(at("P/Q")).expect("folders");
        let (dropped, silent) = watch(&at("P/Q"));
        let (_kept, moved) = watch(&at("P/Q"));
        for folder in ["", "P", "P/Q"] {
            fs::write(at(folder).join("new.txt"), "text").expect("a file");
            fs::rename(at(folder).join("new.txt"), at(folder).join("other.txt")).expect("renamed");
        }
        fs::create_dir(at("P/Beside")).expect("a folder");
        fs::rename(at("P/Beside"), at("P/Elsewhere")).expect("renamed");
        assert!(moved.recv_timeout(QUIET).is_err(), "nothing on the way moved");
        drop(dropped);
        fs::rename(at("P"), at("PP")).expect("renamed");
        moved.recv_timeout(EVENT_TIMEOUT).expect("reported");
        assert!(silent.recv_timeout(QUIET).is_err(), "told nothing any more");
    }

    /// parity: NAV-039
    #[test]
    fn a_link_on_the_way_and_what_it_leads_to_are_both_watched() {
        let root = tempfile::tempdir().expect("a folder");
        let at = |name: &str| root.path().join(name);
        fs::create_dir_all(at("Real/Store/Q")).expect("folders");
        std::os::unix::fs::symlink(at("Real/Store"), at("Link")).expect("a link");
        let (_watch, moved) = watch(&at("Link/Q"));
        fs::rename(at("Real"), at("Moved")).expect("renamed");
        moved.recv_timeout(EVENT_TIMEOUT).expect("the target's folder");
        fs::rename(at("Link"), at("Other")).expect("renamed");
        moved.recv_timeout(EVENT_TIMEOUT).expect("the link");
    }

    /// Nothing is above the root, and a folder that is gone may have nothing
    /// left to watch: that is said, and other folders are watched after it.
    ///
    /// parity: NAV-039
    #[test]
    fn a_way_with_nothing_to_watch_does_not_hold_up_the_next_one() {
        assert!(PathWatch::new(Path::new("/"), || {}).is_none());
        assert!(PathWatch::new(Path::new("/no such folder"), || {}).is_none());
        let root = tempfile::tempdir().expect("a folder");
        fs::create_dir_all(root.path().join("P/Q")).expect("folders");
        let (_watch, moved) = watch(&root.path().join("P/Q"));
        fs::rename(root.path().join("P"), root.path().join("PP")).expect("renamed");
        moved.recv_timeout(EVENT_TIMEOUT).expect("reported");
    }

    /// Many tabs cost one descriptor for each folder, none twice.
    ///
    /// parity: NAV-039
    #[test]
    fn many_watches_share_the_folders_on_the_way() {
        let root = tempfile::tempdir().expect("a folder");
        for number in 0..50 {
            fs::create_dir_all(root.path().join(format!("P/{number}"))).expect("folders");
        }
        let watches: Vec<_> = (0..50)
            .map(|number| watch(&root.path().join(format!("P/{number}"))))
            .collect();
        let descriptors = watches.iter().flat_map(|(watch, _)| &watch.descriptors);
        let distinct: BTreeSet<_> = descriptors.collect();
        let above = root.path().ancestors().count() - 1;
        assert!(distinct.len() <= 50 + 1 + above, "{}", distinct.len());
        fs::rename(root.path().join("P"), root.path().join("PP")).expect("renamed");
        for (_, moved) in &watches {
            moved.recv_timeout(EVENT_TIMEOUT).expect("each is told");
        }
    }
}
