// SPDX-License-Identifier: AGPL-3.0-only
//! Folder-size metadata of network shares and other GIO locations
//! (PROP-030).
//!
//! Ports `GioSizeProvider` in `v2.0.0:desktop/folder_sizes.py`: only the
//! attributes below are queried, never file contents, and links are not
//! followed. Hard links on these locations are counted once per name. The
//! numbers an SMB server gives its folders are read, to tell the links it
//! follows itself (see [`super::entered`]).

use std::ops::ControlFlow;

use gio::prelude::*;

use super::{FileIdentity, SizeEntry, SizeEntryKind, SizeProvider};
use crate::entry::EntryError;
use crate::location::{is_smb_location, is_smb_server, parent_location};
use crate::transfer::Cancellation;

/// The metadata a scan reads; `id::filesystem` tells a subfolder on
/// another filesystem apart.
const ATTRIBUTES: &str =
    "standard::name,standard::type,standard::size,standard::allocated-size,standard::is-symlink,id::filesystem,\
     unix::device,unix::inode,time::modified,time::modified-usec";

/// The [`SizeProvider`] for `smb://` and other GIO locations. It blocks, so
/// call it on a worker thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct GioSizeProvider;

impl SizeProvider for GioSizeProvider {
    fn inspect(&self, uri: &str, cancel: &Cancellation) -> Result<SizeEntry, EntryError> {
        let file = gio::File::for_uri(uri);
        let info = file.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )?;
        Ok(size_entry(&file, &info))
    }

    fn visit_children(
        &self,
        folder_uri: &str,
        cancel: &Cancellation,
        visit: &mut dyn FnMut(SizeEntry) -> ControlFlow<()>,
    ) -> Result<(), EntryError> {
        let folder = gio::File::for_uri(folder_uri);
        let enumerator = folder.enumerate_children(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )?;
        let visited = visit_all(&enumerator, cancel, visit);
        // Closing only releases the enumerator; it cannot change what was
        // read.
        let _ = enumerator.close(gio::Cancellable::NONE);
        visited
    }

    fn folders_above(&self, uri: &str, cancel: &Cancellation) -> Vec<FileIdentity> {
        folders_above(uri, cancel.cancellable())
    }

    fn capacity(&self, uri: &str, cancel: &Cancellation) -> Option<u64> {
        let size = gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE;
        let info = gio::File::for_uri(uri)
            .query_filesystem_info(size, Some(cancel.cancellable()))
            .ok()?;
        Some(info.attribute_uint64(size)).filter(|size| *size > 0)
    }
}

/// The numbers of the folders above the one at `uri`, up to the top of its
/// SMB share. Empty elsewhere: only an SMB server follows its links, and
/// nothing leads out of the share.
pub(crate) fn folders_above(uri: &str, cancellable: &gio::Cancellable) -> Vec<FileIdentity> {
    let mut above = Vec::new();
    let mut folder = uri.to_owned();
    while is_smb_location(&folder) && !cancellable.is_cancelled() {
        let Some(parent) = parent_location(&folder).filter(|parent| !is_smb_server(parent)) else {
            break;
        };
        above.extend(identity_at(&parent, cancellable));
        folder = parent;
    }
    above
}

/// The number of the folder at `uri` ([`folder_identity`]).
pub(crate) fn identity_at(uri: &str, cancellable: &gio::Cancellable) -> Option<FileIdentity> {
    let info = gio::File::for_uri(uri).query_info(
        "standard::type,standard::is-symlink,unix::device,unix::inode,time::modified,time::modified-usec",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancellable),
    );
    folder_identity(&info.ok()?)
}

/// Passes every remaining item of `enumerator` to `visit`, until it
/// breaks.
fn visit_all(
    enumerator: &gio::FileEnumerator,
    cancel: &Cancellation,
    visit: &mut dyn FnMut(SizeEntry) -> ControlFlow<()>,
) -> Result<(), EntryError> {
    loop {
        if cancel.is_cancelled() {
            return Err(EntryError::Cancelled);
        }
        let Some(info) = enumerator.next_file(Some(cancel.cancellable()))? else {
            return Ok(());
        };
        let entry = size_entry(&enumerator.child(&info), &info);
        if visit(entry).is_break() {
            return Ok(());
        }
    }
}

/// The scan's view of `file` from its queried `info`.
fn size_entry(file: &gio::File, info: &gio::FileInfo) -> SizeEntry {
    let size = if info.has_attribute("standard::size") {
        u64::try_from(info.size()).ok()
    } else {
        None
    };
    let allocated = info
        .has_attribute("standard::allocated-size")
        .then(|| info.attribute_uint64("standard::allocated-size"));
    let filesystem = info
        .attribute_string("id::filesystem")
        .filter(|filesystem| !filesystem.is_empty());
    SizeEntry {
        uri: file.uri().into(),
        name: info.name().to_string_lossy().into_owned(),
        kind: kind_of(info),
        size,
        allocated,
        filesystem: filesystem.map(String::from),
        identity: folder_identity(info),
        is_mount_point: false,
    }
}

/// What an SMB server numbers the folder of `info` with; `None` for a file
/// or a server that numbers nothing. The time of its last change is part of
/// it, so two folders a careless server gives one number are not taken for
/// one.
pub(crate) fn folder_identity(info: &gio::FileInfo) -> Option<FileIdentity> {
    let inode = info.attribute_uint64("unix::inode");
    if inode == 0 || kind_of(info) != SizeEntryKind::Folder {
        return None;
    }
    let changed = info.attribute_uint64("time::modified").wrapping_mul(1_000_000);
    let changed = changed.wrapping_add(u64::from(info.attribute_uint32("time::modified-usec")));
    Some(FileIdentity {
        device: (u64::from(info.attribute_uint32("unix::device")) << 32) ^ changed,
        inode,
    })
}

/// What a queried item is to the scan. A link is a link whatever GIO says
/// its type is.
fn kind_of(info: &gio::FileInfo) -> SizeEntryKind {
    // The typed accessors log a critical warning for an attribute the
    // backend did not report; a missing type is unknown and a missing link
    // flag reads as false.
    let file_type = if info.has_attribute("standard::type") {
        info.file_type()
    } else {
        gio::FileType::Unknown
    };
    let is_symlink = info.boolean("standard::is-symlink");
    // Safety rule PROP-028: a link is never followed, whatever type GIO
    // reports for its target.
    if is_symlink || file_type == gio::FileType::SymbolicLink {
        return SizeEntryKind::Symlink;
    }
    match file_type {
        gio::FileType::Directory | gio::FileType::Mountable => SizeEntryKind::Folder,
        gio::FileType::Regular => SizeEntryKind::File,
        _ => SizeEntryKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Info for an item of `file_type`, filled in by hand.
    fn info(file_type: gio::FileType) -> gio::FileInfo {
        let info = gio::FileInfo::new();
        info.set_file_type(file_type);
        info.set_name("item");
        info
    }

    /// parity: PROP-030
    #[test]
    fn shares_are_folders_and_links_are_never_folders() {
        let link_to_folder = info(gio::FileType::Directory);
        link_to_folder.set_is_symlink(true);

        assert_eq!(kind_of(&info(gio::FileType::Mountable)), SizeEntryKind::Folder);
        assert_eq!(kind_of(&link_to_folder), SizeEntryKind::Symlink);
        assert_eq!(kind_of(&info(gio::FileType::Special)), SizeEntryKind::Other);
        assert_eq!(kind_of(&info(gio::FileType::Regular)), SizeEntryKind::File);
    }

    /// parity: PROP-030, PROP-028
    #[test]
    fn a_size_the_backend_does_not_report_stays_unknown() {
        let file = gio::File::for_path("/share/item");
        let reported = info(gio::FileType::Regular);
        reported.set_size(12);
        reported.set_attribute_string("id::filesystem", "smb-share:server=nas,share=work");

        let unreported = size_entry(&file, &info(gio::FileType::Regular));
        let known = size_entry(&file, &reported);

        assert_eq!(unreported.size, None);
        assert_eq!(unreported.filesystem, None);
        assert_eq!(known.size, Some(12));
        assert_eq!(
            known.filesystem.as_deref(),
            Some("smb-share:server=nas,share=work")
        );
    }
}
