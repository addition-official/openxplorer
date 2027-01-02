// SPDX-License-Identifier: AGPL-3.0-only
//! Undo of each kind of operation, on temporary local files and the test
//! run's private Recycle Bin. Undo is new in the native app (OPS-029), so
//! no Python test is ported here; the rename cases are in
//! `ops_rename.rs`.

mod ops_support;
#[path = "ops_support/private_trash.rs"]
mod private_trash;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ox_core::location::ItemKind;
use ox_core::ops::{
    changed_copies, create_item, create_links, duplicate_items, list_recycle_bin, removed_by_undo,
    rename_batch, rename_item, rename_numbered_items, reverse, reverse_deleting, run_resolved_transfer,
    run_transfer, scan_name_conflicts, undo, BatchItem, BatchRename, FailureAsker, LinkRequest,
    NumberedRename, OperationContext, Resolution, StepItems, TransferRequest, UndoJournal, UndoRecord,
};
use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailedItem, FailureAnswer, FailureCause, TransferMode, TrashedFiles,
};

use ops_support::{block_on, file_uri};
use private_trash::require_private_trash;

/// A request for `mode` over `items`, into `folder` when it has one.
fn request(mode: TransferMode, items: &[&Path], folder: Option<&Path>) -> TransferRequest {
    TransferRequest {
        mode,
        uris: items.iter().map(|path| file_uri(path)).collect(),
        destination_folder: folder.map(file_uri),
        policy: ConflictPolicy::Skip,
    }
}

/// Waits for `GVfs`'s asynchronous monitor to report the expected state.
fn assert_in_recycle_bin(path: &Path, expected: bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let items = block_on(list_recycle_bin(&Cancellation::new())).expect("a readable Recycle Bin");
        let present = items
            .iter()
            .any(|item| item.original_path.as_deref() == Some(path));
        if present == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Unexpected Recycle Bin state: {items:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Runs `request` and returns how to undo it.
fn undo_record_of(request: &TransferRequest) -> UndoRecord {
    let outcome =
        block_on(run_transfer(request, &OperationContext::default(), |_| {})).expect("an accepted request");
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    outcome.undo.expect("an undoable operation")
}

/// Undoes `record` and asserts that every step succeeded.
fn undo_fully(record: &UndoRecord) {
    let result = block_on(undo(record, &OperationContext::default(), |_| {})).expect("an undo");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert!(result.skipped.is_empty(), "{:?}", result.skipped);
}

/// parity: OPS-030
#[test]
fn undoing_a_copy_moves_the_copies_to_the_trash_and_keeps_the_sources() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("a.txt"), b"a").unwrap();

    let record = undo_record_of(&request(
        TransferMode::Copy,
        &[&source.join("a.txt")],
        Some(&destination),
    ));
    let an_hour_ahead = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    assert!(block_on(changed_copies(&record, an_hour_ahead)).is_empty());
    assert_eq!(
        block_on(changed_copies(&record, 0)),
        [file_uri(&destination.join("a.txt"))],
        "changed since 1970"
    );
    undo_fully(&record);

    assert_eq!(record.undo_label(), "Undo Copy");
    assert!(!destination.join("a.txt").exists());
    assert_eq!(fs::read(source.join("a.txt")).unwrap(), b"a");
    assert_in_recycle_bin(&destination.join("a.txt"), true);
}

/// Copies on a share have no Recycle Bin to go to. Once the user agreed,
/// as to Delete there, Undo deletes those copies permanently and still
/// moves the others to the Recycle Bin; Redo can bring back only those.
/// The sources are never touched.
///
/// parity: OPS-029, OPS-030
#[test]
fn undoing_a_copy_deletes_the_agreed_copies_that_have_no_recycle_bin() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("a.txt"), b"a").unwrap();
    fs::write(source.join("b.txt"), b"b").unwrap();
    let record = undo_record_of(&request(
        TransferMode::Copy,
        &[&source.join("a.txt"), &source.join("b.txt")],
        Some(&destination),
    ));
    let copy_of_b = file_uri(&destination.join("b.txt"));
    let mut removed = removed_by_undo(&record);
    removed.sort();
    assert_eq!(removed, [file_uri(&destination.join("a.txt")), copy_of_b.clone()]);

    let reversal = block_on(reverse_deleting(
        &record,
        std::slice::from_ref(&copy_of_b),
        &OperationContext::default(),
        |_| {},
    ))
    .expect("an undo");

    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    assert!(!destination.join("a.txt").exists());
    assert!(!destination.join("b.txt").exists());
    assert_in_recycle_bin(&destination.join("a.txt"), true);
    assert_in_recycle_bin(&destination.join("b.txt"), false);
    assert_eq!(fs::read(source.join("b.txt")).unwrap(), b"b");
    let Some(UndoRecord::Trash { original_paths, .. }) = reversal.inverse else {
        panic!(
            "Redo restores what went to the Recycle Bin: {:?}",
            reversal.inverse
        );
    };
    assert_eq!(original_paths, [destination.join("a.txt")]);
}

/// A copy that overwrote one file, as Replace does with the switch off,
/// and made others is a Replace record around its Copy step. Where the
/// copies have no Recycle Bin, as on a share, Undo still lists them for
/// Delete's own question, and once the user agreed it deletes those
/// permanently and moves the others to the Recycle Bin, as for a plain
/// copy; the overwritten file stays.
///
/// parity: OPS-028, OPS-029
#[test]
fn undoing_a_replacing_copy_deletes_the_agreed_copies_that_have_no_recycle_bin() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("dst");
    fs::create_dir(&destination).unwrap();
    for name in ["a.txt", "b.txt", "replaced.txt"] {
        fs::write(destination.join(name), name).unwrap();
    }
    let (copy_of_a, copy_of_b) = (
        file_uri(&destination.join("a.txt")),
        file_uri(&destination.join("b.txt")),
    );
    let record = UndoRecord::Replace {
        operation: ox_core::ops::Operation::Copy,
        steps: vec![UndoRecord::Copy {
            copies: vec![copy_of_a.clone(), copy_of_b.clone()],
        }],
        replaced: Vec::new(),
        replaced_files: ox_core::transfer::TrashedFiles::default(),
        replaced_since: 0,
        overwritten: vec![file_uri(&destination.join("replaced.txt"))],
    };
    let mut removed = removed_by_undo(&record);
    removed.sort();
    assert_eq!(
        removed,
        [copy_of_a, copy_of_b.clone()],
        "listed for Delete's question"
    );

    let reversal = block_on(reverse_deleting(
        &record,
        std::slice::from_ref(&copy_of_b),
        &OperationContext::default(),
        |_| {},
    ))
    .expect("an undo");

    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    assert!(!destination.join("a.txt").exists());
    assert!(!destination.join("b.txt").exists());
    assert_in_recycle_bin(&destination.join("a.txt"), true);
    assert_in_recycle_bin(&destination.join("b.txt"), false);
    assert_eq!(
        fs::read(destination.join("replaced.txt")).unwrap(),
        b"replaced.txt",
        "the replacement stays"
    );
    let Some(UndoRecord::Replace { replaced, steps, .. }) = reversal.inverse else {
        panic!(
            "Redo restores what went to the Recycle Bin: {:?}",
            reversal.inverse
        );
    };
    assert!(steps.is_empty(), "{steps:?}");
    assert_eq!(
        replaced,
        [destination.join("a.txt")],
        "only what went to the Recycle Bin"
    );
}

/// A file edited inside a copied folder leaves the folder's own time
/// alone, but still counts as a change to the copy.
///
/// parity: OPS-030
#[test]
fn an_edit_inside_a_copied_folder_counts_as_a_change() {
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    fs::create_dir_all(source.join("project/notes")).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("project/notes/work.txt"), b"draft").unwrap();
    let record = undo_record_of(&request(
        TransferMode::Copy,
        &[&source.join("project")],
        Some(&destination),
    ));
    let now = std::time::SystemTime::now();
    let since = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let untouched = block_on(changed_copies(&record, since));

    let edited = fs::File::options()
        .write(true)
        .open(destination.join("project/notes/work.txt"))
        .unwrap();
    edited
        .set_modified(now + std::time::Duration::from_mins(1))
        .unwrap();

    assert!(untouched.is_empty(), "{untouched:?}");
    assert_eq!(
        block_on(changed_copies(&record, since)),
        [file_uri(&destination.join("project"))]
    );
}

/// A context whose question about failed items gives `answers` in turn,
/// running `before_answer` first, and keeps every question it was asked.
fn answering_context(
    answers: Vec<FailureAnswer>,
    before_answer: impl Fn() + Send + Sync + 'static,
) -> (OperationContext, Arc<Mutex<Vec<FailedItem>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let answers = Mutex::new(answers.into_iter());
    let context = OperationContext {
        item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
            log.lock().expect("question log").push(item.clone());
            before_answer();
            answers
                .lock()
                .expect("answers")
                .next()
                .unwrap_or(FailureAnswer::Cancel)
        })),
        ..OperationContext::default()
    };
    (context, asked)
}

/// Undo of a rename onto a name taken again asks as a rename, for a file
/// and a folder, not as a move, and overwrites nothing.
///
/// parity: OPS-029, OPS-047
#[test]
fn undoing_a_rename_onto_a_taken_name_asks_as_a_rename() {
    let temp = tempfile::tempdir().unwrap();
    for (old, new) in [("plan.txt", "draft.txt"), ("Reports", "Archive")] {
        let (old, new) = (temp.path().join(old), temp.path().join(new));
        for path in [&old, &new] {
            if path.extension().is_some() {
                fs::write(path, path.to_string_lossy().as_bytes()).unwrap();
            } else {
                fs::create_dir(path).unwrap();
            }
        }
        let record = UndoRecord::Rename {
            original_uri: file_uri(&old),
            renamed_uri: file_uri(&new),
        };
        let (context, asked) = answering_context(vec![FailureAnswer::Skip], || {});
        block_on(undo(&record, &context, |_| {})).unwrap();
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].cause, FailureCause::Renaming, "{:?}", asked[0]);
        assert!(old.exists() && new.exists(), "both are kept");
    }
}

/// Undo of a move never overwrites a new item under an old name, and it
/// says so: as Windows asks before a name in the way, the item that stays
/// where the move took it is named in a question, never left there in
/// silence.
///
/// parity: OPS-029
#[test]
fn undoing_a_move_puts_items_back_but_never_over_a_new_item() {
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("a.txt"), b"a").unwrap();
    fs::write(source.join("b.txt"), b"b").unwrap();
    let items = [source.join("a.txt"), source.join("b.txt")];
    let items: Vec<&Path> = items.iter().map(std::path::PathBuf::as_path).collect();
    let record = undo_record_of(&request(TransferMode::Move, &items, Some(&destination)));
    fs::write(source.join("b.txt"), b"newer b").unwrap();
    let (context, asked) = answering_context(vec![FailureAnswer::Skip], || {});

    let result = block_on(undo(&record, &context, |_| {})).unwrap();

    assert_eq!(record.undo_label(), "Undo Move");
    assert_eq!(result.done, [file_uri(&destination.join("a.txt"))]);
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].name, "b.txt");
    assert_eq!(asked[0].uri, file_uri(&destination.join("b.txt")));
    assert!(asked[0].error.contains("already"), "{}", asked[0].error);
    assert!(!asked[0].more_items, "one item in the way: nothing to do for all");
    assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
    assert_eq!(fs::read(source.join("a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(source.join("b.txt")).unwrap(), b"newer b");
    assert_eq!(fs::read(destination.join("b.txt")).unwrap(), b"b");
}

/// A move answered with Keep both lands under a new name; Undo brings
/// the item back under its old one, and Redo moves it on again under
/// the new one.
#[test]
fn undoing_a_keep_both_move_restores_the_original_name() {
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(source.join("Report.txt"), b"moved").unwrap();
    fs::write(destination.join("Report.txt"), b"already there").unwrap();
    let mut keep_both = request(
        TransferMode::Move,
        &[&source.join("Report.txt")],
        Some(&destination),
    );
    keep_both.policy = ConflictPolicy::KeepBoth;
    let record = undo_record_of(&keep_both);
    let context = OperationContext::default();

    let reversal = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    let restored = fs::read(source.join("Report.txt")).unwrap();
    let left_in_destination: Vec<_> = fs::read_dir(&destination)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let redo = reversal.inverse.expect("the undo can be redone");
    let redone = block_on(undo(&redo, &context, |_| {})).expect("a redo");

    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    assert!(
        reversal.result.skipped.is_empty(),
        "{:?}",
        reversal.result.skipped
    );
    assert_eq!(restored, b"moved");
    assert_eq!(left_in_destination, ["Report.txt"]);
    assert!(redone.errors.is_empty(), "{:?}", redone.errors);
    assert!(!source.join("Report.txt").exists());
    assert_eq!(
        fs::read(destination.join("Report.txt")).unwrap(),
        b"already there"
    );
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 2);
}

#[test]
fn undoing_move_to_trash_restores_the_items_where_they_were() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("Documents");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("report.txt"), b"report").unwrap();

    let record = undo_record_of(&request(TransferMode::Trash, &[&folder.join("report.txt")], None));
    let trashed = !folder.join("report.txt").exists();
    assert_in_recycle_bin(&folder.join("report.txt"), true);
    undo_fully(&record);

    assert!(trashed);
    assert_eq!(record.undo_label(), "Undo Delete");
    assert_eq!(fs::read(folder.join("report.txt")).unwrap(), b"report");
    assert_in_recycle_bin(&folder.join("report.txt"), false);
}

#[test]
fn undoing_move_to_trash_leaves_items_trashed_before_the_operation() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let item = temp.path().join("old.txt");
    fs::write(&item, b"old").unwrap();
    let record = undo_record_of(&request(TransferMode::Trash, &[&item], None));
    let UndoRecord::Trash { original_paths, .. } = record else {
        panic!("Move to Trash is undone from the Recycle Bin: {record:?}");
    };
    let later_operation = UndoRecord::Trash {
        original_paths,
        trashed_since: u64::MAX,
        files: ox_core::transfer::TrashedFiles::default(),
    };

    let result = block_on(undo(&later_operation, &OperationContext::default(), |_| {})).unwrap();

    assert_eq!(result.errors, ["old.txt: It is no longer in the Recycle Bin."]);
    assert!(!item.exists());
    assert_in_recycle_bin(&item, true);
}

/// Undo of a delete, and Redo after an Undo, bring back the very file the
/// operation deleted, not a newer one another program deleted from the same
/// place; once that file is gone from the Recycle Bin, Undo says so and
/// leaves the newer one there, also under the name that became free, and so
/// it does with that file once it was deleted from another folder.
///
/// parity: OPS-029, OPS-041
#[test]
fn undo_brings_back_the_very_file_that_was_deleted() {
    require_private_trash();
    let bin = glib::user_data_dir().join("Trash");
    for redoes in [false, true] {
        for other in ["beside it", "after it is gone", "under its name", "elsewhere"] {
            let temp = tempfile::tempdir().unwrap();
            let name = format!("Which {redoes} {other}.txt");
            let file = temp.path().join(&name);
            let case = &name;
            fs::write(&file, b"deleted here").unwrap();
            let record = if redoes {
                // Undo of a restore, which moves the file to the Trash.
                let restored = vec![file_uri(&file)];
                let restore = UndoRecord::Restore { restored };
                let undone = block_on(reverse(&restore, &OperationContext::default(), |_| {})).unwrap();
                undone.inverse.expect("Redo restores it again")
            } else {
                undo_record_of(&request(TransferMode::Trash, &[&file], None))
            };
            if matches!(&record, UndoRecord::Trash { files, .. } if *files == TrashedFiles::default()) {
                return; // An overlay, as in a container, does not tell files apart.
            }
            let remove = || {
                fs::remove_file(bin.join("files").join(&name)).unwrap();
                fs::remove_file(bin.join("info").join(format!("{name}.trashinfo"))).unwrap();
            };
            if other == "under its name" {
                remove();
            }
            let mut later = file.clone();
            if other == "elsewhere" {
                later = temp.path().join("Elsewhere").join(&name);
                fs::create_dir(later.parent().unwrap()).unwrap();
                fs::rename(bin.join("files").join(&name), &later).unwrap();
                fs::remove_file(bin.join("info").join(format!("{name}.trashinfo"))).unwrap();
            } else {
                fs::write(&later, b"deleted later").unwrap();
            }
            undo_record_of(&request(TransferMode::Trash, &[&later], None));
            if other == "after it is gone" {
                remove();
            }

            let result = block_on(undo(&record, &OperationContext::default(), |_| {})).unwrap();

            let (newer, text) = match other {
                "under its name" => (name.clone(), "deleted later"),
                "elsewhere" => (name.clone(), "deleted here"),
                _ => (format!("Which {redoes} {other}.2.txt"), "deleted later"),
            };
            let left = fs::read_to_string(bin.join("files").join(newer)).unwrap();
            assert_eq!(left, text, "{case}");
            if other == "beside it" {
                assert!(result.errors.is_empty(), "{case}: {:?}", result.errors);
                assert_eq!(fs::read(&file).unwrap(), b"deleted here", "{case}");
            } else {
                let told = format!("{name}: It is no longer in the Recycle Bin.");
                assert_eq!(result.errors, [told], "{case}");
                assert!(!file.exists(), "{case}");
            }
        }
    }
}

#[test]
fn undoing_new_folder_and_duplicate_moves_the_new_items_to_the_trash() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), b"a").unwrap();
    let context = OperationContext::default();
    let created = block_on(create_item(
        &file_uri(temp.path()),
        "New folder",
        ItemKind::Folder,
        &context,
    ))
    .unwrap();
    let duplicated = block_on(duplicate_items(
        &[file_uri(&temp.path().join("a.txt"))],
        &context,
        |_| {},
    ))
    .unwrap();
    let mut journal = UndoJournal::new();
    journal.record(created.undo_record());
    journal.record(duplicated.undo.expect("a duplicate can be undone"));

    let mut labels = Vec::new();
    while let Some(record) = journal.take_last() {
        undo_fully(&record);
        labels.push(record.undo_label());
    }

    assert_eq!(labels, ["Undo Duplicate", "Undo New"]);
    assert!(!temp.path().join("New folder").exists());
    assert!(!temp.path().join("a - Copy.txt").exists());
    assert_eq!(fs::read(temp.path().join("a.txt")).unwrap(), b"a");
    assert_in_recycle_bin(&temp.path().join("a - Copy.txt"), true);
}

#[test]
fn permanent_delete_leaves_nothing_to_undo() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("a.txt"), b"a").unwrap();

    let deletion = request(TransferMode::Delete, &[&temp.path().join("a.txt")], None);
    let outcome = block_on(run_transfer(&deletion, &OperationContext::default(), |_| {})).unwrap();

    assert_eq!(outcome.result.done.len(), 1);
    assert_eq!(outcome.undo, None);
    assert!(outcome.created.is_empty());
}

/// parity: OPS-029, OPS-014
#[test]
fn a_batch_rename_is_undone_and_redone_as_one_step() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["b.txt", "a.jpg"] {
        fs::write(temp.path().join(name), name).unwrap();
    }
    let batch = BatchRename {
        items: ["b.txt", "a.jpg"]
            .map(|name| BatchItem {
                uri: file_uri(&temp.path().join(name)),
                name: name.to_owned(),
                is_dir: false,
            })
            .to_vec(),
        pattern: "Trip #".to_owned(),
        first_number: 1,
    };
    let context = OperationContext::default();

    let outcome = block_on(rename_batch(&batch, &context)).expect("valid names");
    let record = outcome.undo.expect("an undoable batch");
    let reversal = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    let names_after_undo = [
        temp.path().join("b.txt").is_file(),
        temp.path().join("a.jpg").is_file(),
    ];
    let redo = reversal.inverse.expect("the undo can be redone");
    let redone = block_on(undo(&redo, &context, |_| {})).expect("a redo");

    assert_eq!(record.undo_label(), "Undo Rename");
    assert_eq!(names_after_undo, [true, true]);
    assert!(redone.errors.is_empty(), "{:?}", redone.errors);
    assert_eq!(fs::read(temp.path().join("Trip 1.txt")).unwrap(), b"b.txt");
    assert_eq!(fs::read(temp.path().join("Trip 2.jpg")).unwrap(), b"a.jpg");
}

/// parity: OPS-029, OPS-050
#[test]
fn a_numbered_rename_is_undone_and_redone_as_one_step() {
    let temp = tempfile::tempdir().unwrap();
    for name in ["b.txt", "a.jpg"] {
        fs::write(temp.path().join(name), name).unwrap();
    }
    let batch = NumberedRename {
        items: ["b.txt", "a.jpg"]
            .map(|name| BatchItem {
                uri: file_uri(&temp.path().join(name)),
                name: name.to_owned(),
                is_dir: false,
            })
            .to_vec(),
        name: "Trip".to_owned(),
        edited_name: "b.txt".to_owned(),
        edited_is_dir: false,
    };
    let context = OperationContext::default();

    let outcome = block_on(rename_numbered_items(&batch, &context)).expect("a valid name");
    let record = outcome.undo.expect("an undoable rename");
    let reversal = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    let names_after_undo = [
        temp.path().join("b.txt").is_file(),
        temp.path().join("a.jpg").is_file(),
    ];
    let redo = reversal.inverse.expect("the undo can be redone");
    let redone = block_on(undo(&redo, &context, |_| {})).expect("a redo");

    assert_eq!(record.undo_label(), "Undo Rename");
    assert_eq!(names_after_undo, [true, true]);
    assert!(redone.errors.is_empty(), "{:?}", redone.errors);
    assert_eq!(fs::read(temp.path().join("Trip (1).txt")).unwrap(), b"b.txt");
    assert_eq!(fs::read(temp.path().join("Trip (2).jpg")).unwrap(), b"a.jpg");
}

/// parity: OPS-029, DND-019
#[test]
fn undoing_links_moves_only_the_links_to_the_trash() {
    require_private_trash();
    let temp = tempfile::tempdir().unwrap();
    let (items, links) = (temp.path().join("items"), temp.path().join("links"));
    fs::create_dir(&items).unwrap();
    fs::create_dir(&links).unwrap();
    fs::write(items.join("a.txt"), b"a").unwrap();
    let request = LinkRequest {
        uris: vec![file_uri(&items.join("a.txt"))],
        destination_folder: file_uri(&links),
        names: ox_core::ops::ShortcutNames::WholeName,
    };

    let outcome = block_on(create_links(&request, &OperationContext::default())).expect("a local folder");
    let record = outcome.undo.expect("undoable links");
    let made = links.join("a.txt - Shortcut").symlink_metadata().is_ok();
    undo_fully(&record);

    assert_eq!(record.undo_label(), "Undo Link");
    assert!(made, "the link is named as a shortcut");
    assert!(
        links.join("a.txt - Shortcut").symlink_metadata().is_err(),
        "the link is gone"
    );
    assert_eq!(fs::read(items.join("a.txt")).unwrap(), b"a", "its item stays");
}

/// A new file the user has written in since, and the edited copy of a run
/// that also moved items, are asked about before Undo takes them away, as
/// any edited copy is.
///
/// parity: OPS-029
#[test]
fn undo_asks_about_a_new_file_and_a_mixed_runs_copy_that_changed() {
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("Notes.txt");
    fs::write(&notes, b"an hour of work").unwrap();
    let created = UndoRecord::Create {
        uri: file_uri(&notes),
        kind: ItemKind::File,
    };
    let organized = UndoRecord::Replace {
        operation: ox_core::ops::Operation::Move,
        steps: vec![
            UndoRecord::Move { items: Vec::new() },
            UndoRecord::Copy {
                copies: vec![file_uri(&notes)],
            },
        ],
        replaced: Vec::new(),
        replaced_files: ox_core::transfer::TrashedFiles::default(),
        replaced_since: 0,
        overwritten: Vec::new(),
    };
    for record in [created, organized] {
        assert_eq!(
            block_on(changed_copies(&record, 0)),
            [file_uri(&notes)],
            "{record:?}"
        );
    }
}

/// Undo of a copy leaves an item alone that took the place of the one the
/// step put there: a new file of the name, and another folder. Undo of a move
/// leaves the other folder, but takes the new file back to where the old one
/// was, as a program makes it that saves by replacing the file. A file edited
/// in place is always taken back.
///
/// parity: OPS-029, OPS-030
#[test]
fn undo_never_touches_an_item_the_step_did_not_make() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        let put = |name: &str, text: &str| {
            fs::create_dir_all(place(name).parent().unwrap()).unwrap();
            fs::write(place(name), text).unwrap();
        };
        fs::create_dir(place("to")).unwrap();
        for name in ["from/a.txt", "from/b.txt", "from/album/one.jpg"] {
            put(name, "the step's");
        }
        let items = [place("from/a.txt"), place("from/b.txt"), place("from/album")];
        let items: Vec<&Path> = items.iter().map(std::path::PathBuf::as_path).collect();
        let record = undo_record_of(&request(mode, &items, Some(&place("to"))));
        let noted = block_on(StepItems::of(&record));
        let undone = |record: &UndoRecord| {
            let context = noted.guarding(OperationContext::default());
            block_on(undo(record, &context, |_| {})).expect("an undo")
        };

        put("a.new", "somebody's");
        fs::rename(place("a.new"), place("to/a.txt")).unwrap();
        put("to/b.txt", "the step's, edited");
        fs::rename(place("to/album"), place("album, moved")).unwrap();
        put("to/album/two.jpg", "somebody's");
        let result = undone(&record);

        let goes_back = mode == TransferMode::Move;
        let done = if goes_back { 2 } else { 1 };
        assert_eq!(result.done.len(), done, "{mode:?}: {result:?}");
        let left = |name: &str| {
            format!("{name}: Undo left “{name}” in “to”, because it was changed or replaced since.")
        };
        let mut errors = result.errors.clone();
        errors.sort();
        if goes_back {
            assert_eq!(errors, [left("album")]);
        } else {
            assert_eq!(errors, [left("a.txt"), left("album")]);
        }
        let new_file = if goes_back { "from/a.txt" } else { "to/a.txt" };
        assert_eq!(fs::read_to_string(place(new_file)).unwrap(), "somebody's");
        assert_eq!(
            fs::read_to_string(place("to/album/two.jpg")).unwrap(),
            "somebody's"
        );
        assert!(!place("to/b.txt").exists(), "{mode:?}");
    }
}

/// parity: OPS-029, OPS-030
#[test]
fn undo_of_a_rename_does_not_follow_a_link_that_leads_elsewhere_now() {
    let temp = tempfile::tempdir().unwrap();
    let place = |name: &str| temp.path().join(name);
    for release in ["release-1", "release-2"] {
        fs::create_dir(place(release)).unwrap();
        fs::write(place(release).join("new.txt"), release).unwrap();
    }
    fs::rename(place("release-1/new.txt"), place("release-1/old.txt")).unwrap();
    std::os::unix::fs::symlink("release-1", place("current")).unwrap();
    let uri = file_uri(&place("current/old.txt"));
    let renamed = block_on(rename_item(&uri, "new.txt", &OperationContext::default())).expect("renamed");
    let record = renamed.undo_record().expect("undoable");
    let noted = block_on(StepItems::of(&record));

    fs::remove_file(place("current")).unwrap();
    std::os::unix::fs::symlink("release-2", place("current")).unwrap();
    let context = noted.guarding(OperationContext::default());
    let result = block_on(undo(&record, &context, |_| {})).expect("an undo");

    assert!(result.done.is_empty() && result.errors.len() == 1, "{result:?}");
    assert_eq!(
        fs::read_to_string(place("release-2/new.txt")).unwrap(),
        "release-2"
    );
    assert_eq!(
        fs::read_to_string(place("release-1/new.txt")).unwrap(),
        "release-1"
    );
}

/// Undo, Redo and Undo again of a Replace, whose places hold the old and the
/// new file in turn, are never taken for somebody else's change.
///
/// parity: OPS-029, OPS-030
#[test]
fn undo_and_redo_of_a_replace_know_their_own_items() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        for (folder, names) in [
            ("from", ["f.txt", "D/a.txt", "D/S/b.txt"]),
            ("to", ["f.txt", "D/a.txt", "D/x.txt"]),
        ] {
            for name in names {
                let path = place(folder).join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, folder).unwrap();
            }
        }
        let uris = vec![file_uri(&place("from/f.txt")), file_uri(&place("from/D"))];
        let context = OperationContext::default();
        let folder = file_uri(&place("to"));
        let scan = block_on(scan_name_conflicts(mode, &uris, &folder, &context.cancel)).expect("a plan");
        let answers = vec![Resolution::Replace; scan.conflicts.len()];
        let done = block_on(run_resolved_transfer(&scan, &answers, &context, |_| {})).expect("replaced");
        let mut record = done.undo.expect("undoable");

        for there in ["to", "from", "to"] {
            let context = block_on(StepItems::of(&record)).guarding(OperationContext::default());
            let reversal = block_on(reverse(&record, &context, |_| {})).expect("reversed");
            assert!(
                reversal.result.errors.is_empty(),
                "{mode:?}: {:?}",
                reversal.result
            );
            for name in ["to/f.txt", "to/D/a.txt"] {
                assert_eq!(fs::read_to_string(place(name)).unwrap(), there, "{mode:?}");
            }
            record = reversal.inverse.expect("the other way");
        }
    }
}

/// With "ask before" off, whatever file is at the place of a copy goes to the
/// Recycle Bin, but not a folder or a link there, nor what a link above leads
/// to since.
///
/// parity: OPS-029, OPS-030
#[test]
fn undo_without_a_question_takes_only_a_like_item_in_the_same_folder() {
    require_private_trash();
    for case in ["a new file", "a folder", "a link", "another folder above"] {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        fs::create_dir(place("one")).unwrap();
        fs::create_dir(place("two")).unwrap();
        std::os::unix::fs::symlink("one", place("current")).unwrap();
        fs::write(place("plan.txt"), "copied").unwrap();
        let record = undo_record_of(&request(
            TransferMode::Copy,
            &[&place("plan.txt")],
            Some(&place("current")),
        ));
        let noted = block_on(StepItems::of(&record));
        let copy = place("current/plan.txt");
        match case {
            "a new file" => {
                fs::write(place("new"), "saved").unwrap();
                fs::rename(place("new"), &copy).unwrap();
            }
            "a folder" => {
                fs::remove_file(&copy).unwrap();
                fs::create_dir(&copy).unwrap();
            }
            "a link" => {
                fs::remove_file(&copy).unwrap();
                std::os::unix::fs::symlink("../plan.txt", &copy).unwrap();
            }
            _ => {
                fs::write(place("two/plan.txt"), "somebody's").unwrap();
                fs::remove_file(place("current")).unwrap();
                std::os::unix::fs::symlink("two", place("current")).unwrap();
            }
        }

        let context = OperationContext::default();
        noted.take_as_they_are(&context.chosen, &[file_uri(&copy)]);
        let result = block_on(undo(&record, &noted.guarding(context), |_| {})).expect("an undo");

        let goes = case == "a new file";
        assert_eq!(copy.symlink_metadata().is_err(), goes, "{case}: {result:?}");
        assert_eq!(result.errors.is_empty(), goes, "{case}: {result:?}");
    }
}

/// Undo of a rename renames the file back that has the name now, saved by
/// replacing it, but never over another one.
///
/// parity: OPS-029, OPS-031
#[test]
fn undo_of_a_rename_takes_a_file_saved_since() {
    for is_taken in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        fs::write(place("old.txt"), "first").unwrap();
        let uri = file_uri(&place("old.txt"));
        let renamed = block_on(rename_item(&uri, "new.txt", &OperationContext::default())).expect("renamed");
        let record = renamed.undo_record().expect("undoable");
        let noted = block_on(StepItems::of(&record));
        fs::write(place("saving"), "saved since").unwrap();
        fs::rename(place("saving"), place("new.txt")).unwrap();
        if is_taken {
            fs::write(place("old.txt"), "somebody's").unwrap();
        }

        let context = noted.guarding(OperationContext::default());
        let result = block_on(undo(&record, &context, |_| {})).expect("an undo");

        assert_eq!(result.errors.is_empty(), !is_taken, "{result:?}");
        let old = if is_taken { "somebody's" } else { "saved since" };
        assert_eq!(fs::read_to_string(place("old.txt")).unwrap(), old);
        assert_eq!(place("new.txt").exists(), is_taken);
    }
}

/// Color tags as other programs store them.
const TAGS: &str = "user.xdg.tags";

/// The permission bits of the item at `path`.
fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// A private folder is merged into another one and removed. Undo makes it
/// again for its owner alone, with its color tags, each time it does; it used
/// to come back open to everybody, and with it the files in it.
///
/// parity: OPS-029, OPS-027
#[test]
fn undoing_a_merge_makes_a_private_folder_again_as_it_was() {
    let temp = tempfile::tempdir().unwrap();
    let (source, destination) = (temp.path().join("src"), temp.path().join("dst"));
    let private = source.join("Diary");
    fs::create_dir_all(private.join("Letters")).unwrap();
    fs::create_dir_all(destination.join("Diary/Letters")).unwrap();
    fs::write(private.join("Letters/one.txt"), b"one").unwrap();
    fs::write(private.join("two.txt"), b"two").unwrap();
    xattr::set(&private, TAGS, b"Red").expect("a drive that keeps tags");
    fs::set_permissions(private.join("Letters"), fs::Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    let context = OperationContext::default();

    let scan = block_on(scan_name_conflicts(
        TransferMode::Move,
        &[file_uri(&private)],
        &file_uri(&destination),
        &Cancellation::new(),
    ))
    .expect("a plan");
    let outcome = block_on(run_resolved_transfer(&scan, &[], &context, |_| {})).expect("a move");
    assert!(!private.exists(), "merged and removed");
    let mut record = outcome.undo.expect("a move to undo");

    for round in 1..=2 {
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
        assert_eq!(fs::read(private.join("Letters/one.txt")).unwrap(), b"one");
        assert_eq!(mode_of(&private), 0o700, "Undo {round}");
        assert_eq!(mode_of(&private.join("Letters")), 0o750, "Undo {round}");
        assert_eq!(
            xattr::get(&private, TAGS).unwrap().as_deref(),
            Some(&b"Red"[..]),
            "Undo {round}"
        );
        let redo = undone.inverse.expect("a Redo");
        let redone = block_on(reverse(&redo, &context, |_| {})).expect("a redo");
        assert!(!private.exists(), "merged again");
        record = redone.inverse.expect("an Undo of the Redo");
    }
}
