// SPDX-License-Identifier: AGPL-3.0-only
//! What an item was like at one moment, with everything inside it, so a later
//! look tells whether anything changed: a digest of names, types, sizes,
//! dates and link targets.

use gio::prelude::*;
use sha2::{Digest, Sha256};

/// The deepest folder looked into.
const MAX_DEPTH: usize = 128;

/// What of an item is read for its state.
pub(crate) struct Reading {
    /// The attributes read of each item, its name first.
    pub(crate) attributes: &'static str,
    /// The most items looked at; one with more inside it has no state.
    pub(crate) max_items: usize,
}

/// The digest of `file` and everything inside it; `None` when that cannot be
/// told. A link is only itself, never what it leads to.
pub(crate) fn state_of(file: &gio::File, reading: &Reading) -> Option<[u8; 32]> {
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let info = file
        .query_info(reading.attributes, flags, gio::Cancellable::NONE)
        .ok()?;
    let mut state = State {
        reading,
        digest: Sha256::new(),
        items: 0,
    };
    state.add(file, &info, 0)?;
    Some(state.digest.finalize().into())
}

/// The digest of an item while it is walked.
struct State<'a> {
    reading: &'a Reading,
    digest: Sha256,
    items: usize,
}

impl State<'_> {
    /// Adds what `info` says of `file`, then each item inside it by name.
    fn add(&mut self, file: &gio::File, info: &gio::FileInfo, depth: usize) -> Option<()> {
        use std::os::unix::ffi::OsStrExt;

        self.items += 1;
        if depth > MAX_DEPTH || self.items > self.reading.max_items {
            return None;
        }
        let name = info.name();
        let name = name.as_os_str().as_bytes();
        self.digest.update((name.len() as u64).to_le_bytes());
        self.digest.update(name);
        for attribute in self.reading.attributes.split(',').skip(1) {
            let value = info.attribute_as_string(attribute.trim());
            self.digest.update(value.as_deref().unwrap_or("-").as_bytes());
            self.digest.update([0]);
        }
        if info.file_type() == gio::FileType::Directory {
            return self.add_children(file, depth);
        }
        Some(())
    }

    /// Adds each item inside `folder`.
    fn add_children(&mut self, folder: &gio::File, depth: usize) -> Option<()> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let listing = folder
            .enumerate_children(self.reading.attributes, flags, gio::Cancellable::NONE)
            .ok()?;
        let mut children = Vec::new();
        while let Some(child) = listing.next_file(gio::Cancellable::NONE).ok()? {
            children.push(child);
        }
        children.sort_by_key(gio::FileInfo::name);
        self.digest.update((children.len() as u64).to_le_bytes());
        for child in children {
            self.add(&folder.child(child.name()), &child, depth + 1)?;
        }
        Some(())
    }
}
