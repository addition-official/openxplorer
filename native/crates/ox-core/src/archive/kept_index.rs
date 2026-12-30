// SPDX-License-Identifier: AGPL-3.0-only
//! What the archives browsed last hold, so that opening folder after
//! folder of one archive does not read it again each time (ARC-003): a
//! compressed TAR is unpacked from its first byte to its last just to list
//! one folder.
//!
//! Whoever browses owns the [`KeptIndexes`]: they go when it does. An
//! index is used only while the archive is still the file it was read
//! from ([`FileStamp`]), which is looked at each time, and it is kept only
//! when that could be told: a file that changed a moment ago may change
//! again under the same time. An archive on a share, or on a drive that
//! does not keep when a file last changed, is read each time.
//!
//! What a stamp cannot tell: a program that writes into the archive through
//! a memory mapping gives it one time for all it writes until the system
//! saves that to the disk, half a minute later or so.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::source::OpenedArchive;
use super::zip::ZipMember;
use crate::drive::{is_linux_magic, is_on_network_mount};

/// The most bytes of all kept indexes together. An archive of 100,000
/// members takes about 20 MiB; one that takes more than this is read each
/// time.
const MAX_KEPT_BYTES: usize = 32 * 1024 * 1024;

/// How long ago a file must have changed for its times to tell the next
/// change. The clock of a file system has steps of up to 10 milliseconds;
/// the rest is room for a system clock that is being corrected.
const SETTLED: Duration = Duration::from_secs(3);

/// What tells one version of a file from another: any write, and any
/// other file under the same name, changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    /// When its data changed: seconds since the Unix epoch, nanoseconds.
    modified: (i64, i64),
    /// When its data, permissions or name changed, which no program can
    /// set back.
    changed: (i64, i64),
}

impl FileStamp {
    /// The stamp of the regular file at `path`, following links as opening
    /// it does; `None` when the system cannot say, and on any file system
    /// but Linux's own. `GVfs`, for one, makes up the inode number and the
    /// time of the last change of a file on a share.
    pub(super) fn at(path: &Path) -> Option<Self> {
        // Not worth the round trips of asking a share.
        if is_on_network_mount(path) {
            return None;
        }
        let file = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
        let system = rustix::fs::statfs(path).ok()?;
        // `f_type` is narrower than i64 on some targets.
        #[allow(clippy::useless_conversion)]
        let keeps_changes = is_linux_magic(i64::from(system.f_type));
        keeps_changes.then(|| Self {
            device: file.dev(),
            inode: file.ino(),
            size: file.size(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        })
    }

    /// Whether the file has been left alone for so long at `now` that a
    /// change from now on gives it another time.
    pub(super) fn is_settled(&self, now: SystemTime) -> bool {
        let (seconds, nanoseconds) = self.modified.max(self.changed);
        let last = u64::try_from(seconds)
            .ok()
            .zip(u32::try_from(nanoseconds).ok())
            .and_then(|(seconds, nanoseconds)| UNIX_EPOCH.checked_add(Duration::new(seconds, nanoseconds)));
        last.and_then(|last| now.duration_since(last).ok())
            .is_some_and(|age| age >= SETTLED)
    }
}

/// The members of one archive, as reading it gives them.
#[derive(Debug)]
pub(super) struct ArchiveIndex {
    pub(super) members: Vec<ZipMember>,
    /// The targets of its symbolic links, by member.
    pub(super) link_targets: Option<HashMap<usize, String>>,
    /// When each member was modified, exactly as the archive records it.
    pub(super) modified: Vec<Option<u64>>,
    /// Whether the archive is a ZIP.
    pub(super) is_zip: bool,
}

impl ArchiveIndex {
    /// What `archive` holds.
    pub(super) fn of(archive: &OpenedArchive) -> Self {
        let members = archive.members().to_vec();
        Self {
            modified: (0..members.len())
                .map(|index| archive.modified_seconds(index))
                .collect(),
            members,
            link_targets: archive.link_targets().cloned(),
            is_zip: matches!(archive, OpenedArchive::Zip(_)),
        }
    }
}

/// About the bytes `index` takes.
fn bytes_of(index: &ArchiveIndex) -> usize {
    let members = index.members.as_slice();
    let link_targets = index.link_targets.as_ref();
    let names: usize = members
        .iter()
        .map(|member| member.name.len() + member.original_name.len())
        .sum();
    let links = link_targets.map_or(0, |targets| {
        let texts: usize = targets.values().map(String::len).sum();
        texts + targets.capacity() * size_of::<(usize, String)>()
    });
    names + size_of_val(members) + size_of_val(index.modified.as_slice()) + links
}

struct Kept {
    uri: String,
    stamp: FileStamp,
    index: Arc<ArchiveIndex>,
    bytes: usize,
}

/// The indexes of the archives browsed last, for an
/// [`ArchiveBrowser`](super::ArchiveBrowser) to list from. Clones share
/// them, and they are freed with the last clone.
#[derive(Clone, Default)]
pub struct KeptIndexes(Arc<Mutex<Vec<Kept>>>);

impl std::fmt::Debug for KeptIndexes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("KeptIndexes")
            .field("archives", &self.kept().len())
            .finish()
    }
}

impl KeptIndexes {
    fn kept(&self) -> MutexGuard<'_, Vec<Kept>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of the archive at `uri`, when it was read from the file
    /// `stamp` describes; one read from another is forgotten.
    pub(super) fn find(&self, uri: &str, stamp: &FileStamp) -> Option<Arc<ArchiveIndex>> {
        let mut kept = self.kept();
        let position = kept.iter().position(|entry| entry.uri == uri)?;
        let entry = kept.remove(position);
        if entry.stamp != *stamp {
            return None;
        }
        let index = Arc::clone(&entry.index);
        kept.push(entry);
        Some(index)
    }

    /// Keeps what the archive at `uri` holds, read from the file `stamp`
    /// describes, and forgets the archives used longest ago to make room.
    pub(super) fn keep(&self, uri: &str, stamp: FileStamp, index: ArchiveIndex) {
        let bytes = bytes_of(&index);
        if bytes > MAX_KEPT_BYTES {
            return;
        }
        let index = Arc::new(index);
        let mut kept = self.kept();
        kept.retain(|entry| entry.uri != uri);
        while kept.iter().map(|entry| entry.bytes).sum::<usize>() + bytes > MAX_KEPT_BYTES {
            kept.remove(0);
        }
        kept.push(Kept {
            uri: uri.to_owned(),
            stamp,
            index,
            bytes,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::create::zip_writer::{DosTime, ZipWriter};
    use super::super::tar::tests::tar_of;
    use super::super::zip::ZipArchive;
    use super::super::{ArchiveBrowser, ArchiveError, ArchiveListing, ArchiveOpener, ArchiveStream};
    use super::*;
    use crate::transfer::Cancellation;

    fn stamp(inode: u64) -> FileStamp {
        FileStamp {
            device: 2049,
            inode,
            size: 4096,
            modified: (1_772_600_768, 500),
            changed: (1_772_600_770, 0),
        }
    }

    /// What an archive of `members` holds.
    fn index(members: Vec<ZipMember>) -> ArchiveIndex {
        ArchiveIndex {
            modified: vec![None; members.len()],
            members,
            link_targets: None,
            is_zip: true,
        }
    }

    /// `count` members with names of `length` bytes.
    fn members(count: usize, length: usize) -> Vec<ZipMember> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let time = DosTime::from_unix_seconds(Some(1_772_600_768));
        writer
            .add_folder(&format!("{}/", "n".repeat(length)), time)
            .expect("a folder");
        let bytes = writer.finish().expect("a ZIP");
        let archive = ZipArchive::open(bytes, &Cancellation::new()).expect("reads back");
        vec![archive.members()[0].clone(); count]
    }

    /// Only the file an index was read from is listed from it.
    ///
    /// parity: ARC-003
    #[test]
    fn an_index_is_found_only_for_the_file_it_was_read_from() {
        let kept = KeptIndexes::default();
        kept.keep("file:///a.tar.gz", stamp(1), index(members(2, 5)));
        assert_eq!(
            kept.find("file:///a.tar.gz", &stamp(1))
                .map(|index| index.members.len()),
            Some(2)
        );
        assert!(kept.find("file:///b.tar.gz", &stamp(1)).is_none());
        let written_again = FileStamp {
            modified: (1_772_600_768, 501),
            ..stamp(1)
        };
        assert!(kept.find("file:///a.tar.gz", &written_again).is_none());
        assert!(
            kept.find("file:///a.tar.gz", &stamp(1)).is_none(),
            "an index of an older file is forgotten"
        );
    }

    /// The indexes never take more than their limit: the archive used
    /// longest ago goes first, and one too large is not kept.
    ///
    /// parity: ARC-005
    #[test]
    fn the_kept_indexes_stay_under_their_limit() {
        let kept = KeptIndexes::default();
        let large = members(1000, 6000);
        for name in ["a", "b", "c"] {
            // The first is used again before the third arrives.
            let _ = kept.find("a", &stamp(1));
            kept.keep(name, stamp(1), index(large.clone()));
        }
        let total: usize = kept.kept().iter().map(|entry| entry.bytes).sum();
        assert!(total <= MAX_KEPT_BYTES, "{total}");
        assert!(kept.find("a", &stamp(1)).is_some());
        assert!(kept.find("b", &stamp(1)).is_none());
        assert!(kept.find("c", &stamp(1)).is_some());
        kept.keep("huge", stamp(1), index(members(3000, 6000)));
        assert!(kept.find("huge", &stamp(1)).is_none());
        assert!(kept.find("a", &stamp(1)).is_some(), "it displaced nothing");
    }

    /// A file changed moments ago could change again under the same time,
    /// so its times tell nothing yet; a time to come never settles.
    #[test]
    fn a_file_settles_some_time_after_its_last_change() {
        let after = |seconds: u64| UNIX_EPOCH + Duration::from_secs(1_772_600_770 + seconds);
        assert!(!stamp(1).is_settled(after(2)));
        assert!(stamp(1).is_settled(after(3)));
        assert!(!stamp(1).is_settled(UNIX_EPOCH + Duration::from_secs(1_772_600_000)));
    }

    /// An archive in memory whose stamp the test sets, counting how often
    /// it is read.
    struct Shelf {
        file: Mutex<(Vec<u8>, FileStamp)>,
        /// The stamp the file has from when it is next opened on.
        changes_to: Mutex<Option<FileStamp>>,
        opens: AtomicUsize,
    }

    impl Shelf {
        fn holding(bytes: Vec<u8>) -> Arc<Self> {
            Arc::new(Self {
                file: Mutex::new((bytes, stamp(1))),
                changes_to: Mutex::default(),
                opens: AtomicUsize::new(0),
            })
        }

        fn opens(&self) -> usize {
            self.opens.load(Ordering::SeqCst)
        }
    }

    impl ArchiveOpener for Shelf {
        fn open(&self, _uri: &str, _: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            let mut file = self.file.lock().expect("the file");
            if let Some(changed) = self.changes_to.lock().expect("the change").take() {
                file.1 = changed;
            }
            Ok(Box::new(Cursor::new(file.0.clone())))
        }

        fn stamp(&self, _uri: &str) -> Option<FileStamp> {
            Some(self.file.lock().expect("the file").1)
        }
    }

    /// Folders with and without an entry of their own, a link the browser
    /// shows, one it hides and an unsafe name.
    fn harbour_log() -> Vec<u8> {
        tar_of(&[
            ("Log/", b'5', b""),
            ("Log/monday.txt", b'0', b"fog"),
            ("Log/Tides/high.txt", b'0', b"noon"),
            ("Log/Tides/low.txt", b'0', b"six"),
            ("Log/today", b'2', b""),
            ("../escape.txt", b'0', b"no"),
            ("readme.txt", b'0', b"read me"),
        ])
    }

    fn browser(shelf: &Arc<Shelf>, kept: Option<&KeptIndexes>) -> ArchiveBrowser {
        let browser = ArchiveBrowser::new(Arc::clone(shelf) as Arc<dyn ArchiveOpener>, "/unused".into());
        match kept {
            Some(kept) => browser.with_kept_indexes(kept.clone()),
            None => browser,
        }
    }

    fn list(browser: &ArchiveBrowser, prefix: &str) -> ArchiveListing {
        browser
            .list("file:///fixture/Log.tar", prefix, &Cancellation::new())
            .expect("listed")
    }

    /// Going through an archive's folders reads it once, and shows what
    /// reading it for each folder shows.
    ///
    /// parity: ARC-003, ARC-004
    #[test]
    fn the_folders_of_an_archive_are_listed_from_one_read() {
        let shelf = Shelf::holding(harbour_log());
        let (keeping, plain) = (
            browser(&shelf, Some(&KeptIndexes::default())),
            browser(&shelf, None),
        );
        for prefix in ["", "Log/", "Log/Tides/", "Log/", "", "Missing/"] {
            let before = shelf.opens();
            let listing = list(&keeping, prefix);
            assert_eq!(shelf.opens() - before, usize::from(before == 0), "{prefix}");
            let read_again = browser(&Shelf::holding(harbour_log()), None);
            assert_eq!(listing, list(&read_again, prefix), "{prefix}");
        }
        let before = shelf.opens();
        list(&plain, "");
        assert_eq!(shelf.opens(), before + 1, "a browser that keeps nothing reads");
    }

    /// An archive replaced, or changed while it is read, or changed just
    /// before, is read again: its old contents are never shown.
    ///
    /// parity: ARC-003
    #[test]
    fn a_changed_archive_is_never_listed_from_before() {
        let names = |listing: ArchiveListing| -> Vec<String> {
            listing.entries.into_iter().map(|entry| entry.name).collect()
        };
        let other = || tar_of(&[("new.txt", b'0', b"new")]);
        let shelf = Shelf::holding(harbour_log());
        let kept = KeptIndexes::default();
        let keeping = browser(&shelf, Some(&kept));
        assert_eq!(names(list(&keeping, "")), ["Log", "readme.txt"]);
        *shelf.file.lock().expect("the file") = (other(), stamp(2));
        assert_eq!(names(list(&keeping, "")), ["new.txt"]);

        // Written to while it was read: what was read is not kept.
        let shelf = Shelf::holding(harbour_log());
        *shelf.changes_to.lock().expect("the change") = Some(stamp(3));
        let keeping = browser(&shelf, Some(&KeptIndexes::default()));
        list(&keeping, "");
        list(&keeping, "");
        assert_eq!(shelf.opens(), 2);

        // Changed a moment ago: it may change again under the same time.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("after 1970");
        let fresh = FileStamp {
            changed: (i64::try_from(now.as_secs()).expect("a time"), 0),
            ..stamp(1)
        };
        shelf.file.lock().expect("the file").1 = fresh;
        list(&keeping, "");
        list(&keeping, "");
        assert_eq!(shelf.opens(), 4);
    }

    /// A listing cancelled while the archive is read, or one of a damaged
    /// archive, keeps nothing; the next one reads it.
    ///
    /// parity: ARC-003
    #[test]
    fn an_archive_not_read_to_its_end_is_not_kept() {
        let shelf = Shelf::holding(harbour_log());
        let kept = KeptIndexes::default();
        let keeping = browser(&shelf, Some(&kept));
        let cancelled = Cancellation::new();
        cancelled.cancel();
        let outcome = keeping.list("file:///fixture/Log.tar", "", &cancelled);
        assert_eq!(outcome, Err(ArchiveError::Cancelled));
        assert!(kept.kept().is_empty());

        shelf.file.lock().expect("the file").0.truncate(700);
        let outcome = keeping.list("file:///fixture/Log.tar", "", &Cancellation::new());
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(kept.kept().is_empty());

        *shelf.file.lock().expect("the file") = (harbour_log(), stamp(1));
        assert_eq!(list(&keeping, "").entries.len(), 2);
        assert_eq!(kept.kept().len(), 1);
    }

    /// Every way a file can become another changes its stamp, and what is
    /// no regular file has none.
    #[test]
    fn a_stamp_tells_every_change_of_a_file() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("Log.tar");
        std::fs::write(&path, b"first").expect("written");
        let first = FileStamp::at(&path).expect("a stamp");
        assert_eq!(FileStamp::at(&path), Some(first));

        // The clock of a file system moves in steps of a few milliseconds.
        let step = || std::thread::sleep(Duration::from_millis(30));
        let mut seen = vec![first];
        let mut assert_is_new = |what: &str| {
            let stamp = FileStamp::at(&path).expect("a stamp");
            assert!(!seen.contains(&stamp), "{what}");
            seen.push(stamp);
        };
        step();
        let modified = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .expect("a time");
        std::fs::write(&path, b"other").expect("written");
        let file = std::fs::File::options().write(true).open(&path).expect("opened");
        file.set_modified(modified).expect("set back");
        assert_is_new("the same size with the time set back");
        step();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("closed");
        assert_is_new("a file that may not be read");
        std::fs::write(folder.path().join("next"), b"third").expect("written");
        std::fs::rename(folder.path().join("next"), &path).expect("replaced");
        assert_is_new("another file under its name");

        assert_eq!(FileStamp::at(folder.path()), None);
        assert_eq!(FileStamp::at(&folder.path().join("missing")), None);
    }
}
