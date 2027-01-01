// SPDX-License-Identifier: AGPL-3.0-only
//! Undo asks before it takes away a new item or a copy that may have
//! changed. Yes covers what the question showed, also when another program
//! saved by putting a new file in the place of the old one, and nothing else
//! (OPS-029, OPS-030, OPS-016). With the question off, what is there goes to
//! the Recycle Bin at once.

use std::fs;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use ox_core::location::ItemKind;
use ox_core::ops::{JournalDirection, UndoRecord};
use ox_core::settings::PreferencesUpdate;

use super::file_ops_support::{
    dialog_over, failure_question, open_dialog, require_private_trash, wait_for_no_dialog,
};
use crate::dialog::Dialog;
use crate::test_support::harness::{wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::held::{hold, waits, ENDING};

/// How a program saves a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Save {
    /// It writes into the file.
    Into,
    /// It writes a new file and renames it over the old one.
    Over,
}

const SAVES: [Save; 2] = [Save::Into, Save::Over];

/// Saves `text` as `name`, `minutes` from now.
fn save(fixture: &Fixture, name: &str, text: &str, how: Save, minutes: u64) {
    let place = fixture.path(name);
    let written = match how {
        Save::Into => place.clone(),
        Save::Over => fixture.path(".saving.tmp"),
    };
    fs::write(&written, text).expect("the text is written");
    let date = SystemTime::now() + Duration::from_mins(minutes);
    let file = fs::File::options().write(true).open(&written);
    file.and_then(|file| file.set_modified(date))
        .expect("a later date");
    if how == Save::Over {
        fs::rename(&written, &place).expect("the new file takes the name");
    }
}

/// Records `record` as a step just done.
fn record(test: &TestWindow, record: UndoRecord) {
    test.context.record_operation(record);
    // The step's items are noted a moment later.
    wait_for(Duration::from_millis(300));
}

fn new_file(test: &TestWindow, fixture: &Fixture, name: &str) {
    fs::write(fixture.path(name), "").expect("a new file");
    let kind = ItemKind::File;
    let uri = fixture.uri_of(name);
    record(test, UndoRecord::Create { uri, kind });
}

fn copies(test: &TestWindow, fixture: &Fixture, names: &[&str]) {
    for name in names {
        fs::write(fixture.path(name), "copied").expect("a copy");
    }
    let copies = names.iter().map(|name| fixture.uri_of(name)).collect();
    record(test, UndoRecord::Copy { copies });
}

/// The question Undo asks now.
fn undo(test: &TestWindow) -> Dialog {
    test.activate("undo", None);
    open_dialog(test)
}

/// Answers `question` with `answer`.
fn answer(question: &Dialog, answer: &str) {
    question.press(answer);
    wait_until("the question to go", || !question.is_visible());
}

fn shows(question: &Dialog, text: &str) -> bool {
    question.texts().iter().any(|shown| shown == text)
}

/// Waits for the operation to end, and checks that it asked nothing more.
fn ends_quietly(test: &TestWindow, case: &str) {
    super::file_ops_support::assert_ended_without_a_message(test);
    assert!(dialog_over(test).is_none(), "{case}: no more questions");
}

fn text(fixture: &Fixture, name: &str) -> Option<String> {
    fs::read_to_string(fixture.path(name)).ok()
}

/// Yes takes away the file the question showed, however it was saved, and
/// Redo brings back what was in it then.
///
/// parity: OPS-029, OPS-031
#[gtk::test]
fn yes_takes_a_new_file_away_however_it_was_saved() {
    require_private_trash();
    for how in SAVES {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        new_file(&test, &fixture, "Draft.txt");
        save(&fixture, "Draft.txt", "an hour of work", how, 1);

        let question = undo(&test);
        assert!(shows(&question, "Size: 15 bytes"), "{how:?}");
        answer(&question, "Yes");
        wait_until("the file to go", || !fixture.path("Draft.txt").exists());
        ends_quietly(&test, &format!("{how:?}"));

        test.activate("redo", None);
        wait_until("the file to come back", || fixture.path("Draft.txt").exists());
        ends_quietly(&test, &format!("{how:?}"));
        assert_eq!(text(&fixture, "Draft.txt").as_deref(), Some("an hour of work"));
    }
}

/// Another folder with the name of the new one goes too, once it was shown.
///
/// parity: OPS-029
#[gtk::test]
fn yes_takes_another_folder_of_the_name_away() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    fs::create_dir(fixture.path("Garden")).expect("the new folder");
    let (uri, kind) = (fixture.uri_of("Garden"), ItemKind::Folder);
    record(&test, UndoRecord::Create { uri, kind });
    fs::create_dir(fixture.path("Other")).expect("another folder");
    fs::rename(fixture.path("Garden"), fixture.path("Moved")).expect("the new folder goes");
    fs::rename(fixture.path("Other"), fixture.path("Garden")).expect("the other takes its name");
    save(&fixture, "Garden/plan.txt", "roses", Save::Into, 1);

    let question = undo(&test);
    assert_eq!(question.title_text(), "Delete Folder");
    answer(&question, "Yes");
    wait_until("the folder to go", || !fixture.path("Garden").exists());
    ends_quietly(&test, "a folder");
    assert!(fixture.path("Moved").exists(), "the new folder itself stays");
}

/// Yes covers one copy, or all of several, saved either way.
///
/// parity: OPS-030
#[gtk::test]
fn yes_takes_the_changed_copies_away() {
    require_private_trash();
    let names = ["One.txt", "Two.txt", "Three.txt"];
    for count in [1, 3] {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        copies(&test, &fixture, &names[..count]);
        for (name, how) in names[..count].iter().zip([Save::Over, Save::Into, Save::Over]) {
            save(&fixture, name, "later work", how, 1);
        }

        answer(&undo(&test), "Yes");
        wait_until("the copies to go", || {
            names.iter().all(|name| !fixture.path(name).exists())
        });
        ends_quietly(&test, &format!("{count} copies"));
    }
}

/// An item the question did not name stays, when it is not the one the step
/// made: Yes covers only the counted ones.
///
/// parity: OPS-030
#[gtk::test]
fn yes_does_not_cover_an_item_that_was_not_named() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    copies(&test, &fixture, &["Named.txt", "Other.txt"]);
    save(&fixture, "Named.txt", "later work", Save::Over, 1);
    // An older file, which nothing tells from an unchanged copy.
    fs::write(fixture.path("old.tmp"), "somebody's").expect("an older file");
    let old = SystemTime::now() - Duration::from_hours(1);
    fs::File::options()
        .write(true)
        .open(fixture.path("old.tmp"))
        .and_then(|file| file.set_modified(old))
        .expect("an older date");
    fs::rename(fixture.path("old.tmp"), fixture.path("Other.txt")).expect("it takes the name");

    let question = undo(&test);
    assert_eq!(question.title_text(), "Delete File", "only one is named");
    answer(&question, "Yes");
    failure_question(&test).press_failure("Skip");
    wait_until("the end", || !test.window.is_writing_files());

    assert!(!fixture.path("Named.txt").exists());
    assert_eq!(text(&fixture, "Other.txt").as_deref(), Some("somebody's"));
}

/// Where there is no Recycle Bin, Yes to both questions deletes the file
/// that was shown.
///
/// parity: OPS-016, OPS-030
#[gtk::test]
fn yes_deletes_a_saved_file_where_there_is_no_recycle_bin() {
    require_private_trash();
    for how in SAVES {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        new_file(&test, &fixture, "Draft.txt");
        crate::window::file_ops::report_no_recycle_bin(&fixture.uri_of("Draft.txt"));
        save(&fixture, "Draft.txt", "an hour of work", how, 1);

        answer(&undo(&test), "Yes");
        // Replaced while the second question is open: asked again.
        let question = open_dialog(&test);
        assert!(question.message_text().contains("may have changed"));
        save(&fixture, "Draft.txt", "two hours of work", how, 2);
        answer(&question, "Yes");
        let again = open_dialog(&test);
        assert!(shows(&again, "Size: 17 bytes"), "{how:?}: {:?}", again.texts());
        assert!(again.message_text().contains("permanently deletes"));
        assert!(fixture.path("Draft.txt").exists(), "{how:?}");
        answer(&again, "Yes");
        wait_until("the file to go", || !fixture.path("Draft.txt").exists());
        ends_quietly(&test, &format!("{how:?}"));
    }
}

/// A copy the first question deleted for good is asked about again when it
/// changed while the second question, about another copy, was open.
///
/// parity: OPS-016, OPS-030
#[gtk::test]
fn a_copy_agreed_to_first_stays_once_it_changed() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let names = ["gone for good.txt", "to the bin.txt"];
    copies(&test, &fixture, &names);
    crate::window::file_ops::report_no_recycle_bin(&fixture.uri_of(names[0]));
    save(&fixture, names[1], "later work", Save::Into, 1);

    let first = undo(&test);
    assert!(shows(&first, names[0]), "{:?}", first.texts());
    answer(&first, "Yes");
    let second = open_dialog(&test);
    assert!(shows(&second, names[1]), "{:?}", second.texts());
    save(&fixture, names[0], "hours of work", Save::Into, 1);
    answer(&second, "Yes");
    let third = open_dialog(&test);
    assert!(shows(&third, "Size: 13 bytes"), "{:?}", third.texts());
    answer(&third, "No");
    wait_for_no_dialog(&test);
    assert_eq!(text(&fixture, names[0]).as_deref(), Some("hours of work"));
}

/// A file that changes while the question about it is open is left alone and
/// asked about again, as it is by then; No keeps it and the step.
///
/// parity: OPS-029, OPS-030
#[gtk::test]
fn a_file_that_changes_while_undo_asks_is_asked_about_again() {
    require_private_trash();
    for how in SAVES {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        new_file(&test, &fixture, "Draft.txt");
        save(&fixture, "Draft.txt", "an hour of work", how, 1);

        let question = undo(&test);
        // As old as before: only the text tells.
        save(&fixture, "Draft.txt", "two hours of work", how, 1);
        answer(&question, "Yes");
        let again = open_dialog(&test);
        assert_eq!(again.title_text(), "Delete File");
        assert!(shows(&again, "Size: 17 bytes"), "{how:?}: {:?}", again.texts());
        answer(&again, "No");
        wait_for_no_dialog(&test);
        assert_eq!(text(&fixture, "Draft.txt").as_deref(), Some("two hours of work"));
        assert_eq!(
            test.window.journal_label(JournalDirection::Undo),
            "Undo New",
            "{how:?}"
        );

        answer(&undo(&test), "Yes");
        wait_until("the file to go", || !fixture.path("Draft.txt").exists());
        ends_quietly(&test, &format!("{how:?}"));
    }
}

/// The same between Yes and the moment the file would go.
///
/// parity: OPS-029, OPS-030
#[gtk::test]
fn a_file_that_changes_after_yes_is_asked_about_again() {
    require_private_trash();
    for how in SAVES {
        for last in ["No", "Yes"] {
            let case = format!("{how:?}, {last}");
            let fixture = Fixture::standard();
            let test = TestWindow::open(&fixture.uri());
            new_file(&test, &fixture, "Draft.txt");
            save(&fixture, "Draft.txt", "an hour of work", how, 1);

            let held = hold(ENDING);
            answer(&undo(&test), "Yes");
            wait_until("the Undo to run", || waits(ENDING) > 0);
            save(&fixture, "Draft.txt", "two hours of work", how, 1);
            drop(held);
            let again = open_dialog(&test);
            assert_eq!(again.title_text(), "Delete File", "{case}");
            assert!(shows(&again, "Size: 17 bytes"), "{case}: {:?}", again.texts());
            answer(&again, last);
            wait_until("the end", || !test.window.is_writing_files());
            ends_quietly(&test, &case);

            let keeps = last == "No";
            assert_eq!(fixture.path("Draft.txt").exists(), keeps, "{case}");
            let is_next = test.window.journal_label(JournalDirection::Undo) == "Undo New";
            assert_eq!(is_next, keeps, "{case}: the step");
        }
    }
}

/// Turns "Undoing a new or copied item that has changed" off.
fn stop_asking(test: &TestWindow) {
    let off = PreferencesUpdate {
        confirm_undo_changed: Some(false),
        ..PreferencesUpdate::default()
    };
    test.context
        .update_preferences(off, |result| result.expect("saved"));
    wait_until("the preference", || {
        !test.context.settings_data().preferences.confirm_undo_changed
    });
}

/// Takes the next step in `direction`, which asks nothing, until `is_done`.
fn walk_quietly(test: &TestWindow, action: &str, case: &str, is_done: impl Fn() -> bool) {
    test.activate(action, None);
    wait_until("the step", || {
        assert!(dialog_over(test).is_none(), "{case}: {action} asks nothing");
        is_done()
    });
    ends_quietly(test, case);
    // The items of the step are noted a moment later.
    wait_for(Duration::from_millis(300));
}

/// With the question off, a changed new file goes at once, and Redo brings it
/// back with the text, also when it is saved once more after that.
///
/// parity: OPS-029, OPS-030, OPS-031, SET-010
#[gtk::test]
fn without_the_question_a_changed_file_goes_at_once_and_comes_back_whole() {
    require_private_trash();
    for how in SAVES {
        let case = format!("{how:?}");
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        stop_asking(&test);
        new_file(&test, &fixture, "Draft.txt");
        let path = fixture.path("Draft.txt");
        for saved in ["an hour of work", "two hours of work"] {
            save(&fixture, "Draft.txt", saved, how, 1);
            walk_quietly(&test, "undo", &case, || !path.exists());
            walk_quietly(&test, "redo", &case, || path.exists());
            assert_eq!(text(&fixture, "Draft.txt").as_deref(), Some(saved), "{case}");
        }
    }
}

/// So do changed copies, and another folder with the name of the new one. A
/// folder in the place of a file stays, and Undo says so.
///
/// parity: OPS-029, OPS-030
#[gtk::test]
fn without_the_question_only_an_item_of_the_same_kind_goes() {
    require_private_trash();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    stop_asking(&test);
    let names = ["One.txt", "Two.txt", "Three.txt"];
    copies(&test, &fixture, &names);
    for (name, how) in names.iter().zip([Save::Over, Save::Into, Save::Over]) {
        save(&fixture, name, "later work", how, 1);
    }
    walk_quietly(&test, "undo", "copies", || {
        names.iter().all(|name| !fixture.path(name).exists())
    });
    walk_quietly(&test, "redo", "copies", || {
        names.iter().all(|name| fixture.path(name).exists())
    });
    for name in names {
        assert_eq!(text(&fixture, name).as_deref(), Some("later work"));
    }

    fs::create_dir(fixture.path("Garden")).expect("the new folder");
    let (uri, kind) = (fixture.uri_of("Garden"), ItemKind::Folder);
    record(&test, UndoRecord::Create { uri, kind });
    fs::create_dir(fixture.path("Other")).expect("another folder");
    fs::rename(fixture.path("Garden"), fixture.path("Moved")).expect("the new folder goes");
    fs::rename(fixture.path("Other"), fixture.path("Garden")).expect("the other takes its name");
    walk_quietly(&test, "undo", "a folder", || !fixture.path("Garden").exists());

    new_file(&test, &fixture, "Draft.txt");
    fs::remove_file(fixture.path("Draft.txt")).expect("the file goes");
    fs::create_dir(fixture.path("Draft.txt")).expect("a folder takes its name");
    test.activate("undo", None);
    failure_question(&test).press_failure("Cancel");
    wait_until("the end", || !test.window.is_writing_files());
    assert!(fixture.path("Draft.txt").is_dir());
}

/// A file that would be gone for good is asked about whatever the setting
/// says.
///
/// parity: OPS-016, OPS-030
#[gtk::test]
fn without_the_question_undo_still_asks_where_there_is_no_recycle_bin() {
    require_private_trash();
    for how in SAVES {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        stop_asking(&test);
        new_file(&test, &fixture, "Draft.txt");
        crate::window::file_ops::report_no_recycle_bin(&fixture.uri_of("Draft.txt"));
        save(&fixture, "Draft.txt", "an hour of work", how, 1);

        answer(&undo(&test), "Yes");
        let question = open_dialog(&test);
        assert!(question.message_text().contains("permanently deletes"));
        answer(&question, "No");
        wait_for_no_dialog(&test);
        assert!(fixture.path("Draft.txt").exists(), "{how:?}: No keeps it");

        answer(&undo(&test), "Yes");
        answer(&open_dialog(&test), "Yes");
        wait_until("the file to go", || !fixture.path("Draft.txt").exists());
        ends_quietly(&test, &format!("{how:?}"));
    }
}

/// Undo after a Redo is the first Undo again: it asks about a file that
/// changed since it was made, and about nothing else.
///
/// parity: OPS-030, OPS-031
#[gtk::test]
fn undo_after_a_redo_asks_as_the_first_undo_did() {
    require_private_trash();
    for how in SAVES {
        let case = format!("{how:?}");
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        fs::create_dir(fixture.path("Album")).expect("a copied folder");
        copies(&test, &fixture, &["Album/One.txt", "Two.txt"]);
        let there = || fixture.path("Two.txt").exists() && fixture.path("Album/One.txt").exists();
        for _ in 0..2 {
            walk_quietly(&test, "undo", &case, || !fixture.path("Two.txt").exists());
            walk_quietly(&test, "redo", &case, there);
        }

        save(&fixture, "Two.txt", "an hour of work", how, 1);
        let question = undo(&test);
        assert_eq!(question.title_text(), "Delete File", "{case}: only one changed");
        assert!(shows(&question, "Size: 15 bytes"), "{case}");
        answer(&question, "Yes");
        wait_until("the copies to go", || !fixture.path("Two.txt").exists());
        ends_quietly(&test, &case);
        test.activate("redo", None);
        wait_until("the copies to come back", there);
        ends_quietly(&test, &case);
        // Its work is as old as before, and still the user's.
        answer(&undo(&test), "No");
        wait_for_no_dialog(&test);
        assert_eq!(text(&fixture, "Two.txt").as_deref(), Some("an hour of work"));
    }
}
