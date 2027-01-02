// SPDX-License-Identifier: AGPL-3.0-only
//! Who may use a local folder, and what other programs noted on it: its
//! group, mode, access lists (POSIX ACLs) and `user.*` attributes, such as
//! color tags. A file's are copied with the file; a folder is made anew, as
//! a copy of another one or by Undo of a merge that removed it, and would
//! otherwise be open to everybody and have lost its tags.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;

use rustix::fs::Gid;
use xattr::FileExt as _;

use super::modes::{open_directory_nofollow, set_mode, PRIVATE_DIRECTORY_MODE};

/// Where the kernel keeps a folder's own access list and the one new items
/// in it get.
const ACCESS_LISTS: [&str; 2] = ["system.posix_acl_access", "system.posix_acl_default"];

/// What other programs note on a folder.
const USER_ATTRIBUTES: &[u8] = b"user.";

/// The permission bits of the owning group.
const GROUP_RIGHTS: u32 = 0o070;

/// The set-group-ID bit: what is made in such a folder gets its group.
pub(crate) const SET_GROUP_ID: u32 = 0o2000;

/// Who may use a folder, and what is noted on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FolderAccess {
    mode: u32,
    group: u32,
    /// Its access lists and `user.*` attributes.
    attributes: Vec<(OsString, Vec<u8>)>,
}

impl FolderAccess {
    /// That of the folder at `path`; `None` when it cannot be read.
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let folder = open_directory_nofollow(path).ok()?;
        let metadata = folder.metadata().ok()?;
        Some(Self {
            mode: metadata.mode() & 0o7777,
            group: metadata.gid(),
            attributes: attributes_of(&folder, |name| {
                is_user_attribute(name) || ACCESS_LISTS.iter().any(|list| name == *list)
            }),
        })
    }

    /// Makes the folder `path`, which must not be there, for the same people
    /// as this one: it is the owner's alone until it has all of it. What the
    /// drive does not take is left out, and never lets anybody else in.
    ///
    /// # Errors
    ///
    /// When the folder cannot be made.
    pub(crate) fn make_folder(&self, path: &Path) -> std::io::Result<()> {
        DirBuilder::new().mode(PRIVATE_DIRECTORY_MODE).create(path)?;
        let folder = open_directory_nofollow(path)?;
        let mut mode = self.mode;
        let has_group = folder
            .metadata()
            .is_ok_and(|metadata| metadata.gid() == self.group)
            || rustix::fs::fchown(&folder, None, Some(Gid::from_raw(self.group))).is_ok();
        let mut has_lists = true;
        for list in ACCESS_LISTS {
            match self.attributes.iter().find(|(name, _)| name == list) {
                Some((_, value)) => has_lists &= folder.set_xattr(list, value).is_ok(),
                // One the folder around it gave it.
                None => drop(folder.remove_xattr(list)),
            }
        }
        if !has_group || !has_lists {
            // These rights were another group's, or the most of a list.
            mode &= !GROUP_RIGHTS;
        }
        // The folder is there, and the owner's alone should this fail.
        let _ = set_mode(&folder, mode);
        for (name, value) in self.attributes.iter().filter(|(name, _)| is_user_attribute(name)) {
            let _ = folder.set_xattr(name, value);
        }
        Ok(())
    }
}

/// Copies what other programs noted on the folder `source`, such as its color
/// tags, to its copy `target`, as a file's are copied with it; what cannot be
/// read or the drive does not take is left out, as for a file.
pub(crate) fn copy_user_attributes(source: &Path, target: &Path) {
    let (Ok(source), Ok(target)) = (open_directory_nofollow(source), open_directory_nofollow(target)) else {
        return;
    };
    for (name, value) in attributes_of(&source, is_user_attribute) {
        let _ = target.set_xattr(name, &value);
    }
}

/// The attributes of `folder` whose names are `wanted`.
fn attributes_of(folder: &File, wanted: impl Fn(&OsStr) -> bool) -> Vec<(OsString, Vec<u8>)> {
    let names = folder.list_xattr().into_iter().flatten();
    names
        .filter(|name| wanted(name))
        .filter_map(|name| {
            let value = folder.get_xattr(&name).ok()??;
            Some((name, value))
        })
        .collect()
}

fn is_user_attribute(name: &OsStr) -> bool {
    name.as_bytes().starts_with(USER_ATTRIBUTES)
}
