// SPDX-License-Identifier: AGPL-3.0-only
//! Delete's questions leave the folder window behind them usable, as in
//! Windows 11 (OPS-015, OPS-016, OPS-030, ARC-030), so anything can happen
//! before the answer. Yes is for the items the question named, as they were
//! then: whatever the window shows by now, never a newer file under an old
//! name, and never what a later command chose.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt as _;
use ox_core::location::ArchiveLocation;
use ox_core::ops::{JournalDirection, UndoRecord};

use super::archives::fixture_with_zip;
use super::file_ops_support::{
    ask_before_recycling, dialog_over, failure_question, focused_button, is_enabled, name_editor,
    open_dialog, require_private_trash, select_names, wait_for_no_dialog,
};
use super::zip_menus::inside_a_writable_zip;
use crate::dialog::Dialog;
use crate::test_support::harness::{descendants, wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::held::{hold, waits, ENDING};

/// Delete, set to ask, and Shift+Delete.
pub(super) const COMMANDS: [&str; 2] = ["trash", "delete-permanently"];

/// Turns "Keep every delete question open" off.
pub(super) fn keep_one_question(test: &TestWindow) {
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        keep_delete_questions: Some(false),
        ..ox_core::settings::PreferencesUpdate::default()
    });
}

/// The question `command` asks about `names`.
pub(super) fn ask(test: &TestWindow, command: &str, names: &[&str]) -> Dialog {
    select_names(test, names);
    test.activate(command, None);
    open_dialog(test)
}

/// The question that comes after `earlier`.
pub(super) fn next_question(test: &TestWindow, earlier: &Dialog) -> Dialog {
    let next = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<Dialog>().ok())
            .find(|dialog| {
                let is_here = dialog.transient_for().as_ref() == Some(test.window.upcast_ref());
                dialog.is_visible() && is_here && dialog != earlier
            })
    };
    wait_until("the next question", || next().is_some());
    next().expect("just found")
}

pub(super) fn shows(question: &Dialog, text: &str) -> bool {
    question.texts().iter().any(|shown| shown == text)
}

/// Waits until nothing runs and nothing is listed any more.
pub(super) fn wait_for_the_end(test: &TestWindow) {
    wait_until("the end", || !test.window.is_writing_files());
    wait_for(Duration::from_millis(200));
    wait_until("the list", || !test.window.is_loading());
}

pub(super) fn text(fixture: &Fixture, name: &str) -> Option<String> {
    fs::read_to_string(fixture.path(name)).ok()
}

/// A window that asks before Delete too, on a folder with `names`.
pub(super) fn asking_window(names: &[&str]) -> (Fixture, TestWindow) {
    require_private_trash();
    let fixture = Fixture::empty();
    for name in names {
        fs::write(fixture.path(name), format!("text of {name}")).expect("a file");
    }
    let test = TestWindow::open(&fixture.uri());
    ask_before_recycling(&test);
    test.wait_for_listing("the folder");
    (fixture, test)
}

/// The folder window can select, go elsewhere and close the tab while the
/// question is open. Yes is for the item it named, also when the folder
/// shown by then has one of the same name selected.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn the_answer_is_for_the_items_the_question_named() {
    for command in COMMANDS {
        for meanwhile in ["select", "navigate", "close tab"] {
            let case = format!("{command}, {meanwhile}");
            let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
            fs::create_dir(fixture.path("else")).expect("a folder");
            fs::write(fixture.path("else/a.txt"), "another a").expect("a file");
            wait_until("the new folder", || test.names().len() == 4);
            let question = ask(&test, command, &["a.txt"]);
            assert!(!question.is_modal(), "{case}: the folder window stays usable");
            assert_eq!(
                question.transient_for().as_ref(),
                Some(test.window.upcast_ref()),
                "{case}: the question stays in front of it"
            );
            match meanwhile {
                "select" => select_names(&test, &["b.txt", "c.txt"]),
                "navigate" => {
                    test.window.navigate(&fixture.uri_of("else")).expect("a folder");
                    wait_until("the other folder", || test.names() == ["a.txt"]);
                    select_names(&test, &["a.txt"]);
                }
                _ => {
                    let asked_in = test.window.imp().session.borrow().active_id().expect("a tab");
                    test.window
                        .add_tab(&fixture.uri_of("else"))
                        .expect("a second tab");
                    test.wait_for_listing("the second tab");
                    test.window.close_tab(asked_in);
                }
            }
            assert!(question.is_visible(), "{case}: the question stays");
            question.press("Yes");
            wait_until(&case, || !fixture.path("a.txt").exists());
            wait_for_the_end(&test);
            assert_eq!(
                text(&fixture, "else/a.txt").as_deref(),
                Some("another a"),
                "{case}"
            );
            assert!(
                fixture.path("b.txt").exists() && fixture.path("c.txt").exists(),
                "{case}"
            );
            assert!(dialog_over(&test).is_none(), "{case}");
        }
    }
}

/// What another program does with a file while the question is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Change {
    WrittenInto,
    /// The same size and date, so only that it is another file tells.
    Replaced,
    Renamed,
    Removed,
}

pub(super) fn change(path: &PathBuf, how: Change) {
    match how {
        Change::WrittenInto => fs::write(path, "written while the question was open").expect("written"),
        Change::Replaced => {
            let date = fs::metadata(path)
                .and_then(|file| file.modified())
                .expect("a date");
            let size = fs::metadata(path).expect("the file").len();
            let other = path.with_extension("new");
            fs::write(&other, "n".repeat(usize::try_from(size).expect("small"))).expect("another file");
            fs::File::options()
                .write(true)
                .open(&other)
                .and_then(|file| file.set_modified(date))
                .expect("the same date");
            fs::rename(&other, path).expect("it takes the name");
        }
        Change::Renamed => fs::rename(path, path.with_extension("moved")).expect("renamed"),
        Change::Removed => fs::remove_file(path).expect("removed"),
    }
}

/// A file that was written into, or that another one replaced, is asked
/// about again as it is by then, and Yes to that question deletes it. The
/// question that comes by itself opens on No.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn a_file_that_changed_meanwhile_is_asked_about_again() {
    for command in COMMANDS {
        for how in [Change::WrittenInto, Change::Replaced] {
            for last in ["No", "Yes"] {
                let case = format!("{command}, {how:?}, {last}");
                let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
                let path = fixture.path("a.txt");
                let first = ask(&test, command, &["a.txt"]);
                change(&path, how);
                let newer = fs::read(&path).expect("the newer text");
                first.press("Yes");
                let again = next_question(&test, &first);
                assert_eq!(fs::read(&path).expect("still there"), newer, "{case}");
                assert_eq!(again.title_text(), "Delete File", "{case}");
                if how == Change::WrittenInto {
                    assert!(shows(&again, "Size: 35 bytes"), "{case}: {:?}", again.texts());
                }
                assert_eq!(focused_button(&again).as_deref(), Some("No"), "{case}");
                again.press(last);
                wait_for_no_dialog(&test);
                wait_for_the_end(&test);
                assert_eq!(path.exists(), last == "No", "{case}");
                assert!(fixture.path("b.txt").exists(), "{case}");
            }
        }
    }
}

/// A file that was renamed or removed meanwhile: nothing is deleted, and the
/// app says that it is not there, in Windows' words for that.
///
/// parity: OPS-015, OPS-016, OPS-047
#[gtk::test]
fn a_file_that_is_gone_meanwhile_deletes_nothing() {
    for command in COMMANDS {
        for how in [Change::Renamed, Change::Removed] {
            let case = format!("{command}, {how:?}");
            let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
            let question = ask(&test, command, &["a.txt"]);
            change(&fixture.path("a.txt"), how);
            question.press("Yes");
            let failed = failure_question(&test);
            let texts = failed.failure_texts();
            assert!(
                texts.iter().any(|text| text.contains("ould not find this item")),
                "{case}: {texts:?}"
            );
            failed.press_failure("Skip");
            wait_for_the_end(&test);
            assert_eq!(fixture.path("a.moved").exists(), how == Change::Renamed, "{case}");
            assert!(fixture.path("b.txt").exists(), "{case}");
        }
    }
}

/// A folder is compared with all inside it: a file added or written into deep
/// inside it, and another folder of its name, are asked about.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn a_folder_that_changed_inside_is_asked_about_again() {
    for command in COMMANDS {
        for case in ["added", "written into", "another folder"] {
            let (fixture, test) = asking_window(&["z.txt"]);
            fs::create_dir_all(fixture.path("Work/Drafts")).expect("folders");
            fs::write(fixture.path("Work/Drafts/plan.txt"), "a plan").expect("a file");
            wait_until("the folder", || test.names() == ["Work", "z.txt"]);
            let first = ask(&test, command, &["Work"]);
            assert_eq!(first.title_text(), "Delete Folder");
            match case {
                "added" => fs::write(fixture.path("Work/Drafts/new.txt"), "new").expect("a file"),
                "written into" => {
                    fs::write(fixture.path("Work/Drafts/plan.txt"), "a new plan").expect("text");
                }
                _ => {
                    fs::rename(fixture.path("Work"), fixture.path("z-old")).expect("moved away");
                    fs::create_dir(fixture.path("Work")).expect("another folder");
                }
            }
            first.press("Yes");
            let again = next_question(&test, &first);
            assert!(fixture.path("Work").is_dir(), "{command}, {case}");
            assert!(
                case == "another folder" || fixture.path("Work/Drafts/plan.txt").exists(),
                "{command}, {case}"
            );
            again.press("Yes");
            wait_until("the folder to go", || !fixture.path("Work").exists());
            wait_for_the_end(&test);
            assert_eq!(
                fixture.path("z-old/Drafts/plan.txt").exists(),
                case == "another folder"
            );
        }
    }
}

/// Of several items those that are as they were go, and the one that changed
/// is asked about by its name.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn of_several_items_only_the_changed_one_is_asked_about_again() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        let first = ask(&test, command, &["a.txt", "b.txt", "c.txt"]);
        assert_eq!(first.title_text(), "Delete Multiple Items");
        change(&fixture.path("b.txt"), Change::WrittenInto);
        first.press("Yes");
        let again = next_question(&test, &first);
        assert_eq!(again.title_text(), "Delete File", "{command}");
        assert!(shows(&again, "b.txt"), "{command}: {:?}", again.texts());
        assert!(!fixture.path("a.txt").exists() && !fixture.path("c.txt").exists());
        again.press("No");
        wait_for_the_end(&test);
        assert_eq!(
            text(&fixture, "b.txt").as_deref(),
            Some("written while the question was open"),
            "{command}"
        );
        assert!(fixture.path("d.txt").exists());
    }
}

/// Two names of one file, and a folder chosen with a file inside it, as a
/// search finds them, change each other as they go: that is the app's own
/// doing, and nothing is asked again.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn items_that_change_each_other_as_they_go_are_asked_about_once() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "z.txt"]);
        fs::hard_link(fixture.path("a.txt"), fixture.path("b.txt")).expect("a second name");
        wait_until("the second name", || test.names().len() == 3);
        ask(&test, command, &["a.txt", "b.txt"]).press("Yes");
        wait_until("both names to go", || {
            !fixture.path("a.txt").exists() && !fixture.path("b.txt").exists()
        });
        wait_for_the_end(&test);
        assert!(dialog_over(&test).is_none(), "{command}");
        assert!(fixture.path("z.txt").exists());
    }
}

/// Delete again about the same items brings the question forward; it is not
/// answered by that, and there is only one.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn delete_again_brings_the_same_question_forward() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
        let first = ask(&test, command, &["a.txt"]);
        for _ in 0..3 {
            test.activate(command, None);
        }
        wait_for(Duration::from_millis(400));
        assert!(first.is_visible(), "{command}: the same question");
        let questions = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<Dialog>().ok())
            .filter(WidgetExt::is_visible)
            .count();
        assert_eq!(questions, 1, "{command}");
        assert!(fixture.path("a.txt").exists(), "{command}");
        first.press("No");
        wait_for_no_dialog(&test);
        wait_for_the_end(&test);
        assert!(fixture.path("a.txt").exists(), "{command}");
    }
}

/// With "Keep every delete question open" off, Delete of other items while a
/// question is open takes the first question back, as with No, and the only
/// one open is about what was chosen last.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn delete_of_other_items_takes_the_first_question_back() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        keep_one_question(&test);
        let first = ask(&test, command, &["a.txt", "b.txt"]);
        select_names(&test, &["c.txt", "d.txt"]);
        test.activate(command, None);
        let second = next_question(&test, &first);
        assert!(!first.is_visible(), "{command}");
        second.press("Yes");
        wait_until("the second two to go", || {
            !fixture.path("c.txt").exists() && !fixture.path("d.txt").exists()
        });
        wait_for_the_end(&test);
        assert!(dialog_over(&test).is_none(), "{command}");
        assert!(
            fixture.path("a.txt").exists() && fixture.path("b.txt").exists(),
            "{command}: the first two were never agreed to"
        );
    }
}

/// Shift+Delete while Delete asks about the same item: the question becomes
/// the one about deleting it for good.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn shift_delete_replaces_the_question_about_the_recycle_bin() {
    let (fixture, test) = asking_window(&["a.txt"]);
    let first = ask(&test, "trash", &["a.txt"]);
    assert!(first.message_text().contains("Recycle Bin"));
    test.activate("delete-permanently", None);
    let second = next_question(&test, &first);
    assert!(second.message_text().contains("permanently"));
    assert!(!first.is_visible());
    second.press("No");
    wait_for_the_end(&test);
    assert!(fixture.path("a.txt").exists());
}

/// The same item renamed in the app, or cut and pasted elsewhere, while the
/// question is open: both work, and Yes deletes nothing, also when another
/// file has the old name by then.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn an_item_the_app_renamed_or_moved_meanwhile_stays() {
    for command in COMMANDS {
        for how in ["rename", "move"] {
            let case = format!("{command}, {how}");
            let (fixture, test) = asking_window(&["a.txt"]);
            fs::create_dir(fixture.path("else")).expect("a folder");
            wait_until("the folder", || test.names().len() == 2);
            let question = ask(&test, command, &["a.txt"]);
            select_names(&test, &["a.txt"]);
            let now = if how == "rename" {
                test.activate("rename", None);
                let field = name_editor(&test);
                field.set_text("renamed");
                field.emit_activate();
                "renamed.txt"
            } else {
                test.activate("cut", None);
                wait_until("Paste", || is_enabled(&test, "paste"));
                test.window.navigate(&fixture.uri_of("else")).expect("a folder");
                test.wait_for_listing("the other folder");
                test.activate("paste", None);
                "else/a.txt"
            };
            wait_until(&case, || fixture.path(now).exists());
            wait_for_the_end(&test);
            assert!(question.is_visible(), "{case}: the question stays");
            question.press("Yes");
            failure_question(&test).press_failure("Skip");
            wait_for_the_end(&test);
            assert_eq!(text(&fixture, now).as_deref(), Some("text of a.txt"), "{case}");
        }
    }
}

/// Undo of the copy that made the item, while the question about it is open:
/// Undo takes it away, and Yes finds nothing to delete.
///
/// parity: OPS-016, OPS-029
#[gtk::test]
fn undo_of_the_same_item_meanwhile_leaves_nothing_to_delete() {
    let (fixture, test) = asking_window(&["a.txt"]);
    fs::create_dir(fixture.path("else")).expect("a folder");
    wait_until("the folder", || test.names().len() == 2);
    select_names(&test, &["a.txt"]);
    test.activate("copy", None);
    wait_until("Paste", || is_enabled(&test, "paste"));
    test.window.navigate(&fixture.uri_of("else")).expect("a folder");
    test.wait_for_listing("the other folder");
    test.activate("paste", None);
    wait_until("the copy", || test.names() == ["a.txt"]);
    wait_for_the_end(&test);
    let question = ask(&test, "delete-permanently", &["a.txt"]);
    test.activate("undo", None);
    wait_until("the copy to go", || !fixture.path("else/a.txt").exists());
    wait_for_the_end(&test);
    if question.is_visible() {
        question.press("Yes");
        failure_question(&test).press_failure("Skip");
        wait_for_the_end(&test);
    }
    assert_eq!(text(&fixture, "a.txt").as_deref(), Some("text of a.txt"));
}

/// Yes while another operation runs alone in the window, or uses the item:
/// the question stays and says what it waits for, and the item goes as soon as
/// the other operation ended, with no second Yes. No takes that Yes back.
///
/// parity: OPS-016, OPS-024, OPS-025
#[gtk::test]
fn yes_waits_for_another_operation() {
    for command in COMMANDS {
        for uses_the_item in [false, true] {
            for is_taken_back in [false, true] {
                let case = format!("{command}, {uses_the_item}, {is_taken_back}");
                let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
                let question = ask(&test, command, &["a.txt"]);
                let copying = if uses_the_item {
                    let sources = [fixture.uri_of("a.txt")];
                    test.window
                        .begin_transfer("Copying", &sources, Some("file:///tmp/elsewhere"))
                } else {
                    test.window.begin_operation("Preparing copy…")
                };
                let copying = copying.expect("the other operation starts");
                question.press("Yes");
                let said = if uses_the_item {
                    crate::window::file_ops::IN_USE
                } else {
                    "Wait for the running file operation to finish."
                };
                wait_until(said, || question.error_text().as_deref() == Some(said));
                // A second Yes is none for anything else.
                question.press("Yes");
                wait_for(Duration::from_millis(300));
                assert!(question.is_visible() && fixture.path("a.txt").exists(), "{case}");
                if is_taken_back {
                    question.press("No");
                    wait_for_no_dialog(&test);
                }
                if uses_the_item {
                    test.window.end_transfer(&copying.cancel);
                } else {
                    test.window.end_operation();
                }
                if is_taken_back {
                    wait_for(Duration::from_millis(400));
                } else {
                    wait_until("the file to go", || !fixture.path("a.txt").exists());
                }
                wait_for_the_end(&test);
                assert_eq!(fixture.path("a.txt").exists(), is_taken_back, "{case}");
                assert!(
                    fixture.path("b.txt").exists() && dialog_over(&test).is_none(),
                    "{case}"
                );
            }
        }
    }
}

/// Closing the folder window is No: the question goes with it, and nothing is
/// deleted.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn closing_the_window_answers_no() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
        let beside = test.open_beside(&fixture.uri());
        let question = ask(&test, command, &["a.txt"]);
        test.window.close();
        wait_until("the question to go", || !question.is_visible());
        wait_for(Duration::from_millis(400));
        assert!(fixture.path("a.txt").exists(), "{command}");
        assert!(dialog_over(&beside).is_none(), "{command}");
    }
}

/// The window is closed after Yes, before the question about an item that
/// changed would come again: nothing is asked without the window, and the
/// item stays.
///
/// parity: OPS-016
#[gtk::test]
fn nothing_is_asked_again_once_the_window_is_closed() {
    let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
    let beside = test.open_beside(&fixture.uri());
    let question = ask(&test, "delete-permanently", &["a.txt", "b.txt"]);
    change(&fixture.path("b.txt"), Change::WrittenInto);
    let held = hold(ENDING);
    question.press("Yes");
    wait_until("the first to go", || {
        waits(ENDING) > 0 && !fixture.path("a.txt").exists()
    });
    test.window.close();
    wait_until("the window to close", || !test.window.is_visible());
    drop(held);
    wait_for(Duration::from_millis(600));
    assert!(gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<Dialog>().ok())
        .all(|dialog| !dialog.is_visible()));
    assert!(fixture.path("b.txt").exists());
    drop(beside);
}

/// The drive or share with the item goes away while the question is open:
/// nothing is deleted. Another drive in its place has another file there,
/// which is asked about.
///
/// parity: OPS-016
#[gtk::test]
fn a_drive_that_goes_away_meanwhile_deletes_nothing() {
    for returns in [false, true] {
        require_private_trash();
        let fixture = Fixture::empty();
        fs::create_dir_all(fixture.path("mnt/stick")).expect("the drive");
        fs::write(fixture.path("mnt/stick/a.txt"), "on the first").expect("a file");
        let test = TestWindow::open(&fixture.uri_of("mnt/stick"));
        let question = ask(&test, "delete-permanently", &["a.txt"]);
        fs::rename(fixture.path("mnt/stick"), fixture.path("pulled")).expect("unplugged");
        if returns {
            fs::create_dir(fixture.path("mnt/stick")).expect("another drive");
            fs::write(fixture.path("mnt/stick/a.txt"), "on the other").expect("its file");
        }
        assert!(question.is_visible());
        question.press("Yes");
        if returns {
            next_question(&test, &question).press("No");
        } else {
            failure_question(&test).press_failure("Skip");
        }
        wait_for_the_end(&test);
        assert_eq!(text(&fixture, "pulled/a.txt").as_deref(), Some("on the first"));
        assert_eq!(text(&fixture, "mnt/stick/a.txt").is_some(), returns);
    }
}

/// After Yes the item that followed is selected, as before, but what the user
/// selected while the question was open stays selected.
///
/// parity: SEL-016, SEL-017
#[gtk::test]
fn what_was_selected_meanwhile_stays_selected() {
    for command in COMMANDS {
        for moves_on in [false, true] {
            let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
            let question = ask(&test, command, &["a.txt"]);
            if moves_on {
                select_names(&test, &["c.txt"]);
            }
            question.press("Yes");
            wait_until("the file to go", || !fixture.path("a.txt").exists());
            wait_for_the_end(&test);
            let expected = if moves_on { "c.txt" } else { "b.txt" };
            assert_eq!(test.selected_names(), [expected], "{command}");
        }
    }
}

/// Undo of a move to the Recycle Bin that was agreed to brings the item back.
///
/// parity: OPS-029
#[gtk::test]
fn undo_brings_back_what_went_to_the_recycle_bin() {
    let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
    let question = ask(&test, "trash", &["a.txt"]);
    select_names(&test, &["b.txt"]);
    question.press("Yes");
    wait_until("the file to go", || !fixture.path("a.txt").exists());
    wait_for_the_end(&test);
    test.activate("undo", None);
    wait_until("the file to come back", || fixture.path("a.txt").exists());
    assert_eq!(text(&fixture, "a.txt").as_deref(), Some("text of a.txt"));
}

/// A copy of `Plan.txt` in a folder without a Recycle Bin, which Undo asks
/// to delete for good, after a rename that is the step before it.
pub(super) fn copied_without_recycle_bin() -> (Fixture, TestWindow) {
    let (fixture, test) = asking_window(&["old.txt", "plan.txt"]);
    fs::create_dir(fixture.path("share")).expect("a folder");
    wait_until("the folder", || test.names().len() == 3);
    select_names(&test, &["old.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("new");
    field.emit_activate();
    wait_until("the rename", || fixture.path("new.txt").exists());
    wait_for_the_end(&test);
    select_names(&test, &["plan.txt"]);
    test.activate("copy", None);
    wait_until("Paste", || is_enabled(&test, "paste"));
    test.window.navigate(&fixture.uri_of("share")).expect("a folder");
    test.wait_for_listing("the share");
    test.activate("paste", None);
    wait_until("the copy", || test.names() == ["plan.txt"]);
    wait_for_the_end(&test);
    crate::window::file_ops::report_no_recycle_bin(&fixture.uri_of("share/plan.txt"));
    (fixture, test)
}

pub(super) fn undo_label(test: &TestWindow) -> String {
    test.window.journal_label(JournalDirection::Undo)
}

/// Undo's question leaves the window usable too. Undo again brings it forward
/// and never takes the step before it, in any window; Yes deletes the copy it
/// asked about wherever the window is by then.
///
/// parity: OPS-016, OPS-029
#[gtk::test]
fn undo_again_brings_its_question_forward() {
    let (fixture, test) = copied_without_recycle_bin();
    let beside = test.open_beside(&fixture.uri());
    test.activate("undo", None);
    let question = open_dialog(&test);
    assert!(!question.is_modal());
    for window in [&test, &beside, &test] {
        window.activate("undo", None);
        wait_for(Duration::from_millis(300));
    }
    assert!(question.is_visible());
    assert!(fixture.path("new.txt").exists(), "the rename before it stays");
    test.window.navigate(&fixture.uri()).expect("a folder");
    test.wait_for_listing("the folder");
    question.press("Yes");
    wait_until("the copy to go", || !fixture.path("share/plan.txt").exists());
    wait_for_the_end(&test);
    assert!(fixture.path("plan.txt").exists() && fixture.path("new.txt").exists());
    assert_eq!(undo_label(&test), "Undo Rename");
}

/// A copy written into while Undo asks to delete it is asked about again, as
/// it is by then; No keeps it and the step. What was done meanwhile is undone
/// first.
///
/// parity: OPS-016, OPS-029, OPS-030
#[gtk::test]
fn a_copy_that_changes_while_undo_asks_is_asked_about_again() {
    let (fixture, test) = copied_without_recycle_bin();
    test.activate("undo", None);
    let first = open_dialog(&test);
    test.activate("new-folder", None);
    wait_until("the new folder", || fixture.path("share/New folder").is_dir());
    fs::write(fixture.path("share/plan.txt"), "hours of work").expect("written into");
    wait_for_the_end(&test);
    first.press("Yes");
    let again = next_question(&test, &first);
    assert!(shows(&again, "Size: 13 bytes"), "{:?}", again.texts());
    again.press("No");
    wait_for_no_dialog(&test);
    wait_for_the_end(&test);
    assert_eq!(text(&fixture, "share/plan.txt").as_deref(), Some("hours of work"));
    assert_eq!(undo_label(&test), "Undo New", "the newest step first");
}

/// Undo of two copies asks about the one it deletes for good, then about the
/// other one, which changed. The first one is written into while the second
/// question is open: it is asked about again, as it is by then.
///
/// parity: OPS-016, OPS-030
#[gtk::test]
fn a_copy_agreed_to_first_is_not_deleted_once_it_changed() {
    let (fixture, test) = asking_window(&["z.txt"]);
    for name in ["gone for good.txt", "to the bin.txt"] {
        fs::write(fixture.path(name), "copied").expect("a copy");
    }
    let copies = ["gone for good.txt", "to the bin.txt"].map(|name| fixture.uri_of(name));
    test.context.record_operation(UndoRecord::Copy {
        copies: copies.to_vec(),
    });
    wait_for(Duration::from_millis(300));
    crate::window::file_ops::report_no_recycle_bin(&copies[0]);
    let later = SystemTime::now() + Duration::from_mins(1);
    fs::write(fixture.path("to the bin.txt"), "later work").expect("written into");
    fs::File::options()
        .write(true)
        .open(fixture.path("to the bin.txt"))
        .and_then(|file| file.set_modified(later))
        .expect("a later date");

    test.activate("undo", None);
    let first = open_dialog(&test);
    assert!(shows(&first, "gone for good.txt"), "{:?}", first.texts());
    first.press("Yes");
    let second = next_question(&test, &first);
    assert!(shows(&second, "to the bin.txt"), "{:?}", second.texts());
    assert_eq!(focused_button(&second).as_deref(), Some("No"));
    fs::write(fixture.path("gone for good.txt"), "hours of work").expect("written into");
    second.press("Yes");
    let third = next_question(&test, &second);
    assert!(shows(&third, "Size: 13 bytes"), "{:?}", third.texts());
    third.press("No");
    wait_for_the_end(&test);
    assert_eq!(
        text(&fixture, "gone for good.txt").as_deref(),
        Some("hours of work")
    );
}

/// The window is closed while a running Undo asks about an item that changed:
/// once the user agreed to cancel it, the question goes and the window
/// closes, and the item stays.
///
/// parity: OPS-030, TAB-049
#[gtk::test]
fn closing_the_window_ends_the_question_of_a_running_undo() {
    let (fixture, test) = copied_without_recycle_bin();
    let beside = test.open_beside(&fixture.uri());
    test.activate("undo", None);
    let held = hold(ENDING);
    open_dialog(&test).press("Yes");
    wait_until("the Undo to run", || waits(ENDING) > 0);
    fs::write(fixture.path("share/plan.txt"), "hours of work").expect("written into");
    drop(held);
    let question = open_dialog(&test);
    test.window.close();
    let closing = next_question(&test, &question);
    assert!(closing.is_modal(), "about cancelling the operation");
    closing.press("Yes");
    wait_until("the window to close", || !test.window.is_visible());
    assert!(!question.is_visible());
    assert_eq!(text(&fixture, "share/plan.txt").as_deref(), Some("hours of work"));
    drop(beside);
}

/// Delete while Undo asks, with "Keep every delete question open" off: Undo's
/// question goes, as with No, and its step waits to be undone.
///
/// parity: OPS-016, OPS-029
#[gtk::test]
fn delete_takes_the_question_of_undo_back() {
    let (fixture, test) = copied_without_recycle_bin();
    keep_one_question(&test);
    test.activate("undo", None);
    let first = open_dialog(&test);
    test.window.navigate(&fixture.uri()).expect("a folder");
    wait_until("the folder", || test.names().contains(&"new.txt".to_owned()));
    select_names(&test, &["new.txt"]);
    test.activate("delete-permanently", None);
    let second = next_question(&test, &first);
    assert!(shows(&second, "new.txt"), "{:?}", second.texts());
    assert!(!first.is_visible());
    second.press("No");
    wait_for_the_end(&test);
    assert!(fixture.path("share/plan.txt").exists() && fixture.path("new.txt").exists());
    assert_eq!(undo_label(&test), "Undo Copy");
}

pub(super) fn zip_bytes(fixture: &Fixture) -> Vec<u8> {
    fs::read(fixture.path("Bundle.zip")).expect("the archive")
}

/// Inside an archive: the window can go elsewhere, and Yes deletes the
/// members it named.
///
/// parity: ARC-030
#[gtk::test]
fn yes_deletes_the_members_of_an_archive_it_named() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let question = ask(&test, "delete-permanently", &["readme.txt"]);
    assert!(!question.is_modal());
    test.window
        .navigate(&root.member("Docs/").uri())
        .expect("a folder");
    wait_until("the folder in it", || test.names() == ["a.txt"]);
    select_names(&test, &["a.txt"]);
    question.press("Yes");
    wait_for_the_end(&test);
    test.window.navigate(&root.uri()).expect("the archive");
    wait_until("the member to be gone", || test.names() == ["Docs"]);
    test.window
        .navigate(&root.member("Docs/").uri())
        .expect("a folder");
    wait_until("the other one", || test.names() == ["a.txt"]);
}

/// An archive another program changed, replaced, renamed or removed while the
/// question was open is left as it is, and the app says so.
///
/// parity: ARC-030
#[gtk::test]
fn an_archive_that_changed_meanwhile_is_left_alone() {
    for how in ["replaced", "changed", "renamed", "removed"] {
        let fixture = fixture_with_zip();
        let test = inside_a_writable_zip(&fixture);
        let zip = fixture.path("Bundle.zip");
        let before = zip_bytes(&fixture);
        let question = ask(&test, "trash", &["readme.txt"]);
        wait_for(Duration::from_millis(30));
        match how {
            "replaced" => {
                fs::write(fixture.path("new.zip"), &before).expect("another archive");
                fs::rename(fixture.path("new.zip"), &zip).expect("it takes the name");
            }
            "changed" => fs::write(&zip, [&before[..], b"more"].concat()).expect("changed"),
            "renamed" => fs::rename(&zip, fixture.path("Moved.zip")).expect("renamed"),
            _ => fs::remove_file(&zip).expect("removed"),
        }
        let now = fs::read(&zip).ok();
        question.press("Yes");
        wait_until("the message", || {
            gtk::Window::list_toplevels().iter().any(|window| {
                descendants::<gtk::Label>(window).iter().any(|label| {
                    label.is_mapped() && label.text().contains(crate::window::archive_edit::NOT_CHANGED)
                })
            })
        });
        assert_eq!(fs::read(&zip).ok(), now, "{how}");
        if how == "renamed" {
            assert_eq!(fs::read(fixture.path("Moved.zip")).expect("the archive"), before);
        }
    }
}

/// The app itself changes the archive in no other way while the question is
/// open, and it is free again after No.
///
/// parity: ARC-030, OPS-025
#[gtk::test]
fn the_archive_is_in_use_while_its_question_is_open() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let before = zip_bytes(&fixture);
    let question = ask(&test, "trash", &["readme.txt"]);
    test.activate("new-folder", None);
    wait_until("the refusal", || {
        test.window.shown_message() == crate::window::file_ops::IN_USE
    });
    assert_eq!(zip_bytes(&fixture), before);
    // A question about other members has it in use too.
    select_names(&test, &["Docs"]);
    test.activate("trash", None);
    let second = next_question(&test, &question);
    assert_eq!(second.title_text(), "Delete Folder");
    question.press("No");
    wait_until("the first to close", || !question.is_visible());
    test.window.show_message("");
    test.activate("new-folder", None);
    wait_until("the refusal", || {
        test.window.shown_message() == crate::window::file_ops::IN_USE
    });
    assert_eq!(zip_bytes(&fixture), before);
    second.press("No");
    wait_for_no_dialog(&test);
    test.activate("new-folder", None);
    wait_until("the new folder", || zip_bytes(&fixture) != before);
    wait_for_the_end(&test);
    assert_eq!(test.names().len(), 3);
}
