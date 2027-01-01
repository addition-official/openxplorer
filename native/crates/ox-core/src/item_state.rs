// SPDX-License-Identifier: AGPL-3.0-only
//! What an item was like at one moment, with everything inside it, so a later
//! look tells whether anything changed: a digest of names, types, sizes,
//! dates and link targets.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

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

/// How far a look goes, besides its [`Reading`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Reach {
    /// Only the item itself, nothing inside it.
    pub(crate) is_shallow: bool,
    /// When to give up.
    pub(crate) until: Option<Instant>,
    /// The items inside it that are looked at on their own.
    pub(crate) apart: Arc<Apart>,
}

/// Items chosen together with a folder they are inside, as a search finds
/// them. Each is looked at on its own, and goes before or after its folder,
/// so the folder's state leaves it out, and what its going changes there: the
/// date of the folder it was in.
#[derive(Debug, Default)]
pub(crate) struct Apart {
    items: HashSet<String>,
    /// The folders those are directly in.
    holding: HashSet<String>,
    /// Those that went: another item at the place of one is no part of what
    /// was chosen.
    gone: Mutex<HashSet<String>>,
}

/// The address of `uri` as GIO writes it.
fn address(uri: &str) -> String {
    gio::File::for_uri(uri).uri().to_string()
}

impl Apart {
    /// Those of `uris` that are inside another one of them.
    pub(crate) fn of<'a>(uris: impl Iterator<Item = &'a str>) -> Self {
        let chosen: HashSet<String> = uris.map(address).collect();
        let mut apart = Self::default();
        if chosen.len() < 2 {
            return apart;
        }
        for uri in &chosen {
            let folders = std::iter::successors(gio::File::for_uri(uri).parent(), gio::File::parent);
            let mut folders = folders.map(|folder| folder.uri().to_string());
            let Some(parent) = folders.next() else {
                continue;
            };
            if chosen.contains(&parent) || folders.any(|folder| chosen.contains(&folder)) {
                apart.items.insert(uri.clone());
                apart.holding.insert(parent);
            }
        }
        apart
    }

    /// Notes that the app deleted the item at `uri`.
    pub(crate) fn went(&self, uri: &str) {
        if !self.items.is_empty() {
            let mut gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
            gone.insert(address(uri));
        }
    }

    /// Whether one of them is directly in the folder at `uri`.
    pub(crate) fn is_holding(&self, uri: &str) -> bool {
        !self.holding.is_empty() && self.holding.contains(&address(uri))
    }

    fn leaves_out(&self, file: &gio::File) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let uri = file.uri();
        let gone = self.gone.lock().unwrap_or_else(PoisonError::into_inner);
        self.items.contains(uri.as_str()) && !gone.contains(uri.as_str())
    }
}

/// What a look at an item and everything inside it found.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look {
    pub(crate) digest: [u8; 32],
    /// Whether a file in it has more names (hard links), whose going changes
    /// it.
    pub(crate) has_hard_links: bool,
    /// The latest time anything in it was changed, in seconds and nanoseconds
    /// since the Unix epoch, where the drive says.
    pub(crate) changed: Option<(u64, u32)>,
}

/// The digest of `file` and everything inside it; `None` when that cannot be
/// told.
pub(crate) fn state_of(file: &gio::File, reading: &Reading) -> Option<[u8; 32]> {
    look_at(file, reading, &Reach::default()).map(|look| look.digest)
}

/// [`state_of`] as far as `reach` goes.
pub(crate) fn look_at(file: &gio::File, reading: &Reading, reach: &Reach) -> Option<Look> {
    // The folder that holds the item counts as walked, as when it is added.
    let folder = file.parent().and_then(|folder| folder.path());
    let folder = folder.and_then(|folder| folder.canonicalize().ok());
    let mut state = State {
        reading,
        reach,
        digest: Sha256::new(),
        items: 0,
        has_hard_links: false,
        changed: None,
        walked: folder.into_iter().collect(),
    };
    state.add_item(file, 0)?;
    Some(Look {
        digest: state.digest.finalize().into(),
        has_hard_links: state.has_hard_links,
        changed: state.changed,
    })
}

/// The digest of an item while it is walked, in the way it is added to an
/// archive (`archive::create::plan`).
struct State<'a> {
    reading: &'a Reading,
    reach: &'a Reach,
    digest: Sha256,
    items: usize,
    has_hard_links: bool,
    changed: Option<(u64, u32)>,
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
        if self.reach.until.is_some_and(|until| Instant::now() > until) {
            return None;
        }
        let is_folder = info.file_type() == gio::FileType::Directory;
        self.has_hard_links |= !is_folder && info.attribute_uint32("unix::nlink") > 1;
        let changed = info.attribute_uint64("time::changed");
        if changed > 0 {
            let changed = (changed, info.attribute_uint32("time::changed-nsec"));
            self.changed = self.changed.max(Some(changed));
        }
        let loses_items = is_folder && self.reach.apart.is_holding(&file.uri());
        let name = info.name();
        let name = name.as_os_str().as_bytes();
        self.digest.update((name.len() as u64).to_le_bytes());
        self.digest.update(name);
        for attribute in self.reading.attributes.split(',').skip(1).map(str::trim) {
            if loses_items && (attribute.starts_with("time::") || attribute == "standard::size") {
                continue;
            }
            let value = info.attribute_as_string(attribute);
            self.digest.update(value.as_deref().unwrap_or("-").as_bytes());
            self.digest.update([0]);
        }
        if self.reach.is_shallow {
            return Some(());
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
            if !self.reach.apart.leaves_out(&folder.child(child.name())) {
                children.push(child);
            }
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
