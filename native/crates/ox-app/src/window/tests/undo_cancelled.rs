// SPDX-License-Identifier: AGPL-3.0-only
//! Undo never goes past what it could not do: Cancel leaves the rest of the
//! step as the next one, an item that is gone is said to be gone and never
//! asked about as a permanent delete, and a change inside an archive stops
//! it, with a message (OPS-029, OPS-031, OPS-016, ARC-030).

use std::fs;
use std::os::unix::fs::PermissionsExt;

use gtk::prelude::*;
use ox_core::ops::JournalDirection;

use super::archives::fixture_with_zip;
use super::file_ops_support::{
    assert_ended_without_a_message, dialog_over, failure_question, is_enabled, is_renaming_in_place,
    name_editor, open_dialog, require_private_trash, select_names, wait_for_no_dialog,
};
use super::name_conflicts::question_window;
use super::zip_folder::{open_bundle, opening_zips_as_folders};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};

/// The labels of Undo and Redo now.
fn labels(test: &TestWindow) -> [String; 2] {
    [JournalDirection::Undo, JournalDirection::Redo].map(|direction| test.window.journal_label(direction))
}

/// Deletes `name` in the folder shown: the older step.
fn delete(test: &TestWindow, name: &str) {
    select_names(test, &[name]);
    test.activate("trash", None);
    wait_until("the item to go", || !test.names().contains(&name.to_owned()));
    assert_ended_without_a_message(test);
}

/// Copies or cuts `name` in the folder shown and pastes it into Documents.
fn paste_into_documents(test: &TestWindow, fixture: &Fixture, action: &str, name: &str) {
    select_names(test, &[name]);
    test.activate(action, None);
    test.activate("go-to", Some(&fixture.uri_of("Documents")));
    test.wait_for_listing("the Documents folder");
    wait_until("Paste to be enabled", || is_enabled(test, "paste"));
    test.activate("paste", None);
    let pasted = fixture.path("Documents").join(name);
    wait_until("the pasted item", || pasted.is_file());
    assert_ended_without_a_message(test);
}

/// Undo of a copy or a move whose folder was renamed meanwhile only says
/// that the item could not be found, and never asks about deleting it
/// permanently. Cancel keeps the step, so the next Undo does it once the
/// folder has its name back, and does not touch the older delete.
///
/// parity: OPS-029, OPS-016
#[gtk::test]
fn cancel_at_an_item_not_found_keeps_the_undo_step() {
    require_private_trash();
    for (action, label) in [("copy", "Undo Copy"), ("cut", "Undo Move")] {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        delete(&test, "Notes 10.txt");
        paste_into_documents(&test, &fixture, action, "Notes 2.txt");
        let aside = fixture.path("Documents aside");
        fs::rename(fixture.path("Documents"), &aside).expect("the folder gets another name");

        test.activate("undo", None);
        let failed = failure_question(&test);
        assert!(
            dialog_over(&test).is_none(),
            "{action}: no question about deleting"
        );
        assert_eq!(failed.caption_shown(), "Item Not Found", "{action}");
        failed.press_failure("Cancel");
        wait_until("the Undo to end", || !test.window.is_writing_files());
        assert_eq!(
            labels(&test),
            [label, "Redo"],
            "{action}: the step is still there"
        );
        assert!(aside.join("Notes 2.txt").is_file(), "{action}");
        assert!(
            !fixture.path("Notes 10.txt").exists(),
            "{action}: the older step waits"
        );

        fs::rename(&aside, fixture.path("Documents")).expect("the folder gets its name back");
        test.activate("undo", None);
        wait_until("the step to be undone", || {
            !fixture.path("Documents/Notes 2.txt").exists() && !test.window.is_writing_files()
        });
        assert!(fixture.path("Notes 2.txt").is_file(), "{action}");
        assert_eq!(labels(&test)[0], "Undo Delete", "{action}");
        assert!(
            !fixture.path("Notes 10.txt").exists(),
            "{action}: the older step waits"
        );
    }
}

/// Undo of a delete, one of whose names is taken: the other comes back, and
/// Cancel at "Replace or Skip Files" keeps the rest to undo, and what came
/// back to redo.
///
/// parity: OPS-029, OPS-031, OPS-041
#[gtk::test]
fn cancel_at_a_taken_name_keeps_the_rest_of_a_delete() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    delete(&test, "Résumé.txt");
    select_names(&test, &["Notes 10.txt", "Notes 2.txt"]);
    test.activate("trash", None);
    wait_until("the items to go", || !fixture.path("Notes 2.txt").exists());
    assert_ended_without_a_message(&test);
    fs::write(fixture.path("Notes 2.txt"), "in the way").expect("another file takes the name");

    test.activate("undo", None);
    question_window(&test).actions()[0].cancel();
    wait_until("the Undo to end", || !test.window.is_writing_files());

    assert!(fixture.path("Notes 10.txt").is_file(), "the free name is back");
    assert_eq!(
        fs::read_to_string(fixture.path("Notes 2.txt")).unwrap(),
        "in the way"
    );
    assert_eq!(labels(&test), ["Undo Delete", "Redo Delete"]);
    fs::remove_file(fixture.path("Notes 2.txt")).unwrap();
    test.activate("undo", None);
    wait_until("the rest to come back", || {
        fixture.path("Notes 2.txt").is_file() && !test.window.is_writing_files()
    });
    assert!(!fixture.path("Résumé.txt").exists(), "the older delete waits");
    // Both parts again.
    for _ in 0..2 {
        wait_until("Redo", || is_enabled(&test, "redo"));
        test.activate("redo", None);
        assert_ended_without_a_message(&test);
    }
    assert!(!fixture.path("Notes 2.txt").exists() && !fixture.path("Notes 10.txt").exists());
}

/// Undo after any change inside a ZIP says that it cannot take it back,
/// names the step before it, and does nothing else; only the next Undo
/// goes on with that one. Undo reads plainly "Undo", and Redo has nothing
/// to do.
///
/// parity: OPS-029, OPS-031, ARC-030
#[gtk::test]
fn undo_stops_at_a_change_inside_a_zip_and_says_so() {
    require_private_trash();
    let fixture = fixture_with_zip();
    fs::set_permissions(fixture.path("Bundle.zip"), fs::Permissions::from_mode(0o644))
        .expect("a ZIP that can be changed");
    let test = opening_zips_as_folders(&fixture);
    delete(&test, "Notes 10.txt");
    delete(&test, "Notes 2.txt");
    test.activate("undo", None);
    wait_until("the second delete undone", || {
        test.names().contains(&"Notes 2.txt".to_owned())
    });
    assert_ended_without_a_message(&test);
    assert_eq!(labels(&test), ["Undo Delete", "Redo Delete"]);
    let root = open_bundle(&test, &fixture);

    // A rename, a new folder, an added file, a deleted one.
    select_names(&test, &["readme.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("read me first");
    field.emit_activate();
    wait_until("the rename", || {
        test.names().contains(&"read me first.txt".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);
    test.activate("new-folder", None);
    wait_until("the new folder", || {
        test.names().contains(&"New folder".to_owned())
    });
    // Its name is being edited; the same name ends that.
    name_editor(&test).emit_activate();
    wait_until("the name to be left as it is", || !is_renaming_in_place(&test));
    said_and_older_step_kept(&test, &fixture);
    let (window, file) = (test.window.clone(), fixture.uri_of("Notes 2.txt"));
    gtk::glib::spawn_future_local(async move { window.add_to_archive(vec![file], &root.uri()).await });
    wait_until("the added file", || {
        test.names().contains(&"Notes 2.txt".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);
    select_names(&test, &["Docs"]);
    test.activate("trash", None);
    open_dialog(&test).press("Yes");
    wait_until("the deleted folder", || {
        !test.names().contains(&"Docs".to_owned())
    });
    said_and_older_step_kept(&test, &fixture);

    test.activate("undo", None);
    wait_until("the older step", || fixture.path("Notes 10.txt").is_file());
}

/// Undo says that the ZIP's changes stay, and touches nothing else.
fn said_and_older_step_kept(test: &TestWindow, fixture: &Fixture) {
    wait_until("the change to end", || !test.window.is_writing_files());
    let zip = fs::read(fixture.path("Bundle.zip")).unwrap();
    assert_eq!(labels(test), ["Undo", "Redo"]);
    assert!(is_enabled(test, "undo") && !is_enabled(test, "redo"));

    test.activate("undo", None);
    let dialog = open_dialog(test);
    assert_eq!(dialog.title_text(), "Undo");
    assert_eq!(
        dialog.message_text(),
        "Undo can't take back the changes inside “Bundle.zip”. \
         Use Undo again to go on with the step before them: “Undo Delete”."
    );
    assert_eq!(dialog.button_labels(), ["OK"]);
    dialog.press("OK");
    wait_for_no_dialog(test);

    assert_eq!(labels(test), ["Undo Delete", "Redo"]);
    assert!(!fixture.path("Notes 10.txt").exists(), "the older delete stays");
    assert_eq!(fs::read(fixture.path("Bundle.zip")).unwrap(), zip);
}
