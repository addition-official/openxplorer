// SPDX-License-Identifier: AGPL-3.0-only
//! Settings' "Put new items at the end of the list": where a new folder,
//! file or ZIP stands while it is named and after that.

use gtk::prelude::*;
use ox_core::settings::PreferencesUpdate;

use super::file_ops_support::{name_editor, select_names};
use crate::test_support::harness::{settle, wait_until, Fixture, TestWindow};

/// A window on `fixture` that puts new items at the end when `on`.
fn window(fixture: &Fixture, on: bool) -> TestWindow {
    let test = TestWindow::open(&fixture.uri());
    test.change_preferences(&PreferencesUpdate {
        new_items_at_end: Some(on),
        ..PreferencesUpdate::default()
    });
    test
}

/// Makes a new item with `action` and names it `name`; the names listed
/// while it was named.
pub(super) fn make(test: &TestWindow, action: &str, name: &str) -> Vec<String> {
    test.activate(action, None);
    settle();
    let field = name_editor(test);
    let meanwhile = test.names();
    field.set_text(name);
    field.emit_activate();
    // Known extensions are hidden, so the field holds the name alone.
    wait_until("the name", || {
        let selected = test.selected_names();
        selected.len() == 1 && selected[0].split('.').next() == Some(name)
    });
    meanwhile
}

fn last(names: &[String]) -> &str {
    names.last().map_or("", String::as_str)
}

/// Off, as it comes, a new folder stands among the folders at once.
///
/// parity: VIEW-076
#[gtk::test]
fn a_new_folder_is_sorted_at_once_by_default() {
    let fixture = Fixture::standard();
    let test = window(&fixture, false);
    let meanwhile = make(&test, "new-folder", "Aardvark");
    assert_ne!(last(&meanwhile), "New folder", "{meanwhile:?}");
    assert_eq!(test.names()[0], "Aardvark");
}

/// On, new items stand at the end one after another, also once named,
/// until the folder is refreshed.
///
/// parity: VIEW-076
#[gtk::test]
fn new_items_stay_at_the_end_until_a_refresh() {
    let fixture = Fixture::standard();
    let test = window(&fixture, true);
    let before = test.names();
    assert_eq!(last(&make(&test, "new-folder", "Aardvark")), "New folder");
    assert_eq!(last(&test.names()), "Aardvark");
    make(&test, "new-text-document", "Abacus");
    make(&test, "new-compressed-folder", "Acorn");
    let names = test.names();
    assert_eq!(names[..before.len()], before, "the others stay");
    assert_eq!(names[before.len()..], ["Aardvark", "Abacus.txt", "Acorn.zip"]);

    // Another change of the folder lists it again and moves nothing.
    std::fs::write(fixture.path("Zebra.txt"), "z").expect("a file");
    wait_until("the file", || test.names().contains(&"Zebra.txt".to_owned()));
    assert_eq!(last(&test.names()), "Acorn.zip");

    test.activate("refresh", None);
    wait_until("the sorted places", || {
        test.names()[0] == "Aardvark" && last(&test.names()) == "Zebra.txt"
    });
}

/// Sorting another way takes them to their places; so does leaving the
/// folder and coming back. Undo of the rename and of New work as ever.
///
/// parity: VIEW-076
#[gtk::test]
fn sorting_or_leaving_sorts_new_items_and_undo_works() {
    let fixture = Fixture::standard();
    let test = window(&fixture, true);
    make(&test, "new-folder", "Aardvark");
    test.activate("direction", Some("descending"));
    wait_until("the sorted place", || last(&test.names()) == "Aardvark");
    test.activate("direction", Some("ascending"));
    wait_until("the sorted place", || test.names()[0] == "Aardvark");

    make(&test, "new-folder", "Abacus");
    assert_eq!(last(&test.names()), "Abacus");
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("back", None);
    wait_until("the folder again", || test.names().contains(&"Abacus".to_owned()));
    assert_eq!(test.names()[1], "Abacus");

    make(&test, "new-folder", "Acorn");
    test.activate("undo", None);
    wait_until("the name undone", || fixture.path("New folder").is_dir());
    wait_until("it to be listed", || {
        test.names().contains(&"New folder".to_owned()) && !test.names().contains(&"Acorn".to_owned())
    });
}

/// In a grouped list a new item stands at the end of its own group, and
/// in the icon view at the end of the list.
///
/// parity: VIEW-076
#[gtk::test]
fn groups_and_icons_keep_new_items_at_the_end_too() {
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Zoo")).expect("a folder");
    let test = window(&fixture, true);
    test.activate("view", Some("large"));
    make(&test, "new-folder", "Aardvark");
    assert_eq!(last(&test.names()), "Aardvark");
    select_names(&test, &[]);
    test.activate("group-by", Some("type"));
    wait_until("the groups", || last(&test.names()) != "Aardvark");
    make(&test, "new-folder", "Abacus");
    let names = test.names();
    let at = names.iter().position(|name| name == "Abacus").expect("listed");
    assert_eq!(names[at - 1], "Zoo", "after the other folders: {names:?}");
    assert!(at + 1 < names.len(), "but before the files' group: {names:?}");
}

/// A new item the folder's watch listed before the operation that made it
/// ended, as with New folder with selection of many items, goes to the end
/// too, at once and not with the next change.
///
/// parity: VIEW-076
#[gtk::test]
fn a_new_item_listed_before_its_operation_ended_goes_to_the_end() {
    let fixture = Fixture::standard();
    let test = window(&fixture, true);
    std::fs::create_dir(fixture.path("Aardvark (1)")).expect("a folder");
    wait_until("the folder", || test.names().contains(&"Aardvark (1)".to_owned()));
    assert_eq!(test.names()[0], "Aardvark (1)", "sorted");

    test.window.put_new_item_at_end(&fixture.uri_of("Aardvark (1)"));

    assert_eq!(last(&test.names()), "Aardvark (1)");
}
