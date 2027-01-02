// SPDX-License-Identifier: AGPL-3.0-only
//! Tests of Undo and Redo inside archives, on archives in temporary folders.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use super::*;
use crate::archive::create::tar_writer::TarWriter;
use crate::archive::create::zip_writer::{DosTime, ZipWriter};
use crate::archive::source::{open_archive, OpenedArchive};
use crate::archive::tar::TarOwner;
use crate::archive::{CompressionRequest, GioArchiveOpener, TakenName, ZipCompressor};
use crate::location::file_uri;
use crate::ops::{JournalDirection, Operation, UndoJournal, UndoRecord};

/// Every format the app changes.
const FORMATS: [&str; 4] = ["box.zip", "box.tar", "box.tar.gz", "box.7z"];

/// An archive in a folder of its own, changed and undone as the window does.
struct TestBox {
    root: tempfile::TempDir,
    name: &'static str,
    journal: UndoJournal,
}

impl TestBox {
    /// `name` holding `kept.txt` and `Docs/plan.txt`, beside the files
    /// `added.txt` and `Photos/one.jpg`.
    fn new(name: &'static str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name);
        fs::create_dir_all(path("first/Docs")).unwrap();
        fs::write(path("first/Docs/plan.txt"), "plan").unwrap();
        fs::write(path("first/kept.txt"), "kept").unwrap();
        fs::create_dir(path("Photos")).unwrap();
        fs::write(path("Photos/one.jpg"), "one ".repeat(5000)).unwrap();
        fs::write(path("added.txt"), "added").unwrap();
        let request = CompressionRequest {
            uris: vec![file_uri(&path("first/Docs")), file_uri(&path("first/kept.txt"))],
            destination_uri: file_uri(root.path()),
            archive_name: name.to_owned(),
        };
        ZipCompressor::new()
            .compress(&request, &Cancellation::new())
            .unwrap();
        Self {
            root,
            name,
            journal: UndoJournal::new(),
        }
    }

    fn uri(&self, name: &str) -> String {
        file_uri(&self.root.path().join(name))
    }

    fn archive(&self) -> String {
        self.uri(self.name)
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.root.path().join(self.name)).unwrap()
    }

    /// The archive's files with what they hold, and its folders.
    fn contents(&self) -> BTreeMap<String, Option<String>> {
        let opener: Arc<dyn crate::archive::ArchiveOpener> = Arc::new(GioArchiveOpener);
        let mut archive = open_archive(&opener, &self.archive(), &Cancellation::new()).unwrap();
        let members = archive.members().to_vec();
        let mut found = BTreeMap::new();
        for (index, member) in members.iter().enumerate() {
            let data = (!member.is_directory()).then(|| {
                let mut text = Vec::new();
                let mut data = archive.open_member(index, None).unwrap();
                let mut buffer = [0; 4096];
                loop {
                    let count = data.read_chunk(&mut buffer).unwrap();
                    if count == 0 {
                        break;
                    }
                    text.extend_from_slice(&buffer[..count]);
                }
                String::from_utf8(text).unwrap()
            });
            found.insert(member.name.clone(), data);
        }
        found
    }

    fn edit(&mut self, edit: &ArchiveEdit) -> EditedArchive {
        let cancel = Cancellation::new();
        let edited = ArchiveEditor::new().edit(&self.archive(), edit, &cancel).unwrap();
        match ArchiveStep::taking_back(edit, &edited) {
            Some(step) => self.journal.record(UndoRecord::InArchive {
                operation: Operation::Copy,
                step,
            }),
            None => self.journal.archive_rewritten(edited.before, edited.after),
        }
        edited
    }

    fn add(&mut self, names: &[&str], folder: &str) -> EditedArchive {
        self.edit(&ArchiveEdit::AddItems {
            uris: names.iter().map(|name| self.uri(name)).collect(),
            folder: folder.to_owned(),
        })
    }

    fn next(&self, direction: JournalDirection) -> ArchiveStep {
        match &self.journal.next(direction).expect("a step").record {
            UndoRecord::InArchive { step, .. } => step.clone(),
            other => panic!("a step in the archive: {other:?}"),
        }
    }

    /// Takes the next step; a refusal uses it up, a failure does not.
    fn walk(&mut self, direction: JournalDirection) -> Result<StepTaken, StepError> {
        let step = self.next(direction);
        let taken = step.take(ArchiveEditor::new(), &[], &Cancellation::new());
        self.walked(direction, &step, taken)
    }

    fn walked(
        &mut self,
        direction: JournalDirection,
        step: &ArchiveStep,
        taken: Result<StepTaken, StepError>,
    ) -> Result<StepTaken, StepError> {
        let entry = self.journal.take(direction).unwrap();
        match &taken {
            Ok(taken) => {
                self.journal.archive_rewritten(step.before(), taken.edited.after);
                let inverse = taken.inverse.clone().map(|step| UndoRecord::InArchive {
                    operation: entry.operation,
                    step,
                });
                self.journal.record_reversal(direction, entry.operation, inverse);
            }
            Err(StepError::Failed(_)) => self.journal.put_back(direction, entry),
            Err(StepError::Refused(StepRefusal::ArchiveChanged)) => {}
            Err(StepError::Refused(_)) => self.journal.archive_rewritten(step.before(), step.now()),
        }
        taken
    }

    /// No hidden file of an edit is left.
    fn assert_tidy(&self) {
        let names = fs::read_dir(self.root.path()).unwrap();
        for name in names.map(|entry| entry.unwrap().file_name()) {
            assert!(!name.to_string_lossy().starts_with('.'), "{name:?}");
        }
    }
}

/// Adding, a new folder, a rename and a move are taken back one by one, and
/// done again, twice, in every format; the archive then holds exactly what it
/// held at that point.
///
/// parity: ARC-030, OPS-029, OPS-031
#[test]
fn every_change_is_undone_and_redone_in_every_format() {
    for name in FORMATS {
        let mut test = TestBox::new(name);
        let mut states = vec![test.contents()];
        test.add(&["added.txt", "Photos"], "Docs/");
        states.push(test.contents());
        test.edit(&ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "New folder".to_owned(),
        });
        states.push(test.contents());
        test.edit(&ArchiveEdit::RenameMember {
            member: "Docs/Photos/".to_owned(),
            new_name: "Pictures".to_owned(),
        });
        states.push(test.contents());
        test.edit(&ArchiveEdit::MoveMembers {
            members: vec!["Docs/plan.txt".to_owned(), "Docs/added.txt".to_owned()],
            folder: "New folder/".to_owned(),
        });
        states.push(test.contents());
        assert_eq!(states[4]["New folder/plan.txt"].as_deref(), Some("plan"));

        for _ in 0..2 {
            for expected in states[..4].iter().rev() {
                test.walk(JournalDirection::Undo).expect(name);
                assert_eq!(test.contents(), *expected, "{name}: Undo");
            }
            assert!(test.journal.is_empty());
            for expected in &states[1..] {
                test.walk(JournalDirection::Redo).expect(name);
                assert_eq!(test.contents(), *expected, "{name}: Redo");
            }
        }
        test.assert_tidy();
    }
}

/// An archive another program changed, replaced or took away is left as it
/// is, by Undo and by Redo, and the step is used up.
///
/// parity: ARC-030, OPS-029
#[test]
fn an_archive_changed_meanwhile_is_left_alone() {
    let refused = Err(StepError::Refused(StepRefusal::ArchiveChanged));
    for direction in [JournalDirection::Undo, JournalDirection::Redo] {
        for case in ["touched", "replaced", "gone"] {
            let mut test = TestBox::new("box.zip");
            test.add(&["added.txt"], "");
            if direction == JournalDirection::Redo {
                test.walk(JournalDirection::Undo).unwrap();
            }
            let path = test.root.path().join("box.zip");
            match case {
                "touched" => fs::File::options()
                    .append(true)
                    .open(&path)
                    .and_then(|file| file.set_modified(std::time::SystemTime::UNIX_EPOCH))
                    .unwrap(),
                "replaced" => {
                    fs::copy(&path, test.root.path().join("copy")).unwrap();
                    fs::rename(test.root.path().join("copy"), &path).unwrap();
                }
                _ => fs::rename(&path, test.root.path().join("elsewhere.zip")).unwrap(),
            }
            let before = fs::read(&path).ok();

            assert_eq!(test.walk(direction).map(|_| ()), refused.clone(), "{case}");
            assert_eq!(fs::read(&path).ok(), before, "{case}");
            assert!(test.journal.next(direction).is_none(), "{case}: used up");
            test.assert_tidy();
        }
    }
}

/// What was copied into the archive leaves it only while its original is
/// there as it was: else it may be the only copy, which the app asks about.
/// Once the user agreed it goes, and is not offered again.
///
/// parity: ARC-030, OPS-029, OPS-031
#[test]
fn the_only_copy_never_leaves_without_a_question() {
    for case in ["gone", "edited", "edited inside"] {
        let mut test = TestBox::new("box.zip");
        test.add(&["added.txt", "Photos"], "Docs/");
        assert!(test.next(JournalDirection::Undo).only_copies().is_empty());
        let lost = match case {
            "gone" => {
                fs::remove_file(test.root.path().join("added.txt")).unwrap();
                "added.txt"
            }
            "edited" => {
                fs::write(test.root.path().join("added.txt"), "ADDED").unwrap();
                "added.txt"
            }
            _ => {
                fs::write(test.root.path().join("Photos/two.jpg"), "two").unwrap();
                "Photos"
            }
        };
        let with = test.contents();
        let step = test.next(JournalDirection::Undo);
        let (agreed, named): (Vec<String>, Vec<String>) = step.only_copies().into_iter().unzip();
        assert_eq!(named, [lost], "{case}");

        // Not agreed, as when it changed after the question was skipped.
        let refused = test.walk(JournalDirection::Undo);
        assert_eq!(
            refused.map(|_| ()),
            Err(StepError::Failed(ArchiveError::OriginalsChanged))
        );
        assert_eq!(test.contents(), with, "{case}: nothing left the archive");
        test.assert_tidy();

        // Agreed about that one, but another lost its original since.
        let other = if lost == "Photos" { "added.txt" } else { "Photos" };
        let aside = test.root.path().join("aside");
        fs::rename(test.root.path().join(other), &aside).unwrap();
        let refused = step.take(ArchiveEditor::new(), &agreed, &Cancellation::new());
        assert_eq!(
            refused.map(|_| ()),
            Err(StepError::Failed(ArchiveError::OriginalsChanged)),
            "{case}"
        );
        assert_eq!(test.contents(), with, "{case}: not agreed about {other}");
        let agreed: Vec<String> = step.only_copies().into_iter().map(|(place, _)| place).collect();
        assert_eq!(agreed.len(), 2);

        let taken = step.take(ArchiveEditor::new(), &agreed, &Cancellation::new());
        let taken = test.walked(JournalDirection::Undo, &step, taken).unwrap();
        assert_eq!(taken.inverse, None, "{case}: no Redo");
        assert!(!test.contents().contains_key("Docs/added.txt"));
    }
}

/// An archive holds what a link leads to, not the link. Once that is gone or
/// was edited, the link alone is no original, also inside an added folder.
///
/// parity: ARC-030, OPS-029
#[test]
fn a_link_is_no_original_once_what_it_leads_to_is_gone() {
    use std::os::unix::fs::symlink;

    for name in FORMATS {
        for added in ["link.txt", "Photos", "linked"] {
            for is_gone in [true, false] {
                let mut test = TestBox::new(name);
                let path = |name: &str| test.root.path().join(name);
                fs::create_dir(path("away")).unwrap();
                fs::write(path("away/real.txt"), "real").unwrap();
                symlink("away/real.txt", path("link.txt")).unwrap();
                symlink("../away/real.txt", path("Photos/link.txt")).unwrap();
                symlink("..", path("Photos/loop")).unwrap();
                symlink("nowhere", path("Photos/broken")).unwrap();
                symlink("away", path("linked")).unwrap();
                let real = path("away/real.txt");
                test.add(&[added], "");
                let with = test.contents();
                let step = test.next(JournalDirection::Undo);
                assert!(step.only_copies().is_empty(), "{name}, {added}: all there");
                if is_gone {
                    fs::remove_file(&real).unwrap();
                } else {
                    fs::write(&real, "REAL").unwrap();
                }

                let named: Vec<String> = step.only_copies().into_iter().map(|(_, name)| name).collect();
                assert_eq!(named, [added], "{name}");
                assert_eq!(
                    test.walk(JournalDirection::Undo).map(|_| ()),
                    Err(StepError::Failed(ArchiveError::OriginalsChanged))
                );
                assert_eq!(test.contents(), with, "{name}, {added}: nothing left the archive");
            }
        }
    }
}

/// Redo adds the originals again only as they were.
///
/// parity: ARC-030, OPS-031
#[test]
fn redo_adds_only_what_was_added() {
    let mut test = TestBox::new("box.tar.gz");
    test.add(&["added.txt", "Photos"], "");
    test.walk(JournalDirection::Undo).unwrap();
    fs::write(test.root.path().join("Photos/one.jpg"), "another").unwrap();
    let before = test.bytes();

    assert_eq!(
        test.walk(JournalDirection::Redo).map(|_| ()),
        Err(StepError::Refused(StepRefusal::ItemChanged("Photos".to_owned())))
    );
    assert_eq!(test.bytes(), before);
}

/// The app's own temporary copies, as of items pasted from another archive,
/// are no originals.
///
/// parity: ARC-030, OPS-029
#[test]
fn a_temporary_copy_counts_as_no_original() {
    let root = crate::archive::copies_root();
    fs::create_dir_all(&root).unwrap();
    let folder = tempfile::tempdir_in(&root).unwrap();
    let copy = folder.path().join("a.txt");
    fs::write(&copy, "a").unwrap();
    assert!(!OutsideItem::now(&file_uri(&copy)).is_as_it_was());

    // Nor by way of a link to it, to its folder, or inside a folder.
    let outside = tempfile::tempdir().unwrap();
    let path = |name: &str| outside.path().join(name);
    fs::create_dir(path("folder")).unwrap();
    std::os::unix::fs::symlink(&copy, path("link.txt")).unwrap();
    std::os::unix::fs::symlink(folder.path(), path("way")).unwrap();
    std::os::unix::fs::symlink(&copy, path("folder/link.txt")).unwrap();
    for name in ["link.txt", "way", "way/a.txt", "folder"] {
        assert!(!OutsideItem::now(&file_uri(&path(name))).is_as_it_was(), "{name}");
    }
}

/// Cancel in the middle of an Undo leaves the archive as it was, and the
/// step to be taken again.
///
/// parity: ARC-030, OPS-029
#[test]
fn cancel_leaves_the_archive_and_the_step() {
    for name in ["box.zip", "box.7z"] {
        let mut test = TestBox::new(name);
        test.add(&["Photos"], "");
        let before = test.bytes();
        let step = test.next(JournalDirection::Undo);
        let cancel = Cancellation::new();
        let stopping = cancel.clone();
        let editor = ArchiveEditor::new().with_progress(move |progress| {
            if progress.fraction > 0.0 || progress.items.is_some() {
                stopping.cancel();
            }
        });
        let taken = step.take(editor, &[], &cancel);

        let taken = test.walked(JournalDirection::Undo, &step, taken);
        assert_eq!(taken.map(|_| ()), Err(StepError::Failed(ArchiveError::Cancelled)));
        assert_eq!(test.bytes(), before, "{name}");
        test.assert_tidy();
        test.walk(JournalDirection::Undo).unwrap();
        assert!(!test.contents().contains_key("Photos/one.jpg"));
    }
}

/// Items deleted from the archive by the app since are not taken for a
/// change by another program: what is left of the older steps is undone, but
/// an added folder that lost something stays.
///
/// parity: ARC-030, OPS-029
#[test]
fn older_steps_go_on_after_a_delete() {
    let mut test = TestBox::new("box.zip");
    test.add(&["added.txt"], "");
    test.add(&["Photos"], "");
    let delete = |member: &str| ArchiveEdit::DeleteMembers {
        members: vec![member.to_owned()],
    };
    test.edit(&delete("Photos/one.jpg"));
    test.edit(&delete("kept.txt"));

    assert_eq!(
        test.walk(JournalDirection::Undo).map(|_| ()),
        Err(StepError::Refused(StepRefusal::ContentsChanged)),
        "not exactly what was added"
    );
    test.walk(JournalDirection::Undo).unwrap();
    let left: Vec<String> = test.contents().into_keys().collect();
    assert_eq!(left, ["Docs/", "Docs/plan.txt", "Photos/"]);
}

/// What was cut out goes back into the archive, byte for byte, before the
/// copies may go; a copy that was changed stays, and the archive too.
///
/// parity: ARC-030, OPS-029
#[test]
fn what_was_cut_out_is_put_back_before_its_copies_go() {
    for name in FORMATS {
        let test = TestBox::new(name);
        let before = test.contents();
        let members = vec!["Docs/".to_owned(), "kept.txt".to_owned()];
        let copies = || {
            ["first/Docs", "first/kept.txt"]
                .map(|copy| OutsideItem::now(&test.uri(copy)))
                .to_vec()
        };
        let cut = ArchiveEdit::DeleteMembers {
            members: members.clone(),
        };
        let edited = ArchiveEditor::new()
            .edit(&test.archive(), &cut, &Cancellation::new())
            .unwrap();
        assert!(test.contents().is_empty(), "{name}");
        let step = ArchiveStep::putting_back(&members, copies(), &edited).expect(name);

        // One changed since: nothing is done.
        let kept = test.root.path().join("first/kept.txt");
        fs::write(&kept, "changed").unwrap();
        let refused = step.take(ArchiveEditor::new(), &[], &Cancellation::new());
        assert_eq!(
            refused.map(|_| ()),
            Err(StepError::Refused(StepRefusal::ItemChanged(
                "kept.txt".to_owned()
            )))
        );
        assert!(test.contents().is_empty());

        fs::write(&kept, "kept").unwrap();
        let step = ArchiveStep::putting_back(&members, copies(), &edited).unwrap();
        let taken = step
            .take(ArchiveEditor::new(), &[], &Cancellation::new())
            .expect(name);
        assert_eq!(test.contents(), before, "{name}");
        assert_eq!(
            taken.copies_to_recycle,
            ["first/Docs", "first/kept.txt"].map(|copy| test.uri(copy))
        );
        assert!(kept.is_file(), "the app moves them to the Recycle Bin");

        // Under another name it would not be what was there.
        let renamed = vec!["Docs/".to_owned(), "other.txt".to_owned()];
        assert_eq!(ArchiveStep::putting_back(&renamed, copies(), &edited), None);
    }
}

/// What the archive at `path` records about each member besides its data:
/// attributes, who made it, its date in both forms, and a TAR's owner.
fn recorded(test: &TestBox) -> BTreeMap<String, String> {
    let opener: Arc<dyn crate::archive::ArchiveOpener> = Arc::new(GioArchiveOpener);
    let archive = open_archive(&opener, &test.archive(), &Cancellation::new()).unwrap();
    let owner = |index| match &archive {
        OpenedArchive::Tar(tar) => tar.owner(index).cloned(),
        _ => None,
    };
    let members = archive.members().iter().enumerate();
    members
        .map(|(index, member)| {
            let told = format!(
                "{:o} {:x} {} {:?} {:?} {:?}",
                member.external_attributes >> 16,
                member.external_attributes & 0xffff,
                member.version_made_by,
                member.modified.fields(),
                archive.modified_seconds(index),
                owner(index),
            );
            (member.name.clone(), told)
        })
        .collect()
}

/// A private file, a script and a folder nobody else may open come back into
/// the archive by Undo of a cut as they were: the copies outside, made as any
/// new file is, have none of their permissions, dates and owners.
///
/// parity: ARC-030, OPS-029
#[test]
fn what_was_cut_out_comes_back_with_its_permissions_dates_and_owner() {
    const PRIVATE: u32 = 0o600;
    const SCRIPT: u32 = 0o755;
    const FOLDER: u32 = 0o700;
    const DATE: u64 = 1_000_000_000;

    for name in [
        "box.zip",
        "box.tar",
        "box.tar.gz",
        "box.tar.bz2",
        "box.tar.xz",
        "box.7z",
    ] {
        let test = TestBox::new(name);
        let path = |name: &str| test.root.path().join(name);
        // The items as the archive is made of them.
        let items = [
            ("first/Docs/plan.txt", PRIVATE),
            ("first/kept.txt", SCRIPT),
            ("first/Docs", FOLDER),
        ];
        for (item, mode) in items {
            fs::set_permissions(path(item), fs::Permissions::from_mode(mode)).unwrap();
            let date = SystemTime::UNIX_EPOCH + Duration::from_secs(DATE);
            fs::File::open(path(item)).unwrap().set_modified(date).unwrap();
        }
        fs::remove_file(path(name)).unwrap();
        if name == "box.zip" {
            // As another program on Unix writes them.
            let mut writer = ZipWriter::new(fs::File::create(path(name)).unwrap());
            let date = DosTime::from_unix_seconds(Some(DATE));
            let unix = 0x031e;
            writer.add_folder("Docs/", date, FOLDER).unwrap();
            writer.set_last_attributes(((0o040_000 | FOLDER) << 16) | 0x10, unix);
            for (member, data, mode) in [("Docs/plan.txt", "plan", PRIVATE), ("kept.txt", "kept", SCRIPT)] {
                let (mut data, cancel) = (data.as_bytes(), Cancellation::new());
                writer
                    .add_file(member, (date, mode), 4, &mut data, &cancel, &mut |_| {})
                    .unwrap();
                writer.set_last_attributes((0o100_000 | mode) << 16, unix);
            }
            writer.finish().unwrap();
        } else if name == "box.tar" {
            let mut writer = TarWriter::plain(fs::File::create(path(name)).unwrap());
            writer.set_owner(Some(TarOwner {
                uid: 1234,
                gid: 5678,
                uname: "ada".to_owned(),
                gname: "readers".to_owned(),
            }));
            writer.add_folder("Docs/", DATE, FOLDER).unwrap();
            for (member, data, mode) in [("Docs/plan.txt", "plan", PRIVATE), ("kept.txt", "kept", SCRIPT)] {
                let (mut data, cancel) = (data.as_bytes(), Cancellation::new());
                writer
                    .add_file(member, (DATE, mode), 4, &mut data, &cancel, &mut |_| {})
                    .unwrap();
            }
            writer.finish().unwrap();
        } else {
            let request = CompressionRequest {
                uris: vec![test.uri("first/Docs"), test.uri("first/kept.txt")],
                destination_uri: file_uri(test.root.path()),
                archive_name: name.to_owned(),
            };
            ZipCompressor::new()
                .compress(&request, &Cancellation::new())
                .unwrap();
        }
        let before = recorded(&test);
        assert!(before["Docs/plan.txt"].contains("600 "), "{name}: {before:?}");
        assert!(before["kept.txt"].contains("755 "), "{name}: {before:?}");

        // Pasted outside, they are as any new file.
        fs::create_dir_all(path("out/Docs")).unwrap();
        fs::write(path("out/Docs/plan.txt"), "plan").unwrap();
        fs::write(path("out/kept.txt"), "kept").unwrap();
        let members = vec!["Docs/".to_owned(), "kept.txt".to_owned()];
        let cut = ArchiveEdit::DeleteMembers {
            members: members.clone(),
        };
        let edited = ArchiveEditor::new()
            .edit(&test.archive(), &cut, &Cancellation::new())
            .unwrap();
        let copies = ["out/Docs", "out/kept.txt"].map(|copy| OutsideItem::now(&test.uri(copy)));
        let step = ArchiveStep::putting_back(&members, copies.to_vec(), &edited).unwrap();
        let taken = step
            .take(ArchiveEditor::new(), &[], &Cancellation::new())
            .unwrap();
        assert!(!taken.copies_stay, "{name}");
        assert_eq!(recorded(&test), before, "{name}");
    }
}

/// The journal knows which files archives became by the app's own changes,
/// so no other program is blamed for them.
///
/// parity: OPS-029
#[test]
fn the_app_knows_its_own_changes_of_an_archive() {
    let mut test = TestBox::new("box.zip");
    let state = |test: &TestBox| ArchiveState::of(&test.archive()).unwrap();
    assert!(!test.journal.has_written(state(&test)));
    test.add(&["added.txt"], "");
    assert!(test.journal.has_written(state(&test)));
    test.edit(&ArchiveEdit::DeleteMembers {
        members: vec!["kept.txt".to_owned()],
    });
    assert!(test.journal.has_written(state(&test)));
    fs::write(test.root.path().join("box.zip"), "by another program").unwrap();
    assert!(!test.journal.has_written(state(&test)));
    fs::remove_file(test.root.path().join("box.zip")).unwrap();
    assert_eq!(ArchiveState::of(&test.archive()), None);
}

/// Items on their way from one archive into another are not taken out of the
/// second by any Undo; when they did not leave the first after all, Undo
/// takes them out as before.
///
/// parity: ARC-030, OPS-029
#[test]
fn an_undo_never_takes_what_leaves_its_first_archive() {
    let mut test = TestBox::new("box.zip");
    test.add(&["added.txt"], "");
    let step = test.next(JournalDirection::Undo);
    let whole = test.journal.clone();

    assert!(test.journal.keep_added(&step, "file:///tmp/first.zip"));
    assert!(matches!(test.journal.last(), Some(UndoRecord::Final { .. })));
    assert_eq!(test.journal.len(), 1);
    assert!(
        !test.journal.keep_added(&step, "file:///tmp/first.zip"),
        "taken already"
    );
    test.journal.release_added(step, "file:///tmp/first.zip");
    assert_eq!(test.journal, whole);
}

/// A state tells another file, another size and another date apart, also of
/// what is inside a folder.
#[test]
fn the_state_of_a_folder_covers_what_is_inside() {
    let root = tempfile::tempdir().unwrap();
    let inside: &Path = &root.path().join("Photos/deep");
    fs::create_dir_all(inside).unwrap();
    fs::write(inside.join("a"), "a").unwrap();
    let folder = OutsideItem::now(&file_uri(&root.path().join("Photos")));
    assert!(folder.is_as_it_was());
    fs::write(inside.join("a"), "b").unwrap();
    assert!(!folder.is_as_it_was());
    let mut read = String::new();
    fs::File::open(inside.join("a"))
        .unwrap()
        .read_to_string(&mut read)
        .unwrap();
    assert_eq!(read, "b");
    assert!(!OutsideItem::now("file:///nowhere/at-all").is_as_it_was());
}

/// A private item takes the rights of others from the archive; Undo gives
/// back what each step took, Redo takes it again, and a mode the user chose
/// between two steps stays.
///
/// parity: ARC-018, ARC-030, OPS-029, OPS-031
#[test]
fn undo_gives_back_the_mode_a_private_item_took() {
    for name in FORMATS {
        let mut test = TestBox::new(name);
        let path = |name: &str| test.root.path().join(name);
        let (archive, private, shared, open) =
            (path(name), path("own.txt"), path("team.txt"), path("all.txt"));
        for (item, mode) in [
            (&private, 0o600),
            (&shared, 0o640),
            (&open, 0o644),
            (&archive, 0o644),
        ] {
            if item != &archive {
                fs::write(item, "data").unwrap();
            }
            fs::set_permissions(item, fs::Permissions::from_mode(mode)).unwrap();
        }
        let mode = || fs::metadata(&archive).unwrap().permissions().mode() & 0o7777;

        test.add(&["team.txt"], "");
        assert_eq!(mode(), 0o640, "{name}");
        test.add(&["own.txt"], "");
        assert_eq!(mode(), 0o600, "{name}");
        for _ in 0..2 {
            test.walk(JournalDirection::Undo).unwrap();
            assert_eq!(mode(), 0o640, "{name}");
            test.walk(JournalDirection::Undo).unwrap();
            assert_eq!(mode(), 0o644, "{name}");
            test.walk(JournalDirection::Redo).unwrap();
            assert_eq!(mode(), 0o640, "{name}");
            test.walk(JournalDirection::Redo).unwrap();
            assert_eq!(mode(), 0o600, "{name}");
        }
        test.walk(JournalDirection::Undo).unwrap();
        test.walk(JournalDirection::Undo).unwrap();

        // The user makes it private between two steps that did not.
        test.add(&["all.txt"], "");
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o600)).unwrap();
        test.edit(&ArchiveEdit::CreateFolder {
            folder: String::new(),
            name: "Later".to_owned(),
        });
        test.walk(JournalDirection::Undo).unwrap();
        test.walk(JournalDirection::Undo).unwrap();
        assert_eq!(mode(), 0o600, "{name}: the user's own choice");
    }
}

/// Adds `names` with `answers` to the archive of `test`, and has the journal
/// take the step.
fn add_answering(
    test: &mut TestBox,
    names: &[&str],
    answers: &NameAnswers,
) -> Result<EditedArchive, ArchiveError> {
    let edit = ArchiveEdit::AddItems {
        uris: names.iter().map(|name| test.uri(name)).collect(),
        folder: String::new(),
    };
    let mut editor = ArchiveEditor::new().answering(answers.clone());
    let edited = editor.edit(&test.archive(), &edit, &Cancellation::new())?;
    if let Some(step) = ArchiveStep::taking_back(&edit, &edited) {
        test.journal.record(UndoRecord::InArchive {
            operation: Operation::Copy,
            step,
        });
    }
    Ok(edited)
}

/// A box whose folder has a `kept.txt` and a `Docs` with a
/// `plan.txt` and a `new.txt` of its own beside the archive.
fn box_with_taken_names(name: &'static str) -> TestBox {
    let test = TestBox::new(name);
    let path = |name: &str| test.root.path().join(name);
    fs::write(path("kept.txt"), "kept, but newer").unwrap();
    fs::create_dir(path("Docs")).unwrap();
    fs::write(path("Docs/plan.txt"), "another plan").unwrap();
    fs::write(path("Docs/new.txt"), "new").unwrap();
    test
}

/// Every name the archive holds is asked about before anything is written;
/// what is replaced comes back whole with Undo, in every format, and Redo
/// replaces it again. A folder goes into the one of its name, and Undo takes
/// only what was added out of it.
///
/// parity: ARC-032, OPS-029, OPS-031
#[test]
fn replaced_items_come_back_with_undo_in_every_format() {
    for name in FORMATS {
        let mut test = box_with_taken_names(name);
        let before = test.contents();
        let whole = test.bytes();
        let names = ["kept.txt", "Docs", "added.txt"];
        let Err(ArchiveError::NamesTaken { taken, state }) =
            add_answering(&mut test, &names, &NameAnswers::default())
        else {
            panic!("{name}: a question");
        };
        assert_eq!(test.bytes(), whole, "{name}: nothing is written yet");
        assert_eq!(ArchiveState::of(&test.archive()), Some(state));
        let paths: Vec<&str> = taken.iter().map(|taken| taken.path.as_str()).collect();
        assert_eq!(paths, ["kept.txt", "Docs/plan.txt"], "{name}");
        assert!(taken.iter().all(TakenName::is_replaceable));
        assert_eq!((taken[0].added.size, taken[0].present.size), (15, 4), "{name}");
        assert!(taken[0].present.modified.is_some(), "{name}");
        assert_eq!(taken[1].source_uri, test.uri("Docs/plan.txt"));

        let mut answers = NameAnswers::default();
        answers.replace("kept.txt");
        answers.replace("Docs/plan.txt");
        add_answering(&mut test, &names, &answers).expect(name);
        let after = test.contents();
        let text = |name: &str| after[name].as_deref();
        assert_eq!(text("kept.txt"), Some("kept, but newer"), "{name}");
        assert_eq!(text("Docs/plan.txt"), Some("another plan"), "{name}");
        assert_eq!(text("Docs/new.txt"), Some("new"), "{name}");
        assert_eq!(text("added.txt"), Some("added"), "{name}");

        for _ in 0..2 {
            test.walk(JournalDirection::Undo).expect(name);
            assert_eq!(test.contents(), before, "{name}: Undo");
            test.walk(JournalDirection::Redo).expect(name);
            assert_eq!(test.contents(), after, "{name}: Redo");
        }
        test.assert_tidy();
    }
}

/// A ZIP may hold one name twice. Replacing it replaces both, and Undo brings
/// both back.
///
/// parity: ARC-032, OPS-029
#[test]
fn a_name_held_twice_is_replaced_whole() {
    let mut test = box_with_taken_names("box.zip");
    let script = "import sys, warnings, zipfile\n\
                  warnings.simplefilter('ignore')\n\
                  with zipfile.ZipFile(sys.argv[1], 'a') as box:\n\
                  \x20   box.writestr('kept.txt', 'kept again')\n";
    let status = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(test.root.path().join("box.zip"))
        .status();
    assert!(status.expect("Python 3").success());
    let before = recorded(&test);
    let held = |test: &TestBox| {
        let opener: Arc<dyn crate::archive::ArchiveOpener> = Arc::new(GioArchiveOpener);
        let archive = open_archive(&opener, &test.archive(), &Cancellation::new()).unwrap();
        let members = archive.members().iter();
        members.filter(|member| member.name == "kept.txt").count()
    };
    assert_eq!(held(&test), 2);
    let mut answers = NameAnswers::default();
    answers.replace("kept.txt");
    add_answering(&mut test, &["kept.txt"], &answers).unwrap();
    assert_eq!(held(&test), 1);
    assert_eq!(test.contents()["kept.txt"].as_deref(), Some("kept, but newer"));
    test.walk(JournalDirection::Undo).unwrap();
    assert_eq!(held(&test), 2);
    assert_eq!(recorded(&test), before);
}

/// A replaced item comes back with its dates, permissions and owner too.
///
/// parity: ARC-032, OPS-029
#[test]
fn a_replaced_item_comes_back_as_the_archive_recorded_it() {
    for name in FORMATS {
        let mut test = box_with_taken_names(name);
        let before = recorded(&test);
        let newer = test.root.path().join("kept.txt");
        fs::set_permissions(&newer, fs::Permissions::from_mode(0o755)).unwrap();
        let long_ago = SystemTime::now() - Duration::from_hours(48);
        fs::File::open(&newer).unwrap().set_modified(long_ago).unwrap();
        let mut answers = NameAnswers::default();
        answers.replace("kept.txt");
        add_answering(&mut test, &["kept.txt"], &answers).expect(name);
        assert_ne!(recorded(&test), before, "{name}");
        test.walk(JournalDirection::Undo).expect(name);
        assert_eq!(recorded(&test), before, "{name}");
    }
}

/// What is left out stays outside while the rest goes in, also a file in a
/// folder; when all is left out the archive is not written at all.
///
/// parity: ARC-032
#[test]
fn items_left_out_stay_outside_and_the_rest_goes_in() {
    let mut test = box_with_taken_names("box.zip");
    let mut answers = NameAnswers::default();
    answers.leave_out("kept.txt");
    let whole = test.bytes();
    let edited = add_answering(&mut test, &["kept.txt"], &answers).unwrap();
    assert!(!edited.is_changed);
    assert_eq!(test.bytes(), whole);

    answers.leave_out("Docs/plan.txt");
    let edited = add_answering(&mut test, &["kept.txt", "Docs", "added.txt"], &answers).unwrap();
    assert_eq!(edited.changed, ["Docs/", "added.txt"]);
    let after = test.contents();
    assert_eq!(after["kept.txt"].as_deref(), Some("kept"));
    assert_eq!(after["Docs/plan.txt"].as_deref(), Some("plan"));
    assert_eq!(after["Docs/new.txt"].as_deref(), Some("new"));
    // What was left out is not among what may be lost.
    fs::remove_file(test.root.path().join("kept.txt")).unwrap();
    assert_eq!(test.next(JournalDirection::Undo).only_copies(), []);
}

/// A name in another letter case is the same name, as in Windows; a file and
/// a folder never take each other's place.
///
/// parity: ARC-032
#[test]
fn letter_case_and_the_kind_of_item_are_looked_at() {
    let mut test = TestBox::new("box.zip");
    let path = |name: &str| test.root.path().join(name);
    fs::write(path("KEPT.txt"), "loud").unwrap();
    fs::write(path("docs"), "a file").unwrap();
    fs::create_dir(path("Kept.TXT")).unwrap();
    let ask = |test: &mut TestBox, name: &str| match add_answering(test, &[name], &NameAnswers::default()) {
        Err(ArchiveError::NamesTaken { mut taken, .. }) => taken.remove(0),
        other => panic!("{name}: a question, not {other:?}"),
    };
    let file = ask(&mut test, "KEPT.txt");
    assert_eq!(
        (file.added.name.as_str(), file.present.name.as_str()),
        ("KEPT.txt", "kept.txt")
    );
    assert!(file.is_replaceable());
    let onto_folder = ask(&mut test, "docs");
    assert!(onto_folder.present.is_folder && !onto_folder.is_replaceable());
    let onto_file = ask(&mut test, "Kept.TXT");
    assert!(onto_file.added.is_folder && !onto_file.is_replaceable());

    let before = test.contents();
    let mut answers = NameAnswers::default();
    answers.replace("KEPT.txt");
    answers.replace("docs");
    let refused = add_answering(&mut test, &["KEPT.txt", "docs"], &answers);
    assert!(matches!(refused, Err(ArchiveError::NamesTaken { taken, .. }) if taken.len() == 1));
    assert_eq!(test.contents(), before, "a folder is never replaced by a file");
    answers.leave_out("docs");
    add_answering(&mut test, &["KEPT.txt", "docs"], &answers).unwrap();
    let after = test.contents();
    assert_eq!(after["KEPT.txt"].as_deref(), Some("loud"));
    assert!(!after.contains_key("kept.txt") && after.contains_key("Docs/plan.txt"));
    test.walk(JournalDirection::Undo).unwrap();
    assert_eq!(test.contents(), before);
}

/// `Docs` and `docs` both go into the archive's `Docs`. Where each has a file
/// of one name, one would hide the other, and no program could unpack both:
/// nothing is added. Files of other names all go in, and folders of one name
/// are one.
///
/// parity: ARC-030, ARC-032
#[test]
fn two_folders_going_into_one_never_give_a_name_twice() {
    for name in FORMATS {
        let mut test = TestBox::new(name);
        let path = |name: &str| test.root.path().join(name);
        for (file, text) in [("Docs/tide.txt", "high"), ("docs/tide.txt", "low")] {
            fs::create_dir_all(path(file).parent().unwrap()).unwrap();
            fs::write(path(file), text).unwrap();
        }
        let whole = test.bytes();
        let refused = add_answering(&mut test, &["Docs", "docs"], &NameAnswers::default());
        let taken = ArchiveError::MemberExists {
            name: "tide.txt".to_owned(),
        };
        assert_eq!(refused.unwrap_err(), taken, "{name}");
        assert_eq!(test.bytes(), whole, "{name}: nothing was changed");

        let root = test.root.path();
        fs::rename(root.join("docs/tide.txt"), root.join("docs/ebb.txt")).unwrap();
        for (folder, file) in [("Docs/maps", "north"), ("docs/maps", "south")] {
            fs::create_dir(root.join(folder)).unwrap();
            fs::write(root.join(folder).join(file), file).unwrap();
        }
        let before = test.contents();
        add_answering(&mut test, &["Docs", "docs"], &NameAnswers::default()).expect(name);
        let after = test.contents();
        assert_eq!(after["Docs/tide.txt"].as_deref(), Some("high"), "{name}");
        assert_eq!(after["Docs/ebb.txt"].as_deref(), Some("low"), "{name}");
        assert_eq!(after["Docs/maps/north"].as_deref(), Some("north"), "{name}");
        assert_eq!(after["Docs/maps/south"].as_deref(), Some("south"), "{name}");
        test.walk(JournalDirection::Undo).expect(name);
        assert_eq!(test.contents(), before, "{name}: Undo");
        test.assert_tidy();
    }
}

/// An archive made on Linux may hold `Docs` and `docs` side by side. What is
/// added to one of them is no question about the other's files, and never
/// takes the place of one.
///
/// parity: ARC-032
#[test]
fn a_file_of_a_folder_in_another_letter_case_is_left_alone() {
    for name in FORMATS {
        let test = TestBox::new(name);
        let path = |name: &str| test.root.path().join(name);
        fs::create_dir(path("docs")).unwrap();
        fs::write(path("docs/other.txt"), "other").unwrap();
        fs::write(path("Plan.txt"), "another plan").unwrap();
        let request = CompressionRequest {
            uris: vec![test.uri("first/Docs"), test.uri("docs")],
            destination_uri: file_uri(test.root.path()),
            archive_name: format!("both-{name}"),
        };
        ZipCompressor::new()
            .compress(&request, &Cancellation::new())
            .unwrap();
        fs::rename(path(&format!("both-{name}")), path(name)).unwrap();
        let edit = ArchiveEdit::AddItems {
            uris: vec![test.uri("Plan.txt")],
            folder: "docs/".to_owned(),
        };
        ArchiveEditor::new()
            .answering(NameAnswers::default())
            .edit(&test.archive(), &edit, &Cancellation::new())
            .expect("no question");
        let after = test.contents();
        assert_eq!(after["Docs/plan.txt"].as_deref(), Some("plan"), "{name}");
        assert_eq!(after["docs/Plan.txt"].as_deref(), Some("another plan"), "{name}");
        // In its own folder the letter case makes no difference.
        let edit = ArchiveEdit::AddItems {
            uris: vec![test.uri("Plan.txt")],
            folder: "Docs/".to_owned(),
        };
        let asked = ArchiveEditor::new().answering(NameAnswers::default()).edit(
            &test.archive(),
            &edit,
            &Cancellation::new(),
        );
        let taken = match asked {
            Err(ArchiveError::NamesTaken { taken, .. }) => taken,
            other => panic!("{name}: a question, not {other:?}"),
        };
        assert_eq!(taken[0].present.name, "plan.txt", "{name}");
    }
}

/// A copy of a file in the archive is not newer than that file: a ZIP keeps
/// dates in steps of two seconds, which some programs go up to and others
/// down, and the other kinds keep whole seconds. A later date is newer.
///
/// parity: ARC-032
#[test]
fn a_date_the_archive_cannot_tell_apart_is_not_newer() {
    let odd = 1_700_000_001;
    let nearly = Duration::from_millis(900);
    for name in FORMATS {
        let mut test = TestBox::new(name);
        let path = test.root.path().join("copied.txt");
        let dated = |seconds: u64, more: Duration| {
            fs::write(&path, "text").unwrap();
            let date = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds) + more;
            fs::File::open(&path).unwrap().set_modified(date).unwrap();
        };
        dated(odd, nearly);
        add_answering(&mut test, &["copied.txt"], &NameAnswers::default()).expect(name);
        let mut newer = |seconds: u64, more: Duration| {
            dated(seconds, more);
            match add_answering(&mut test, &["copied.txt"], &NameAnswers::default()) {
                Err(ArchiveError::NamesTaken { taken, .. }) => {
                    (taken[0].added.is_newer, taken[0].present.is_newer)
                }
                other => panic!("{name}: a question, not {other:?}"),
            }
        };
        assert_eq!(newer(odd, nearly), (false, false), "{name}: its own copy");
        assert_eq!(newer(odd + 1, Duration::ZERO), (true, false), "{name}: later");
        assert_eq!(newer(odd - 4, Duration::ZERO), (false, true), "{name}: earlier");
        // A ZIP says one second before `odd`, which a program that goes up
        // to the next step writes for a date up to two seconds earlier.
        let is_zip = name == "box.zip";
        assert_eq!(newer(odd - 3, nearly), (false, !is_zip), "{name}: rounded up");
    }
}

/// The replaced items are kept in private, and only while Undo can bring
/// them back.
///
/// parity: ARC-032
#[test]
fn replaced_items_are_kept_in_private_and_only_for_undo() {
    use std::os::unix::fs::PermissionsExt;

    let mut test = box_with_taken_names("box.zip");
    let mut answers = NameAnswers::default();
    answers.replace("kept.txt");
    let edited = add_answering(&mut test, &["kept.txt"], &answers).unwrap();
    let kept = edited
        .replacement
        .clone()
        .and_then(|replacement| replacement.kept);
    let archive = kept.as_ref().expect("kept").archive().to_path_buf();
    drop((edited, kept));
    let mode = fs::metadata(&archive).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0);
    assert!(archive.starts_with(glib::user_cache_dir()));
    test.journal = UndoJournal::new();
    assert!(!archive.exists() && !archive.parent().unwrap().exists());
}
