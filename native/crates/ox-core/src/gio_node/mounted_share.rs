// SPDX-License-Identifier: AGPL-3.0-only
//! Files on a share the system mounted (OPS-022).
//!
//! A share mounted by the kernel (CIFS, NFS) or by FUSE (sshfs) has ordinary
//! paths, but every call on one waits for the server, and nothing ends that
//! call: GIO's cancellable is only looked at between two of them. So these
//! files are read, copied and looked at on the helper thread a cancelled
//! operation can leave behind, as files `GVfs` opens from a server are
//! ([`super::leaving`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{leaving, GioNode};
use crate::transfer::{Cancellation, TransferError};

/// How long what the mount table said of a folder is taken as it was: a
/// folder's files are copied one after another.
const REMEMBERED: Duration = Duration::from_secs(2);

/// How many folders are remembered: those a copy goes from and to.
const FOLDERS: usize = 4;

/// A folder, whether it is on a mounted share, and when that was read.
type Known = (PathBuf, bool, Instant);

thread_local! {
    static KNOWN: RefCell<Vec<Known>> = const { RefCell::new(Vec::new()) };
}

/// Whether the mount table places `path` on a network share. The path is
/// not read.
pub(super) fn is_on_mounted_share(path: &Path) -> bool {
    let folder = path.parent().unwrap_or(path);
    KNOWN.with_borrow_mut(|known| {
        known.retain(|(_, _, read)| read.elapsed() < REMEMBERED);
        if let Some((_, is_share, _)) = known.iter().find(|(path, ..)| path == folder) {
            return *is_share;
        }
        let is_share = look(folder);
        if known.len() == FOLDERS {
            known.remove(0);
        }
        known.push((folder.to_owned(), is_share, Instant::now()));
        is_share
    })
}

/// What the mount table says of `folder`.
fn look(folder: &Path) -> bool {
    #[cfg(test)]
    if silent::is_below(folder) {
        return true;
    }
    crate::drive::is_on_network_mount(folder)
}

impl GioNode {
    /// What `ask` finds out about this item, or does to it. On a mounted
    /// share it runs on the helper, and the user's `cancel` leaves it.
    ///
    /// # Errors
    ///
    /// Whatever `ask` returns, and [`TransferError::Cancelled`].
    pub(super) fn unless_left<T: Send + 'static>(
        &self,
        cancel: Option<&Cancellation>,
        ask: impl FnOnce(&Self, Option<&Cancellation>) -> Result<T, TransferError> + Send + 'static,
    ) -> Result<T, TransferError> {
        let on_share = || self.local_path().is_some_and(|path| is_on_mounted_share(&path));
        let Some(cancel) = cancel.filter(|_| on_share()) else {
            return ask(self, cancel);
        };
        cancel.check()?;
        let node = Self::from_file(self.file.clone());
        leaving::wait_until_left(cancel, &mut |_, _| {}, move |cancel, _| {
            #[cfg(test)]
            silent::wait(&node);
            ask(&node, Some(cancel))
        })
    }
}

/// Tests' stand-in for a mounted share whose server stops answering.
#[cfg(test)]
pub(crate) mod silent {
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::GioNode;

    /// A share's folder, and whether its server is silent.
    static SHARES: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

    /// The longest a call waits, so a test fails rather than hangs.
    const LONGEST: Duration = Duration::from_secs(30);

    fn with_shares<R>(act: impl FnOnce(&mut Vec<(PathBuf, bool)>) -> R) -> R {
        act(&mut SHARES.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Takes `folder` for a mounted share whose server is `silent`.
    pub(crate) fn set(folder: &Path, silent: bool) {
        with_shares(|shares| {
            shares.retain(|(share, _)| share != folder);
            shares.push((folder.to_owned(), silent));
        });
    }

    pub(super) fn is_below(path: &Path) -> bool {
        with_shares(|shares| shares.iter().any(|(share, _)| path.starts_with(share)))
    }

    /// Waits while the server of `node` is silent, as a call on it does.
    pub(crate) fn wait(node: &GioNode) {
        let Some(path) = node.local_path() else { return };
        let started = Instant::now();
        let is_silent = || {
            with_shares(|shares| {
                shares
                    .iter()
                    .any(|(share, silent)| *silent && path.starts_with(share))
            })
        };
        while is_silent() && started.elapsed() < LONGEST {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::transfer::{ConflictPolicy, Node, Operation, TransferEngine};

    fn names(folder: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder).expect("listed");
        entries
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    /// Cancel ends a copy to, and from, a mounted share whose server went
    /// silent, and the unfinished copy goes once the server is back.
    ///
    /// parity: OPS-022, XFER-002
    #[test]
    fn cancel_ends_a_copy_on_a_mounted_share_that_went_silent() {
        for to_share in [true, false] {
            let root = tempfile::tempdir().expect("a folder");
            let (from, to) = (root.path().join("from"), root.path().join("to"));
            std::fs::create_dir(&from).expect("made");
            std::fs::create_dir(&to).expect("made");
            let film = from.join("film.bin");
            std::fs::write(&film, vec![7_u8; 400_000]).expect("written");
            let share = if to_share { to.clone() } else { from.clone() };
            silent::set(&share, false);
            let cancel = Cancellation::new();
            let factory = Arc::new(|uri: &str| Ok(Box::new(GioNode::new(uri)) as Box<dyn Node>));
            let (silenced, cancelled) = (share.clone(), cancel.clone());
            let mut engine = TransferEngine::new(factory).with_progress(move |progress| {
                // The file is about to be copied.
                if progress.bytes.is_some_and(|bytes| bytes.file_started) {
                    silent::set(&silenced, true);
                    let cancel = cancelled.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(200));
                        cancel.cancel();
                    });
                }
            });
            let destination = crate::location::file_uri(&to);
            let operation = Operation::Copy {
                destination_folder: &destination,
                policy: ConflictPolicy::Skip,
            };
            let started = Instant::now();

            let result = engine.run(operation, &[crate::location::file_uri(&film)], &cancel);

            let took = started.elapsed();
            silent::set(&share, false);
            let result = result.expect("the run is accepted");
            assert!(result.cancelled, "to the share: {to_share}, {result:?}");
            assert!(
                took < Duration::from_secs(15),
                "to the share: {to_share}, it took {took:?}"
            );
            while !names(&to).is_empty() {
                assert!(
                    started.elapsed() < Duration::from_mins(1),
                    "the staging stayed: {:?}",
                    names(&to)
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(film.exists());
        }
    }
}
