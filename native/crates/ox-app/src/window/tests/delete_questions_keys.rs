// SPDX-License-Identifier: AGPL-3.0-only
//! The keyboard and Delete's question (OPS-015, OPS-016): its keys answer it
//! only while it has the keyboard, never from the folder window behind it,
//! and a Delete key held down asks once. A real pointer clicks the folder
//! window behind the open question.

use std::fs;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::delete_questions::{ask, asking_window};
use super::file_ops_support::{dialog_over, open_dialog, press_shortcut, select_names, wait_for_no_dialog};
use super::right_drag::item_on_screen;
use crate::test_support::harness::{wait_for, wait_until, TestWindow};
use crate::test_support::pointer::{Button, Pointer};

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
