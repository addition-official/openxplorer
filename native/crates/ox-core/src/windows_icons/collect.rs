// SPDX-License-Identifier: AGPL-3.0-only
//! Gets the Windows icon files for the user: finds them on a Windows
//! drive or in a folder they were copied to, and copies them into a folder
//! of the app's own (LOOK-030, LOOK-034).
//!
//! The place they come from is only read. Every step into it opens one
//! name relative to the folder it already holds, in any letter case, and
//! never follows a link, so nothing outside the chosen place is read.
//! The copy goes into a fresh folder beside earlier ones, is checked, and
//! gets its final name last, so a copy that stops halfway never takes the
//! place of a set in use; the settings name the new set only then.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};

use super::{IconFile, IconLibrary, IconRole};
use crate::transfer::Cancellation;

#[cfg(test)]
mod tests;

/// The files that hold the icons, each with whether the set needs it. The
/// phone's is optional, as Windows shows it only for portable devices.
const LIBRARIES: [(IconLibrary, bool); 3] = [
    (IconLibrary::Imageres, true),
    (IconLibrary::Shell32, true),
    (IconLibrary::Wpdshext, false),
];
/// The folders of File Explorer's pictures below its `images` folder, one
/// for each look.
const LOOKS: [&[&str]; 4] = [
    &["contrast-standard", "theme-light"],
    &["contrast-standard", "theme-dark"],
    &["contrast-white"],
    &["contrast-black"],
];
/// Windows File Explorer's package in `SystemApps`, up to its publisher.
const EXPLORER_PACKAGE: &str = "microsoftwindows.client.fileexp_";
/// The name of the pictures' folder in a set.
const PICTURES: &str = "images";
/// What a finished set's folder and an unfinished one's start with.
const SET: &str = "icons-";
const UNFINISHED: &str = "new-";
/// A real `imageres.dll.mun` has 24 MB; one of these is not one.
const LARGEST_LIBRARY: u64 = 256 * 1024 * 1024;
/// A picture has a few kilobytes; the app draws none larger.
const LARGEST_PICTURE: u64 = 256 * 1024;
/// The most pictures one look's folder may hold.
const MOST_PICTURES: usize = 4000;
/// How much space stays free beside the copy.
const SPARE_ROOM: u64 = 32 * 1024 * 1024;
/// How deep, over how many folders and names, and how long a chosen folder
/// is searched.
const DEEPEST: usize = 9;
const MOST_FOLDERS: usize = 5000;
const MOST_NAMES: usize = 500_000;
const LONGEST_SEARCH: Duration = Duration::from_mins(1);
/// How much is copied between two looks at the cancellation.
const CHUNK: usize = 1024 * 1024;
/// How old an unfinished or unused set is before it is taken for one left
/// behind, not one another window is making.
const LEFT_BEHIND: Duration = Duration::from_hours(1);

/// Where the files are looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A drive Windows is on: only where Windows keeps them.
    WindowsDrive,
    /// A folder or stick they were copied to: there, and in the folders in
    /// it.
    CopiedFolder,
}

/// Why no icons were got.
#[derive(Debug, thiserror::Error)]
pub enum CollectError {
    /// The files are not there.
    #[error("the Windows icon files are not there")]
    NotFound,
    /// Only the files of the same name from `System32` are there.
    #[error("only the files without icons are there")]
    WrongFiles,
    /// A file is not a whole icon file.
    #[error("a Windows icon file is damaged")]
    Damaged,
    /// The copy does not fit.
    #[error("{needed} bytes are needed")]
    NoRoom {
        /// How much room the copy needs.
        needed: u64,
    },
    /// The place cannot be read.
    #[error("{0}")]
    Unreadable(std::io::Error),
    /// The copy cannot be written.
    #[error("{0}")]
    Unwritable(std::io::Error),
    /// It was cancelled.
    #[error("cancelled")]
    Cancelled,
}

/// A finished set of copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collected {
    /// The copied icon files.
    pub files: Vec<PathBuf>,
    /// The copied folder of File Explorer's pictures, when it was there.
    pub pictures: Option<PathBuf>,
}

/// How far the work is, readable while it runs.
#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<Counters>);

#[derive(Debug, Default)]
struct Counters {
    steps: AtomicU64,
    copied: AtomicU64,
    total: AtomicU64,
}

impl Progress {
    /// Grows with every step, so a value that stays the same means the
    /// drive does not answer.
    pub fn steps(&self) -> u64 {
        self.0.steps.load(Ordering::Relaxed)
    }

    /// How much of the copy is done, from 0 to 1; `None` before it starts.
    pub fn fraction(&self) -> Option<f64> {
        let total = self.0.total.load(Ordering::Relaxed);
        #[expect(clippy::cast_precision_loss, reason = "a share for a progress bar")]
        (total > 0).then(|| self.0.copied.load(Ordering::Relaxed) as f64 / total as f64)
    }

    fn step(&self) {
        self.0.steps.fetch_add(1, Ordering::Relaxed);
    }

    fn copied(&self, bytes: u64) {
        self.0.copied.fetch_add(bytes, Ordering::Relaxed);
        self.step();
    }
}

/// The folder the app keeps the copies in: `winspace/windows-icons` in the
/// user's data folder.
pub fn copies_folder() -> PathBuf {
    glib::user_data_dir().join("winspace").join("windows-icons")
}

/// Whether the drive at `root` has the folder Windows keeps its icons in.
/// Reads a few folders' names; a sleeping drive takes its time.
pub fn has_windows(root: &Path) -> bool {
    let found = open_root(root)
        .ok()
        .and_then(|root| descend(root.as_fd(), &[&is("Windows"), &is("SystemResources")]));
    found.is_some()
}

/// Finds the icon files at `root` as `source` says and copies them into a
/// new set in `store`, checking them and the free space first.
///
/// # Errors
///
/// [`CollectError`]; nothing of the copy is left then, and earlier sets are
/// as they were.
pub fn collect(
    root: &Path,
    source: Source,
    store: &Path,
    cancel: &Cancellation,
    progress: &Progress,
) -> Result<Collected, CollectError> {
    let finding = find(root, source, cancel, progress)?;
    let libraries: Vec<(IconLibrary, File, u64)> = LIBRARIES
        .into_iter()
        .zip(finding.files)
        .filter_map(|((library, _), found)| found.map(|(file, size)| (library, file, size)))
        .collect();
    if libraries.iter().any(|(_, _, size)| *size > LARGEST_LIBRARY) {
        return Err(CollectError::Damaged);
    }
    let pictures = match &finding.pictures {
        Some(folder) => looks_in(folder, cancel, progress)?,
        None => Vec::new(),
    };
    let needed = libraries.iter().map(|(_, _, size)| size).sum::<u64>()
        + pictures
            .iter()
            .flat_map(|look| &look.names)
            .map(|(_, size)| size)
            .sum::<u64>();
    let private = |path: &Path| {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
            .map_err(CollectError::Unwritable)
    };
    private(store)?;
    require_room(store, needed)?;
    progress.0.total.store(needed.max(1), Ordering::Relaxed);

    let name = unique_name();
    let unfinished = Unfinished(store.join(format!("{UNFINISHED}{name}")));
    private(&unfinished.0)?;
    for (library, mut file, size) in libraries {
        let copy = unfinished.0.join(library_name(library));
        copy_file(&mut file, size, &copy, cancel, progress)?;
        if !draws_icons(&copy, library) {
            return Err(CollectError::Damaged);
        }
    }
    for look in &pictures {
        let folder = unfinished.0.join(PICTURES).join(&look.path);
        private(&folder)?;
        for (name, size) in &look.names {
            let Some((mut file, _)) = open_file(look.folder.as_fd(), name) else {
                return Err(CollectError::Damaged);
            };
            copy_file(&mut file, *size, &folder.join(name), cancel, progress)?;
        }
    }
    // On the disk before the settings name it; a file system that cannot
    // say so has the files all the same.
    if let Ok(folder) = File::open(&unfinished.0) {
        let _ = rustix::fs::syncfs(&folder);
    }
    require_running(cancel)?;
    let set = store.join(format!("{SET}{name}"));
    fs::rename(&unfinished.0, &set).map_err(CollectError::Unwritable)?;
    let files = LIBRARIES
        .into_iter()
        .map(|(library, _)| set.join(library_name(library)))
        .filter(|path| path.exists())
        .collect();
    Ok(Collected {
        files,
        pictures: (!pictures.is_empty()).then(|| set.join(PICTURES)),
    })
}

/// Removes the sets in `store` that none of `in_use`, the paths the
/// settings name, lies in: those `replaced` lies in at once, others only
/// when they were left behind. Nothing else is touched.
pub fn remove_unused_copies(store: &Path, in_use: &[PathBuf], replaced: &[PathBuf]) {
    let Ok(entries) = fs::read_dir(store) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let is_set = name.starts_with(SET) || name.starts_with(UNFINISHED);
        let set = entry.path();
        let holds = |paths: &[PathBuf]| paths.iter().any(|path| path.starts_with(&set));
        if !is_folder || !is_set || holds(in_use) {
            continue;
        }
        let is_old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > LEFT_BEHIND));
        if holds(replaced) || is_old {
            if let Err(error) = fs::remove_dir_all(&set) {
                glib::g_debug!(crate::LOG_DOMAIN, "An unused set of icons stays: {error}");
            }
        }
    }
}

/// A set being made, removed unless it got its final name.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What was found, the files in the order of [`LIBRARIES`].
#[derive(Default)]
struct Finding {
    files: [Option<(File, u64)>; 3],
    pictures: Option<OwnedFd>,
    wrong_files: bool,
}

impl Finding {
    /// Whether nothing a set needs or has room for is missing.
    fn is_whole(&self) -> bool {
        self.has_the_files() && self.pictures.is_some()
    }

    fn has_the_files(&self) -> bool {
        let mut files = LIBRARIES.iter().zip(&self.files);
        files.all(|((_, is_needed), file)| !is_needed || file.is_some())
    }

    /// Takes what `folder` holds and returns the folders in it.
    fn look_in(
        &mut self,
        folder: &OwnedFd,
        names_left: &mut usize,
        cancel: &Cancellation,
        progress: &Progress,
    ) -> Result<Vec<OsString>, CollectError> {
        let mut folders = Vec::new();
        let mut has_looks = false;
        for (name, kind) in names_in(folder.as_fd()).map_err(CollectError::Unreadable)? {
            require_running(cancel)?;
            progress.step();
            *names_left = names_left.saturating_sub(1);
            if *names_left == 0 {
                break;
            }
            if kind == FileType::Directory {
                has_looks |= name.eq_ignore_ascii_case(LOOKS[0][0]);
                folders.push(name);
                continue;
            }
            if kind != FileType::RegularFile {
                continue;
            }
            for ((library, _), found) in LIBRARIES.into_iter().zip(&mut self.files) {
                if found.is_none() && name.eq_ignore_ascii_case(library_name(library)) {
                    *found = open_file(folder.as_fd(), &name);
                }
                self.wrong_files |= name.eq_ignore_ascii_case(library.file_name());
            }
        }
        if has_looks && self.pictures.is_none() {
            self.pictures = folder.try_clone().ok();
        }
        Ok(folders)
    }
}

/// Finds the files at `root`: first where Windows keeps them, then, in a
/// folder they were copied to, folder by folder, the nearest first.
fn find(
    root: &Path,
    source: Source,
    cancel: &Cancellation,
    progress: &Progress,
) -> Result<Finding, CollectError> {
    let root = open_root(root).map_err(CollectError::Unreadable)?;
    let mut finding = Finding::default();
    let mut names_left = MOST_NAMES;
    let windows = descend(root.as_fd(), &[&is("Windows")]);
    let bases = match source {
        Source::WindowsDrive => [windows, None],
        Source::CopiedFolder => [windows, root.try_clone().ok()],
    };
    for base in bases.into_iter().flatten() {
        let resources = descend(base.as_fd(), &[&is("SystemResources")]);
        let pictures = descend(
            base.as_fd(),
            &[
                &is("SystemApps"),
                &|name| lower(name).starts_with(EXPLORER_PACKAGE),
                &is("FileExplorerExtensions"),
                &is("Assets"),
                &is(PICTURES),
            ],
        );
        for folder in [resources, pictures].into_iter().flatten() {
            finding.look_in(&folder, &mut names_left, cancel, progress)?;
        }
    }
    if source == Source::CopiedFolder && !finding.is_whole() {
        let started = Instant::now();
        let mut folders_left = MOST_FOLDERS;
        let mut waiting = VecDeque::from([Vec::<OsString>::new()]);
        while let Some(path) = waiting.pop_front() {
            if finding.is_whole()
                || folders_left == 0
                || names_left == 0
                || started.elapsed() > LONGEST_SEARCH
            {
                break;
            }
            folders_left -= 1;
            require_running(cancel)?;
            let steps = path.iter().map(OsString::as_os_str);
            let Some(folder) = open_below(&root, steps) else {
                continue;
            };
            // A folder that cannot be read hides nothing else.
            let folders = match finding.look_in(&folder, &mut names_left, cancel, progress) {
                Err(CollectError::Unreadable(_)) if !path.is_empty() => continue,
                folders => folders?,
            };
            if path.len() < DEEPEST {
                waiting.extend(folders.into_iter().map(|name| {
                    let mut below = path.clone();
                    below.push(name);
                    below
                }));
            }
        }
    }
    if finding.has_the_files() {
        return Ok(finding);
    }
    let has_any = finding.files.iter().any(Option::is_some);
    Err(if finding.wrong_files && !has_any {
        CollectError::WrongFiles
    } else {
        CollectError::NotFound
    })
}

/// One look's folder and its pictures with their sizes.
struct LookPictures {
    path: PathBuf,
    folder: OwnedFd,
    names: Vec<(OsString, u64)>,
}

/// The pictures of every look below `images`; none without any.
fn looks_in(
    images: &OwnedFd,
    cancel: &Cancellation,
    progress: &Progress,
) -> Result<Vec<LookPictures>, CollectError> {
    let mut looks = Vec::new();
    for look in LOOKS {
        let steps: Vec<_> = look.iter().map(|name| is(name)).collect();
        let steps: Vec<&dyn Fn(&OsStr) -> bool> = steps.iter().map(|step| step as _).collect();
        let Some(folder) = descend(images.as_fd(), &steps) else {
            continue;
        };
        let mut names = Vec::new();
        for (name, kind) in names_in(folder.as_fd()).map_err(CollectError::Unreadable)? {
            require_running(cancel)?;
            progress.step();
            if kind != FileType::RegularFile || !is_svg(&name) || names.len() == MOST_PICTURES {
                continue;
            }
            let stat = rustix::fs::statat(&folder, &name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|error| CollectError::Unreadable(error.into()))?;
            let size = u64::try_from(stat.st_size).unwrap_or(u64::MAX);
            if (1..=LARGEST_PICTURE).contains(&size) {
                names.push((name, size));
            }
        }
        if !names.is_empty() {
            looks.push(LookPictures {
                path: look.iter().collect(),
                folder,
                names,
            });
        }
    }
    Ok(looks)
}

/// Copies the `size` bytes of `file` to the new file `copy`.
fn copy_file(
    file: &mut File,
    size: u64,
    copy: &Path,
    cancel: &Cancellation,
    progress: &Progress,
) -> Result<(), CollectError> {
    let mut to = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(copy)
        .map_err(CollectError::Unwritable)?;
    let mut left = size;
    let mut chunk = vec![0; CHUNK.min(usize::try_from(size).unwrap_or(CHUNK)).max(1)];
    while left > 0 {
        require_running(cancel)?;
        let read = file.read(&mut chunk).map_err(CollectError::Unreadable)?;
        if read == 0 {
            return Err(CollectError::Damaged);
        }
        let part = u64::try_from(read).unwrap_or(left).min(left);
        let bytes = usize::try_from(part).unwrap_or(read);
        to.write_all(&chunk[..bytes]).map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
            ) {
                CollectError::NoRoom { needed: size }
            } else {
                CollectError::Unwritable(error)
            }
        })?;
        left -= part;
        progress.copied(part);
    }
    Ok(())
}

/// Whether the copy at `path` is an icon file of `library` with an icon the
/// app draws.
fn draws_icons(path: &Path, library: IconLibrary) -> bool {
    let Ok(file) = IconFile::open(path) else {
        return false;
    };
    IconRole::ALL
        .into_iter()
        .flat_map(IconRole::sources)
        .filter(|(of, _, _)| *of == library)
        .any(|(_, group, _)| file.group(*group).is_ok_and(|images| !images.is_empty()))
}

/// Refuses a copy of `needed` bytes that would not leave [`SPARE_ROOM`]. A
/// file system that does not say how much is free is tried.
fn require_room(store: &Path, needed: u64) -> Result<(), CollectError> {
    let Ok(space) = rustix::fs::statvfs(store) else {
        return Ok(());
    };
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    if space.f_blocks > 0 && free < needed + SPARE_ROOM {
        return Err(CollectError::NoRoom {
            needed: needed + SPARE_ROOM,
        });
    }
    Ok(())
}

fn require_running(cancel: &Cancellation) -> Result<(), CollectError> {
    if cancel.is_cancelled() {
        return Err(CollectError::Cancelled);
    }
    Ok(())
}

/// The file `library`'s icons are in, as the app names its copy.
fn library_name(library: IconLibrary) -> String {
    format!("{}.mun", library.file_name())
}

/// A name no other set has.
fn unique_name() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}-{}", now.as_nanos(), std::process::id())
}

fn lower(name: &OsStr) -> String {
    name.to_string_lossy().to_ascii_lowercase()
}

fn is_svg(name: &OsStr) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

/// Whether a name is `wanted`, in any letter case.
fn is(wanted: &str) -> impl Fn(&OsStr) -> bool + '_ {
    move |name| name.eq_ignore_ascii_case(wanted)
}

const FOLDER_FLAGS: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// Opens the chosen folder itself, which may be a link.
fn open_root(root: &Path) -> std::io::Result<OwnedFd> {
    Ok(rustix::fs::open(root, FOLDER_FLAGS, Mode::empty())?)
}

/// Opens the folder `steps` lead to from `root`, following no link.
fn open_below<'a>(root: &OwnedFd, steps: impl Iterator<Item = &'a OsStr>) -> Option<OwnedFd> {
    let mut folder = root.try_clone().ok()?;
    for step in steps {
        folder = rustix::fs::openat(&folder, step, FOLDER_FLAGS | OFlags::NOFOLLOW, Mode::empty()).ok()?;
    }
    Some(folder)
}

/// Opens the folder below `root` whose names `steps` accept one after the
/// other, following no link; `None` when one is missing.
fn descend(root: BorrowedFd<'_>, steps: &[&dyn Fn(&OsStr) -> bool]) -> Option<OwnedFd> {
    let mut folder = root.try_clone_to_owned().ok()?;
    for step in steps {
        let (name, _) = names_in(folder.as_fd())
            .ok()?
            .into_iter()
            .find(|(name, kind)| *kind == FileType::Directory && step(name))?;
        folder = open_below(&folder, std::iter::once(name.as_os_str()))?;
    }
    Some(folder)
}

/// Opens the regular file `name` in `folder`, following no link, with its
/// size.
fn open_file(folder: BorrowedFd<'_>, name: &OsStr) -> Option<(File, u64)> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::openat(folder, name, flags, Mode::empty()).ok()?);
    let metadata = file.metadata().ok()?;
    metadata.is_file().then(|| (file, metadata.size()))
}

/// The names in `folder` with their kinds, in order; a link is a link.
fn names_in(folder: BorrowedFd<'_>) -> std::io::Result<Vec<(OsString, FileType)>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        let mut kind = entry.file_type();
        if kind == FileType::Unknown {
            let Ok(stat) = rustix::fs::statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            kind = FileType::from_raw_mode(stat.st_mode);
        }
        names.push((name.to_owned(), kind));
        if names.len() >= MOST_NAMES {
            break;
        }
    }
    names.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    Ok(names)
}
