// SPDX-License-Identifier: AGPL-3.0-only
//! Several of Delete's questions open at once (OPS-015, OPS-016, OPS-030,
//! ARC-030): each has its own items, looks at them itself and has its own
//! answer. Yes in one deletes nothing another one names, and what one answer
//! took away is simply gone for the others.

use std::fs;
use std::time::Duration;

use gtk::prelude::*;
use ox_core::location::ArchiveLocation;

use super::archives::fixture_with_zip;
use super::delete_questions::{
    ask, asking_window, change, copied_without_recycle_bin, keep_one_question, next_question, shows, text,
    undo_label, wait_for_the_end, zip_bytes, Change, COMMANDS,
};
use super::file_ops_support::{
    dialog_over, focused_button, open_dialog, require_private_trash, select_names, wait_for_no_dialog,
};
use super::zip_menus::inside_a_writable_zip;
use crate::dialog::Dialog;
use crate::test_support::harness::{wait_for, wait_until, Fixture, TestWindow};

/// The question about `names` that `command` opens beside `earlier`, which
/// all stay open.
fn ask_beside(test: &TestWindow, command: &str, names: &[&str], earlier: &[&Dialog]) -> Dialog {
    select_names(test, names);
    test.activate(command, None);
    let find = || {
        questions().into_iter().find(|dialog| {
            dialog.transient_for().as_ref() == Some(test.window.upcast_ref()) && !earlier.contains(&dialog)
        })
    };
    wait_until("another question", || find().is_some());
    for question in earlier {
        assert!(question.is_visible(), "{command} {names:?}: the others stay open");
    }
    find().expect("just found")
}

/// Every question and message shown, over any window.
fn questions() -> Vec<Dialog> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<Dialog>().ok())
        .filter(WidgetExt::is_visible)
        .collect()
}

/// Delete of other items opens a second question and leaves the first one.
/// Whichever is answered first, each Yes deletes what its own question named,
/// and No keeps that.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn each_question_deletes_its_own_items_only() {
    for command in COMMANDS {
        for answers_the_first_first in [true, false] {
            for other_answer in ["Yes", "No"] {
                let case = format!("{command}, {answers_the_first_first}, {other_answer}");
                let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);
                let first = ask(&test, command, &["a.txt", "b.txt"]);
                let second = ask_beside(&test, command, &["c.txt"], &[&first]);
                assert!(shows(&second, "c.txt"), "{case}: {:?}", second.texts());
                let (now, later) = if answers_the_first_first {
                    (&first, &second)
                } else {
                    (&second, &first)
                };
                let is_there = |name: &str| fixture.path(name).exists();
                let first_two = || is_there("a.txt") || is_there("b.txt");
                now.press("Yes");
                wait_until(&case, || {
                    !(if answers_the_first_first {
                        first_two()
                    } else {
                        is_there("c.txt")
                    })
                });
                wait_for_the_end(&test);
                assert!(later.is_visible(), "{case}: the other question stays");
                if answers_the_first_first {
                    assert!(is_there("c.txt"), "{case}");
                } else {
                    assert!(is_there("a.txt") && is_there("b.txt"), "{case}");
                }
                later.press(other_answer);
                wait_for_no_dialog(&test);
                wait_for(Duration::from_millis(200));
                wait_for_the_end(&test);
                let left = if answers_the_first_first {
                    is_there("c.txt")
                } else {
                    is_there("a.txt") && is_there("b.txt")
                };
                assert_eq!(left, other_answer == "No", "{case}");
                assert!(is_there("d.txt") && is_there("e.txt"), "{case}");
                assert!(questions().is_empty(), "{case}");
            }
        }
    }
}

/// Delete again on the items of one of several questions brings that one
/// forward, whichever order they were selected in, and opens none.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn delete_again_opens_no_question_twice() {
    for command in COMMANDS {
        let (_fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        let first = ask(&test, command, &["a.txt", "b.txt"]);
        let second = ask_beside(&test, command, &["c.txt"], &[&first]);
        let third = ask_beside(&test, command, &["b.txt", "c.txt"], &[&first, &second]);
        for names in [&["b.txt", "a.txt"][..], &["c.txt"], &["c.txt", "b.txt"]] {
            select_names(&test, names);
            for _ in 0..3 {
                test.activate(command, None);
            }
            wait_for(Duration::from_millis(500));
            assert_eq!(questions().len(), 3, "{command}, {names:?}");
        }
        for question in [&first, &second, &third] {
            question.press("No");
        }
        wait_for_no_dialog(&test);
    }
}

/// Two questions that share an item: what the first answer deleted is gone
/// for the second, which deletes the rest without a word about it. Another
/// file that has the name by then was never agreed to, and is asked about.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn an_item_of_two_questions_goes_once() {
    for command in COMMANDS {
        for is_named_again in [false, true] {
            let case = format!("{command}, {is_named_again}");
            let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
            let first = ask(&test, command, &["a.txt", "b.txt"]);
            let second = ask_beside(&test, command, &["b.txt", "c.txt"], &[&first]);
            first.press("Yes");
            wait_until("the first two to go", || {
                !fixture.path("a.txt").exists() && !fixture.path("b.txt").exists()
            });
            wait_for_the_end(&test);
            if is_named_again {
                fs::write(fixture.path("b.txt"), "a new file").expect("a file");
            }
            second.press("Yes");
            wait_until("the third to go", || !fixture.path("c.txt").exists());
            if is_named_again {
                let again = next_question(&test, &second);
                assert!(shows(&again, "b.txt"), "{case}: {:?}", again.texts());
                assert_eq!(focused_button(&again).as_deref(), Some("No"), "{case}");
                again.press("No");
                wait_for_no_dialog(&test);
            }
            wait_for_the_end(&test);
            assert!(questions().is_empty(), "{case}");
            let expected = is_named_again.then_some("a new file");
            assert_eq!(text(&fixture, "b.txt").as_deref(), expected, "{case}");
            assert!(fixture.path("d.txt").exists(), "{case}");
        }
    }
}

/// A question whose items all went with another answer, also inside a folder
/// that went: Yes does nothing and says nothing.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn yes_about_items_that_went_already_does_nothing() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
        fs::create_dir(fixture.path("Work")).expect("a folder");
        fs::write(fixture.path("Work/plan.txt"), "a plan").expect("a file");
        wait_until("the folder", || test.names().len() == 3);
        let whole = ask(&test, command, &["Work", "a.txt"]);
        let one = ask_beside(&test, command, &["a.txt"], &[&whole]);
        test.window.navigate(&fixture.uri_of("Work")).expect("a folder");
        wait_until("the folder", || test.names() == ["plan.txt"]);
        let inside = ask_beside(&test, command, &["plan.txt"], &[&whole, &one]);
        whole.press("Yes");
        wait_until("both to go", || {
            !fixture.path("a.txt").exists() && !fixture.path("Work").exists()
        });
        wait_for_the_end(&test);
        one.press("Yes");
        inside.press("Yes");
        wait_until("both to close", || !one.is_visible() && !inside.is_visible());
        wait_for(Duration::from_millis(400));
        wait_for_the_end(&test);
        assert!(questions().is_empty(), "{command}");
        assert!(fixture.path("b.txt").exists(), "{command}");
    }
}

/// Each question looks at its own items: one that changed is asked about
/// again by the question that named it, and the other one does not care.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn each_question_looks_at_its_own_items() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
        let first = ask(&test, command, &["a.txt"]);
        let second = ask_beside(&test, command, &["b.txt"], &[&first]);
        change(&fixture.path("a.txt"), Change::WrittenInto);
        second.press("Yes");
        wait_until("the second to go", || !fixture.path("b.txt").exists());
        wait_for_the_end(&test);
        assert_eq!(questions(), std::slice::from_ref(&first), "{command}");
        first.press("Yes");
        let again = next_question(&test, &first);
        assert!(shows(&again, "Size: 35 bytes"), "{command}: {:?}", again.texts());
        assert!(fixture.path("a.txt").exists(), "{command}");
        again.press("Yes");
        wait_until("the first to go", || !fixture.path("a.txt").exists());
        wait_for_the_end(&test);
        assert!(fixture.path("c.txt").exists(), "{command}");
    }
}

/// Yes in two questions while another operation runs: both wait, and each
/// item goes once it ended, an item of both only once.
///
/// parity: OPS-016, OPS-024, OPS-025
#[gtk::test]
fn two_answers_wait_for_another_operation() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt", "d.txt"]);
        let first = ask(&test, command, &["a.txt", "b.txt"]);
        let second = ask_beside(&test, command, &["b.txt", "c.txt"], &[&first]);
        test.window
            .begin_operation("Preparing copy…")
            .expect("another operation");
        first.press("Yes");
        second.press("Yes");
        wait_for(Duration::from_millis(400));
        assert!(first.is_visible() && second.is_visible(), "{command}");
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert!(fixture.path(name).exists(), "{command}, {name}");
        }
        test.window.end_operation();
        wait_until("all three to go", || {
            ["a.txt", "b.txt", "c.txt"]
                .iter()
                .all(|name| !fixture.path(name).exists())
        });
        wait_for(Duration::from_millis(400));
        wait_for_the_end(&test);
        assert!(questions().is_empty(), "{command}");
        assert!(fixture.path("d.txt").exists(), "{command}");
    }
}

/// Closing the tab keeps the questions; closing the folder window is No to
/// every one of them, also to one whose Yes still waits, and to none of
/// another window.
///
/// parity: OPS-015, OPS-016, TAB-049
#[gtk::test]
fn closing_the_window_answers_no_to_all() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
        let beside = test.open_beside(&fixture.uri());
        beside.wait_for_listing("the other window");
        let elsewhere = ask(&beside, command, &["c.txt"]);
        let first = ask(&test, command, &["a.txt"]);
        let second = ask_beside(&test, command, &["b.txt"], &[&first]);
        let busy = [fixture.uri_of("b.txt")];
        let copying = beside
            .window
            .begin_transfer("Copying", &busy, Some("file:///tmp/elsewhere"))
            .expect("a copy in the other window");
        second.press("Yes");
        wait_until("the Yes to wait", || second.error_text().is_some());
        test.window.close();
        wait_until("both to go", || !first.is_visible() && !second.is_visible());
        beside.window.end_transfer(&copying.cancel);
        wait_for(Duration::from_millis(500));
        for name in ["a.txt", "b.txt", "c.txt"] {
            assert!(fixture.path(name).exists(), "{command}, {name}");
        }
        assert!(elsewhere.is_visible(), "{command}: the other window's stays");
        elsewhere.press("Yes");
        wait_until("its own to go", || !fixture.path("c.txt").exists());
        wait_for_the_end(&beside);
    }
}

/// Two folder windows ask about the same file: the first Yes deletes it, and
/// the second finds it gone.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn two_windows_ask_about_the_same_item() {
    for command in COMMANDS {
        let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
        let beside = test.open_beside(&fixture.uri());
        beside.wait_for_listing("the other window");
        let first = ask(&test, command, &["a.txt"]);
        let second = ask(&beside, command, &["a.txt"]);
        assert!(first.is_visible(), "{command}");
        second.press("Yes");
        wait_until("the file to go", || !fixture.path("a.txt").exists());
        wait_for_the_end(&beside);
        assert!(first.is_visible(), "{command}");
        first.press("Yes");
        wait_for(Duration::from_millis(500));
        wait_for_the_end(&test);
        assert!(questions().is_empty(), "{command}");
        assert!(fixture.path("b.txt").exists(), "{command}");
    }
}

/// Delete while Undo asks leaves Undo's question open, and Undo again brings
/// Undo's forward, not Delete's. Each answer is its own.
///
/// parity: OPS-016, OPS-029
#[gtk::test]
fn undo_and_delete_ask_beside_each_other() {
    let (fixture, test) = copied_without_recycle_bin();
    test.activate("undo", None);
    let undo = open_dialog(&test);
    test.window.navigate(&fixture.uri()).expect("a folder");
    wait_until("the folder", || test.names().contains(&"new.txt".to_owned()));
    let delete = ask_beside(&test, "delete-permanently", &["new.txt"], &[&undo]);
    test.activate("undo", None);
    wait_for(Duration::from_millis(300));
    assert_eq!(questions().len(), 2);
    assert_eq!(
        test.window.undo_question_in_front().as_ref(),
        Some(&undo),
        "Undo's own question"
    );
    delete.press("Yes");
    wait_until("the file to go", || !fixture.path("new.txt").exists());
    wait_for_the_end(&test);
    assert!(undo.is_visible() && fixture.path("share/plan.txt").exists());
    undo.press("Yes");
    wait_until("the copy to go", || !fixture.path("share/plan.txt").exists());
    wait_for_the_end(&test);
    assert!(fixture.path("plan.txt").exists());
    assert!(questions().is_empty());
}

/// No to Undo's question beside Delete's keeps its step.
///
/// parity: OPS-016, OPS-029
#[gtk::test]
fn no_to_undo_beside_delete_keeps_its_step() {
    let (fixture, test) = copied_without_recycle_bin();
    test.activate("undo", None);
    let undo = open_dialog(&test);
    test.window.navigate(&fixture.uri()).expect("a folder");
    wait_until("the folder", || test.names().contains(&"new.txt".to_owned()));
    let delete = ask_beside(&test, "delete-permanently", &["new.txt"], &[&undo]);
    undo.press("No");
    delete.press("No");
    wait_for_no_dialog(&test);
    wait_for_the_end(&test);
    assert!(fixture.path("share/plan.txt").exists() && fixture.path("new.txt").exists());
    assert_eq!(undo_label(&test), "Undo Copy");
}

/// Two questions inside one archive: each Yes deletes its own members, also
/// after the other one changed the archive, and a member that went with its
/// folder is simply gone.
///
/// parity: ARC-030
#[gtk::test]
fn two_questions_inside_an_archive() {
    for waits in [false, true] {
        let fixture = fixture_with_zip();
        let test = inside_a_writable_zip(&fixture);
        let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
        let readme = ask(&test, "delete-permanently", &["readme.txt"]);
        let docs = ask_beside(&test, "delete-permanently", &["Docs"], &[&readme]);
        test.window
            .navigate(&root.member("Docs/").uri())
            .expect("a folder");
        wait_until("the folder in it", || test.names() == ["a.txt"]);
        let inside = ask_beside(&test, "trash", &["a.txt"], &[&readme, &docs]);
        for (question, name) in [(&readme, "readme.txt"), (&docs, "Docs"), (&inside, "a.txt")] {
            assert!(shows(question, name), "{name}: {:?}", question.texts());
        }
        docs.press("Yes");
        if waits {
            // The others are answered while the archive is written.
            inside.press("Yes");
            readme.press("Yes");
        } else {
            wait_until("the folder's question to close", || !docs.is_visible());
            wait_for_the_end(&test);
            assert!(readme.is_visible() && inside.is_visible());
            test.window.navigate(&root.uri()).expect("the archive");
            wait_until("the folder to be gone", || test.names() == ["readme.txt"]);
            inside.press("Yes");
            wait_until("that question to close", || !inside.is_visible());
            readme.press("Yes");
        }
        wait_until("every question to close", || questions().is_empty());
        wait_for_the_end(&test);
        test.window.navigate(&root.uri()).expect("the archive");
        wait_until("the archive to be empty", || test.names().is_empty());
        assert!(questions().is_empty(), "nothing is said of what went already");
    }
}

/// Another program changes the archive while two questions are open: neither
/// Yes touches it.
///
/// parity: ARC-030
#[gtk::test]
fn two_questions_leave_a_changed_archive_alone() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let first = ask(&test, "delete-permanently", &["readme.txt"]);
    let second = ask_beside(&test, "delete-permanently", &["Docs"], &[&first]);
    wait_for(Duration::from_millis(30));
    let other = [&zip_bytes(&fixture)[..], b"more"].concat();
    fs::write(fixture.path("Bundle.zip"), &other).expect("changed");
    for question in [&first, &second] {
        question.press("Yes");
        wait_until("the question to close", || !question.is_visible());
        wait_for(Duration::from_millis(300));
        assert_eq!(zip_bytes(&fixture), other);
    }
}

/// With the setting off a new question closes every open one, also those
/// opened before it was turned off.
///
/// parity: OPS-016, SET-010
#[gtk::test]
fn the_setting_keeps_one_question() {
    let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
    let first = ask(&test, "trash", &["a.txt"]);
    let second = ask_beside(&test, "delete-permanently", &["b.txt"], &[&first]);
    keep_one_question(&test);
    select_names(&test, &["c.txt"]);
    test.activate("trash", None);
    wait_until("the others to go", || {
        !first.is_visible() && !second.is_visible() && dialog_over(&test).is_some()
    });
    let third = open_dialog(&test);
    assert!(shows(&third, "c.txt"), "{:?}", third.texts());
    third.press("Yes");
    wait_until("the third to go", || !fixture.path("c.txt").exists());
    wait_for_the_end(&test);
    assert!(fixture.path("a.txt").exists() && fixture.path("b.txt").exists());
}

/// In the Recycle Bin too: a second question about some of the same items,
/// answered after or while the first one's delete runs, deletes the rest of
/// its own and nothing else.
///
/// parity: OPS-043
#[gtk::test]
fn two_questions_in_the_recycle_bin() {
    for waits in [false, true] {
        require_private_trash();
        let fixture = Fixture::empty();
        let names = ["bin a.txt", "bin b.txt", "bin c.txt", "bin d.txt"];
        for name in names {
            fixture.write(name);
            gtk::gio::File::for_path(fixture.path(name))
                .trash(None::<&gtk::gio::Cancellable>)
                .expect("the private Trash takes the file");
        }
        let test = TestWindow::open(ox_core::location::TRASH_URI);
        let is_listed = |name: &str| test.names().iter().any(|listed| listed == name);
        wait_until("the trashed files", || names.iter().all(|name| is_listed(name)));
        let first = ask(&test, "trash", &["bin a.txt", "bin b.txt"]);
        let second = ask_beside(&test, "trash", &["bin b.txt", "bin c.txt"], &[&first]);
        first.press("Yes");
        if !waits {
            wait_until("the first two to go", || {
                !is_listed("bin a.txt") && !is_listed("bin b.txt")
            });
            wait_for_the_end(&test);
            assert!(is_listed("bin c.txt") && second.is_visible());
        }
        second.press("Yes");
        wait_until("all three to go", || {
            !names[..3].iter().any(|name| is_listed(name))
        });
        wait_for(Duration::from_millis(300));
        wait_for_the_end(&test);
        assert!(questions().is_empty(), "waits: {waits}");
        assert!(is_listed("bin d.txt"), "waits: {waits}");
        select_names(&test, &["bin d.txt"]);
        test.activate("trash", None);
        open_dialog(&test).press("Yes");
        wait_until("the last to go", || !is_listed("bin d.txt"));
    }
}
