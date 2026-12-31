// SPDX-License-Identifier: AGPL-3.0-only
//! Whom an archive lets in, before and after the app changed it (ARC-018,
//! ARC-030).

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::*;
use crate::archive::{
    ArchiveEdit, ArchiveEditor, ArchiveStep, CompressionRequest, EditedArchive, ZipCompressor,
};
use crate::location::file_uri;
use crate::transfer::Cancellation;

const DEFAULT_ATTRIBUTE: &str = "system.posix_acl_default";
/// The entries for one user and one group.
const USER: u16 = 0x02;
const GROUP: u16 = 0x08;
/// The id of entries that name nobody.
const NOBODY: u32 = u32::MAX;
/// Made up: nobody here has them.
const ANA: u32 = 54_321;
const READERS: u32 = 54_322;

fn list(entries: &[(u16, u16, u32)]) -> Vec<u8> {
    let mut list = VERSION.to_vec();
    for (whom, rights, id) in entries {
        list.extend(whom.to_le_bytes());
        list.extend(rights.to_le_bytes());
        list.extend(id.to_le_bytes());
    }
    list
}

/// The owning group may do nothing, Ana may read.
fn narrows_the_group() -> Vec<u8> {
    list(&[
        (OWNER, 6, NOBODY),
        (USER, 4, ANA),
        (OWNING_GROUP, 0, NOBODY),
        (MASK, 6, NOBODY),
        (OTHERS, 0, NOBODY),
    ])
}

/// Everybody may read but Ana, and the readers may write.
fn names_users() -> Vec<u8> {
    list(&[
        (OWNER, 6, NOBODY),
        (USER, 0, ANA),
        (OWNING_GROUP, 4, NOBODY),
        (GROUP, 6, READERS),
        (MASK, 6, NOBODY),
        (OTHERS, 4, NOBODY),
    ])
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn access(path: &Path) -> Option<Vec<u8>> {
    AccessList::of(&File::open(path).unwrap())
        .unwrap()
        .map(|list| list.0)
}

/// A folder with items and an archive `name` of one of them.
struct Place {
    root: tempfile::TempDir,
    archive: PathBuf,
}

impl Place {
    fn new(name: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        for (item, mode) in [("plan.txt", 0o644), ("open.txt", 0o644), ("own.txt", 0o600)] {
            fs::write(root.path().join(item), item).unwrap();
            fs::set_permissions(root.path().join(item), Permissions::from_mode(mode)).unwrap();
        }
        let request = CompressionRequest {
            uris: vec![file_uri(&root.path().join("plan.txt"))],
            destination_uri: file_uri(root.path()),
            archive_name: name.to_owned(),
        };
        ZipCompressor::new()
            .compress(&request, &Cancellation::new())
            .unwrap();
        let archive = root.path().join(name);
        Self { root, archive }
    }

    /// The same, with the access list `list` on the archive; `None` where
    /// there are no access lists.
    fn with_list(name: &str, list: &[u8]) -> Option<Self> {
        let place = Self::new(name);
        xattr::set(&place.archive, ATTRIBUTE, list).ok()?;
        assert_eq!(access(&place.archive).as_deref(), Some(list));
        Some(place)
    }

    fn edit(&self, edit: &ArchiveEdit) -> EditedArchive {
        ArchiveEditor::new()
            .edit(&file_uri(&self.archive), edit, &Cancellation::new())
            .unwrap()
    }

    fn add(&self, item: &str) -> ArchiveEdit {
        ArchiveEdit::AddItems {
            uris: vec![file_uri(&self.root.path().join(item))],
            folder: String::new(),
        }
    }
}

/// Every change, in every format: the list is the same byte for byte, also
/// after Undo and Redo.
///
/// parity: ARC-018, ARC-030, OPS-029, OPS-031
#[test]
fn every_change_keeps_the_access_list() {
    for list in [narrows_the_group(), names_users()] {
        for name in ["box.zip", "box.tar.gz", "box.7z"] {
            let Some(place) = Place::with_list(name, &list) else {
                return;
            };
            let before = mode(&place.archive);
            let folder = ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Drafts".to_owned(),
            };
            let rename = ArchiveEdit::RenameMember {
                member: "open.txt".to_owned(),
                new_name: "shared.txt".to_owned(),
            };
            let into = ArchiveEdit::MoveMembers {
                members: vec!["shared.txt".to_owned()],
                folder: "Drafts/".to_owned(),
            };
            let check = |what: &str| {
                assert_eq!(access(&place.archive).as_ref(), Some(&list), "{name}: {what}");
                assert_eq!(mode(&place.archive), before, "{name}: {what}");
            };
            let take = |step: ArchiveStep| {
                let taken = step.take(ArchiveEditor::new(), &[], &Cancellation::new());
                taken.unwrap().inverse
            };
            for edit in [place.add("open.txt"), folder, rename, into] {
                let edited = place.edit(&edit);
                check(&format!("{edit:?}"));
                let undo = ArchiveStep::taking_back(&edit, &edited).unwrap();
                let redo = take(undo).unwrap();
                check(&format!("Undo of {edit:?}"));
                take(redo);
                check(&format!("Redo of {edit:?}"));
            }
            place.edit(&ArchiveEdit::DeleteMembers {
                members: vec!["plan.txt".to_owned()],
            });
            check("a delete");
        }
    }
}

/// A private item takes the rights of everybody but the owner, those of the
/// people named included, and Undo gives them back.
///
/// parity: ARC-018, ARC-030, OPS-029
#[test]
fn a_private_item_shuts_out_those_named_too() {
    let Some(place) = Place::with_list("box.zip", &names_users()) else {
        return;
    };
    let add = place.add("own.txt");
    let edited = place.edit(&add);

    let shut = list(&[
        (OWNER, 6, NOBODY),
        (USER, 0, ANA),
        (OWNING_GROUP, 4, NOBODY),
        (GROUP, 6, READERS),
        (MASK, 0, NOBODY),
        (OTHERS, 0, NOBODY),
    ]);
    assert_eq!(access(&place.archive), Some(shut));
    assert_eq!(mode(&place.archive), 0o600);

    let undo = ArchiveStep::taking_back(&add, &edited).unwrap();
    undo.take(ArchiveEditor::new(), &[], &Cancellation::new())
        .unwrap();
    assert_eq!(access(&place.archive), Some(names_users()));
}

/// An archive without a list has none afterwards, and its mode, also where
/// the folder gives every new file a list. This one names Ana, who could
/// not read the archive before.
///
/// parity: ARC-018, ARC-030
#[test]
fn an_archive_without_a_list_gets_none() {
    let place = Place::new("box.zip");
    fs::set_permissions(&place.archive, Permissions::from_mode(0o640)).unwrap();
    place.edit(&place.add("open.txt"));
    assert_eq!((access(&place.archive), mode(&place.archive)), (None, 0o640));

    let everything_new = list(&[
        (OWNER, 7, NOBODY),
        (USER, 7, ANA),
        (OWNING_GROUP, 7, NOBODY),
        (MASK, 7, NOBODY),
        (OTHERS, 0, NOBODY),
    ]);
    if xattr::set(place.root.path(), DEFAULT_ATTRIBUTE, &everything_new).is_err() {
        return;
    }
    place.edit(&place.add("own.txt"));
    assert_eq!((access(&place.archive), mode(&place.archive)), (None, 0o600));
    fs::set_permissions(&place.archive, Permissions::from_mode(0o640)).unwrap();
    place.edit(&ArchiveEdit::DeleteMembers {
        members: vec!["own.txt".to_owned()],
    });
    assert_eq!((access(&place.archive), mode(&place.archive)), (None, 0o640));
}

/// Until it is finished the new file lets nobody but the user in.
///
/// parity: ARC-018, ARC-030
#[test]
fn nobody_named_can_read_the_archive_while_it_is_written() {
    let Some(place) = Place::with_list("box.zip", &names_users()) else {
        return;
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (modes, folder) = (Arc::clone(&seen), place.root.path().to_owned());
    ArchiveEditor::new()
        .with_progress(move |_| {
            for item in fs::read_dir(&folder).unwrap().map(Result::unwrap) {
                if item.file_name().to_string_lossy().starts_with('.') {
                    modes.lock().unwrap().push(mode(&item.path()));
                }
            }
        })
        .edit(
            &file_uri(&place.archive),
            &place.add("open.txt"),
            &Cancellation::new(),
        )
        .unwrap();
    let seen = seen.lock().unwrap();
    assert!(
        !seen.is_empty() && seen.iter().all(|mode| *mode == 0o600),
        "{seen:?}"
    );
}

/// A list somebody changes while the archive is written stops the change:
/// the new file would bring the old one back.
///
/// parity: ARC-018, ARC-030
#[test]
fn a_list_changed_meanwhile_is_not_undone() {
    let Some(place) = Place::with_list("box.zip", &names_users()) else {
        return;
    };
    let archive = place.archive.clone();
    let refused = ArchiveEditor::new()
        .with_progress(move |_| xattr::set(&archive, ATTRIBUTE, &narrows_the_group()).unwrap())
        .edit(
            &file_uri(&place.archive),
            &place.add("open.txt"),
            &Cancellation::new(),
        );
    // Looked at before the first report, or it would be the new list.
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(access(&place.archive), Some(narrows_the_group()));
    let left = fs::read_dir(place.root.path()).unwrap();
    assert!(
        !left
            .map(Result::unwrap)
            .any(|item| item.file_name().to_string_lossy().starts_with('.')),
        "nothing is left beside it"
    );
}

/// Where a list cannot be set the error comes back, so the change is
/// refused; where there are none, nothing has one. procfs has none.
///
/// parity: ARC-018, ARC-030
#[test]
fn a_file_system_without_lists_refuses_one_and_has_none() {
    let without = File::open("/proc/self/status").unwrap();
    assert_eq!(AccessList::of(&without).unwrap(), None);
    carry_over(None, &without, &without, 0o644).unwrap();
    let list = AccessList(names_users());
    assert!(carry_over(Some(&list), &without, &without, 0o644).is_err());
}

/// parity: ARC-018, ARC-030
#[test]
fn a_file_of_another_group_gives_that_group_nothing() {
    let rights = |list: &[u8], whom: u16| {
        let mut entries = list[4..].chunks(ENTRY_BYTES);
        entries.find(|entry| entry[..2] == whom.to_le_bytes()).unwrap()[2]
    };
    let kept = AccessList(names_users());
    let (other, mode) = kept.with_mode(0o664, false).unwrap();
    assert_eq!(rights(&other, OWNING_GROUP), 0);
    assert_eq!(
        (rights(&other, GROUP), rights(&other, OTHERS), mode),
        (6, 4, 0o664)
    );
    assert_eq!(kept.with_mode(0o664, true).unwrap(), (kept.0.clone(), 0o664));
    // The old group may not read it, so all others may not either: its
    // members are among them now.
    let mut shut = names_users();
    shut[4 + 2 * ENTRY_BYTES + 2] = 0;
    let (other, mode) = AccessList(shut).with_mode(0o664, false).unwrap();
    assert_eq!((rights(&other, OTHERS), mode), (0, 0o660));
    // Nothing is guessed of a form not known.
    for damaged in [vec![], VERSION.to_vec(), vec![3, 0, 0, 0, 1, 0, 6, 0, 0, 0, 0, 0]] {
        assert!(AccessList(damaged).with_mode(0o600, true).is_err());
    }
}

/// A group the user is in besides the main one, if there is any.
fn second_group(main: u32) -> Option<u32> {
    let groups = rustix::process::getgroups().unwrap();
    groups.into_iter().map(Gid::as_raw).find(|group| *group != main)
}

/// The archive stays with its group through a change, Undo and Redo, with
/// the mode it had, in a folder that gives new files a group of its own too.
///
/// parity: ARC-018, ARC-030, OPS-029, OPS-031
#[test]
fn an_archive_keeps_its_group() {
    let place = Place::new("box.zip");
    let main = fs::metadata(&place.archive).unwrap().gid();
    let Some(second) = second_group(main) else {
        return;
    };
    let chgrp = |path: &Path, group| std::os::unix::fs::chown(path, None, Some(group)).unwrap();
    for (of_archive, of_folder, folder_mode) in [
        (second, main, 0o755),
        (second, second, 0o2775),
        (main, second, 0o2775),
    ] {
        chgrp(place.root.path(), of_folder);
        fs::set_permissions(place.root.path(), Permissions::from_mode(folder_mode)).unwrap();
        chgrp(&place.archive, of_archive);
        fs::set_permissions(&place.archive, Permissions::from_mode(0o660)).unwrap();
        let state = || (fs::metadata(&place.archive).unwrap().gid(), mode(&place.archive));

        let add = place.add("own.txt");
        let edited = place.edit(&add);
        assert_eq!(state(), (of_archive, 0o600));
        let undo = ArchiveStep::taking_back(&add, &edited).unwrap();
        let take = |step: &ArchiveStep| step.take(ArchiveEditor::new(), &[], &Cancellation::new());
        let redo = take(&undo).unwrap().inverse.unwrap();
        assert_eq!(state(), (of_archive, 0o660), "Undo");
        let again = take(&redo).unwrap().inverse.unwrap();
        assert_eq!(state(), (of_archive, 0o600), "Redo");

        // Given to another group meanwhile, that one gets nothing by Undo.
        let other = if of_archive == main { second } else { main };
        chgrp(&place.archive, other);
        take(&again).unwrap();
        assert_eq!(state(), (other, 0o600), "Undo after a change of the group");
    }
}

/// Where the user may not give the new file the group of the old one, both
/// the group it has and all others get only what both had. The same where a
/// file system knows no owners, as procfs, which refuses them; there and
/// everywhere it is no error.
///
/// parity: ARC-018, ARC-030
#[test]
fn a_group_that_is_not_allowed_gives_nobody_more() {
    let root = tempfile::tempdir().unwrap();
    let file = File::create(root.path().join("new.zip")).unwrap();
    // It belongs to root's group.
    let theirs = File::open("/etc/passwd").unwrap();
    let group = theirs.metadata().unwrap().gid();
    let is_root = rustix::process::geteuid().is_root();
    let is_member = file.metadata().unwrap().gid() == group
        || rustix::process::getgroups()
            .unwrap()
            .contains(&Gid::from_raw(group));
    if is_root || is_member {
        return;
    }
    for (before, after) in [
        (0o660, 0o600),
        (0o640, 0o600),
        (0o664, 0o644),
        (0o644, 0o644),
        (0o604, 0o600),
        (0o600, 0o600),
        (0o666, 0o666),
    ] {
        assert_eq!(
            carry_over(None, &theirs, &file, before).unwrap(),
            after,
            "{before:o}"
        );
        assert_eq!(carry_over(None, &file, &file, before).unwrap(), before);
    }
    let without = File::open("/proc/self/status").unwrap();
    if without.metadata().unwrap().gid() != group {
        assert_eq!(carry_over(None, &theirs, &without, 0o660).unwrap(), 0o600);
    }
}
