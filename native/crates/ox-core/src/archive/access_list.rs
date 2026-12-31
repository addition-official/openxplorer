// SPDX-License-Identifier: AGPL-3.0-only
//! The group and the access list (POSIX ACL) of an archive that is written
//! anew. Its mode speaks of the group, so a new file with the same mode but
//! the user's main group would let that one in instead. The list says what
//! single users and groups may do with it.
//!
//! With such a list the group part of the mode is not what the owning group
//! may do but the most anybody but the owner may. A new file with the mode
//! alone would give all of that to the owning group, and to a user the list
//! shuts out what everybody else has. So the list goes along, or the change
//! is refused.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::MetadataExt as _;

use rustix::fs::Gid;
use rustix::io::Errno;
use xattr::FileExt as _;

/// Where the kernel keeps it.
const ATTRIBUTE: &str = "system.posix_acl_access";
/// The version of its form, `POSIX_ACL_XATTR_VERSION`, in its first four
/// bytes. Entries follow: whom each is for, what they may do, and an id.
const VERSION: [u8; 4] = 2_u32.to_le_bytes();
const ENTRY_BYTES: usize = 8;
/// Whom an entry is for, of those the mode shows too.
const OWNER: u16 = 0x01;
const OWNING_GROUP: u16 = 0x04;
const MASK: u16 = 0x10;
const OTHERS: u16 = 0x20;

/// The access list of a file that has one, as the kernel gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AccessList(Vec<u8>);

impl AccessList {
    /// That of `file`; `None` when it has only a mode, as everywhere on a
    /// file system without access lists.
    ///
    /// # Errors
    ///
    /// When the file may have one that cannot be read.
    pub(super) fn of(file: &File) -> Result<Option<Self>> {
        match file.get_xattr(ATTRIBUTE) {
            Ok(list) => Ok(list.map(Self)),
            Err(error) if is_unsupported(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The list for a file of the mode `mode`, and that mode: the same but
    /// for the entries the mode shows. Without `keeps_group` the file
    /// belongs to another group, which gets nothing as the owning one, and
    /// the members of the old one now count among all others.
    fn with_mode(&self, mut mode: u32, keeps_group: bool) -> Result<(Vec<u8>, u32)> {
        let mut list = self.0.clone();
        let entries = list.strip_prefix(&VERSION).unwrap_or_default();
        let (entries, rest) = entries.as_chunks::<ENTRY_BYTES>();
        if entries.is_empty() || !rest.is_empty() {
            return Err(ErrorKind::InvalidData.into());
        }
        let (entries, _) = list[VERSION.len()..].as_chunks_mut::<ENTRY_BYTES>();
        let mut entries: Vec<(u16, &mut [u8])> = entries
            .iter_mut()
            .map(|entry| (u16::from_le_bytes([entry[0], entry[1]]), &mut entry[2..4]))
            .collect();
        let has_mask = entries.iter().any(|(whom, _)| *whom == MASK);
        if !keeps_group {
            let group = entries.iter().find(|(whom, _)| *whom == OWNING_GROUP);
            let group = group.map_or(0, |(_, rights)| u32::from(rights[0]));
            mode &= !0o7 | (group & (mode >> 3));
            if !has_mask {
                mode &= !0o70;
            }
        }
        for (whom, rights) in &mut entries {
            let shown = match *whom {
                OWNER => mode >> 6,
                OWNING_GROUP if !keeps_group => 0,
                OWNING_GROUP if !has_mask => mode >> 3,
                MASK => mode >> 3,
                OTHERS => mode,
                _ => continue,
            };
            // Three bits.
            rights.copy_from_slice(&[(shown & 0o7) as u8, 0]);
        }
        Ok((list, mode))
    }
}

/// Gives `file`, which only the user can access so far, the group and the
/// access list `list` of the file `previous` whose place it takes, and
/// returns the mode it gets instead of `mode`, the same where the group is.
/// A list is set together with that mode, so it never allows more in
/// between. A file that takes the place of one without a list gets none
/// either: a new file has one where its folder says so.
///
/// # Errors
///
/// When the list cannot be set; the file then allows no more than before.
/// A group the system does not allow is no error.
pub(super) fn carry_over(list: Option<&AccessList>, previous: &File, file: &File, mode: u32) -> Result<u32> {
    let keeps_group = keep_group(previous, file)?;
    let Some(list) = list else {
        if AccessList::of(file)?.is_some() {
            file.remove_xattr(ATTRIBUTE)?;
        }
        return Ok(if keeps_group { mode } else { without_group(mode) });
    };
    let (list, mode) = list.with_mode(mode, keeps_group)?;
    file.set_xattr(ATTRIBUTE, &list)?;
    Ok(mode)
}

/// Gives `file` the group of `previous`; false when it has another one all
/// the same. Only its members can give a file to a group, and a file system
/// without owners may refuse it or ignore it.
fn keep_group(previous: &File, file: &File) -> Result<bool> {
    let group = previous.metadata()?.gid();
    if file.metadata()?.gid() == group {
        return Ok(true);
    }
    let _ = rustix::fs::fchown(file, None, Some(Gid::from_raw(group)));
    Ok(file.metadata()?.gid() == group)
}

/// `mode` for a file that now belongs to another group. That one had what
/// all others have, and the old one's members count among these now: both
/// get only what both had.
fn without_group(mode: u32) -> u32 {
    let both = (mode >> 3) & mode & 0o7;
    (mode & !0o77) | (both << 3) | both
}

/// Whether `error` says that the file system has no access lists.
fn is_unsupported(error: &Error) -> bool {
    [Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS]
        .iter()
        .any(|errno| error.raw_os_error() == Some(errno.raw_os_error()))
}

#[cfg(test)]
mod tests;
