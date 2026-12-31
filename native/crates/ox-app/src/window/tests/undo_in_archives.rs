// SPDX-License-Identifier: AGPL-3.0-only
//! Undo and Redo of changes inside archives in a real window (ARC-030,
//! OPS-029, OPS-031): what was dropped, pasted, renamed, made or cut out is
//! taken back, the only copy of a file never goes without a question, and an
//! archive another program changed is left alone, with a message.

use std::fs;
use std::io::Write;

use gtk::prelude::*;
use ox_core::location::ArchiveLocation;
use ox_core::ops::JournalDirection;

use super::archives::fixture_with_zip;
use super::file_ops_support::{
    dialog_over, is_enabled, name_editor, open_dialog, require_private_trash, select_names,
    wait_for_no_dialog,
};
use super::undo_cancelled::undo_stops_and_says;
use super::zip_menus::{cut_and_go_to, cut_and_go_to_uri, delete_a_note, inside_a_writable_zip, members_of};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::file_drop::DropAction;

/// The labels of Undo and Redo now.
fn labels(test: &TestWindow) -> [String; 2] {
    [JournalDirection::Undo, JournalDirection::Redo].map(|direction| test.window.journal_label(direction))
}

/// What `Bundle.zip` holds at first.
const AT_FIRST: [&str; 3] = ["Docs/", "Docs/a.txt", "readme.txt"];

fn members(fixture: &Fixture) -> Vec<String> {
    members_of(&fixture.path("Bundle.zip"))
}

/// Runs Undo or Redo and waits until `Bundle.zip` holds `expected`.
fn walk(test: &TestWindow, fixture: &Fixture, command: &str, expected: &[&str]) {
    wait_until("the command to be enabled", || is_enabled(test, command));
    test.activate(command, None);
    wait_until("the archive to change", || {
        !test.window.is_writing_files() && members(fixture) == expected
    });
    assert!(dialog_over(test).is_none(), "nothing asked or said");
}

/// Drops `names` of the fixture's folder on `Bundle.zip` in the list.
fn drop_on_the_zip(test: &TestWindow, fixture: &Fixture, names: &[&str]) {
    let before = members(fixture);
    let uris: Vec<String> = names.iter().map(|name| fixture.uri_of(name)).collect();
    assert!(test
        .window
        .drop_files(&uris, Some(test.position_of("Bundle.zip")), DropAction::Copy));
    wait_until("the items in the ZIP", || {
        members(fixture) != before && !test.window.is_writing_files()
    });
}

/// A window on the folder with a `Bundle.zip` that may be changed, and the
/// older step "Undo Delete".
fn beside_a_writable_zip(fixture: &Fixture) -> TestWindow {
    let test = inside_a_writable_zip(fixture);
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || test.names().contains(&"Notes 10.txt".to_owned()));
    delete_a_note(&test);
    test
}

/// A file and a folder dropped on a ZIP in the list go out of it with Undo
/// and in again with Redo; the originals and the older step are left alone.
///
/// parity: ARC-030, OPS-029, OPS-031
#[gtk::test]
fn undo_takes_dropped_items_out_of_a_zip_and_redo_adds_them() {
    require_private_trash();
    let fixture = fixture_with_zip();
    fs::write(fixture.path("Documents/plan.txt"), "plan").expect("a file");
    let test = beside_a_writable_zip(&fixture);
    let with = [
        "Docs/",
        "Docs/a.txt",
        "Documents/",
        "Documents/plan.txt",
        "Notes 2.txt",
        "readme.txt",
    ];

    drop_on_the_zip(&test, &fixture, &["Notes 2.txt", "Documents"]);
    assert_eq!(members(&fixture), with);
    assert_eq!(labels(&test), ["Undo Copy", "Redo"]);
    for _ in 0..2 {
        walk(&test, &fixture, "undo", &AT_FIRST);
        assert_eq!(labels(&test), ["Undo Delete", "Redo Copy"]);
        walk(&test, &fixture, "redo", &with);
        assert_eq!(labels(&test), ["Undo Copy", "Redo"]);
    }
    walk(&test, &fixture, "undo", &AT_FIRST);
    assert!(fixture.path("Notes 2.txt").is_file() && fixture.path("Documents/plan.txt").is_file());
    assert!(!fixture.path("Notes 10.txt").exists(), "the older step waits");
    test.activate("undo", None);
    wait_until("the older step", || fixture.path("Notes 10.txt").is_file());
}

/// A rename and a new folder inside a ZIP are undone and redone, shown in
/// the tab at once; a tab inside a folder Undo takes away leaves it.
///
/// parity: ARC-030, OPS-029, OPS-031
#[gtk::test]
fn undo_takes_back_a_rename_and_a_new_folder_inside_a_zip() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    select_names(&test, &["Docs"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Papers");
    field.emit_activate();
    wait_until("the rename", || test.names() == ["Papers", "readme.txt"]);
    let renamed = ["Papers/", "Papers/a.txt", "readme.txt"];
    test.activate("new-folder", None);
    wait_until("the new folder", || {
        test.names().contains(&"New folder".to_owned())
    });
    let field = name_editor(&test);
    field.set_text("Drafts");
    field.emit_activate();
    wait_until("its name", || test.names().contains(&"Drafts".to_owned()));
    let named = ["Drafts/", "Papers/", "Papers/a.txt", "readme.txt"];
    let unnamed = ["New folder/", "Papers/", "Papers/a.txt", "readme.txt"];

    assert_eq!(labels(&test), ["Undo Rename", "Redo"]);
    walk(&test, &fixture, "undo", &unnamed);
    assert_eq!(labels(&test), ["Undo New", "Redo Rename"]);
    wait_until("the list to follow", || {
        test.names() == ["New folder", "Papers", "readme.txt"]
    });
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.window
        .navigate(&root.member("New folder/").uri())
        .expect("the new folder");
    test.wait_for_listing("the new folder");
    walk(&test, &fixture, "undo", &renamed);
    wait_until("the tab to leave the folder that is gone", || {
        test.window.current_uri() == Some(root.uri()) && test.names() == ["Papers", "readme.txt"]
    });
    walk(&test, &fixture, "undo", &AT_FIRST);
    wait_until("the old name in the list", || {
        test.names() == ["Docs", "readme.txt"]
    });
    assert!(!is_enabled(&test, "undo"));
    walk(&test, &fixture, "redo", &renamed);
    walk(&test, &fixture, "redo", &unnamed);
    walk(&test, &fixture, "redo", &named);
}

/// What was dropped on a ZIP and lost its original is the only copy: Undo
/// asks Delete's question first, whatever the settings say. No keeps it and
/// the step, Yes takes it out, and it cannot be added again.
///
/// parity: ARC-030, OPS-029, OPS-016
#[gtk::test]
fn undo_asks_before_the_only_copy_leaves_a_zip() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = beside_a_writable_zip(&fixture);
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        confirm_delete: Some(false),
        ..ox_core::settings::PreferencesUpdate::default()
    });
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt"]);
    let with = members(&fixture);
    fs::remove_file(fixture.path("Notes 2.txt")).expect("another program deletes it");

    test.activate("undo", None);
    let question = open_dialog(&test);
    assert_eq!(question.title_text(), "Delete File");
    assert_eq!(
        question.message_text(),
        "Are you sure you want to permanently delete this file?"
    );
    assert!(question.texts().iter().any(|text| text == "Notes 2.txt"));
    question.press("No");
    wait_for_no_dialog(&test);
    assert_eq!(members(&fixture), with);
    assert_eq!(labels(&test), ["Undo Copy", "Redo"]);

    test.activate("undo", None);
    open_dialog(&test).press("Yes");
    wait_until("the item to leave", || {
        members(&fixture) == AT_FIRST && !test.window.is_writing_files()
    });
    assert_eq!(labels(&test), ["Undo Delete", "Redo"], "nothing to add again");
}

/// The answer is about the items asked about: one that loses its original
/// while the question is open stays in the ZIP, and the next Undo asks about
/// both.
///
/// parity: ARC-030, OPS-029, OPS-016
#[gtk::test]
fn yes_is_only_for_the_items_the_question_was_about() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = beside_a_writable_zip(&fixture);
    fs::write(fixture.path("Documents/plan.txt"), "plan").expect("a file");
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt", "Documents"]);
    let with = members(&fixture);
    fs::remove_file(fixture.path("Notes 2.txt")).expect("another program deletes it");

    test.activate("undo", None);
    let question = open_dialog(&test);
    assert_eq!(question.title_text(), "Delete File");
    fs::remove_file(fixture.path("Documents/plan.txt")).expect("and then this one");
    question.press("Yes");
    let layer = test.window.dialog_layer();
    wait_until("the message", || layer.shown().is_some());
    let message = layer.shown().expect("the message");
    let texts = crate::test_support::harness::shown_texts(&message);
    let said = "The original files changed meanwhile. Nothing was done. Try again.";
    assert!(texts.iter().any(|(_, text)| text.ends_with(said)), "{texts:?}");
    message.close();
    wait_until("the message to close", || layer.shown().is_none());
    assert_eq!(members(&fixture), with, "both stay");

    test.activate("undo", None);
    let question = open_dialog(&test);
    assert_eq!(question.title_text(), "Delete Multiple Items");
    question.press("No");
    wait_for_no_dialog(&test);
    assert_eq!(members(&fixture), with);
}

/// A ZIP another program changed since is left as it is: Undo says so,
/// names the step before, and only the next Undo takes that one.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn undo_leaves_a_zip_another_program_changed() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = beside_a_writable_zip(&fixture);
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt"]);
    let zip = fixture.path("Bundle.zip");
    let mut file = fs::File::options().append(true).open(&zip).expect("the ZIP");
    file.write_all(b"by another program").expect("changed");
    drop(file);
    let changed = fs::read(&zip).expect("the ZIP");

    test.activate("undo", None);
    let said = open_dialog(&test);
    assert_eq!(said.title_text(), "Undo Copy");
    assert_eq!(
        said.message_text(),
        "“Bundle.zip” was changed or moved in the meantime, so Undo left it as it is. \
         Use Undo again to go on with the step before that: “Undo Delete”."
    );
    said.press("OK");
    wait_for_no_dialog(&test);

    assert_eq!(fs::read(&zip).expect("the ZIP"), changed);
    assert_eq!(labels(&test), ["Undo Delete", "Redo"]);
    assert!(!fixture.path("Notes 10.txt").exists());
}

/// After a move from one ZIP into another, Undo leaves the step before it in
/// the second ZIP alone, and says that the user changed the ZIP since: no
/// other program did.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn undo_blames_no_other_program_for_a_move_between_zips() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = beside_a_writable_zip(&fixture);
    let other = fixture.path("Other.zip");
    fs::copy(fixture.path("Bundle.zip"), &other).expect("another ZIP");
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt"]);
    let folder = ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).member("Docs/");
    let root = ArchiveLocation::root(&fixture.uri_of("Other.zip"));
    test.window.navigate(&root.uri()).expect("the other ZIP");
    wait_until("the other ZIP", || test.names() == ["Docs", "readme.txt"]);
    cut_and_go_to(&test, "readme.txt", &folder);
    test.activate("paste", None);
    wait_until("the item to leave the other ZIP", || {
        !test.window.is_writing_files() && members_of(&other) == ["Docs/", "Docs/a.txt"]
    });
    let held = members(&fixture);
    undo_stops_and_says(
        &test,
        "What you moved out of “Other.zip” is now only in its new place, so Undo leaves it there.",
        Some("Undo Copy"),
    );
    test.activate("undo", None);
    let said = open_dialog(&test);
    assert_eq!(
        said.message_text(),
        "You changed “Bundle.zip” again since then, so Undo left it as it is. \
         Use Undo again to go on with the step before that: “Undo Delete”."
    );
    said.press("OK");
    wait_for_no_dialog(&test);
    assert_eq!(members(&fixture), held);
}

/// A delete inside a ZIP keeps nothing: Undo says why, and the next Undo
/// goes on with the older step inside the same ZIP.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn undo_says_why_a_delete_inside_a_zip_stays_and_goes_on() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || test.names().contains(&"Bundle.zip".to_owned()));
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt"]);
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    test.wait_for_listing("the ZIP");
    select_names(&test, &["readme.txt"]);
    test.activate("trash", None);
    open_dialog(&test).press("Yes");
    wait_until("the item to go", || {
        members(&fixture) == ["Docs/", "Docs/a.txt", "Notes 2.txt"]
    });

    undo_stops_and_says(
        &test,
        "What you deleted from “Bundle.zip” is gone for good, because an archive has no Recycle Bin.",
        Some("Undo Copy"),
    );
    walk(&test, &fixture, "undo", &["Docs/", "Docs/a.txt"]);
}

/// Two windows share one order of steps: the second one's Undo takes back
/// the first one's drop, and both show it.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn another_window_undoes_a_change_inside_a_zip() {
    let fixture = fixture_with_zip();
    let first = inside_a_writable_zip(&fixture);
    first.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || first.names().contains(&"Bundle.zip".to_owned()));
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let second = first.open_beside(&root.uri());
    second.wait_for_listing("the ZIP");
    drop_on_the_zip(&first, &fixture, &["Notes 2.txt"]);
    wait_until("the second window to show it", || {
        second.names().contains(&"Notes 2.txt".to_owned())
    });
    // Another change there, so the steps of both windows are in one row.
    select_names(&second, &["readme.txt"]);
    second.activate("rename", None);
    let field = name_editor(&second);
    field.set_text("read me first");
    field.emit_activate();
    wait_until("the rename", || {
        members(&fixture).contains(&"read me first.txt".to_owned())
    });
    wait_until("the rename to end", || !second.window.is_writing_files());

    let with = ["Docs/", "Docs/a.txt", "Notes 2.txt", "readme.txt"];
    walk(&first, &fixture, "undo", &with);
    walk(&second, &fixture, "undo", &AT_FIRST);
    wait_until("the second window to follow", || {
        second.names() == ["Docs", "readme.txt"]
    });
    walk(&first, &fixture, "redo", &with);
    assert_eq!(labels(&second), ["Undo Copy", "Redo Rename"]);
}

/// While Undo looks at one step inside a ZIP, or asks about it, the step
/// before it waits: a second Undo, here or in another window, does not take
/// it for one of an archive another program changed, and it is not lost.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn a_second_undo_waits_for_the_first_inside_a_zip() {
    let fixture = fixture_with_zip();
    let first = inside_a_writable_zip(&fixture);
    first.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || first.names().contains(&"Bundle.zip".to_owned()));
    let second = first.open_beside(&fixture.uri());
    second.wait_for_listing("the folder");
    drop_on_the_zip(&first, &fixture, &["Notes 10.txt"]);
    let with = members(&fixture);
    drop_on_the_zip(&first, &fixture, &["Notes 2.txt"]);
    let with_both = members(&fixture);

    // Asked about in the first window.
    fs::remove_file(fixture.path("Notes 2.txt")).expect("another program deletes it");
    first.activate("undo", None);
    let question = open_dialog(&first);
    second.activate("undo", None);
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));
    assert!(
        dialog_over(&second).is_none(),
        "nothing is said of the older step"
    );
    question.press("Yes");
    wait_until("the first Undo", || {
        !first.window.is_writing_files() && members(&fixture) == with
    });
    wait_for_no_dialog(&first);
    assert_ne!(with, with_both);

    // Twice at once in one window.
    fs::write(fixture.path("Notes 2.txt"), "again").expect("a file");
    drop_on_the_zip(&first, &fixture, &["Notes 2.txt"]);
    first.activate("undo", None);
    first.activate("undo", None);
    wait_until("one Undo", || {
        !first.window.is_writing_files() && members(&fixture) == with
    });
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));
    assert!(dialog_over(&first).is_none(), "nothing is said");
    walk(&first, &fixture, "undo", &AT_FIRST);
}

/// Cancel while Undo writes a big ZIP leaves it whole, byte for byte, and
/// the step to be taken again.
///
/// parity: ARC-030, OPS-029, OPS-022
#[gtk::test]
fn cancel_of_an_undo_leaves_the_zip_whole() {
    let fixture = fixture_with_zip();
    let big = std::process::Command::new("python3")
        .args([
            "-c",
            "import os, sys; open(sys.argv[1], 'wb').write(os.urandom(96 << 20))",
        ])
        .arg(fixture.path("large.bin"))
        .status()
        .expect("Python 3 writes a big file");
    assert!(big.success());
    let test = inside_a_writable_zip(&fixture);
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || test.names().contains(&"large.bin".to_owned()));
    drop_on_the_zip(&test, &fixture, &["large.bin"]);
    drop_on_the_zip(&test, &fixture, &["Notes 2.txt"]);
    let before = fs::read(fixture.path("Bundle.zip")).expect("the ZIP");

    test.activate("undo", None);
    wait_until("the Undo to run", || test.window.is_writing_files());
    test.window.cancel_operation();
    wait_until("the Undo to stop", || !test.window.is_writing_files());
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(200));

    assert!(dialog_over(&test).is_none(), "nothing is said after Cancel");
    assert!(
        fs::read(fixture.path("Bundle.zip")).expect("the ZIP") == before,
        "the ZIP is as it was"
    );
    let hidden = fs::read_dir(fixture.root()).expect("the folder");
    let hidden = hidden.filter_map(Result::ok).map(|entry| entry.file_name());
    assert!(!hidden
        .into_iter()
        .any(|name| name.to_string_lossy().starts_with(".openxplorer-edit")));
    assert_eq!(labels(&test), ["Undo Copy", "Redo"]);
    walk(
        &test,
        &fixture,
        "undo",
        &["Docs/", "Docs/a.txt", "large.bin", "readme.txt"],
    );
}

/// What was cut out of a ZIP into a folder goes back into it with Undo, and
/// only then to the Recycle Bin; one that was changed since stays where it
/// is, and Undo says why.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn undo_puts_cut_items_back_into_the_zip() {
    require_private_trash();
    for is_changed in [false, true] {
        let fixture = fixture_with_zip();
        let test = beside_a_writable_zip(&fixture);
        let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
        test.window.navigate(&root.uri()).expect("the ZIP");
        wait_until("the ZIP", || test.names() == ["Docs", "readme.txt"]);
        cut_and_go_to_uri(&test, &["Docs", "readme.txt"], &fixture.uri_of("Documents"));
        test.activate("paste", None);
        wait_until("the items to leave the ZIP", || {
            !test.window.is_writing_files() && members(&fixture).is_empty()
        });
        assert_eq!(labels(&test), ["Undo Move", "Redo"]);
        let pasted = fixture.path("Documents/readme.txt");
        if is_changed {
            fs::write(&pasted, "changed since").expect("the pasted file");
            test.activate("undo", None);
            let said = open_dialog(&test);
            assert_eq!(
                said.message_text(),
                "“readme.txt” was changed or moved in the meantime, so Undo can't put it back into the \
                 archive. Use Undo again to go on with the step before that: “Undo Delete”."
            );
            said.press("OK");
            wait_for_no_dialog(&test);
            assert!(members(&fixture).is_empty());
            assert_eq!(fs::read(&pasted).expect("still there"), b"changed since");
        } else {
            walk(&test, &fixture, "undo", &AT_FIRST);
            wait_until("the copies to go", || {
                !pasted.exists() && !fixture.path("Documents/Docs").exists()
            });
            assert_eq!(labels(&test), ["Undo Delete", "Redo"]);
        }
        test.activate("undo", None);
        wait_until("the older step", || fixture.path("Notes 10.txt").is_file());
        assert_eq!(pasted.exists(), is_changed);
    }
}

/// A cut item pasted under a number, as its name was taken, can't go back
/// into the ZIP as it was. It is the only copy: Undo says that it stays, and
/// neither it nor the file whose name it had is touched by the older steps.
///
/// parity: ARC-030, OPS-028, OPS-029
#[gtk::test]
fn undo_never_takes_a_cut_item_it_cannot_put_back() {
    use super::name_conflicts::{button, conflict_window, question_window};

    require_private_trash();
    let fixture = fixture_with_zip();
    fs::write(fixture.path("Documents/readme.txt"), "mine").expect("a file");
    let test = beside_a_writable_zip(&fixture);
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.window.navigate(&root.uri()).expect("the ZIP");
    wait_until("the ZIP", || test.names() == ["Docs", "readme.txt"]);
    cut_and_go_to_uri(&test, &["readme.txt"], &fixture.uri_of("Documents"));
    test.activate("paste", None);
    let question = question_window(&test);
    button(&question, "Compare info for both files").emit_clicked();
    let conflicts = conflict_window(&question);
    let (incoming, existing) = conflicts.row_checks(0);
    incoming.set_active(true);
    existing.set_active(true);
    button(&conflicts, "Continue").emit_clicked();
    wait_until("the item to leave the ZIP", || {
        !test.window.is_writing_files() && members(&fixture) == ["Docs/", "Docs/a.txt"]
    });

    undo_stops_and_says(
        &test,
        "What you moved out of “Bundle.zip” is now only in its new place, so Undo leaves it there.",
        Some("Undo Delete"),
    );
    test.activate("undo", None);
    wait_until("the older step", || {
        fixture.path("Notes 10.txt").is_file() && !test.window.is_writing_files()
    });
    assert!(!is_enabled(&test, "undo"), "nothing else to undo");
    for (name, text) in [("readme (2).txt", "read me"), ("readme.txt", "mine")] {
        let kept = fs::read_to_string(fixture.path(&format!("Documents/{name}")));
        assert_eq!(kept.expect("still there"), text, "{name}");
    }
}
