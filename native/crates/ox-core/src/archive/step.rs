// SPDX-License-Identifier: AGPL-3.0-only
//! Taking back a change inside an archive (ARC-030, OPS-029, OPS-031): the
//! opposite change, made as any other ([`ArchiveEditor`]), so a finished new
//! archive takes the old one's place and a cancellation or a failure leaves
//! the old one whole.
//!
//! | Change | Taken back by |
//! |---|---|
//! | Items added | Removing exactly those; the archive's mode is as before |
//! | Items added in place of others | Removing exactly those and putting the others back as they were |
//! | New folder | Removing it, while it holds nothing |
//! | Rename, move inside the archive | The rename or move back |
//! | Items cut out into a folder | Adding them again, reading them back, then moving the copies to the Recycle Bin |
//!
//! The safety rules:
//!
//! - A step is about one state of the archive's file ([`ArchiveState`]).
//!   While the file is any other, changed, moved or replaced by another
//!   program, nothing is done ([`StepRefusal::ArchiveChanged`]). A step
//!   taken writes the file anew; [`ArchiveStep::follow`] has the older steps
//!   go on from there.
//! - An added item leaves the archive without a question only while what it
//!   was copied from is there as it was, looked at again right before the
//!   archive is replaced. Else the archive may hold the only copy
//!   ([`ArchiveStep::only_copies`]), and the app asks first. The app's own
//!   temporary copies of items from another archive never count.
//! - Adding again (Redo) needs the originals as they were.
//! - Items cut out leave their folder only once the archive, read back from
//!   the disk, holds the same bytes, and they go to the Recycle Bin.
//! - Nothing is kept for a step but names and dates, and the items an added
//!   one replaced, in the user's private cache for as long as the step
//!   lasts: no password. An encrypted archive is never changed.

use std::path::{Path, PathBuf};

use gio::prelude::*;
use sha2::{Digest, Sha256};

use super::edit::{
    archive_holds, ArchiveEdit, ArchiveEditor, ArchiveState, EditedArchive, ModeChange, RecordedMembers,
    Replacement,
};
use super::taken_names::NameAnswers;
use super::worker::on_worker;
use super::ArchiveError;
use crate::location::ArchiveLocation;
use crate::transfer::{Cancellation, Node};

/// The deepest folder looked into for an item's state.
const MAX_DEPTH: usize = 128;
/// The most items looked at for an item's state, as links can lead to the
/// same folder again and again; no more go into an archive at once.
const MAX_ITEMS: usize = 1_000_000;

/// What is read of each item for its state.
const STATE_ATTRIBUTES: &str = "standard::name,standard::type,standard::size,standard::symlink-target,\
     time::modified,time::modified-nsec,time::changed,time::changed-nsec,unix::device,unix::inode";

/// An item outside the archive, with everything inside it, as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideItem {
    /// Where it is.
    pub uri: String,
    /// A digest of the names, sizes, dates and file numbers of it and all
    /// inside it; `None` when that cannot be told, or when the item is no
    /// original but a temporary copy of the app's.
    state: Option<[u8; 32]>,
}

impl OutsideItem {
    /// The item at `uri` as it is now.
    pub fn now(uri: &str) -> Self {
        let file = gio::File::for_uri(uri);
        let is_temporary = file.path().is_some_and(|path| is_temporary_copy(&path));
        Self {
            uri: uri.to_owned(),
            state: (!is_temporary).then(|| state_of(&file)).flatten(),
        }
    }

    /// Whether the item is there and as it was, for certain.
    pub fn is_as_it_was(&self) -> bool {
        self.state.is_some() && Self::now(&self.uri).state == self.state
    }

    /// The item, of which nothing is known any more.
    pub(super) fn unknown(self) -> Self {
        Self { state: None, ..self }
    }

    /// Whether its state is known, without which it is never as it was.
    pub(super) fn is_known(&self) -> bool {
        self.state.is_some()
    }
}

/// Whether the item at `path` is one of the app's temporary copies, also by
/// way of a link.
fn is_temporary_copy(path: &Path) -> bool {
    let root = super::copies_root();
    let is_there = |real: PathBuf| root.canonicalize().is_ok_and(|root| real.starts_with(root));
    path.starts_with(&root) || path.canonicalize().is_ok_and(is_there)
}

/// The digest of `file` and everything inside it. What a link leads to counts
/// as well: the archive holds that, not the link.
fn state_of(file: &gio::File) -> Option<[u8; 32]> {
    let mut state = State::default();
    // The folder that holds the item counts as walked, as when it is added.
    let folder = file.parent().and_then(|folder| folder.path());
    state
        .walked
        .extend(folder.and_then(|folder| folder.canonicalize().ok()));
    state.add_item(file, 0)?;
    Some(state.digest.finalize().into())
}

/// The digest of an item while it is walked, in the way it is added to an
/// archive (`create::plan`).
#[derive(Default)]
struct State {
    digest: Sha256,
    items: usize,
    /// The real paths of the folders being walked, so a link back up is not
    /// followed.
    walked: Vec<PathBuf>,
}

impl State {
    /// Adds what `file` is, then what it leads to or holds.
    fn add_item(&mut self, file: &gio::File, depth: usize) -> Option<()> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let info = file
            .query_info(STATE_ATTRIBUTES, flags, gio::Cancellable::NONE)
            .ok()?;
        self.add(file, &info, depth)
    }

    /// Adds what `info` says of `file`, then what it leads to, or each item
    /// inside it by name.
    fn add(&mut self, file: &gio::File, info: &gio::FileInfo, depth: usize) -> Option<()> {
        use std::os::unix::ffi::OsStrExt;

        self.items += 1;
        if depth > MAX_DEPTH || self.items > MAX_ITEMS {
            return None;
        }
        let name = info.name();
        let name = name.as_os_str().as_bytes();
        self.digest.update((name.len() as u64).to_le_bytes());
        self.digest.update(name);
        for attribute in STATE_ATTRIBUTES.split(',').skip(1) {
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
        let path = link.path().filter(|_| link.has_uri_scheme("file"));
        let Some(target) = path.and_then(|path| path.canonicalize().ok()) else {
            self.digest.update(b"nowhere");
            return Some(());
        };
        if self.walked.iter().any(|walked| walked.starts_with(&target)) {
            self.digest.update(b"loop");
            return Some(());
        }
        if is_temporary_copy(&target) {
            return None;
        }
        self.add_item(&gio::File::for_path(target), depth + 1)
    }

    /// Adds each item inside `folder`.
    fn add_children(&mut self, folder: &gio::File, depth: usize) -> Option<()> {
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let listing = folder
            .enumerate_children(STATE_ATTRIBUTES, flags, gio::Cancellable::NONE)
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

/// What taking a step does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    /// Removes what was put in.
    Remove {
        /// The items at the top of their folder.
        members: Vec<String>,
        /// A digest of the names and sizes of all they held.
        held: [u8; 32],
        /// What was put in, to do so again.
        again: Box<Change>,
        /// What it replaced, or the folders it went into, which stay.
        replacement: Option<Replacement>,
    },
    /// Adds `items` to `folder`.
    Add {
        items: Vec<OutsideItem>,
        folder: String,
        /// What the user decided about the names that were taken.
        answers: Option<NameAnswers>,
    },
    /// Creates the empty folder `name` in `folder`.
    CreateFolder { folder: String, name: String },
    /// Renames `member`.
    Rename { member: String, new_name: String },
    /// Moves `members` into `folder`.
    Move { members: Vec<String>, folder: String },
    /// Adds `copies`, which were cut out of `folder`, there again; then they
    /// go to the Recycle Bin.
    PutBack {
        copies: Vec<OutsideItem>,
        folder: String,
        /// What the archive recorded about them besides their data.
        recorded: RecordedMembers,
    },
}

/// A change inside an archive Undo or Redo can take back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveStep {
    archive_uri: String,
    change: Change,
    /// The archive the step is for.
    now: ArchiveState,
    /// The archive before the change, which this step makes again.
    before: ArchiveState,
    /// What the change did to the archive's mode, if anything.
    mode_change: Option<ModeChange>,
}

/// Why a step was not taken and never can be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepRefusal {
    /// The archive is not the file the step left.
    ArchiveChanged,
    /// The archive is, but the app itself changed the items of the step
    /// since, as by a delete.
    ContentsChanged,
    /// The item of this name outside the archive is not as it was.
    ItemChanged(String),
}

/// A step that was not taken; the archive is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepError {
    /// It never can be.
    Refused(StepRefusal),
    /// Cancelled or failed: it can be tried again.
    Failed(ArchiveError),
}

impl From<ArchiveError> for StepError {
    fn from(error: ArchiveError) -> Self {
        match error {
            ArchiveError::ArchiveChangedSince => Self::Refused(StepRefusal::ArchiveChanged),
            ArchiveError::MemberMissing
            | ArchiveError::MemberExists { .. }
            | ArchiveError::NamesTaken { .. } => Self::Refused(StepRefusal::ContentsChanged),
            error => Self::Failed(error),
        }
    }
}

/// A step taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepTaken {
    /// The finished change.
    pub edited: EditedArchive,
    /// What takes this back in turn; `None` when nothing can.
    pub inverse: Option<ArchiveStep>,
    /// The items that are in the archive again, whose copies outside go to
    /// the Recycle Bin now.
    pub copies_to_recycle: Vec<String>,
    /// Items put back whose copies are not certainly in the archive, or
    /// changed meanwhile: they stay outside too.
    pub copies_stay: bool,
}

/// The name of the item at `uri`, for messages.
fn name_of(uri: &str) -> String {
    crate::gio_node::GioNode::new(uri)
        .name()
        .to_string_lossy()
        .into_owned()
}

impl ArchiveStep {
    /// What takes `edit` back, once it made `edited`: `None` for a delete,
    /// which keeps nothing, and for a change that changed nothing.
    pub fn taking_back(edit: &ArchiveEdit, edited: &EditedArchive) -> Option<Self> {
        if !edited.is_changed {
            return None;
        }
        let replacement = edited.replacement.clone();
        let members = replacement
            .as_ref()
            .map_or_else(|| edited.changed.clone(), |replacement| replacement.added.clone());
        let answers = replacement
            .as_ref()
            .map(|replacement| replacement.answers.clone());
        let removing = |again: Change| Change::Remove {
            members,
            held: edited.held,
            again: Box::new(again),
            replacement,
        };
        let change = match edit {
            ArchiveEdit::AddItems { folder, .. } => removing(Change::Add {
                items: edited.sources.clone(),
                folder: folder.clone(),
                answers,
            }),
            ArchiveEdit::CreateFolder { folder, name } => removing(Change::CreateFolder {
                folder: folder.clone(),
                name: name.clone(),
            }),
            ArchiveEdit::RenameMember { member, .. } => Change::Rename {
                member: edited.changed.first()?.clone(),
                new_name: last_name(member).to_owned(),
            },
            ArchiveEdit::MoveMembers { members, folder } => {
                // Those that were there already stayed.
                let moved = members.iter().filter(|member| folder_of(member) != *folder);
                let mut folders = moved.map(|member| folder_of(member));
                let from = folders.next()?.to_owned();
                if folders.any(|other| other != from) {
                    return None;
                }
                Change::Move {
                    members: edited.changed.clone(),
                    folder: from,
                }
            }
            ArchiveEdit::DeleteMembers { .. } => return None,
        };
        Some(Self::of(change, edited))
    }

    /// What puts `copies` back into the archive the members `members` were
    /// cut out of by the delete that made `edited`. `None` when it could not
    /// be exactly what was there: a copy under another name, items of
    /// several folders, or a copy that is not a file or folder here.
    pub fn putting_back(
        members: &[String],
        copies: Vec<OutsideItem>,
        edited: &EditedArchive,
    ) -> Option<Self> {
        let folder = folder_of(members.first()?).to_owned();
        let is_back = |(member, copy): (&String, &OutsideItem)| {
            folder_of(member) == folder
                && copy.is_known()
                && copy.uri.starts_with("file:")
                && name_of(&copy.uri) == last_name(member)
        };
        let is_exact = members.len() == copies.len() && members.iter().zip(&copies).all(is_back);
        (is_exact && edited.is_changed).then(|| {
            let recorded = edited.removed.clone();
            Self::of(
                Change::PutBack {
                    copies,
                    folder,
                    recorded,
                },
                edited,
            )
        })
    }

    fn of(change: Change, edited: &EditedArchive) -> Self {
        Self {
            archive_uri: edited.uri.clone(),
            change,
            now: edited.after,
            before: edited.before,
            mode_change: ModeChange::by(edited),
        }
    }

    /// The archive.
    pub fn archive_uri(&self) -> &str {
        &self.archive_uri
    }

    /// The archive before the change this step takes back.
    pub fn before(&self) -> ArchiveState {
        self.before
    }

    /// The archive the step is for.
    pub fn now(&self) -> ArchiveState {
        self.now
    }

    /// The file `from` of this archive was written anew as `to`, holding
    /// what it held or, after a delete, less.
    pub fn follow(&mut self, from: ArchiveState, to: ArchiveState) {
        for state in [&mut self.now, &mut self.before] {
            if *state == from {
                *state = to;
            }
        }
    }

    /// Each folder the step takes away from its place in the archive, with
    /// the folder it is in, for the tabs that show it or one inside it.
    pub fn folders_leaving(&self) -> Vec<(String, String)> {
        let members = match &self.change {
            Change::Remove { members, .. } | Change::Move { members, .. } => members.as_slice(),
            Change::Rename { member, .. } => std::slice::from_ref(member),
            Change::Add { .. } | Change::CreateFolder { .. } | Change::PutBack { .. } => &[],
        };
        let folders = members.iter().filter(|member| member.ends_with('/'));
        folders
            .map(|folder| (folder.clone(), folder_of(folder).to_owned()))
            .collect()
    }

    /// The files and folders the step reads or changes: the archive, and
    /// the items outside.
    pub fn locations(&self) -> Vec<String> {
        let items = match &self.change {
            Change::Add { items, .. } | Change::PutBack { copies: items, .. } => items.as_slice(),
            _ => &[],
        };
        let items = items.iter().map(|item| item.uri.clone());
        std::iter::once(self.archive_uri.clone()).chain(items).collect()
    }

    /// The items the step takes out of the archive that may be the only
    /// copies, each by its address in it and its name: what they were copied from is gone
    /// or not as it was. The app asks before they go. Blocking.
    pub fn only_copies(&self) -> Vec<(String, String)> {
        let Change::Remove { again, .. } = &self.change else {
            return Vec::new();
        };
        let Change::Add { items, folder, .. } = &**again else {
            return Vec::new();
        };
        items
            .iter()
            .filter(|item| !item.is_as_it_was())
            .map(|item| (self.place_of(item, folder), name_of(&item.uri)))
            .collect()
    }

    /// The address in the archive of `item`, added to `folder`.
    fn place_of(&self, item: &OutsideItem, folder: &str) -> String {
        let root = ArchiveLocation::root(&self.archive_uri);
        root.member(&format!("{folder}{}", name_of(&item.uri))).uri()
    }

    /// Takes the step with `editor`. The user agreed that the added items at
    /// the addresses `agreed` go though they may be the only copies
    /// ([`Self::only_copies`]); each other one still needs its original.
    /// Blocking.
    ///
    /// # Errors
    ///
    /// [`StepError`]; the archive is as it was then.
    pub fn take(
        &self,
        editor: ArchiveEditor,
        agreed: &[String],
        cancel: &Cancellation,
    ) -> Result<StepTaken, StepError> {
        let changed = |items: &[OutsideItem]| {
            let item = items.iter().find(|item| !item.is_as_it_was());
            item.map(|item| StepError::Refused(StepRefusal::ItemChanged(name_of(&item.uri))))
        };
        let mut editor = editor.expecting(self.now);
        let edit = match &self.change {
            Change::Remove {
                members,
                held,
                again,
                replacement,
            } => {
                editor = editor.expecting_held(members.clone(), *held);
                if let Some(replacement) = replacement {
                    editor = editor.taking_out_exactly(replacement.kept.clone());
                }
                if let Change::Add { items, folder, .. } = &**again {
                    // A private item may have taken rights from it.
                    editor = editor.taking_back_mode(self.mode_change);
                    let is_agreed = |item: &&OutsideItem| agreed.contains(&self.place_of(item, folder));
                    let items: Vec<OutsideItem> =
                        items.iter().filter(|item| !is_agreed(item)).cloned().collect();
                    editor = editor.checking_last(move || items.iter().all(OutsideItem::is_as_it_was));
                }
                ArchiveEdit::DeleteMembers {
                    members: members.clone(),
                }
            }
            Change::Add { items, folder, .. }
            | Change::PutBack {
                copies: items,
                folder,
                ..
            } => {
                if let Some(refusal) = changed(items) {
                    return Err(refusal);
                }
                match &self.change {
                    Change::PutBack { recorded, .. } => editor = editor.with_recorded(recorded.clone()),
                    Change::Add {
                        answers: Some(answers),
                        ..
                    } => editor = editor.answering(answers.clone()),
                    _ => {}
                }
                ArchiveEdit::AddItems {
                    uris: items.iter().map(|item| item.uri.clone()).collect(),
                    folder: folder.clone(),
                }
            }
            Change::CreateFolder { folder, name } => ArchiveEdit::CreateFolder {
                folder: folder.clone(),
                name: name.clone(),
            },
            Change::Rename { member, new_name } => {
                editor = editor.with_old_name();
                ArchiveEdit::RenameMember {
                    member: member.clone(),
                    new_name: new_name.clone(),
                }
            }
            Change::Move { members, folder } => ArchiveEdit::MoveMembers {
                members: members.clone(),
                folder: folder.clone(),
            },
        };
        let edited = editor.edit(&self.archive_uri, &edit, cancel)?;
        let mut taken = StepTaken {
            inverse: None,
            copies_to_recycle: Vec::new(),
            copies_stay: false,
            edited,
        };
        match &self.change {
            Change::Remove { again, .. } => {
                let can_repeat = match &**again {
                    Change::Add { items, .. } => items.iter().all(OutsideItem::is_as_it_was),
                    _ => true,
                };
                taken.inverse = can_repeat.then(|| Self::of((**again).clone(), &taken.edited));
            }
            Change::PutBack { copies, folder, .. } => {
                let uris: Vec<String> = copies.iter().map(|copy| copy.uri.clone()).collect();
                let paths: Option<Vec<PathBuf>> =
                    uris.iter().map(|uri| gio::File::for_uri(uri).path()).collect();
                let is_whole = taken.edited.left_out.is_empty()
                    && paths.is_some_and(|paths| archive_holds(&self.archive_uri, folder, &paths))
                    && copies.iter().all(OutsideItem::is_as_it_was);
                if is_whole {
                    taken.copies_to_recycle = uris;
                } else {
                    taken.copies_stay = true;
                }
            }
            _ => taken.inverse = Self::taking_back(&edit, &taken.edited),
        }
        Ok(taken)
    }

    /// [`Self::take`] on a GIO worker thread.
    ///
    /// # Errors
    ///
    /// See [`Self::take`].
    pub async fn take_in_background(
        &self,
        editor: ArchiveEditor,
        agreed: &[String],
        cancel: &Cancellation,
    ) -> Result<StepTaken, StepError> {
        let (step, agreed, cancel) = (self.clone(), agreed.to_vec(), cancel.clone());
        on_worker(move || Ok(step.take(editor, &agreed, &cancel)))
            .await
            .map_err(StepError::Failed)?
    }
}

/// The folder `member` is in, `""` at the top.
fn folder_of(member: &str) -> &str {
    let trimmed = member.trim_end_matches('/');
    trimmed.rfind('/').map_or("", |slash| &member[..=slash])
}

/// The name of `member` in its folder.
fn last_name(member: &str) -> &str {
    member[folder_of(member).len()..].trim_end_matches('/')
}

#[cfg(test)]
mod tests;
