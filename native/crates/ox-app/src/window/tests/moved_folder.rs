// SPDX-License-Identifier: AGPL-3.0-only
//! A tab open inside a folder that is renamed, moved or deleted further up
//! (NAV-039): it goes along with what the app itself moves, and notices
//! what another program does.

use std::fs;

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::file_ops_support::{is_enabled, open_dialog, select_names, text_field, wait_for_no_dialog};
use crate::test_support::harness::{wait_for, wait_until, Fixture, TestWindow};
use crate::window::session::TabId;

/// `P/Q` with two files, open in a tab, and the tab once it watches it.
fn open_in_subfolder() -> (Fixture, TestWindow) {
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("P/Q")).expect("fixture folders");
    fixture.write("P/Q/one.txt");
    fixture.write("P/Q/two.txt");
    let test = TestWindow::open(&fixture.uri_of("P/Q"));
    wait_for_watch(&test);
    (fixture, test)
}

/// Waits until every tab's folder is watched, which starts on a thread of
/// its own.
fn wait_for_watch(test: &TestWindow) {
    wait_until("the folder to be watched", || {
        let session = test.window.imp().session.borrow();
        let is_watching = crate::folder_view::watch::Watch::is_watching;
        let all = session
            .panes()
            .all(|tab| tab.watch.as_ref().is_some_and(is_watching));
        all
    });
}

/// The location of tab `id`, in front or not.
fn location_of(test: &TestWindow, id: TabId) -> String {
    let session = test.window.imp().session.borrow();
    session.tab(id).expect("the tab is open").uri().to_owned()
}

/// The names tab `id` lists.
fn names_in(test: &TestWindow, id: TabId) -> Vec<String> {
    let session = test.window.imp().session.borrow();
    let tab = session.tab(id).expect("the tab is open");
    let items = tab.store.iter::<crate::folder_view::item::FileItem>();
    let mut names: Vec<String> = items
        .map(|item| item.expect("an item").entry().name.clone())
        .collect();
    names.sort();
    names
}

fn active_tab(test: &TestWindow) -> TabId {
    test.window.imp().session.borrow().active_id().expect("a tab")
}

/// Renames the item at `uri` to `name` in the Rename dialog.
fn rename(test: &TestWindow, uri: &str, name: &str) {
    test.activate("rename-folder", Some(uri));
    let dialog = open_dialog(test);
    text_field(&dialog).set_text(name);
    dialog.press("Save");
    wait_for_no_dialog(test);
}

/// A folder further up renamed in the app takes the tab along: a tab
/// behind another and one in front, with its selection, its history and no
/// warning; so do Undo and Redo, and what happens there is noticed.
///
/// parity: NAV-039
#[gtk::test]
fn a_tab_follows_a_folder_further_up_that_the_app_renames() {
    let (fixture, test) = open_in_subfolder();
    let inside = active_tab(&test);
    test.window
        .navigate(&fixture.uri_of("P"))
        .expect("the folder above");
    test.wait_for_listing("the folder above");
    test.activate("back", None);
    test.wait_for_listing("the subfolder again");
    select_names(&test, &["two.txt"]);
    test.activate("open-tab", Some(&fixture.uri()));
    test.wait_for_listing("the other tab");

    rename(&test, &fixture.uri_of("P"), "PP");
    wait_until("the tab behind to follow", || {
        location_of(&test, inside) == fixture.uri_of("PP/Q")
            && names_in(&test, inside) == ["one.txt", "two.txt"]
    });

    test.activate("previous-tab", None);
    test.wait_for_listing("the followed folder");
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("PP/Q")));
    assert_eq!(test.selected_names(), ["two.txt"]);
    assert_eq!(test.window.shown_message().as_str(), "", "no warning");
    wait_until("Undo", || is_enabled(&test, "undo"));
    test.activate("undo", None);
    wait_until("the tab in front to follow Undo", || {
        test.window.current_uri() == Some(fixture.uri_of("P/Q")) && !test.window.is_loading()
    });
    wait_until("Redo", || is_enabled(&test, "redo"));
    test.activate("redo", None);
    wait_until("the tab in front to follow Redo", || {
        test.window.current_uri() == Some(fixture.uri_of("PP/Q")) && !test.window.is_loading()
    });
    assert_eq!(test.names(), ["one.txt", "two.txt"]);
    assert_eq!(test.window.shown_message().as_str(), "", "no warning");
    wait_for_watch(&test);
    fixture.write("PP/Q/three.txt");
    wait_until("a new file at the new place", || {
        test.names() == ["one.txt", "three.txt", "two.txt"]
    });
    test.activate("forward", None);
    test.wait_for_listing("Forward");
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("PP")));
}

/// The same for a move, here seen from another window.
///
/// parity: NAV-039
#[gtk::test]
fn a_tab_in_another_window_follows_a_folder_the_app_moves() {
    let (fixture, test) = open_in_subfolder();
    let other = test.open_beside(&fixture.uri());
    select_names(&other, &["P"]);
    other.activate("cut", None);
    other
        .window
        .navigate(&fixture.uri_of("Documents"))
        .expect("the destination");
    other.wait_for_listing("the destination");
    wait_until("Paste", || is_enabled(&other, "paste"));
    other.activate("paste", None);
    wait_until("the first window's tab to follow", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents/P/Q")) && !test.window.is_loading()
    });
    assert_eq!(test.names(), ["one.txt", "two.txt"]);
}

/// Renamed by another program, a folder further up is missed at its old
/// address: the tab leaves for the nearest folder that exists and says so,
/// as when the open folder itself disappears.
///
/// parity: NAV-039
#[gtk::test]
fn a_tab_leaves_when_another_program_renames_a_folder_further_up() {
    let (fixture, test) = open_in_subfolder();
    fs::rename(fixture.path("P"), fixture.path("PP")).expect("renamed");
    wait_until("the nearest existing folder", || {
        test.window.current_uri() == Some(fixture.uri()) && !test.window.is_loading()
    });
    let left = fixture.path("P/Q").display().to_string();
    let warning = format!("Current location changed, {left} is no longer accessible.");
    assert_eq!(test.window.shown_message().as_str(), warning);
    assert_eq!(test.window.load_error(), None);
}

/// Another folder that took the old address is what the tab shows, and
/// goes on watching.
///
/// parity: NAV-039
#[gtk::test]
fn a_tab_shows_the_folder_that_took_the_old_address() {
    let (fixture, test) = open_in_subfolder();
    fs::create_dir_all(fixture.path("New/Q")).expect("another folder");
    fixture.write("New/Q/other.txt");
    fs::rename(fixture.path("P"), fixture.path("PP")).expect("renamed");
    fs::rename(fixture.path("New"), fixture.path("P")).expect("in its place");
    wait_until("the files that are really there", || {
        test.names() == ["other.txt"]
    });
    assert_eq!(test.window.current_uri(), Some(fixture.uri_of("P/Q")));
    wait_for_watch(&test);
    fixture.write("P/Q/later.txt");
    wait_until("a file made there later", || {
        test.names() == ["later.txt", "other.txt"]
    });
    fixture.write("PP/Q/elsewhere.txt");
    wait_for(std::time::Duration::from_millis(600));
    assert_eq!(test.names(), ["later.txt", "other.txt"]);
}

/// Two tabs at the old address both change over to the new folder: the
/// watch one still has of the folder that left does not hold back the
/// other's.
///
/// parity: NAV-039
#[gtk::test]
fn every_tab_at_the_old_address_watches_the_new_folder() {
    let (fixture, test) = open_in_subfolder();
    let first = active_tab(&test);
    test.activate("open-tab", Some(&fixture.uri_of("P/Q")));
    test.wait_for_listing("the second tab");
    wait_for_watch(&test);
    let second = active_tab(&test);
    fs::create_dir_all(fixture.path("New/Q")).expect("another folder");
    fs::rename(fixture.path("P"), fixture.path("PP")).expect("renamed");
    fs::rename(fixture.path("New"), fixture.path("P")).expect("in its place");
    wait_until("both tabs to show the new folder", || {
        names_in(&test, first).is_empty() && names_in(&test, second).is_empty()
    });
    wait_for_watch(&test);
    fixture.write("P/Q/later.txt");
    wait_until("both to notice a new file", || {
        names_in(&test, first) == ["later.txt"] && names_in(&test, second) == ["later.txt"]
    });
}

/// A folder that went before its watch had started is noticed too.
///
/// parity: NAV-039
#[gtk::test]
fn a_folder_gone_before_its_watch_started_is_noticed() {
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("P/Q")).expect("fixture folders");
    let test = TestWindow::open(&fixture.uri_of("P/Q"));
    fs::rename(fixture.path("P"), fixture.path("PP")).expect("renamed");
    wait_until("the nearest existing folder", || {
        test.window.current_uri() == Some(fixture.uri()) && !test.window.is_loading()
    });
}

/// The selection goes along with a rename in another window too when the
/// folder's name has a character that its rows' addresses and the moves
/// write in two ways.
///
/// parity: NAV-039
#[gtk::test]
fn a_tab_keeps_its_selection_in_a_renamed_folder_with_brackets_in_its_name() {
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("P (1)/Q")).expect("fixture folders");
    fixture.write("P (1)/Q/one.txt");
    fixture.write("P (1)/Q/two (2).txt");
    let test = TestWindow::open(&fixture.uri_of("P (1)/Q"));
    wait_for_watch(&test);
    select_names(&test, &["two (2).txt"]);

    let other = test.open_beside(&fixture.uri());
    rename(&other, &fixture.uri_of("P (1)"), "It's (2)");

    wait_until("the tab to follow", || {
        test.window.current_uri() == Some(fixture.uri_of("It's (2)/Q")) && !test.window.is_loading()
    });
    assert_eq!(test.selected_names(), ["two (2).txt"]);
}
