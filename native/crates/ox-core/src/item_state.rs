// SPDX-License-Identifier: AGPL-3.0-only
//! What an item was like at one moment, with everything inside it, so a later
//! look tells whether anything changed: a digest of names, types, sizes,
//! dates and link targets.

use std::path::{Path, PathBuf};

use gio::prelude::*;
use sha2::{Digest, Sha256};

/// The deepest folder looked into.
const MAX_DEPTH: usize = 128;

/// What of an item is read for its state.
pub(crate) struct Reading {
    /// The attributes read of each item, its name first.
    pub(crate) attributes: &'static str,
    /// Set, what a link leads to counts as well, but a target it refuses has
    /// no state; else a link is only itself.
    pub(crate) refused_targets: Option<fn(&Path) -> bool>,
    /// The most items looked at; one with more inside it has no state.
    pub(crate) max_items: usize,
}

/// The digest of `file` and everything inside it; `None` when that cannot be
/// told.
pub(crate) fn state_of(file: &gio::File, reading: &Reading) -> Option<[u8; 32]> {
    // The folder that holds the item counts as walked, as when it is added.
    let folder = file.parent().and_then(|folder| folder.path());
    let folder = folder.and_then(|folder| folder.canonicalize().ok());
    let mut state = State {
        reading,
        digest: Sha256::new(),
        items: 0,
        walked: folder.into_iter().collect(),
    };
    state.add_item(file, 0)?;
    Some(state.digest.finalize().into())
}

/// The digest of an item while it is walked, in the way it is added to an
/// archive (`archive::create::plan`).
struct State<'a> {
    reading: &'a Reading,
    digest: Sha256,
    items: usize,
    /// The real paths of the folders being walked, so a link back up is not
    /// followed.
    walked: Vec<PathBuf>,
}

impl State<'_> {
    /// Adds what `file` is, then what it leads to or holds.
    fn add_item(&mut self, file: &gio::File, depth: usize) -> Option<()> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let info = file
            .query_info(self.reading.attributes, flags, gio::Cancellable::NONE)
            .ok()?;
        self.add(file, &info, depth)
    }

    /// Adds what `info` says of `file`, then what it leads to, or each item
    /// inside it by name.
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
        match info.file_type() {
            gio::FileType::Directory => self.add_children(file, depth),
            gio::FileType::SymbolicLink => self.add_target(file, depth),
            _ => Some(()),
        }
    }

    /// Adds what the link `link` leads to. One that leads nowhere or back up,
    /// or is on a share, is never in the archive.
    fn add_target(&mut self, link: &gio::File, depth: usize) -> Option<()> {
        let Some(is_refused) = self.reading.refused_targets else {
            return Some(());
        };
        let path = link.path().filter(|_| link.has_uri_scheme("file"));
        let Some(target) = path.and_then(|path| path.canonicalize().ok()) else {
            self.digest.update(b"nowhere");
            return Some(());
        };
        if self.walked.iter().any(|walked| walked.starts_with(&target)) {
            self.digest.update(b"loop");
            return Some(());
        }
        if is_refused(&target) {
            return None;
        }
        self.add_item(&gio::File::for_path(target), depth + 1)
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
        let depth_walked = self.walked.len();
        let real = folder.path().and_then(|path| path.canonicalize().ok());
        self.walked.extend(real);
        for child in children {
            self.add(&folder.child(child.name()), &child, depth + 1)?;
        }
        self.walked.truncate(depth_walked);
        Some(())
    }
}
