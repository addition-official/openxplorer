// SPDX-License-Identifier: AGPL-3.0-only
//! What a scan already counted, so nothing leads it round in circles
//! (PROP-028).
//!
//! An SMB server follows its own symbolic links and shows them as folders.
//! On a shared system drive `proc/1/root` is the whole drive again, and a
//! link to a folder above leads back up: a scan that enters them never ends
//! and counts the same files over and over. The server's file numbers tell
//! such a folder: it is one above the scanned folder, or one the scan has
//! been in.

use std::collections::HashSet;

use super::{FileIdentity, SizeEntry, SizeProvider};
use crate::transfer::Cancellation;

/// The folders a scan has been in or may not go back to, and what its drive
/// can hold.
#[derive(Debug)]
pub(super) struct Entered {
    folders: HashSet<FileIdentity>,
    capacity: Option<u64>,
}

impl Entered {
    /// For a scan of `root`, with the folders above it.
    pub(super) fn from(
        provider: &dyn SizeProvider,
        root: &SizeEntry,
        uri: &str,
        cancel: &Cancellation,
    ) -> Self {
        let mut folders: HashSet<FileIdentity> = provider.folders_above(uri, cancel).into_iter().collect();
        folders.extend(root.identity);
        Self {
            folders,
            capacity: provider.capacity(uri, cancel),
        }
    }

    /// Whether the scan goes into the listed folder `entry`; not a second
    /// time, nor back up. A folder without a number is always entered.
    pub(super) fn enters(&mut self, entry: &SizeEntry) -> bool {
        entry
            .identity
            .is_none_or(|identity| self.folders.insert(identity))
    }

    /// Whether a file can really have `bytes` bytes: `proc/kcore` claims
    /// 128 TB, more than its whole drive holds.
    pub(super) fn can_hold(&self, bytes: u64) -> bool {
        self.capacity.is_none_or(|capacity| bytes <= capacity)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ops::ControlFlow;

    use super::super::{DiskUsageScan, FolderSizeScan, SizeEntryKind};
    use super::*;
    use crate::entry::EntryError;

    /// The top folder of the share, which `proc/self/root` is again.
    const DRIVE: u64 = 1;

    /// A system drive shared by a server that follows its links: `proc` and
    /// `home/ana`, whose `top` is the drive again and `self` the folder
    /// itself, and `proc/kcore`, which claims more than the drive holds.
    #[derive(Debug, Default)]
    struct SystemDrive {
        listed: Cell<u32>,
    }

    fn entry(uri: &str, kind: SizeEntryKind, size: u64, inode: u64) -> SizeEntry {
        SizeEntry {
            uri: uri.to_owned(),
            name: uri.rsplit('/').next().unwrap_or_default().to_owned(),
            kind,
            size: Some(size),
            allocated: Some(size),
            filesystem: None,
            identity: (kind == SizeEntryKind::Folder).then_some(FileIdentity { device: 7, inode }),
            is_mount_point: false,
        }
    }

    impl SizeProvider for SystemDrive {
        fn inspect(&self, uri: &str, _cancel: &Cancellation) -> Result<SizeEntry, EntryError> {
            let inode = if uri.ends_with("/proc") { 2 } else { 4 };
            Ok(entry(uri, SizeEntryKind::Folder, 0, inode))
        }

        fn visit_children(
            &self,
            folder: &str,
            _cancel: &Cancellation,
            visit: &mut dyn FnMut(SizeEntry) -> ControlFlow<()>,
        ) -> Result<(), EntryError> {
            self.listed.set(self.listed.get() + 1);
            assert!(self.listed.get() < 50, "the scan goes round in circles");
            let file = SizeEntryKind::File;
            let items: &[(&str, SizeEntryKind, u64, u64)] = match folder.rsplit('/').next() {
                Some("drive" | "root" | "top") => &[
                    ("proc", SizeEntryKind::Folder, 0, 2),
                    ("home", SizeEntryKind::Folder, 0, 4),
                ],
                Some("proc") => &[("self", SizeEntryKind::Folder, 0, 3), ("kcore", file, 1 << 47, 0)],
                Some("self") if folder.ends_with("proc/self") => {
                    &[("root", SizeEntryKind::Folder, 0, DRIVE), ("status", file, 0, 0)]
                }
                _ => &[
                    ("self", SizeEntryKind::Folder, 0, 4),
                    ("top", SizeEntryKind::Folder, 0, DRIVE),
                    ("notes.txt", file, 100, 0),
                ],
            };
            for (name, kind, size, inode) in items {
                if visit(entry(&format!("{folder}/{name}"), *kind, *size, *inode)).is_break() {
                    break;
                }
            }
            Ok(())
        }

        fn folders_above(&self, _uri: &str, _cancel: &Cancellation) -> Vec<FileIdentity> {
            vec![FileIdentity {
                device: 7,
                inode: DRIVE,
            }]
        }

        fn capacity(&self, _uri: &str, _cancel: &Cancellation) -> Option<u64> {
            Some(1 << 40)
        }
    }

    /// parity: PROP-028
    #[test]
    fn a_shared_system_drive_is_not_counted_in_circles() {
        for (folder, bytes, files) in [("proc", 0, 1), ("home", 100, 1)] {
            let uri = format!("smb://nas/drive/{folder}");
            let cancel = Cancellation::new();

            let drive = SystemDrive::default();
            let size = FolderSizeScan::new(&drive).run(&uri, &cancel, |_| {}).unwrap();
            assert_eq!((size.bytes, size.files), (bytes, files), "{folder}");
            assert!(size.skipped >= 2, "{folder}: what was left out is told");

            let drive = SystemDrive::default();
            let tree = DiskUsageScan::new(&drive).run(&uri, &cancel, |_| {}).unwrap();
            assert_eq!(tree.root.bytes, bytes, "{folder}");
            assert!(tree.root.partial, "{folder}");
        }
    }
}
