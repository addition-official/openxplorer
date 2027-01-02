// SPDX-License-Identifier: AGPL-3.0-only
//! The keyboard and Delete's question (OPS-015, OPS-016): its keys answer it
//! only while it has the keyboard, never from the folder window behind it,
//! and a Delete key held down asks once. A real pointer clicks the folder
//! window behind the open question.

use std::fs;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::delete_questions::{ask, asking_window, change, next_question, wait_for_the_end, Change};
use super::file_ops_support::{
    dialog_over, focused_button, open_dialog, press_shortcut, select_names, wait_for_no_dialog,
};
use super::right_drag::item_on_screen;
use crate::dialog::Dialog;
use crate::test_support::harness::{descendants, wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};

/// A click into the folder window behind the question selects there, and
/// what is typed there, Enter, Space, Y, N and Delete, never answers the
/// question.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn keys_in_the_folder_window_never_answer_the_question() {
    for command in ["trash", "delete-permanently"] {
        let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
        test.context.record_launches();
        // Enough rows that one is below the question, which opens over the
        // middle of the window.
        for row in 1..=15 {
            fs::write(fixture.path(&format!("row {row:02}.txt")), "").expect("a file");
        }
        wait_until("the items", || test.names().len() == 17);
        let mut pointer = Pointer::connect();
        let place = item_on_screen(&mut pointer, &test, "row 14.txt");
        let question = ask(&test, command, &["a.txt"]);
        let stays = |after: &str| {
            wait_for(Duration::from_millis(150));
            assert!(question.is_visible(), "{command}: {after}");
            assert!(fixture.path("a.txt").exists() && fixture.path("b.txt").exists());
        };
        pointer.move_to(place.0, place.1);
        pointer.focus_window_under_pointer();
        wait_until("the folder window to have the keyboard", || {
            test.window.is_active() && !question.is_active()
        });
        pointer.tap(Button::Primary);
        wait_until("the click to select", || test.selected_names() == ["row 14.txt"]);
        stays("a click in the folder window");
        pointer.tap_key(gdk::Key::Return);
        wait_until("Enter to open the file", || {
            !test.context.recorded_launches().is_empty()
        });
        stays("Enter in the folder window");
        for key in [gdk::Key::space, gdk::Key::y, gdk::Key::n] {
            pointer.tap_key(key);
            stays("a key in the folder window");
        }
        // The same item again: its question comes forward, and is not
        // answered by that.
        select_names(&test, &["a.txt"]);
        let delete = if command == "trash" {
            gdk::ModifierType::empty()
        } else {
            gdk::ModifierType::SHIFT_MASK
        };
        press_shortcut(&test, gdk::Key::Delete, delete);
        wait_for(Duration::from_millis(300));
        stays("Delete in the folder window");
        question.press("No");
        wait_for_no_dialog(&test);
    }
}

/// Delete as the keyboard sends it: pressed, and sent again while held.
/// Returns whether the window let it through to its shortcut.
fn press_delete(test: &TestWindow) -> bool {
    let controllers = test.window.observe_controllers();
    let is_stopped = controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .any(|keys| {
            let key = gdk::Key::Delete.to_value().get::<u32>().unwrap_or(0xffff);
            keys.emit_by_name::<bool>("key-pressed", &[&key, &0_u32, &gdk::ModifierType::empty()])
        });
    if !is_stopped {
        press_shortcut(test, gdk::Key::Delete, gdk::ModifierType::empty());
    }
    !is_stopped
}

/// Lets go of Delete in the folder window.
fn release_delete(test: &TestWindow) {
    let controllers = test.window.observe_controllers();
    for keys in controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
    {
        keys.emit_by_name::<()>(
            "key-released",
            &[&0xffff_u32, &0_u32, &gdk::ModifierType::empty()],
        );
    }
}

/// Delete held down asks once: once that question was answered, the next item
/// is asked about only after the key was let go and pressed again.
///
/// parity: OPS-015
#[gtk::test]
fn a_held_delete_key_does_not_run_through_questions() {
    let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
    select_names(&test, &["a.txt"]);
    assert!(press_delete(&test));
    let question = open_dialog(&test);
    press_delete(&test);
    question.press("Yes");
    wait_until("the first to go", || !fixture.path("a.txt").exists());
    wait_until("the next to be selected", || test.selected_names() == ["b.txt"]);
    for _ in 0..5 {
        press_delete(&test);
        wait_for(Duration::from_millis(40));
    }
    wait_for(Duration::from_millis(300));
    assert!(dialog_over(&test).is_none(), "the key was never let go");
    release_delete(&test);
    assert!(press_delete(&test));
    open_dialog(&test).press("No");
    wait_for_no_dialog(&test);
    assert!(fixture.path("b.txt").exists());
}

/// Longer than a question ignores keys and clicks that were on their way as
/// it came up.
const A_MOMENT: Duration = Duration::from_millis(900);

/// Puts the pointer on `question`'s button `label`.
fn point_at(pointer: &mut Pointer, question: &Dialog, label: &str) {
    wait_until("the question to be drawn", || question.is_mapped());
    let button = descendants::<gtk::Button>(question)
        .into_iter()
        .find(|button| button.label().as_deref() == Some(label))
        .expect("the button");
    let middle = (f64::from(button.width()) / 2.0, f64::from(button.height()) / 2.0);
    let place = screen_point(pointer, &button, middle, (20, 20));
    pointer.move_to(place.0, place.1);
}

/// Gives `question` the keyboard, as the window manager does.
fn give_keyboard(pointer: &mut Pointer, question: &Dialog) {
    point_at(pointer, question, "No");
    pointer.focus_window_under_pointer();
    wait_until("the question to have the keyboard", || question.is_active());
}

/// A question that came by itself, as its file changed after the first one
/// opened.
fn asked_again(command: &str) -> (Fixture, TestWindow, Dialog) {
    let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
    let first = ask(&test, command, &["a.txt"]);
    change(&fixture.path("a.txt"), Change::WrittenInto);
    first.press("Yes");
    let again = next_question(&test, &first);
    assert_eq!(focused_button(&again).as_deref(), Some("No"));
    (fixture, test, again)
}

/// Y and N alone answer the question that is asked again, once it has the
/// keyboard. A key on its way as it came up answers nothing, neither does one
/// held down since then, nor what the user goes on typing.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn y_and_n_answer_a_question_that_came_by_itself() {
    for command in ["trash", "delete-permanently"] {
        for answer in [gdk::Key::y, gdk::Key::n] {
            let mut pointer = Pointer::connect();
            let (fixture, test, again) = asked_again(command);
            give_keyboard(&mut pointer, &again);
            let stays = |after: &str| {
                assert!(again.is_visible(), "{command}: {after}");
                assert!(fixture.path("a.txt").exists(), "{command}: {after}");
            };
            for key in [answer, gdk::Key::Return, gdk::Key::space, answer, answer, answer] {
                pointer.tap_key(key);
                wait_for(Duration::from_millis(120));
                stays("a key right as it came up");
            }
            pointer.hold_key(answer);
            wait_for(Duration::from_millis(1500));
            stays("a key held since it came up");
            pointer.let_go_key(answer);
            wait_for(A_MOMENT);
            pointer.tap_key(answer);
            wait_until("the answer", || !again.is_visible());
            wait_for(Duration::from_millis(200));
            wait_for_the_end(&test);
            let is_kept = answer == gdk::Key::n;
            assert_eq!(fixture.path("a.txt").exists(), is_kept, "{command}");
            assert!(fixture.path("b.txt").exists(), "{command}");
        }
    }
}

/// The second click of a double-click on Yes is none for the question that is
/// asked again in the same place.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn a_double_click_on_yes_answers_one_question() {
    let mut pointer = Pointer::connect();
    let (fixture, test) = asking_window(&["a.txt", "b.txt"]);
    let first = ask(&test, "delete-permanently", &["a.txt"]);
    change(&fixture.path("a.txt"), Change::WrittenInto);
    point_at(&mut pointer, &first, "Yes");
    pointer.tap(Button::Primary);
    let again = next_question(&test, &first);
    point_at(&mut pointer, &again, "Yes");
    pointer.tap(Button::Primary);
    wait_for(Duration::from_millis(200));
    assert!(again.is_visible() && fixture.path("a.txt").exists());
    wait_for(A_MOMENT);
    point_at(&mut pointer, &again, "Yes");
    pointer.tap(Button::Primary);
    wait_until("the file to go", || !fixture.path("a.txt").exists());
    wait_for_the_end(&test);
}

/// Once one of two questions is answered, the other one has the keyboard: the
/// same key pressed twice, or held, answers only the first.
///
/// parity: OPS-015, OPS-016
#[gtk::test]
fn one_key_answers_one_of_two_questions() {
    for key in [gdk::Key::y, gdk::Key::Return] {
        for is_held in [false, true] {
            let mut pointer = Pointer::connect();
            let (fixture, test) = asking_window(&["a.txt", "b.txt", "c.txt"]);
            let first = ask(&test, "delete-permanently", &["a.txt"]);
            select_names(&test, &["b.txt"]);
            test.activate("delete-permanently", None);
            let second = next_question(&test, &first);
            give_keyboard(&mut pointer, &second);
            wait_for(A_MOMENT);
            if is_held {
                pointer.hold_key(key);
            } else {
                pointer.tap_key(key);
            }
            wait_until("the second to close", || !second.is_visible());
            give_keyboard(&mut pointer, &first);
            if is_held {
                wait_for(Duration::from_millis(1500));
                pointer.let_go_key(key);
            } else {
                pointer.tap_key(key);
                wait_for(Duration::from_millis(200));
            }
            assert!(first.is_visible(), "{key:?}, held: {is_held}");
            assert!(fixture.path("a.txt").exists());
            wait_for(A_MOMENT);
            pointer.tap_key(key);
            wait_until("the first to go", || !fixture.path("a.txt").exists());
            wait_for_the_end(&test);
            assert!(!fixture.path("b.txt").exists() && fixture.path("c.txt").exists());
        }
    }
}
