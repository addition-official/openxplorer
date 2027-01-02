// SPDX-License-Identifier: AGPL-3.0-only
//! Adding items to an archive that holds some of their names already
//! (ARC-030, ARC-032).
//!
//! An added file whose name a file in the archive has, in any letter case as
//! in Windows, is a question for the user: replace that file or leave the
//! new one out ([`NameAnswers`]). A folder goes into the one of its name, so
//! only its files can be asked about. A file never takes a folder's place,
//! nor a folder a file's: such an item can only be left out.
//!
//! What a change replaces is kept whole for Undo, as a small archive of the
//! same kind in the user's cache ([`KeptMembers`]): its members are copied as
//! an edit keeps members, so they come back with their dates, permissions
//! and, in a ZIP, their very bytes. It is gone as soon as no step of Undo
//! needs it.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::copies::{copy_folder_name, prepare_copies_root, remove_old_folders};
use super::create::CompressionPlan;
use super::edit::{parent_of, Stop};
use super::zip::{DosDateTime, ZipMember};
use super::ArchiveError;

/// What the user decided about the names an archive holds already, by the
/// path each added item would have in it ([`TakenName::path`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameAnswers {
    /// Each with the size and the date the added file had when the user
    /// chose it, where they matter ([`Self::replace_with`]).
    replaced: HashMap<String, Option<(u64, Option<u64>)>>,
    left_out: HashSet<String>,
}

impl NameAnswers {
    /// The added file `path` takes the place of the one in the archive.
    pub fn replace(&mut self, path: &str) {
        self.replaced.insert(path.to_owned(), None);
    }

    /// [`Self::replace`] with the file `taken` was asked about: one of
    /// another size or date by the time it is added is a question again.
    pub fn replace_with(&mut self, taken: &TakenName) {
        let seen = (taken.added.size, taken.added.modified);
        self.replaced.insert(taken.path.clone(), Some(seen));
    }

    /// Whether `entry`, which would be `path`, replaces what is there.
    fn replaces(&self, path: &str, entry: &super::create::PlannedEntry) -> bool {
        self.replaced
            .get(path)
            .is_some_and(|seen| seen.is_none_or(|seen| seen == (entry.size, entry.modified)))
    }

    /// The answers once they were carried out, for Redo, which looks at the
    /// added items in its own way.
    pub(super) fn carried_out(&self) -> Self {
        Self {
            replaced: self.replaced.keys().map(|path| (path.clone(), None)).collect(),
            left_out: self.left_out.clone(),
        }
    }

    /// The added item `path` is not added.
    pub fn leave_out(&mut self, path: &str) {
        self.left_out.insert(path.to_owned());
    }

    /// Whether nothing is replaced.
    pub fn replaces_nothing(&self) -> bool {
        self.replaced.is_empty()
    }
}

/// One of the two items of a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedItem {
    /// Its own name.
    pub name: String,
    /// A folder, not a file.
    pub is_folder: bool,
    /// A file's size in bytes.
    pub size: u64,
    /// When it was last changed, in seconds since the Unix epoch.
    pub modified: Option<u64>,
    /// Whether it was changed after the other one, by more than what the
    /// archive drops from a date it keeps ([`MemberDates`]).
    pub is_newer: bool,
}

/// An added item whose name an item of the archive has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenName {
    /// The path it would have in the archive, without a folder's `/`.
    pub path: String,
    /// Where it comes from.
    pub source_uri: String,
    /// The added item.
    pub added: NamedItem,
    /// The one in the archive.
    pub present: NamedItem,
}

impl TakenName {
    /// Whether the added item can take the place of the other: both are
    /// files.
    pub fn is_replaceable(&self) -> bool {
        !self.added.is_folder && !self.present.is_folder
    }
}

/// The dates of an archive's members, as closely as its kind keeps them.
pub(super) struct MemberDates<'a> {
    /// When a member was last changed, in seconds since the Unix epoch.
    pub(super) modified: &'a dyn Fn(usize) -> Option<u64>,
    /// Whether they are a ZIP's: local times in steps of two seconds, from
    /// 1980 on. The other kinds keep whole seconds, as an added item's date
    /// is read.
    pub(super) are_dos_times: bool,
}

impl MemberDates<'_> {
    /// Whether an item changed at `added` is newer than a member that says
    /// `present`, and whether the member is the newer one: neither where the
    /// member may be a copy of that very item.
    fn newer(&self, added: Option<u64>, present: Option<u64>) -> (bool, bool) {
        let (Some(added), Some(present)) = (added, present) else {
            return (false, false);
        };
        if !self.are_dos_times {
            return (added > present, present > added);
        }
        // This app drops the odd second, other programs, Windows among
        // them, go up to the next step.
        let kept = DosDateTime::from_unix_seconds(added).to_unix_seconds();
        let kept = kept.unwrap_or(added);
        (kept > present, present > kept.saturating_add(DOS_TIME_STEP))
    }
}

/// The seconds between two times a ZIP can keep.
const DOS_TIME_STEP: u64 = 2;

/// How added items go in beside what is there.
#[derive(Debug, Default)]
pub(super) struct Placement {
    /// The members that go: each file replaced.
    pub(super) replaced: HashSet<usize>,
    /// Whether an added folder went into one that was there.
    pub(super) is_merged: bool,
    /// The added items with something in the archive now, as it names them
    /// at the top of their folder.
    pub(super) tops: Vec<String>,
    /// The path in the archive of each added item at the top, by the name it
    /// came with.
    pub(super) top_paths: HashMap<String, String>,
}

/// What the archive has at a path, folders without their `/`.
struct Present<'a> {
    path: &'a str,
    is_folder: bool,
    /// The member; `None` for a folder that only shows by what is in it.
    member: Option<usize>,
}

/// Places the entries of `added`, named from their top, into `folder` of an
/// archive holding `members`, as `answers` says: what is left out leaves the
/// plan, and the rest gets its path in the archive.
///
/// # Errors
///
/// The names nothing was decided about, with the `dates` of the members; or
/// a name that two of the added items would have, as those in `Docs` and in
/// `docs` may, which both go into the archive's `Docs`.
pub(super) fn place(
    members: &[ZipMember],
    added: &mut CompressionPlan,
    folder: &str,
    answers: &NameAnswers,
    dates: &MemberDates<'_>,
) -> Result<Placement, Stop> {
    let present = PresentItems::of(members);
    let mut placement = Placement::default();
    let mut undecided = Vec::new();
    let mut replaced: HashSet<&str> = HashSet::new();
    // Each added folder's path in the archive, by its name in the plan, or
    // `None` for one left out.
    let mut folders: HashMap<String, Option<String>> = HashMap::new();
    let mut placed = Vec::with_capacity(added.entries.len());
    // What goes in, by its path, and whether it is a folder.
    let mut goes: HashMap<String, bool> = HashMap::with_capacity(added.entries.len());
    for mut entry in std::mem::take(&mut added.entries) {
        let is_folder = entry.source.is_none();
        let name = entry.name.trim_end_matches('/').to_owned();
        let (parent, last) = name.rsplit_once('/').map_or(("", name.as_str()), |parts| parts);
        let top = name.split('/').next().unwrap_or(&name).to_owned();
        let into = if parent.is_empty() {
            folder.to_owned()
        } else {
            let Some(Some(path)) = folders.get(parent) else {
                // In a folder that is left out.
                if is_folder {
                    folders.insert(name, None);
                }
                continue;
            };
            format!("{path}/")
        };
        let path = format!("{into}{last}");
        let decided = format!("{folder}{name}");
        let mut goes_in = |path: &str, tops: &mut Placement| {
            if is_folder {
                folders.insert(name.clone(), Some(path.to_owned()));
            }
            if parent.is_empty() {
                tops.top_paths.insert(top.clone(), path.to_owned());
            }
        };
        match present.at(&path) {
            None => goes_in(&path, &mut placement),
            Some(there) if there.is_folder && is_folder => {
                // Into the folder that is there, under its own name.
                goes_in(there.path, &mut placement);
                placement.is_merged = true;
                continue;
            }
            Some(_) if answers.left_out.contains(&decided) => {
                if is_folder {
                    folders.insert(name, None);
                }
                continue;
            }
            Some(there) if !there.is_folder && !is_folder && answers.replaces(&decided, &entry) => {
                replaced.insert(there.path);
                goes_in(&path, &mut placement);
            }
            Some(there) => {
                if is_folder {
                    folders.insert(name.clone(), None);
                }
                undecided.push(taken(&entry, decided, there, members, dates));
                continue;
            }
        }
        if let Some(path) = placement.top_paths.get(&top) {
            let shown = if name.contains('/') || is_folder {
                format!("{path}/")
            } else {
                path.clone()
            };
            if placement.tops.last() != Some(&shown) {
                placement.tops.push(shown);
            }
        }
        match goes.insert(path.clone(), is_folder) {
            None => {}
            // The two folders are one in the archive.
            Some(true) if is_folder => continue,
            // One would hide the other.
            Some(_) => {
                return Err(Stop::Refused(ArchiveError::MemberExists {
                    name: last.to_owned(),
                }))
            }
        }
        entry.name = if is_folder { format!("{path}/") } else { path };
        placed.push(entry);
    }
    added.entries = placed;
    // A ZIP may hold one name twice. All are looked for at once, as there may
    // be as many as there are members.
    let goes = members.iter().enumerate();
    let goes = goes.filter(|(_, member)| replaced.contains(member.name.as_str()));
    placement.replaced = goes.map(|(index, _)| index).collect();
    if undecided.is_empty() {
        Ok(placement)
    } else {
        Err(Stop::Asks(undecided))
    }
}

/// The question about `entry`, which would be `path`, where `there` is.
fn taken(
    entry: &super::create::PlannedEntry,
    path: String,
    there: &Present<'_>,
    members: &[ZipMember],
    dates: &MemberDates<'_>,
) -> TakenName {
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
    let source_uri = entry
        .source
        .as_ref()
        .map(|source| gio::prelude::FileExt::uri(source).to_string())
        .unwrap_or_default();
    let modified = there.member.and_then(dates.modified);
    let (is_added_newer, is_present_newer) = dates.newer(entry.modified, modified);
    TakenName {
        added: NamedItem {
            name: last(&path),
            is_folder: entry.source.is_none(),
            size: entry.size,
            modified: entry.modified,
            is_newer: is_added_newer,
        },
        present: NamedItem {
            name: last(there.path),
            is_folder: there.is_folder,
            size: there.member.map_or(0, |index| members[index].size),
            modified,
            is_newer: is_present_newer,
        },
        path,
        source_uri,
    }
}

/// Everything an archive has, by its path in lower case.
struct PresentItems<'a>(HashMap<String, Vec<Present<'a>>>);

impl<'a> PresentItems<'a> {
    fn of(members: &'a [ZipMember]) -> Self {
        let mut items: HashMap<String, Vec<Present<'a>>> = HashMap::new();
        let mut seen: HashSet<(&str, bool)> = HashSet::new();
        for (index, member) in members.iter().enumerate() {
            let folders = member.name.match_indices('/').map(|(slash, _)| slash);
            let folders = folders.map(|slash| (&member.name[..slash], true));
            let own = (!member.name.ends_with('/')).then_some((member.name.as_str(), false));
            for (path, is_folder) in folders.chain(own) {
                if path.is_empty() || !seen.insert((path, is_folder)) {
                    continue;
                }
                items.entry(path.to_lowercase()).or_default().push(Present {
                    path,
                    is_folder,
                    member: (!is_folder).then_some(index),
                });
            }
        }
        Self(items)
    }

    /// What is at `path`: that very name before one in another letter case,
    /// but always in that very folder. An archive can have `Docs` beside
    /// `docs`, and what is in one is not in the way of the other.
    fn at(&self, path: &str) -> Option<&Present<'a>> {
        let same = self.0.get(&path.to_lowercase())?;
        let folder = parent_of(path);
        same.iter()
            .find(|item| item.path == path)
            .or_else(|| same.iter().find(|item| parent_of(item.path) == folder))
    }
}

/// How long an archive of replaced items stays after a crash.
const LEFT_BEHIND: Duration = Duration::from_hours(24);
const FOLDER_PREFIX: &str = "replaced-";

/// Where the replaced items are kept: `$XDG_CACHE_HOME/winspace/zip-replaced`.
fn kept_root() -> PathBuf {
    glib::user_cache_dir().join("winspace").join("zip-replaced")
}

/// The members a change replaced, in an archive of their own that lasts as
/// long as this.
#[derive(Debug, Clone)]
pub(super) struct KeptMembers(Arc<KeptArchive>);

#[derive(Debug)]
struct KeptArchive {
    folder: PathBuf,
    archive: PathBuf,
}

impl Drop for KeptArchive {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl PartialEq for KeptMembers {
    fn eq(&self, other: &Self) -> bool {
        self.0.folder == other.0.folder
    }
}

impl Eq for KeptMembers {}

impl KeptMembers {
    /// A place for the members replaced in an archive whose name ends with
    /// `ending`; nothing is written yet.
    pub(super) fn new(ending: &str) -> io::Result<Self> {
        let root = kept_root();
        prepare_copies_root(&root)?;
        remove_old_folders(&root, is_left_behind, LEFT_BEHIND);
        let folder = root.join(format!(
            "{FOLDER_PREFIX}{}-{}",
            std::process::id(),
            copy_folder_name()?
        ));
        std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(&folder)?;
        let archive = folder.join(format!("replaced{ending}"));
        Ok(Self(Arc::new(KeptArchive { folder, archive })))
    }

    /// The archive that holds them.
    pub(super) fn archive(&self) -> &Path {
        &self.0.archive
    }
}

/// Whether the folder `name` belongs to a copy of the app that is gone.
fn is_left_behind(name: &str) -> bool {
    let process = name
        .strip_prefix(FOLDER_PREFIX)
        .and_then(|rest| rest.split('-').next());
    process
        .and_then(|process| process.parse::<u32>().ok())
        .is_some_and(|process| !Path::new("/proc").join(process.to_string()).exists())
}
