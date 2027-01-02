// SPDX-License-Identifier: AGPL-3.0-only
//! Changing an archive in place (ARC-030): adding items, creating a
//! folder, renaming and removing members of a ZIP, a TAR (plain, gzip,
//! bzip2 or XZ) or a 7z on this PC, as Windows 11 File Explorer changes a
//! "Compressed (zipped) Folder" opened like a folder.
//!
//! New in the native app. An archive is never changed where it lies:
//!
//! - The new archive is written beside it under a hidden, random,
//!   private (0600) name, `.openxplorer-edit-<32 hex digits>.part`, and
//!   replaces it only once it is complete, by one atomic rename, so a
//!   failure, a cancellation or a crash leaves the archive as it was.
//!   The staging file is removed on any failure or cancellation.
//! - The archive is read only while it is still the file the edit
//!   started with: its device, inode, size and modification time are
//!   checked whenever it is opened, and again at the very moment it is
//!   replaced (the rename exchanges the two names, then checks what it
//!   took out, and puts it back when another program changed it), so a
//!   change made meanwhile is never lost. Two running copies of the app
//!   take turns at that moment, by a lock on the folder: each putting back
//!   what the other had just put in place lost one of the two changes.
//! - Members a ZIP keeps are copied as they are stored, never
//!   decompressed and compressed again: their method, data and CRC-32
//!   stay byte for byte, and so do its comment and extra fields, which hold
//!   its exact dates and owner. A TAR or a 7z, compressed as a whole, is written
//!   again with the writers that create new archives, keeping each
//!   member's name, data, time and permissions, and a TAR's symbolic
//!   links and pax records, which hold exact dates, attributes and more.
//! - Only what can be kept is changed: an encrypted archive, a TAR with
//!   hard links, special files or names that are not UTF-8, a 7z with links, an archive whose names
//!   the reader altered, a `.tar.zst`, a RAR, an ISO image and any archive
//!   not stored on this PC are refused before anything is written.
//! - An archive opened through a link is changed where it is, and the link
//!   stays: only the file it leads to is replaced.
//! - So is an archive with other data in its file, in front of it or behind
//!   it: a program that unpacks it, or a second TAR joined to it. The new
//!   archive would hold only its members.
//! - The write guard is asked about the archive and its folder, so a
//!   previous version is never changed (PROP-024).
//! - Nothing is replaced inside the archive either: an added item or a
//!   new name that an item already has refuses the edit, unless the user
//!   decided about it ([`ArchiveEditor::answering`]). What is replaced is
//!   kept for Undo before anything is written.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use rustix::fs::{flock, renameat_with, FlockOperation, OFlags, RenameFlags, CWD};

use super::access_list::{carry_over, AccessList};
use super::copies::Origin;
use super::create::chunks::Packing;
use super::create::seven_zip_writer::SevenZipWriter;
use super::create::tar_writer::TarWriter;
use super::create::zip_writer::{DosTime, MemberCopy, RawMember, ZipWriter};
use super::create::{
    fraction, open_source, plan as plan_items, CompressionPlan, LeftOutItem, MountedShares, PlannedEntry,
};
use super::path_set::PathSet;
use super::progress::JobProgress;
use super::source::{
    open_archive_checked, open_archive_to_extract, ArchiveOpener, ArchiveStream, GioArchiveOpener,
    MemberData, OpenedArchive,
};
use super::step::OutsideItem;
use super::taken_names::{self, KeptMembers, MemberDates, NameAnswers};
use super::tar::{TarCompression, TarOwner};
use super::worker::on_worker;
use super::zip::{
    encode_cp437, CompressionMethod, Encryption, MemberFileType, SevenZipCoding, ZipMember, UTF8_NAME_FLAG,
};
use super::{create, ArchiveError};
use crate::gio_node::copy_extended_attributes;
use crate::location::{file_uri, normalise_item, validate_name};
use crate::private_storage::KernelOpenFlags;
use crate::random::{random_hex, NAME_BYTES};
use crate::transfer::{Cancellation, Progress, ProgressScope, TransferError, WriteGuard};

/// Staging files are `.openxplorer-edit-<32 hex digits>.part`.
const STAGING_PREFIX: &str = ".openxplorer-edit-";
const STAGING_SUFFIX: &str = ".part";
/// How long another running copy of the app may take to put its archive in
/// place before this one goes on. It takes a moment, unless it hangs.
const TURN_LIMIT: Duration = Duration::from_secs(2);
const TURN_POLL: Duration = Duration::from_millis(5);
/// Whether `name` is one the editor gives a staging file.
pub(super) fn is_staging_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX)
        .and_then(|rest| rest.strip_suffix(STAGING_SUFFIX))
        .is_some_and(super::is_generated_digits)
}

/// The archive endings the editor writes; `.tar.zst`, RAR and ISO stay
/// read-only.
const EDITABLE_ENDINGS: [&str; 10] = [
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz", ".7z",
];
/// The longest user or group name a ustar header holds.
const OWNER_NAME_BYTES: usize = 32;
/// The buffer between the writers and the staging file.
const OUTPUT_BUFFER_BYTES: usize = 256 * 1024;
/// The mode a kept folder or file gets when the archive records none.
const FOLDER_MODE: u32 = 0o755;
const FILE_MODE: u32 = 0o644;
/// The ZIP versions needed to extract bzip2 and LZMA members.
const BZIP2_VERSION: u16 = 46;
const LZMA_VERSION: u16 = 63;

/// One change to an archive's members. Member paths are the archive
/// browser's: `Docs/a.txt` for a file, `Docs/` for a folder, and `""` or
/// a path ending with `/` for the folder an item goes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveEdit {
    /// Copies the files and folders at `uris` into the archive's folder
    /// `folder`, as Paste and a drop do.
    AddItems {
        /// The items to add, each with everything inside it.
        uris: Vec<String>,
        /// The folder inside the archive they go in.
        folder: String,
    },
    /// Removes the members: a file, or a folder with everything in it.
    DeleteMembers {
        /// The members to remove.
        members: Vec<String>,
    },
    /// Moves members into another folder of the same archive: each file, or
    /// folder with everything in it, under its own name. The archive is
    /// written once, so every item is in one of the two places at any time.
    /// A member that is in the folder already stays.
    MoveMembers {
        /// The members to move.
        members: Vec<String>,
        /// The folder inside the archive they go in.
        folder: String,
    },
    /// Gives a file or folder another name in its folder.
    RenameMember {
        /// The member to rename.
        member: String,
        /// Its new name: one name, not a path.
        new_name: String,
    },
    /// Creates an empty folder.
    CreateFolder {
        /// The folder inside the archive it goes in.
        folder: String,
        /// The new folder's name.
        name: String,
    },
}

/// A finished edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedArchive {
    /// The archive.
    pub uri: String,
    /// The members the edit added or renamed, each at the top of its
    /// folder (`Docs/b.txt`, `New folder/`), for the view to select.
    pub changed: Vec<String>,
    /// What an added folder held that the archive cannot hold.
    pub left_out: Vec<LeftOutItem>,
    /// Whether the archive holds something else now: not after a rename to
    /// the same name, nor when nothing of the added items could go in.
    pub is_changed: bool,
    /// Where the previous archive remains when it could not be removed
    /// after the new one replaced it.
    pub previous_left_at: Option<String>,
    /// The archive's file as the edit found it.
    pub before: ArchiveState,
    /// The archive's file as the edit left it.
    pub after: ArchiveState,
    /// The items an [`ArchiveEdit::AddItems`] copied, as they were while
    /// they were copied.
    pub sources: Vec<OutsideItem>,
    /// A digest of the names and sizes of all that was put in.
    pub(super) held: [u8; 32],
    /// What the archive recorded about the members an
    /// [`ArchiveEdit::DeleteMembers`] removed.
    pub(super) removed: RecordedMembers,
    /// What an [`ArchiveEdit::AddItems`] did to what was there already.
    pub(super) replacement: Option<Replacement>,
}

impl EditedArchive {
    /// An edit of the archive at `uri` that wrote nothing.
    fn unchanged(uri: String, changed: Vec<String>, state: ArchiveState, sources: Vec<OutsideItem>) -> Self {
        Self {
            uri,
            changed,
            left_out: Vec::new(),
            is_changed: false,
            previous_left_at: None,
            before: state,
            after: state,
            sources,
            held: held_digest(std::iter::empty()),
            removed: RecordedMembers::default(),
            replacement: None,
        }
    }
}

/// What adding items did beside putting them in, for Undo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Replacement {
    /// Every member it put in, each by its whole name: a folder that was
    /// there keeps the rest of what it holds.
    pub(super) added: Vec<String>,
    /// What the user decided, to add the same again.
    pub(super) answers: NameAnswers,
    /// The members it replaced.
    pub(super) kept: Option<KeptMembers>,
}

/// What an archive records about some of its members besides their data, by
/// name: a copy outside has none of it, so Undo of a cut takes it from here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RecordedMembers(Arc<HashMap<String, Recorded>>);

/// What an archive records about one member besides its data.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    /// Its Unix mode and MS-DOS attributes, and who made it, which says how
    /// a ZIP's are read.
    external_attributes: u32,
    version_made_by: u16,
    /// Its date, in seconds since the Unix epoch and as a ZIP stores it.
    modified: u64,
    dos_modified: DosTime,
    /// A TAR's owner.
    owner: Option<TarOwner>,
}

impl RecordedMembers {
    /// Those of `archive` that `plan` does not keep.
    fn left_out_by(plan: &EditPlan, archive: &OpenedArchive) -> Self {
        let members = archive.members();
        let mut is_kept = vec![false; members.len()];
        for output in &plan.outputs {
            if let Output::Keep { index, .. } = output {
                is_kept[*index] = true;
            }
        }
        let removed = members.iter().enumerate().filter(|(index, _)| !is_kept[*index]);
        let recorded = removed.map(|(index, member)| {
            let (date, time) = member.modified.fields();
            let recorded = Recorded {
                external_attributes: member.external_attributes,
                version_made_by: member.version_made_by,
                modified: archive.modified_seconds(index).unwrap_or(0),
                dos_modified: DosTime { date, time },
                owner: match archive {
                    OpenedArchive::Tar(tar) => tar.owner(index).cloned(),
                    _ => None,
                },
            };
            (member.name.clone(), recorded)
        });
        Self(Arc::new(recorded.collect()))
    }
}

/// One state of an archive's file: which file it is, its size and its date.
/// Every change makes another one.
#[derive(Debug, Clone, Copy)]
pub struct ArchiveState(Fingerprint);

impl PartialEq for ArchiveState {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_same(&other.0)
    }
}

impl Eq for ArchiveState {}

impl ArchiveState {
    /// The state of the archive at `archive_uri` now; `None` when there is
    /// no file. Blocking.
    pub fn of(archive_uri: &str) -> Option<Self> {
        let path = local_path(archive_uri)?.canonicalize().ok()?;
        Fingerprint::at(&path).ok().map(Self)
    }
}

/// The mode an edit found the archive with, and the other one it gave it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ModeChange {
    from: u32,
    to: u32,
    /// The archive's group, for which alone the modes are meant.
    group: u32,
}

impl ModeChange {
    /// The one the edit that made `edited` made, if it did. One that could
    /// not keep the archive's group is never taken back: another group would
    /// get what the old one had.
    pub(super) fn by(edited: &EditedArchive) -> Option<Self> {
        let (before, after) = (edited.before.0, edited.after.0);
        (before.mode != after.mode && before.group == after.group).then_some(Self {
            from: before.mode,
            to: after.mode,
            group: after.group,
        })
    }
}

/// What a step of Undo or Redo expects of the archive.
#[derive(Default)]
struct Expected {
    state: Option<ArchiveState>,
    /// Members, and the digest of all they hold ([`held_digest`]).
    held: Option<(Vec<String>, [u8; 32])>,
    /// The members are those alone, not what else their folders hold.
    is_exact: bool,
    /// Asked right before the archive is replaced.
    last: Option<Box<dyn Fn() -> bool + Send>>,
    /// The new name of a rename is one an item of the archive had.
    is_old_name: bool,
    /// The mode change to take back.
    mode_change: Option<ModeChange>,
}

impl Expected {
    /// The mode of the archive `original` once the edit is made, which
    /// `withheld` takes rights away from. Taking back a change that took
    /// some gives them back, unless somebody chose another mode since.
    fn mode_after(&self, original: Fingerprint, withheld: u32) -> u32 {
        match self.mode_change {
            Some(change) if (change.to, change.group) == (original.mode, original.group) => change.from,
            _ => original.mode & !withheld,
        }
    }

    /// Refuses an archive whose items are not the ones the step is for.
    fn check_held(&self, members: &[ZipMember]) -> Result<(), ArchiveError> {
        let Some((tops, held)) = &self.held else {
            return Ok(());
        };
        let inside = members
            .iter()
            .filter(|member| {
                let is_one = |top: &String| {
                    if self.is_exact {
                        member.name == *top
                    } else {
                        is_within(&member.name, top)
                    }
                };
                tops.iter().any(is_one)
            })
            .map(|member| (member.name.as_str(), member.size));
        if held_digest(inside) == *held {
            Ok(())
        } else {
            Err(ArchiveError::MemberMissing)
        }
    }
}

/// `sources` as the archive holds them now: changed while it was copied, an
/// item is not the one that was added.
fn known_sources(sources: Vec<OutsideItem>) -> Vec<OutsideItem> {
    let known = sources.into_iter().map(|source| {
        if OutsideItem::now(&source.uri) == source {
            source
        } else {
            source.unknown()
        }
    });
    known.collect()
}

/// The digest of what `plan` put into the archive ([`held_digest`]).
fn held_after(plan: &EditPlan) -> [u8; 32] {
    match &plan.added {
        Some(added) => {
            let entries = added.entries.iter();
            held_digest(entries.map(|entry| (entry.name.as_str(), entry.size)))
        }
        None => held_digest(plan.changed.iter().map(|name| (name.as_str(), 0))),
    }
}

/// A digest of the names and sizes of `items`, in any order.
fn held_digest<'a>(items: impl Iterator<Item = (&'a str, u64)>) -> [u8; 32] {
    use sha2::{Digest, Sha256};

    let mut items: Vec<_> = items.collect();
    items.sort_unstable();
    let mut digest = Sha256::new();
    for (name, size) in items {
        digest.update((name.len() as u64).to_le_bytes());
        digest.update(name);
        digest.update(size.to_le_bytes());
    }
    digest.finalize().into()
}

/// Whether the archive at `archive_uri` is one the editor changes: a
/// ZIP, TAR (plain, gzip, bzip2 or XZ) or 7z, by its name, stored on this
/// PC, that the user may write, in a folder they may write. RAR, ISO and
/// `.tar.zst` archives, read-only ones and archives on shares and devices
/// stay read-only. An archive reached through a link counts as the file the
/// link leads to.
pub fn can_edit_archive(archive_uri: &str) -> bool {
    local_path(archive_uri)
        .filter(|path| has_editable_name(path))
        .and_then(|path| path.canonicalize().ok())
        .is_some_and(|path| is_writable(&path))
}

/// Whether the editor writes archives of the kind `name` says: a ZIP, TAR
/// (plain, gzip, bzip2 or XZ) or 7z. Nothing is read, so whether this one
/// may be changed is [`can_edit_archive`]'s to say.
pub fn is_editable_archive_name(name: &str) -> bool {
    has_editable_name(Path::new(name))
}

/// Whether the archive at `archive_uri` holds every item of `copies`, local
/// files and folders with everything in them, whole in its folder `folder`:
/// the archive is read back from the disk and compared byte by byte. Many
/// programs, Windows among them, record a folder only by what is in it.
/// Anything that cannot be read or compared is not there. Blocking.
pub fn archive_holds(archive_uri: &str, folder: &str, copies: &[PathBuf]) -> bool {
    let holds = || -> Result<bool, ArchiveError> {
        let cancel = Cancellation::new();
        let folder = folder_path(folder)?;
        let mut wanted = Vec::new();
        for copy in copies {
            let Some(name) = copy.file_name().and_then(|name| name.to_str()) else {
                return Ok(false);
            };
            if !collect_items(copy, format!("{folder}{name}"), &mut wanted)? {
                return Ok(false);
            }
        }
        let opener: Arc<dyn ArchiveOpener> = Arc::new(GioArchiveOpener);
        let mut archive = open_archive_to_extract(&opener, &normalise_item(archive_uri)?, &cancel)?;
        let places: HashMap<String, usize> = archive
            .members()
            .iter()
            .enumerate()
            .map(|(index, member)| (member.name.clone(), index))
            .collect();
        let shown: HashSet<&str> = archive
            .members()
            .iter()
            .flat_map(|member| paths_of(&member.name))
            .collect();
        let mut files = Vec::new();
        for (name, path) in wanted {
            match (path, places.get(&name)) {
                (Some(path), Some(&index)) => files.push((index, path)),
                (None, _) if shown.contains(name.as_str()) => {}
                _ => return Ok(false),
            }
        }
        // In the archive's order, so what is packed together is unpacked once.
        files.sort_unstable();
        for (index, path) in files {
            let mut data = archive.open_member(index, None)?;
            if !is_same_data(&mut data, File::open(path)?)? {
                return Ok(false);
            }
        }
        Ok(!copies.is_empty())
    };
    holds().unwrap_or(false)
}

/// Adds the item at `path` and everything in it to `items`, by the names an
/// archive has for them, with the path of each file. False for a link or
/// another special item, or a name that is no text.
fn collect_items(path: &Path, name: String, items: &mut Vec<(String, Option<PathBuf>)>) -> io::Result<bool> {
    let kind = std::fs::symlink_metadata(path)?.file_type();
    if kind.is_file() {
        items.push((name, Some(path.to_path_buf())));
        return Ok(true);
    }
    if !kind.is_dir() {
        return Ok(false);
    }
    items.push((format!("{name}/"), None));
    for child in std::fs::read_dir(path)? {
        let child = child?;
        let Ok(child_name) = child.file_name().into_string() else {
            return Ok(false);
        };
        if !collect_items(&child.path(), format!("{name}/{child_name}"), items)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `data` holds exactly the bytes of `file`.
fn is_same_data(data: &mut MemberData<'_>, mut file: File) -> Result<bool, ArchiveError> {
    let mut buffer = vec![0; OUTPUT_BUFFER_BYTES];
    let mut expected = vec![0; OUTPUT_BUFFER_BYTES];
    loop {
        let count = data.read_chunk(&mut buffer)?;
        if count == 0 {
            return Ok(file.read(&mut expected)? == 0);
        }
        match file.read_exact(&mut expected[..count]) {
            Ok(()) if expected[..count] == buffer[..count] => {}
            Ok(()) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Whether the user may write the file at `path` and the folder it is in,
/// which replacing it needs.
fn is_writable(path: &Path) -> bool {
    let may_write = |path: &Path| rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok();
    may_write(path) && path.parent().is_some_and(may_write)
}

/// The local path of a `file:` location.
fn local_path(uri: &str) -> Option<PathBuf> {
    let file = gio::File::for_uri(uri);
    file.has_uri_scheme("file").then(|| file.path()).flatten()
}

/// Whether `path` ends like an archive the editor writes.
fn has_editable_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    EDITABLE_ENDINGS
        .iter()
        .any(|ending| name.len() > ending.len() && name.ends_with(ending))
}

/// Changes archives in place.
pub struct ArchiveEditor {
    /// Receives progress on the worker thread.
    emit: Box<dyn FnMut(Progress) + Send>,
    write_guard: Option<Box<WriteGuard>>,
    expected: Expected,
    recorded: RecordedMembers,
    /// What the user decided about taken names; `None` refuses them.
    answers: Option<NameAnswers>,
    /// The members to put back in place of the removed ones.
    restored: Option<KeptMembers>,
}

impl std::fmt::Debug for ArchiveEditor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ArchiveEditor")
            .field("has_write_guard", &self.write_guard.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ArchiveEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl ArchiveEditor {
    /// An editor without progress reports or a write guard.
    pub fn new() -> Self {
        Self {
            emit: Box::new(|_| {}),
            write_guard: None,
            expected: Expected::default(),
            recorded: RecordedMembers::default(),
            answers: None,
            restored: None,
        }
    }

    /// Adds items as `answers` says where the archive holds their names, and
    /// folders into those of their name. A name nothing was decided about
    /// refuses the edit with [`ArchiveError::NamesTaken`].
    #[must_use]
    pub fn answering(mut self, answers: NameAnswers) -> Self {
        self.answers = Some(answers);
        self
    }

    /// Removes exactly the members of the edit, not what else their folders
    /// hold, and puts `kept` back, which they had replaced.
    #[must_use]
    pub(super) fn taking_out_exactly(mut self, kept: Option<KeptMembers>) -> Self {
        self.expected.is_exact = true;
        self.restored = kept;
        self
    }

    /// Changes the archive only while its file is `state`.
    #[must_use]
    pub fn expecting(mut self, state: ArchiveState) -> Self {
        self.expected.state = Some(state);
        self
    }

    /// Changes the archive only while `members` hold what `held` is the
    /// digest of, no more and no less.
    #[must_use]
    pub(super) fn expecting_held(mut self, members: Vec<String>, held: [u8; 32]) -> Self {
        self.expected.held = Some((members, held));
        self
    }

    /// Takes back `change` too, while the archive has the mode it gave.
    #[must_use]
    pub(super) fn taking_back_mode(mut self, change: Option<ModeChange>) -> Self {
        self.expected.mode_change = change;
        self
    }

    /// Replaces the archive only if `check` still says so at the end.
    #[must_use]
    pub(super) fn checking_last(mut self, check: impl Fn() -> bool + Send + 'static) -> Self {
        self.expected.last = Some(Box::new(check));
        self
    }

    /// Takes the new name of a rename as it is: an item of the archive had
    /// it before.
    #[must_use]
    pub(super) fn with_old_name(mut self) -> Self {
        self.expected.is_old_name = true;
        self
    }

    /// Gives each added item what `recorded` says about the member of its
    /// name, as the items were cut out of this archive.
    pub(super) fn with_recorded(mut self, recorded: RecordedMembers) -> Self {
        self.recorded = recorded;
        self
    }

    /// Receives progress; it is called on the thread the edit runs on.
    #[must_use]
    pub fn with_progress(mut self, emit: impl FnMut(Progress) + Send + 'static) -> Self {
        self.emit = Box::new(emit);
        self
    }

    /// Rejects writes into protected locations such as snapshot folders.
    #[must_use]
    pub fn with_write_guard(
        mut self,
        guard: impl Fn(&str) -> Result<(), TransferError> + Send + Sync + 'static,
    ) -> Self {
        self.write_guard = Some(Box::new(guard));
        self
    }

    /// The file the archive at `uri` is, its folder and its state, once
    /// the edit may replace it.
    fn original(
        &self,
        uri: &str,
        expected: Option<&ArchiveState>,
    ) -> Result<(PathBuf, PathBuf, Fingerprint), ArchiveError> {
        let path = local_path(uri)
            .filter(|path| has_editable_name(path))
            .ok_or(ArchiveError::EditNotSupported)?;
        let folder = path
            .parent()
            .map(Path::to_path_buf)
            .ok_or(ArchiveError::EditNotSupported)?;
        self.check_writable(&file_uri(&folder))?;
        self.check_writable(uri)?;
        // A link to an archive stays, and the file it leads to is changed,
        // where that file is. It is looked up once: from here on only that
        // file is read and replaced, whatever becomes of the link.
        let path = path.canonicalize().map_err(|error| {
            if expected.is_some() && error.kind() == io::ErrorKind::NotFound {
                ArchiveError::ArchiveChangedSince
            } else {
                error.into()
            }
        })?;
        let folder = path
            .parent()
            .map(Path::to_path_buf)
            .ok_or(ArchiveError::EditNotSupported)?;
        self.check_writable(&file_uri(&folder))?;
        self.check_writable(&file_uri(&path))?;
        let original = Fingerprint::at(&path)?;
        if expected.is_some_and(|state| !state.0.is_same(&original)) {
            return Err(ArchiveError::ArchiveChangedSince);
        }
        // A file the user made read-only is not replaced, though its
        // folder would let it be.
        if !is_writable(&path) {
            return Err(ArchiveError::ArchiveReadOnly);
        }
        Ok((path, folder, original))
    }

    /// Applies `edit` to the archive at `archive_uri`. Blocking; see
    /// [`Self::edit_in_background`].
    ///
    /// # Errors
    ///
    /// [`ArchiveError::EditNotSupported`], [`ArchiveError::EditEncrypted`]
    /// or [`ArchiveError::EditWouldLoseItems`] for an archive the editor
    /// does not change, [`ArchiveError::MemberExists`] for a name already
    /// taken inside it, [`ArchiveError::MemberMissing`],
    /// [`ArchiveError::ArchiveChangedDuringEdit`], the write guard's
    /// refusal, the errors of reading the archive and the added items or
    /// of writing, or [`ArchiveError::Cancelled`]. The archive is
    /// unchanged after any error, and the staging file is gone, except
    /// one that could not be removed, which
    /// [`ArchiveError::ArchiveLeftBehind`] reports.
    pub fn edit(
        &mut self,
        archive_uri: &str,
        edit: &ArchiveEdit,
        cancel: &Cancellation,
    ) -> Result<EditedArchive, ArchiveError> {
        let uri = normalise_item(archive_uri)?;
        let expected = std::mem::take(&mut self.expected);
        let (path, folder, original) = self.original(&uri, expected.state.as_ref())?;
        let access = AccessList::of(&open_original(&path, original)?)?;
        let opener: Arc<dyn ArchiveOpener> = Arc::new(PinnedOpener {
            path: path.clone(),
            fingerprint: original,
        });
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.report(
            crate::i18n::format_message("Preparing {name}…", &[("name", &name)]),
            0.0,
        );
        let mut archive = open_archive_checked(&opener, &uri, cancel)?;
        let format = Format::of(&archive)?;
        check_keepable(&archive, format)?;
        if archive.holds_other_data()? {
            return Err(ArchiveError::EditWouldLoseItems);
        }
        expected.check_held(archive.members())?;
        let (added, sources) = match edit {
            ArchiveEdit::AddItems { uris, .. } => {
                let sources: Vec<OutsideItem> = uris.iter().map(|uri| OutsideItem::now(uri)).collect();
                (Some(plan_added(uris, cancel)?), sources)
            }
            _ => (None, Vec::new()),
        };
        let answers = self.answers.take();
        let kept = self.restored.take();
        let mut restored = kept.map(|kept| open_kept(&kept, cancel)).transpose()?;
        let decided = Decided {
            answers: answers.as_ref(),
            expected: &expected,
            restored: restored.as_ref(),
            state: ArchiveState(original),
        };
        let plan = plan_decided(&archive, edit, added, &decided)?;
        if plan.is_unchanged {
            return Ok(EditedArchive::unchanged(
                uri,
                plan.changed,
                ArchiveState(original),
                sources,
            ));
        }
        let sources = plan.sources_in(sources);
        let mut replacement = plan.replacement.clone();
        if let Some(replacement) = &mut replacement {
            // Undo needs what is replaced, so it is kept before anything is
            // written; without it nothing is replaced.
            replacement.kept = self.keep_replaced(&mut archive, format, &plan, &path, cancel)?;
        }
        let removed = match edit {
            ArchiveEdit::DeleteMembers { .. } => RecordedMembers::left_out_by(&plan, &archive),
            _ => RecordedMembers::default(),
        };
        let mode = expected.mode_after(original, plan.withheld(&self.recorded));
        let (staging, output) = Staging::create(&folder, cancel)?;
        // A Cancel at any point before the archive is replaced keeps it:
        // it is checked after the writing, after the file reaches the
        // disk and just before the replacement, which cannot be undone.
        let written = self
            .write(
                (&mut archive, restored.as_mut()),
                format,
                &plan,
                &output,
                (&name, cancel),
            )
            .and_then(|()| Ok(cancel.check()?))
            .and_then(|()| staging.finish(&path, original, (mode, access)))
            .and_then(|()| Ok(cancel.check()?));
        // The archive's file is closed before it is replaced.
        drop(archive);
        let written = written.and_then(|()| {
            let sources = known_sources(sources);
            let after = Fingerprint::at(&staging.path)?;
            cancel.check()?;
            if expected.last.as_ref().is_some_and(|check| !check()) {
                return Err(ArchiveError::OriginalsChanged);
            }
            Ok((sources, after))
        });
        let (sources, after) = match written {
            Ok(written) => written,
            Err(error) => return Err(staging.discard(error.unless_cancelled(cancel))),
        };
        let previous_left_at = publish(&staging, &path, original, cancel)?;
        sync_folder(&folder);
        self.report_finished(plan.file_count(), &name);
        Ok(EditedArchive {
            uri,
            before: ArchiveState(original),
            after: ArchiveState(after),
            sources,
            held: held_after(&plan),
            removed,
            replacement,
            is_changed: !matches!(edit, ArchiveEdit::AddItems { .. }) || !plan.changed.is_empty(),
            changed: plan.changed,
            left_out: plan.added.map(|added| added.left_out).unwrap_or_default(),
            previous_left_at,
        })
    }

    /// [`Self::edit`] on a GIO worker thread, for the main loop to await.
    ///
    /// # Errors
    ///
    /// See [`Self::edit`].
    pub async fn edit_in_background(
        mut self,
        archive_uri: String,
        edit: ArchiveEdit,
        cancel: Cancellation,
    ) -> Result<EditedArchive, ArchiveError> {
        on_worker(move || self.edit(&archive_uri, &edit, &cancel)).await
    }

    /// Writes the planned archive into `output`, the staging file.
    fn write(
        &mut self,
        (archive, mut restored): (&mut OpenedArchive, Option<&mut OpenedArchive>),
        format: Format,
        plan: &EditPlan,
        output: &gio::FileOutputStream,
        (name, cancel): (&str, &Cancellation),
    ) -> Result<(), ArchiveError> {
        let comment = match &*archive {
            OpenedArchive::Zip(zip) => zip.comment().to_vec(),
            _ => Vec::new(),
        };
        let mut sink = Sink::new(format, comment, output, cancel)?;
        if let (OpenedArchive::Tar(tar), Sink::Tar(writer)) = (&*archive, &mut sink) {
            writer.add_archive_records(tar.archive_records())?;
        }
        let members = archive.members().to_vec();
        let mut job = JobProgress {
            bytes_total: plan.total_bytes(&members, format),
            files_total: plan.file_count(),
            ..JobProgress::default()
        };
        let count = plan.outputs.len();
        for (position, entry) in plan.outputs.iter().enumerate() {
            cancel.check()?;
            let entry_name = entry.name(plan);
            let label = crate::i18n::format_message(
                "Updating {name} ({number}/{count})",
                &[
                    ("name", name),
                    ("number", &(position + 1).to_string()),
                    ("count", &count.to_string()),
                ],
            );
            let is_file = entry.is_file(&members, plan);
            let size = entry.bytes(&members, plan, format);
            if !is_file {
                self.report(label.clone(), fraction(job.bytes_done, job.bytes_total));
            }
            let start = job;
            let emit = &mut self.emit;
            let mut report = |written: u64| {
                let written = written.min(size);
                let current = JobProgress {
                    bytes_done: start.bytes_done + written,
                    ..start
                };
                emit(current.file_report(label.clone(), entry_name, (written, size)));
            };
            if is_file {
                report(0);
            }
            // Only a kept TAR member keeps its owner; anything new is
            // root's, as a new TAR's items are.
            sink.set_owner(None);
            match entry {
                Output::Keep { index, name } => {
                    keep_member(
                        archive,
                        &mut sink,
                        (*index, &members[*index], name),
                        cancel,
                        &mut report,
                    )?;
                    if let (OpenedArchive::SevenZip(from), Sink::SevenZip(writer)) = (&*archive, &mut sink) {
                        writer.set_last_details(from.details(*index));
                    }
                }
                Output::Restored { index, name, .. } => {
                    let kept = restored.as_deref_mut().ok_or(ArchiveError::MemberMissing)?;
                    let member = kept.members()[*index].clone();
                    keep_member(kept, &mut sink, (*index, &member, name), cancel, &mut report)?;
                    if let (OpenedArchive::SevenZip(from), Sink::SevenZip(writer)) = (&*kept, &mut sink) {
                        writer.set_last_details(from.details(*index));
                    }
                }
                Output::Folder { name, modified } => sink.folder(name, *modified, FOLDER_MODE)?,
                Output::Added(index) => {
                    let added = plan.added.as_ref().ok_or(ArchiveError::MemberMissing)?;
                    let added = &added.entries[*index];
                    if let Some(recorded) = self.recorded.0.get(&added.name) {
                        put_back(&mut sink, added, recorded, cancel, &mut report)?;
                    } else {
                        let mode = plan.permissions(added, matches!(sink, Sink::Zip(_)));
                        add_external(&mut sink, (added, mode), cancel, &mut report)?;
                    }
                }
            }
            job.bytes_done += size;
            if is_file {
                job.files_done += 1;
            }
        }
        sink.finish()?;
        // Closed without the cancellable, so the file is flushed and
        // released however the edit ends.
        output.close(gio::Cancellable::NONE)?;
        Ok(())
    }

    /// Keeps the members `plan` replaces in an archive of their own, of the
    /// kind of the one at `path`; `None` when it replaces none.
    fn keep_replaced(
        &mut self,
        archive: &mut OpenedArchive,
        format: Format,
        plan: &EditPlan,
        path: &Path,
        cancel: &Cancellation,
    ) -> Result<Option<KeptMembers>, ArchiveError> {
        if plan.replaced.is_empty() {
            return Ok(None);
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let ending = EDITABLE_ENDINGS.iter().rfind(|ending| name.ends_with(**ending));
        let kept = KeptMembers::new(ending.copied().unwrap_or(".zip"))?;
        let members = archive.members().iter().enumerate();
        let outputs = members
            .filter(|(index, _)| plan.replaced.contains(index))
            .map(|(index, member)| Output::Keep {
                index,
                name: member.name.clone(),
            })
            .collect();
        let only = EditPlan {
            outputs,
            ..EditPlan::default()
        };
        let output = gio::File::for_path(kept.archive())
            .create(gio::FileCreateFlags::PRIVATE, Some(cancel.cancellable()))
            .map_err(|error| ArchiveError::from(error).unless_cancelled(cancel))?;
        let label = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.write((archive, None), format, &only, &output, (&label, cancel))?;
        Ok(Some(kept))
    }

    /// Asks the write guard, if there is one, about `uri`.
    fn check_writable(&self, uri: &str) -> Result<(), ArchiveError> {
        match &self.write_guard {
            Some(guard) => Ok(guard(uri)?),
            None => Ok(()),
        }
    }

    /// Reports the archive called `name` finished, with its `files_total` files.
    fn report_finished(&mut self, files_total: u64, name: &str) {
        let finished = JobProgress {
            files_total,
            ..JobProgress::default()
        };
        let label = crate::i18n::format_message("Updated {name}", &[("name", name)]);
        (self.emit)(finished.finished_report(label));
    }

    fn report(&mut self, label: String, fraction: f64) {
        (self.emit)(Progress {
            label,
            fraction,
            scope: ProgressScope::Batch,
            bytes: None,
            items: None,
            name: None,
        });
    }
}

/// What identifies the archive's file and its contents: the edit goes
/// ahead only while all of it stays the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    /// Not compared: the permissions the rewritten archive gets, and whom
    /// they are for.
    mode: u32,
    group: u32,
}

impl Fingerprint {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            mode: metadata.mode() & 0o7777,
            group: metadata.gid(),
        }
    }

    /// The fingerprint of the regular file at `path`, never following a
    /// link: a link put there since the archive was looked up is refused.
    fn at(path: &Path) -> Result<Self, ArchiveError> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.file_type().is_file() {
            return Err(ArchiveError::EditNotSupported);
        }
        Ok(Self::of(&metadata))
    }

    /// True when `other` is the same file with the same contents.
    fn is_same(&self, other: &Self) -> bool {
        (self.device, self.inode, self.size, self.modified)
            == (other.device, other.inode, other.size, other.modified)
    }
}

/// Opens the archive only while it is the file the edit started with.
struct PinnedOpener {
    path: PathBuf,
    fingerprint: Fingerprint,
}

impl ArchiveOpener for PinnedOpener {
    fn open(&self, _uri: &str, cancel: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> {
        cancel.check()?;
        Ok(Box::new(open_original(&self.path, self.fingerprint)?))
    }
}

/// Opens the archive at `path` while it is the file `original` describes.
fn open_original(path: &Path, original: Fingerprint) -> Result<File, ArchiveError> {
    // `O_NONBLOCK`: a FIFO put in its place fails instead of waiting.
    let file = OpenOptions::new()
        .read(true)
        .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
        .open(path)?;
    if !original.is_same(&Fingerprint::of(&file.metadata()?)) {
        return Err(ArchiveError::ArchiveChangedDuringEdit);
    }
    Ok(file)
}

/// The format the archive is written in again: the one it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Tar(TarCompression),
    SevenZip,
}

impl Format {
    /// The format of `archive`, when the editor writes it.
    fn of(archive: &OpenedArchive) -> Result<Self, ArchiveError> {
        match archive {
            OpenedArchive::Zip(_) => Ok(Self::Zip),
            OpenedArchive::Tar(tar) if tar.compression() != TarCompression::Zstd => {
                Ok(Self::Tar(tar.compression()))
            }
            OpenedArchive::SevenZip(_) => Ok(Self::SevenZip),
            // A `.tar.zst`, a RAR and an ISO image stay read-only.
            OpenedArchive::Tar(_) | OpenedArchive::Rar(_) | OpenedArchive::Iso(_) => {
                Err(ArchiveError::EditNotSupported)
            }
        }
    }
}

/// Refuses an archive the rewritten one could not hold entirely.
fn check_keepable(archive: &OpenedArchive, format: Format) -> Result<(), ArchiveError> {
    if let OpenedArchive::Tar(tar) = archive {
        // A sparse file, or an owner's name longer than a ustar field, could not be written back as it is.
        let has_long_owner = (0..tar.members().len()).any(|index| {
            tar.owner(index).is_some_and(|owner| {
                owner.uname.len() > OWNER_NAME_BYTES || owner.gname.len() > OWNER_NAME_BYTES
            })
        });
        if tar.has_sparse_members() || tar.has_lost_records() || has_long_owner {
            return Err(ArchiveError::EditWouldLoseItems);
        }
    }
    if matches!(archive, OpenedArchive::SevenZip(archive) if archive.has_anti_items()) {
        return Err(ArchiveError::EditWouldLoseItems);
    }
    let link_targets = archive.link_targets();
    // A TAR does not say how its names are encoded. The reader shows bytes
    // that are not UTF-8 as this character, which would replace them.
    let is_lossy = |text: &str| text.contains(char::REPLACEMENT_CHARACTER);
    for (index, member) in archive.members().iter().enumerate() {
        let is_encrypted = member.encryption() != Encryption::None
            || member.method == CompressionMethod::SevenZip(SevenZipCoding::Encrypted);
        if is_encrypted {
            return Err(ArchiveError::EditEncrypted);
        }
        if !member.has_unaltered_name() || member.name.is_empty() {
            return Err(ArchiveError::EditWouldLoseItems);
        }
        let is_link_or_special = member.file_type() == MemberFileType::LinkOrSpecial;
        match format {
            // Copied as stored, whatever it holds.
            Format::Zip => {}
            Format::Tar(_) => {
                let is_link = link_targets.is_some_and(|targets| targets.contains_key(&index));
                let has_lossy_text = is_lossy(&member.name)
                    || link_targets
                        .and_then(|targets| targets.get(&index))
                        .is_some_and(|target| is_lossy(target));
                if has_lossy_text || (is_link_or_special && !is_link) {
                    return Err(ArchiveError::EditWouldLoseItems);
                }
            }
            Format::SevenZip => {
                if is_link_or_special {
                    return Err(ArchiveError::EditWouldLoseItems);
                }
                if let Some(refusal) = member.method_refusal() {
                    return Err(refusal);
                }
            }
        }
    }
    Ok(())
}

/// One entry of the rewritten archive.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Output {
    /// The member at `index`, under `name`.
    Keep { index: usize, name: String },
    /// The member at `index` of the replaced ones, back under `name`.
    Restored { index: usize, name: String, size: u64 },
    /// A new empty folder.
    Folder { name: String, modified: u64 },
    /// The added item at this index of [`EditPlan::added`].
    Added(usize),
}

impl Output {
    /// The entry's name in the rewritten archive.
    fn name<'a>(&'a self, plan: &'a EditPlan) -> &'a str {
        match self {
            Self::Keep { name, .. } | Self::Restored { name, .. } | Self::Folder { name, .. } => name,
            Self::Added(index) => plan
                .added
                .as_ref()
                .map_or("", |added| added.entries[*index].name.as_str()),
        }
    }

    /// Whether the entry holds data, as a file does.
    fn is_file(&self, members: &[ZipMember], plan: &EditPlan) -> bool {
        match self {
            Self::Keep { index, .. } => !members[*index].is_directory(),
            Self::Restored { name, .. } => !name.ends_with('/'),
            Self::Folder { .. } => false,
            Self::Added(index) => plan
                .added
                .as_ref()
                .is_some_and(|added| added.entries[*index].source.is_some()),
        }
    }

    /// The bytes writing the entry reads, for progress.
    fn bytes(&self, members: &[ZipMember], plan: &EditPlan, format: Format) -> u64 {
        match self {
            Self::Keep { index, .. } => {
                let member = &members[*index];
                match format {
                    Format::Zip => member.compressed_size,
                    _ if member.is_directory() => 0,
                    _ => member.size,
                }
            }
            Self::Restored { size, .. } => *size,
            Self::Folder { .. } => 0,
            Self::Added(index) => plan.added.as_ref().map_or(0, |added| added.entries[*index].size),
        }
    }
}

/// Everything an edit writes.
#[derive(Debug, Default)]
struct EditPlan {
    outputs: Vec<Output>,
    /// What [`EditedArchive::changed`] reports.
    changed: Vec<String>,
    /// The items being added, named as they go in the archive.
    added: Option<CompressionPlan>,
    /// Where each added item at the top is, by its name in the archive
    /// without a slash.
    added_from: HashMap<String, PathBuf>,
    /// The edit changes nothing, as a rename to the same name.
    is_unchanged: bool,
    /// The members added items take the place of.
    replaced: HashSet<usize>,
    /// The names of the added items that go in, where the user was asked
    /// about some.
    placed: Option<HashSet<String>>,
    /// What Undo needs to know when some were replaced or folders merged.
    replacement: Option<Replacement>,
}

impl EditPlan {
    /// The permissions to record for `entry`, an added item: its own, but
    /// for one taken out of another archive those that archive recorded.
    /// Items moved or copied from one archive into another keep them,
    /// though the copies in between have only some (ARC-018). `None` for
    /// those of a new item; a ZIP (`is_zip`) takes no made-up ones.
    fn permissions(&self, entry: &PlannedEntry, is_zip: bool) -> Option<u32> {
        match self.origin(entry) {
            Origin::Recorded(Some(permissions)) => Some(permissions),
            Origin::Recorded(None) if is_zip => None,
            Origin::NoCopy if is_zip => entry.own_mode(),
            Origin::Recorded(None) | Origin::NoCopy | Origin::Forgotten => entry.mode,
        }
    }

    /// The rights the added items withhold from the archive
    /// ([`create::withheld_by`]). Those Undo puts back, of which the archive had
    /// `recorded` what it says again, were in it with the mode it has.
    fn withheld(&self, recorded: &RecordedMembers) -> u32 {
        let entries = self.added.iter().flat_map(|added| &added.entries);
        let new = entries.filter(|entry| !recorded.0.contains_key(&entry.name));
        create::withheld_by(new.map(|entry| (self.permissions(entry, true), entry.source.is_none())))
    }

    /// What is known of `entry`, an added item, in the archive it was taken
    /// out of, if it was.
    fn origin(&self, entry: &PlannedEntry) -> Origin {
        let name = entry.name.trim_end_matches('/');
        let ends = name.match_indices('/').map(|(slash, _)| slash);
        let found = ends
            .chain([name.len()])
            .find_map(|end| Some((end, self.added_from.get(&name[..end])?)));
        let Some((end, from)) = found else {
            return Origin::NoCopy;
        };
        let inside = name[end..].split('/').filter(|segment| !segment.is_empty());
        let path = inside.fold(from.clone(), |path, segment| path.join(segment));
        Origin::of(&path)
    }

    /// Those of `sources` that went in, at least in part: one the user left
    /// out whole did not.
    fn sources_in(&self, mut sources: Vec<OutsideItem>) -> Vec<OutsideItem> {
        if let Some(placed) = &self.placed {
            sources.retain(|source| {
                let name = gio::File::for_uri(&source.uri).basename();
                name.is_some_and(|name| placed.contains(&*name.to_string_lossy()))
            });
        }
        sources
    }

    fn file_count(&self) -> u64 {
        let files = self
            .outputs
            .iter()
            .filter(|output| match output {
                Output::Keep { name, .. } | Output::Restored { name, .. } => !name.ends_with('/'),
                Output::Folder { .. } => false,
                Output::Added(index) => self
                    .added
                    .as_ref()
                    .is_some_and(|added| added.entries[*index].source.is_some()),
            })
            .count();
        u64::try_from(files).unwrap_or(u64::MAX)
    }

    fn total_bytes(&self, members: &[ZipMember], format: Format) -> u64 {
        self.outputs
            .iter()
            .map(|output| output.bytes(members, self, format))
            .fold(0u64, u64::saturating_add)
    }

    /// Every member kept under its own name.
    fn keeping_all(members: &[ZipMember]) -> Vec<Output> {
        members
            .iter()
            .enumerate()
            .map(|(index, member)| Output::Keep {
                index,
                name: member.name.clone(),
            })
            .collect()
    }
}

/// True when `name` is `target` or, for a folder, inside it.
fn is_within(name: &str, target: &str) -> bool {
    name == target || (target.ends_with('/') && name.starts_with(target))
}

/// Each folder `name` is in, with its `/`, and `name` itself: the paths
/// [`is_within`] holds for. A folder is there twice.
fn paths_of(name: &str) -> impl Iterator<Item = &str> {
    let folders = name.match_indices('/').map(|(slash, _)| &name[..=slash]);
    folders.chain([name])
}

/// The folder `member` is in: `Docs/` for `Docs/a.txt` and `Docs/b/`.
pub(super) fn parent_of(member: &str) -> &str {
    let trimmed = member.trim_end_matches('/');
    trimmed.rfind('/').map_or("", |slash| &member[..=slash])
}

/// True when some member is named `path` (`Docs/a`), as a file or a
/// folder, or is inside a folder of that name.
fn is_taken<'a>(mut names: impl Iterator<Item = &'a str>, path: &str) -> bool {
    let folder = format!("{path}/");
    names.any(|name| name == path || name.starts_with(&folder))
}

/// The first of `paths` (`Docs/a` or `Docs/a/`) whose name some member
/// has, as a file or a folder ([`is_taken`]).
fn first_taken(members: &[ZipMember], paths: &[String]) -> Option<usize> {
    let either: Vec<String> = paths
        .iter()
        .map(|path| path.strip_suffix('/').unwrap_or(path))
        .flat_map(|path| [path.to_owned(), format!("{path}/")])
        .collect();
    let either = PathSet::of(either.iter().map(String::as_str));
    let mut first = None;
    for member in members {
        either.each_holding(&member.name, |position| {
            let position = position / 2;
            first = Some(first.map_or(position, |first: usize| first.min(position)));
        });
    }
    first
}

/// A folder path inside the archive: `""`, or a safe path ending with `/`.
fn folder_path(folder: &str) -> Result<String, ArchiveError> {
    if folder.is_empty() {
        return Ok(String::new());
    }
    let trimmed = folder.trim_end_matches('/');
    if trimmed.is_empty() || !super::member_names::is_safe_member(trimmed) {
        return Err(ArchiveError::InvalidFolder);
    }
    Ok(format!("{trimmed}/"))
}

/// Plans `edit` of an archive holding `members`; `added` holds the items
/// an [`ArchiveEdit::AddItems`] adds, named from their top; `now` dates
/// new folders.
fn plan_edit(
    members: &[ZipMember],
    edit: &ArchiveEdit,
    added: Option<CompressionPlan>,
    now: u64,
) -> Result<EditPlan, ArchiveError> {
    let names = || members.iter().map(|member| member.name.as_str());
    match edit {
        ArchiveEdit::CreateFolder { folder, name } => {
            let folder = folder_path(folder)?;
            let name = validate_name(name)?;
            let path = format!("{folder}{name}");
            if is_taken(names(), &path) {
                return Err(ArchiveError::MemberExists {
                    name: name.to_owned(),
                });
            }
            let mut outputs = EditPlan::keeping_all(members);
            let path = format!("{path}/");
            outputs.push(Output::Folder {
                name: path.clone(),
                modified: now,
            });
            Ok(EditPlan {
                outputs,
                changed: vec![path],
                ..EditPlan::default()
            })
        }
        ArchiveEdit::RenameMember { member, new_name } => plan_rename(members, member, new_name),
        ArchiveEdit::DeleteMembers { members: targets } => plan_delete(members, targets, now),
        ArchiveEdit::MoveMembers {
            members: targets,
            folder,
        } => plan_move(members, targets, folder, now),
        ArchiveEdit::AddItems { uris, folder } => {
            let folder = folder_path(folder)?;
            let paths = uris.iter().filter_map(|uri| local_path(uri));
            let added_from = paths.filter_map(|path| {
                let name = path.file_name()?.to_str()?;
                Some((format!("{folder}{name}"), path.clone()))
            });
            let added_from = added_from.collect();
            let mut added = added.unwrap_or_default();
            // The items themselves, without what is inside them.
            let tops: Vec<&str> = added
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .filter(|name| !name.strip_suffix('/').unwrap_or(name).contains('/'))
                .collect();
            let changed: Vec<String> = tops.iter().map(|name| format!("{folder}{name}")).collect();
            if let Some(position) = first_taken(members, &changed) {
                return Err(ArchiveError::MemberExists {
                    name: tops[position].trim_end_matches('/').to_owned(),
                });
            }
            for entry in &mut added.entries {
                entry.name = format!("{folder}{}", entry.name);
            }
            let mut outputs = EditPlan::keeping_all(members);
            outputs.extend((0..added.entries.len()).map(Output::Added));
            Ok(EditPlan {
                outputs,
                changed,
                added: Some(added),
                added_from,
                ..EditPlan::default()
            })
        }
    }
}

/// What an edit was told besides what to do.
struct Decided<'a> {
    answers: Option<&'a NameAnswers>,
    expected: &'a Expected,
    /// The archive of the members to put back.
    restored: Option<&'a OpenedArchive>,
    state: ArchiveState,
}

/// Plans `edit` of `archive` as `decided` says ([`plan_edit`]).
fn plan_decided(
    archive: &OpenedArchive,
    edit: &ArchiveEdit,
    added: Option<CompressionPlan>,
    decided: &Decided<'_>,
) -> Result<EditPlan, ArchiveError> {
    let members = archive.members();
    match (edit, decided.answers) {
        (ArchiveEdit::AddItems { uris, folder }, Some(answers)) => {
            let dates = MemberDates {
                modified: &|index| archive.modified_seconds(index),
                are_dos_times: matches!(archive, OpenedArchive::Zip(_)),
            };
            let added = added.unwrap_or_default();
            plan_adding(members, uris, folder, added, answers, &dates).map_err(|stop| match stop {
                Stop::Asks(taken) => ArchiveError::NamesTaken {
                    taken,
                    state: decided.state,
                },
                Stop::Refused(error) => error,
            })
        }
        (ArchiveEdit::DeleteMembers { members: targets }, _) if decided.expected.is_exact => {
            let back = decided.restored.map_or(&[][..], |kept| kept.members());
            plan_taking_out(members, targets, back)
        }
        (ArchiveEdit::RenameMember { member, new_name }, _) if decided.expected.is_old_name => {
            plan_rename_to(members, member, new_name)
        }
        _ => plan_edit(members, edit, added, now_seconds()),
    }
}

/// Why adding items stopped before anything was written.
pub(super) enum Stop {
    /// Names the user has not decided about.
    Asks(Vec<super::TakenName>),
    Refused(ArchiveError),
}

/// Plans adding `added`, the items at `uris`, to `folder` as `answers` says
/// where their names are taken.
fn plan_adding(
    members: &[ZipMember],
    uris: &[String],
    folder: &str,
    mut added: CompressionPlan,
    answers: &NameAnswers,
    dates: &MemberDates<'_>,
) -> Result<EditPlan, Stop> {
    let folder = folder_path(folder).map_err(Stop::Refused)?;
    let placement = taken_names::place(members, &mut added, &folder, answers, dates)?;
    if added.entries.is_empty() {
        return Ok(EditPlan {
            is_unchanged: true,
            placed: Some(HashSet::new()),
            added: Some(added),
            ..EditPlan::default()
        });
    }
    let paths = uris.iter().filter_map(|uri| local_path(uri));
    let added_from = paths.filter_map(|path| {
        let at = placement.top_paths.get(path.file_name()?.to_str()?)?;
        Some((at.clone(), path.clone()))
    });
    let added_from = added_from.collect();
    let is_beside = placement.replaced.is_empty() && !placement.is_merged;
    let replacement = (!is_beside).then(|| Replacement {
        added: added.entries.iter().map(|entry| entry.name.clone()).collect(),
        answers: answers.carried_out(),
        kept: None,
    });
    let kept = EditPlan::keeping_all(members).into_iter();
    let kept = kept
        .filter(|output| !matches!(output, Output::Keep { index, .. } if placement.replaced.contains(index)));
    let outputs = kept.chain((0..added.entries.len()).map(Output::Added)).collect();
    Ok(EditPlan {
        outputs,
        changed: placement.tops,
        added: Some(added),
        added_from,
        is_unchanged: false,
        replaced: placement.replaced,
        placed: Some(placement.top_paths.into_keys().collect()),
        replacement,
    })
}

/// Plans removing exactly `targets`, which were added, and putting `back`
/// the members they replaced.
fn plan_taking_out(
    members: &[ZipMember],
    targets: &[String],
    back: &[ZipMember],
) -> Result<EditPlan, ArchiveError> {
    let targets: HashSet<&str> = targets.iter().map(String::as_str).collect();
    let stays = |member: &&ZipMember| !targets.contains(member.name.as_str());
    let staying: HashSet<&str> = members
        .iter()
        .filter(stays)
        .map(|member| member.name.as_str())
        .collect();
    if back.iter().any(|member| staying.contains(member.name.as_str())) {
        return Err(ArchiveError::MemberMissing);
    }
    let kept = members.iter().enumerate().filter(|(_, member)| stays(member));
    let kept = kept.map(|(index, member)| Output::Keep {
        index,
        name: member.name.clone(),
    });
    let restored = back.iter().enumerate().map(|(index, member)| Output::Restored {
        index,
        name: member.name.clone(),
        size: member.size,
    });
    Ok(EditPlan {
        outputs: kept.chain(restored).collect(),
        changed: back.iter().map(|member| member.name.clone()).collect(),
        ..EditPlan::default()
    })
}

/// Opens the archive of the replaced members `kept`.
fn open_kept(kept: &KeptMembers, cancel: &Cancellation) -> Result<OpenedArchive, ArchiveError> {
    let opener: Arc<dyn ArchiveOpener> = Arc::new(PinnedOpener {
        path: kept.archive().to_path_buf(),
        fingerprint: Fingerprint::at(kept.archive())?,
    });
    open_archive_checked(&opener, &file_uri(kept.archive()), cancel)
}

/// Plans renaming `member` to `new_name` in its folder.
fn plan_rename(members: &[ZipMember], member: &str, new_name: &str) -> Result<EditPlan, ArchiveError> {
    plan_rename_to(members, member, validate_name(new_name)?)
}

/// [`plan_rename`] to a name taken as it is, in the same folder.
fn plan_rename_to(members: &[ZipMember], member: &str, new_name: &str) -> Result<EditPlan, ArchiveError> {
    if !members.iter().any(|kept| is_within(&kept.name, member)) {
        return Err(ArchiveError::MemberMissing);
    }
    let parent = parent_of(member);
    let slash = if member.ends_with('/') { "/" } else { "" };
    let renamed = format!("{parent}{new_name}{slash}");
    if renamed == member {
        return Ok(EditPlan {
            changed: vec![renamed],
            is_unchanged: true,
            ..EditPlan::default()
        });
    }
    let others = members
        .iter()
        .filter(|other| !is_within(&other.name, member))
        .map(|other| other.name.as_str());
    if is_taken(others, &format!("{parent}{new_name}")) {
        return Err(ArchiveError::MemberExists {
            name: new_name.to_owned(),
        });
    }
    let outputs = members
        .iter()
        .enumerate()
        .map(|(index, kept)| Output::Keep {
            index,
            name: if is_within(&kept.name, member) {
                format!("{renamed}{}", &kept.name[member.len()..])
            } else {
                kept.name.clone()
            },
        })
        .collect();
    Ok(EditPlan {
        outputs,
        changed: vec![renamed],
        ..EditPlan::default()
    })
}

/// Plans removing `targets`. A folder emptied this way stays, as a folder
/// on disk does once its last item is deleted.
fn plan_delete(members: &[ZipMember], targets: &[String], now: u64) -> Result<EditPlan, ArchiveError> {
    let targeted = PathSet::of(targets.iter().map(String::as_str));
    let mut removed = vec![false; members.len()];
    let mut found = vec![false; targets.len()];
    for (member, removed) in members.iter().zip(&mut removed) {
        targeted.each_holding(&member.name, |target| {
            *removed = true;
            found[target] = true;
        });
    }
    if targets.iter().any(String::is_empty) || found.contains(&false) {
        return Err(ArchiveError::MemberMissing);
    }
    let mut outputs: Vec<Output> = members
        .iter()
        .enumerate()
        .filter(|(index, _)| !removed[*index])
        .map(|(index, member)| Output::Keep {
            index,
            name: member.name.clone(),
        })
        .collect();
    keep_emptied_folders(&mut outputs, targets, now);
    Ok(EditPlan {
        outputs,
        ..EditPlan::default()
    })
}

/// Adds to `outputs` the folders that hold nothing once `targets` left
/// them.
fn keep_emptied_folders(outputs: &mut Vec<Output>, targets: &[String], now: u64) {
    let targeted = PathSet::of(targets.iter().map(String::as_str));
    // The folders the targets are in, each once, and whether something
    // that stays is in it.
    let mut seen = HashSet::new();
    let parents: Vec<&str> = targets
        .iter()
        .map(|target| parent_of(target))
        .filter(|parent| !parent.is_empty() && seen.insert(*parent))
        .collect();
    let folders = PathSet::of(parents.iter().copied());
    let mut still_shown = vec![false; parents.len()];
    for output in outputs.iter() {
        if let Output::Keep { name, .. } | Output::Folder { name, .. } = output {
            folders.each_holding(name, |folder| still_shown[folder] = true);
        }
    }
    for (index, parent) in parents.iter().enumerate() {
        if still_shown[index] || targeted.holds(parent) {
            continue;
        }
        // The folder kept shows those it is in as well.
        folders.each_holding(parent, |folder| still_shown[folder] = true);
        outputs.push(Output::Folder {
            name: (*parent).to_owned(),
            modified: now,
        });
    }
}

/// Plans moving `targets` into `folder`, each under its own name. Nothing
/// is replaced, and a folder goes neither into itself nor into one inside
/// it.
fn plan_move(
    members: &[ZipMember],
    targets: &[String],
    folder: &str,
    now: u64,
) -> Result<EditPlan, ArchiveError> {
    let folder = folder_path(folder)?;
    // Every path the archive has, folders with their `/`: the targets may
    // be as many as the members, so none is looked for one by one.
    let paths: HashSet<&str> = members.iter().flat_map(|member| paths_of(&member.name)).collect();
    let mut taken_there: HashSet<String> = HashSet::new();
    // Each moved item with its new name.
    let mut moved: Vec<(&str, String)> = Vec::new();
    for target in targets {
        if target.is_empty() || !paths.contains(target.as_str()) {
            return Err(ArchiveError::MemberMissing);
        }
        let parent = parent_of(target);
        if parent == folder {
            continue;
        }
        if is_within(&folder, target) {
            return Err(ArchiveError::MoveIntoItself);
        }
        let shown = &target[parent.len()..];
        let name = shown.trim_end_matches('/');
        let path = format!("{folder}{name}");
        let is_taken = paths.contains(path.as_str()) || paths.contains(format!("{path}/").as_str());
        if is_taken || !taken_there.insert(path) {
            return Err(ArchiveError::MemberExists {
                name: name.to_owned(),
            });
        }
        moved.push((target, format!("{folder}{shown}")));
    }
    let changed: Vec<String> = moved.iter().map(|(_, to)| to.clone()).collect();
    if moved.is_empty() {
        return Ok(EditPlan {
            is_unchanged: true,
            ..EditPlan::default()
        });
    }
    let places: HashMap<&str, usize> = moved
        .iter()
        .enumerate()
        .map(|(place, (from, _))| (*from, place))
        .collect();
    let mut outputs: Vec<Output> = members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            let place = paths_of(&member.name).filter_map(|path| places.get(path)).min();
            let target = place.map(|place| &moved[*place]);
            let name = target.map_or_else(
                || member.name.clone(),
                |(from, to)| format!("{to}{}", &member.name[from.len()..]),
            );
            Output::Keep { index, name }
        })
        .collect();
    let left: Vec<String> = moved.iter().map(|(from, _)| (*from).to_owned()).collect();
    keep_emptied_folders(&mut outputs, &left, now);
    Ok(EditPlan {
        outputs,
        changed,
        ..EditPlan::default()
    })
}

/// Where the rewritten archive goes: the format's writer over the
/// buffered staging file.
enum Sink {
    Zip(ZipWriter<StagedOutput>),
    Tar(Box<TarWriter<StagedOutput>>),
    SevenZip(Box<SevenZipWriter>),
}

/// The buffered staging file.
type StagedOutput = BufWriter<gio::OutputStreamWrite<gio::OutputStream>>;

impl Sink {
    /// The writer of a `format` archive into `output`. A ZIP ends with
    /// `comment`, the edited archive's own; the other formats have none.
    fn new(
        format: Format,
        comment: Vec<u8>,
        output: &gio::FileOutputStream,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let buffered = || {
            BufWriter::with_capacity(
                OUTPUT_BUFFER_BYTES,
                output.clone().upcast::<gio::OutputStream>().into_write(),
            )
        };
        Ok(match format {
            Format::Zip => Self::Zip(ZipWriter::new(buffered()).with_comment(comment)),
            Format::Tar(TarCompression::Gzip) => Self::Tar(Box::new(TarWriter::gzip(buffered(), None))),
            Format::Tar(TarCompression::Bzip2) => Self::Tar(Box::new(TarWriter::bzip2(buffered(), None))),
            Format::Tar(TarCompression::Xz) => Self::Tar(Box::new(TarWriter::xz(buffered(), None)?)),
            Format::Tar(TarCompression::None) => Self::Tar(Box::new(TarWriter::plain(buffered()))),
            Format::Tar(TarCompression::Zstd) => return Err(ArchiveError::EditNotSupported),
            Format::SevenZip => Self::SevenZip(Box::new(SevenZipWriter::new(
                output,
                None,
                Packing::new(cancel),
                None,
            )?)),
        })
    }

    /// Has a TAR's next entries owned by `owner`; nothing for the others.
    fn set_owner(&mut self, owner: Option<TarOwner>) {
        if let Self::Tar(writer) = self {
            writer.set_owner(owner);
        }
    }

    /// Adds the folder `name`.
    fn folder(&mut self, name: &str, modified: u64, mode: u32) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.add_folder(name, DosTime::from_unix_seconds(Some(modified)), mode),
            Self::Tar(writer) => writer.add_folder(name, modified, mode),
            Self::SevenZip(writer) => {
                writer.add_folder(name, (modified, mode));
                Ok(())
            }
        }
    }

    /// Adds the file `name` with the `size` bytes `content` holds.
    fn file(
        &mut self,
        name: &str,
        (modified, mode, size): (u64, u32, u64),
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.add_file(
                name,
                (DosTime::from_unix_seconds(Some(modified)), mode),
                size,
                content,
                cancel,
                progress,
            ),
            Self::Tar(writer) => writer.add_file(name, (modified, mode), size, content, cancel, progress),
            Self::SevenZip(writer) => {
                let read = Cell::new(0);
                let mut content = CountedReader { content, read: &read };
                writer.add_file(name, (modified, mode), &mut content, cancel, &mut || {
                    progress(read.get());
                })
            }
        }
    }

    /// Ends the archive and flushes it into the staging file.
    fn finish(self) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.finish()?.flush()?,
            Self::Tar(writer) => writer.finish()?.flush()?,
            Self::SevenZip(writer) => writer.finish(&mut || {})?,
        }
        Ok(())
    }
}

/// Counts the bytes read through it.
struct CountedReader<'a> {
    content: &'a mut dyn Read,
    read: &'a Cell<u64>,
}

impl Read for CountedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.content.read(buffer)?;
        self.read.set(self.read.get() + count as u64);
        Ok(count)
    }
}

/// Writes the member at `index` into `sink` as `name`: a ZIP's as it is
/// stored, a TAR's or 7z's decompressed and written again.
fn keep_member(
    archive: &mut OpenedArchive,
    sink: &mut Sink,
    (index, member, name): (usize, &ZipMember, &str),
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64),
) -> Result<(), ArchiveError> {
    if let (OpenedArchive::Zip(zip), Sink::Zip(writer)) = (&mut *archive, &mut *sink) {
        let (date, time) = member.modified.fields();
        let method = member.method.number().unwrap_or(0);
        let old_name = old_encoded_name(member, name);
        let raw = RawMember {
            is_utf8_name: old_name.is_none(),
            name: old_name.unwrap_or_else(|| name.as_bytes().to_vec()),
            flags: member.flags,
            method,
            version_needed: match member.method {
                CompressionMethod::Bzip2 => BZIP2_VERSION,
                CompressionMethod::Lzma => LZMA_VERSION,
                _ => 0,
            },
            modified: DosTime { date, time },
            crc: member.crc32,
            compressed_size: member.compressed_size,
            size: member.size,
            external_attributes: member.external_attributes,
            version_made_by: member.version_made_by,
        };
        let (details, local_extra) = zip.details(index, name != member.name)?;
        let copy = MemberCopy { details, local_extra };
        let mut data = zip.open_raw(index)?;
        return writer.add_raw(&raw, copy, &mut data, cancel, progress);
    }
    if let OpenedArchive::Tar(tar) = &*archive {
        sink.set_owner(tar.owner(index).cloned());
        if let Sink::Tar(writer) = &mut *sink {
            writer.set_records(tar.other_records(index));
        }
    }
    let modified = archive.modified_seconds(index).unwrap_or(0);
    let mode = mode_of(member.external_attributes, member.is_directory());
    if member.is_directory() {
        return sink.folder(name, modified, mode);
    }
    let link_target = archive
        .link_targets()
        .and_then(|targets| targets.get(&index))
        .cloned();
    if let (Some(target), Sink::Tar(writer)) = (link_target, &mut *sink) {
        return writer.add_link(name, &target, modified, mode);
    }
    let mut data = archive.open_member(index, None)?;
    let mut content = MemberRead {
        data: &mut data,
        failure: None,
    };
    let written = sink.file(
        name,
        (modified, mode, member.size),
        &mut content,
        cancel,
        progress,
    );
    match (written, content.failure) {
        (Err(_), Some(failure)) => Err(failure),
        (written, _) => written,
    }
}

/// The permissions `external_attributes` record; those of a new file or
/// folder when they record none.
fn mode_of(external_attributes: u32, is_directory: bool) -> u32 {
    match (external_attributes >> 16) & 0o7777 {
        0 if is_directory => FOLDER_MODE,
        0 => FILE_MODE,
        recorded => recorded,
    }
}

/// The bytes a ZIP member's name keeps when it is recorded in an old
/// encoding (no UTF-8 mark) that the archive does not name: written as
/// UTF-8 instead, the characters shown for them would replace the real name
/// for good. `None` for a name written as UTF-8: one that is ASCII or
/// marked already, or that was given characters the old one does not have.
fn old_encoded_name(member: &ZipMember, name: &str) -> Option<Vec<u8>> {
    if member.flags & UTF8_NAME_FLAG != 0 || name.is_ascii() {
        return None;
    }
    let is_from_old_name = |character: char| character.is_ascii() || member.name.contains(character);
    name.chars()
        .all(is_from_old_name)
        .then(|| encode_cp437(name))
        .flatten()
}

/// Adds an item from outside the archive with the permissions `mode`;
/// those of a new item without any.
fn add_external(
    sink: &mut Sink,
    (entry, mode): (&PlannedEntry, Option<u32>),
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64),
) -> Result<(), ArchiveError> {
    let modified = entry.modified.unwrap_or(0);
    match &entry.source {
        None => sink.folder(&entry.name, modified, mode.unwrap_or(FOLDER_MODE))?,
        Some(source) => {
            let mut content = open_source(source, cancel)?;
            sink.file(
                &entry.name,
                (modified, mode.unwrap_or(FILE_MODE), entry.size),
                &mut content,
                cancel,
                progress,
            )?;
        }
    }
    Ok(())
}

/// [`plan_items`] for the items added to an archive: a share mounted in them
/// is asked quietly, with no question to the user.
fn plan_added(uris: &[String], cancel: &Cancellation) -> Result<CompressionPlan, ArchiveError> {
    let mut quiet = |_| {};
    plan_items(uris, &mut MountedShares::new(None, &mut quiet), cancel)
}

/// Adds `entry`, the copy of a member that was cut out, with what the
/// archive had `recorded` about it.
fn put_back(
    sink: &mut Sink,
    entry: &PlannedEntry,
    recorded: &Recorded,
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64),
) -> Result<(), ArchiveError> {
    let modified = recorded.modified;
    let mode = mode_of(recorded.external_attributes, entry.source.is_none());
    let mut content = match &entry.source {
        Some(source) => Some(open_source(source, cancel)?),
        None => None,
    };
    sink.set_owner(recorded.owner.clone());
    match (sink, &mut content) {
        (Sink::Zip(writer), content) => {
            let date = recorded.dos_modified;
            match content {
                Some(content) => {
                    writer.add_file(&entry.name, (date, mode), entry.size, content, cancel, progress)?;
                }
                None => writer.add_folder(&entry.name, date, mode)?,
            }
            writer.set_last_attributes(recorded.external_attributes, recorded.version_made_by);
            Ok(())
        }
        (sink, Some(content)) => sink.file(
            &entry.name,
            (modified, mode, entry.size),
            content,
            cancel,
            progress,
        ),
        (sink, None) => sink.folder(&entry.name, modified, mode),
    }
}

/// A member's data as a reader, keeping the archive's own error.
struct MemberRead<'a, 'b> {
    data: &'a mut MemberData<'b>,
    failure: Option<ArchiveError>,
}

impl Read for MemberRead<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.data.read_chunk(buffer).map_err(|error| {
            let message = error.to_string();
            self.failure = Some(error);
            io::Error::other(message)
        })
    }
}

/// The staging file the new archive is written into.
struct Staging {
    path: PathBuf,
    /// The device and inode of the file this edit created.
    identity: (u64, u64),
}

impl Staging {
    /// Creates a new private staging file in `folder`, never over an
    /// existing item.
    fn create(folder: &Path, cancel: &Cancellation) -> Result<(Self, gio::FileOutputStream), ArchiveError> {
        let digits = random_hex(NAME_BYTES).map_err(|error| {
            TransferError::failed(crate::i18n::format_message(
                "Could not reserve a private staging name. {error}",
                &[("error", &error.to_string())],
            ))
        })?;
        let path = folder.join(format!("{STAGING_PREFIX}{digits}{STAGING_SUFFIX}"));
        let output = gio::File::for_path(&path)
            .create(gio::FileCreateFlags::PRIVATE, Some(cancel.cancellable()))
            .map_err(|error| ArchiveError::from(error).unless_cancelled(cancel))?;
        // Without its identity the file could not be told apart from
        // another later, so the edit stops before writing anything.
        let Some(identity) = identity_at(&path) else {
            drop(output);
            let _ = std::fs::remove_file(&path);
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        };
        Ok((Self { path, identity }, output))
    }

    /// The staging file, opened without following a link, while it is
    /// still the file this edit created.
    fn open_own(&self) -> Result<File, ArchiveError> {
        let file = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
            .open(&self.path)?;
        let metadata = file.metadata()?;
        if (metadata.dev(), metadata.ino()) != self.identity {
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        }
        Ok(file)
    }

    /// Gives the finished staging file the extended attributes (colour
    /// tags among them) of the archive at `archive`, which `original`
    /// describes, its group, the mode `mode` and the access list `access`
    /// the archive had when the edit began, and writes it to the disk.
    fn finish(
        &self,
        archive: &Path,
        original: Fingerprint,
        (mode, access): (u32, Option<AccessList>),
    ) -> Result<(), ArchiveError> {
        let file = self.open_own()?;
        // An archive replaced meanwhile refuses the edit when it is
        // published; nothing of the other file is taken before.
        let previous = open_original(archive, original)?;
        // Nor is a list somebody gave the archive meanwhile undone.
        if AccessList::of(&previous)? != access {
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        }
        let mode = carry_over(access.as_ref(), &previous, &file, mode)?;
        copy_extended_attributes(&previous, &file);
        create::set_archive_mode(&file, mode)?;
        file.sync_all()?;
        Ok(())
    }

    /// Removes the staging file after `cause` stopped the edit, and
    /// returns the error to report: `cause`, or
    /// [`ArchiveError::ArchiveLeftBehind`] when it could not be removed.
    fn discard(&self, cause: ArchiveError) -> ArchiveError {
        match std::fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return cause,
            Ok(metadata) if (metadata.dev(), metadata.ino()) != self.identity => return cause,
            _ => {}
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => cause,
            Err(error) if error.kind() == io::ErrorKind::NotFound => cause,
            Err(error) => ArchiveError::ArchiveLeftBehind {
                cause: Box::new(cause),
                staging_uri: file_uri(&self.path),
                cleanup: error.into(),
            },
        }
    }
}

/// Waits until no other running copy of the app replaces an archive in the
/// folder of `path`, and has the others wait until the returned folder is
/// dropped. `None` where a folder cannot be locked, or not in time: the
/// archive is then replaced as before, as a lock is only between copies of
/// the app. A Cancel ends the wait at once.
fn take_turn(path: &Path, cancel: &Cancellation) -> Option<File> {
    let folder = File::open(path.parent()?).ok()?;
    let end = Instant::now() + TURN_LIMIT;
    loop {
        match flock(&folder, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Some(folder),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR)
                if Instant::now() < end && !cancel.is_cancelled() =>
            {
                std::thread::sleep(TURN_POLL);
            }
            Err(_) => return None,
        }
    }
}

/// Replaces the archive at `path` with the finished staging file, only
/// while it is still the file `original` describes. Returns where the
/// previous archive remains when it could not be removed. A Cancel until
/// then, also while another copy of the app has its turn, keeps the archive.
fn publish(
    staging: &Staging,
    path: &Path,
    original: Fingerprint,
    cancel: &Cancellation,
) -> Result<Option<String>, ArchiveError> {
    let _turn = take_turn(path, cancel);
    if let Err(error) = cancel.check() {
        return Err(staging.discard(error.into()));
    }
    match renameat_with(CWD, &staging.path, CWD, path, RenameFlags::EXCHANGE) {
        Ok(()) => {
            // The staging name now holds what was under the archive's name.
            let previous = std::fs::symlink_metadata(&staging.path)
                .ok()
                .filter(|metadata| metadata.file_type().is_file())
                .map(|metadata| Fingerprint::of(&metadata));
            let is_previous_original = previous.is_some_and(|previous| previous.is_same(&original));
            let is_new_archive = identity_at(path) == Some(staging.identity);
            if !is_previous_original || !is_new_archive {
                // Another program's change goes back under its name.
                if let Err(error) = renameat_with(CWD, &staging.path, CWD, path, RenameFlags::EXCHANGE) {
                    return Err(ArchiveError::ArchiveLeftBehind {
                        cause: Box::new(ArchiveError::ArchiveChangedDuringEdit),
                        staging_uri: file_uri(&staging.path),
                        cleanup: io::Error::from(error).into(),
                    });
                }
                return Err(staging.discard(ArchiveError::ArchiveChangedDuringEdit));
            }
            match std::fs::remove_file(&staging.path) {
                Ok(()) => Ok(None),
                Err(_) => Ok(Some(file_uri(&staging.path))),
            }
        }
        // A file system that cannot exchange names: the archive is checked
        // just before the rename replaces it.
        Err(error) if is_unsupported(error) => {
            let current = Fingerprint::at(path);
            let is_ours = identity_at(&staging.path) == Some(staging.identity);
            if !is_ours || !current.is_ok_and(|current| current.is_same(&original)) {
                return Err(staging.discard(ArchiveError::ArchiveChangedDuringEdit));
            }
            std::fs::rename(&staging.path, path).map_err(|error| staging.discard(error.into()))?;
            Ok(None)
        }
        Err(error) => Err(staging.discard(io::Error::from(error).into())),
    }
}

/// The device and inode of the item at `path`, never following a link.
fn identity_at(path: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Whether a rename failed only because the file system cannot exchange.
fn is_unsupported(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    error == Errno::INVAL || error == Errno::NOSYS || error == Errno::OPNOTSUPP
}

/// Writes the folder's new entries to the disk, as far as it can.
fn sync_folder(folder: &Path) {
    if let Ok(folder) = File::open(folder) {
        // The archive is already replaced; a folder that cannot be synced
        // is written out by the system later.
        let _ = folder.sync_all();
    }
}

/// Seconds since the Unix epoch, for new folders.
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests;
