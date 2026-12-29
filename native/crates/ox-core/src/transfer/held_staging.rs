// SPDX-License-Identifier: AGPL-3.0-only
//! Finding a local staging folder again when it is no longer where the
//! engine made it: another program renamed or moved the destination folder,
//! or a folder around it, while an item was copied into it.
//!
//! The engine keeps the folder open, by a descriptor that only names it
//! (`O_PATH`), so the kernel says where that very folder is now. Nothing is
//! searched for by name. The path it gives is used only while the folder
//! there is the one made, by device and inode, and removing it checks the
//! same again ([`Node::delete_staging`]), so another folder is never
//! touched. A folder that was copied to another drive and removed here is
//! gone: the copy is the other program's, and is left alone.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags};

use super::modes::path_for_unix_modes;
use super::node::{ItemIdentity, Node};

/// A staging folder the engine made, kept open.
#[derive(Debug)]
pub(crate) struct HeldStaging {
    folder: File,
    made: ItemIdentity,
}

/// Where a staging folder is now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum StagingNow {
    /// At this URI.
    At(String),
    /// Nowhere: another program removed it.
    Gone,
    /// It cannot be told.
    Unknown,
}

impl HeldStaging {
    /// Keeps the local folder at `node`, which the engine made as `made`;
    /// `None` when that is not certainly the folder there.
    pub(crate) fn of(node: &dyn Node, made: Option<ItemIdentity>) -> Option<Self> {
        let made = made?;
        let path = path_for_unix_modes(node)?;
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder = File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
        let now = folder.metadata().ok()?;
        ((now.dev(), now.ino()) == (made.device, made.inode)).then_some(Self { folder, made })
    }

    /// Where the folder is now, as the kernel names it.
    pub(crate) fn place(&self) -> StagingNow {
        let link = format!("/proc/self/fd/{}", self.folder.as_raw_fd());
        let Ok(path) = std::fs::read_link(link) else {
            return StagingNow::Unknown;
        };
        if self.is_at(&path) {
            return StagingNow::At(crate::location::file_uri(&path));
        }
        // How the kernel names a folder that was removed.
        if path.as_os_str().as_bytes().ends_with(b" (deleted)") {
            return StagingNow::Gone;
        }
        StagingNow::Unknown
    }

    /// Whether the folder at `path` is this one.
    fn is_at(&self, path: &Path) -> bool {
        path.is_absolute()
            && std::fs::symlink_metadata(path)
                .is_ok_and(|now| (now.dev(), now.ino()) == (self.made.device, self.made.inode))
    }
}

#[cfg(test)]
mod tests {
    use super::super::modes::secure_local_staging;
    use super::*;
    use crate::gio_node::GioNode;
    use crate::location::file_uri;

    /// The folder is found under its new address after a folder around it
    /// got another name, is never taken for another folder at the old
    /// address, and is known to be gone once it is removed.
    ///
    /// parity: XFER-002, XFER-003
    #[test]
    fn a_held_folder_is_found_where_it_is_now() {
        let temp = tempfile::tempdir().unwrap();
        let (old, new) = (temp.path().join("R"), temp.path().join("R 2 (deleted)"));
        let made = old.join(".winspace-transfer-0.part");
        std::fs::create_dir_all(&made).unwrap();
        let node = GioNode::new(&file_uri(&made));
        let identity = secure_local_staging(&node).unwrap();
        let held = HeldStaging::of(&node, identity).expect("a local folder");
        assert_eq!(held.place(), StagingNow::At(file_uri(&made)));

        std::fs::rename(&old, &new).unwrap();
        std::fs::create_dir_all(&made).unwrap();
        let now = new.join(".winspace-transfer-0.part");
        assert_eq!(held.place(), StagingNow::At(file_uri(&now)));
        assert!(
            HeldStaging::of(&node, identity).is_none(),
            "another folder at the old address"
        );

        std::fs::remove_dir(&now).unwrap();
        assert_eq!(held.place(), StagingNow::Gone);
    }
}
