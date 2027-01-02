// SPDX-License-Identifier: AGPL-3.0-only
//! A ZIP as Windows 11 lists and shows it: Open in new tab and window,
//! the columns inside it, a Cut that takes items out of it, and the
//! Properties of its items.

use std::fs;

use gtk::prelude::*;
use ox_core::archive::ArchiveState;
use ox_core::clipboard::ClipboardMode;
use ox_core::location::ArchiveLocation;
use ox_core::settings::{Column, PreferencesUpdate};

use super::archives::fixture_with_zip;
use super::context_menus::position_of;
use super::file_ops_support::{
    dialog_over, is_enabled, open_dialog, require_private_trash, select_names, wait_for_no_dialog,
};
use super::undo_cancelled::undo_stops_and_says;
use crate::folder_view::column_widths;
use crate::folder_view::details::DetailsListing;
use crate::folder_view::sorting::SortColumn;
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::widget_tree::descendants;
use crate::window::zip_copies::WRITTEN_OUT;

/// A window inside `Bundle.zip`, which may be changed.
pub(super) fn inside_a_writable_zip(fixture: &Fixture) -> TestWindow {
    let writable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
    fs::set_permissions(fixture.path("Bundle.zip"), writable).expect("the ZIP may be changed");
    let test = TestWindow::open(&fixture.uri());
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("the ZIP's items", || test.names() == ["Docs", "readme.txt"]);
    test
}

/// The titles of the columns shown, in their order.
fn shown_columns(test: &TestWindow) -> Vec<SortColumn> {
    let details = test.window.folder_pane().details();
    let order = details.column_order().into_iter();
    order
        .filter(|column| details.column(*column).is_some_and(|column| column.is_visible()))
        .collect()
}

/// parity: ARC-026
#[gtk::test]
fn a_zip_opens_in_a_new_tab_from_its_menu() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    test.window.right_click(Some(position_of(&test, "Bundle.zip")));
    let menu = test.window.context_menu();
    wait_until("the menu", || menu.is_visible());
    let labels = menu.items_labels();
    let at = labels.iter().position(|label| label == "Open in new tab");
    assert!(at.is_some(), "{labels:?}");
    assert_eq!(labels[at.unwrap() + 1], "Open in new window");

    menu.click_row("Open in new tab");

    wait_until("the ZIP in the new tab", || {
        test.names() == ["Docs", "readme.txt"]
    });
    assert_eq!(test.window.tab_count(), 2);
}

/// Inside a ZIP the columns are Windows', in its order, until the user
/// changes them; in a folder they are the usual ones again.
///
/// parity: ARC-031
#[gtk::test]
fn a_zip_shows_windows_columns_in_windows_order() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let details = test.window.folder_pane().details();
    assert_eq!(details.listing(), DetailsListing::Zip);
    let windows = [
        SortColumn::Name,
        SortColumn::Type,
        SortColumn::CompressedSize,
        SortColumn::PasswordProtected,
        SortColumn::Size,
        SortColumn::Ratio,
        SortColumn::Modified,
    ];
    assert_eq!(shown_columns(&test), windows);
    let cells = |column| details.cell_texts(column, 10);
    assert_eq!(cells(SortColumn::PasswordProtected), ["", "No"]);
    assert_eq!(cells(SortColumn::CompressedSize), ["", "1\u{a0}KB"]);
    assert_eq!(cells(SortColumn::Ratio), ["", "0%"], "seven bytes do not shrink");

    // A choice of the user's own keeps its order, after the ZIP's own.
    details.show_chosen_columns(vec![SortColumn::Size, SortColumn::Type]);
    assert_eq!(
        shown_columns(&test),
        [
            SortColumn::Name,
            SortColumn::CompressedSize,
            SortColumn::PasswordProtected,
            SortColumn::Ratio,
            SortColumn::Size,
            SortColumn::Type,
        ]
    );
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || details.listing() == DetailsListing::Folder);
    assert_eq!(
        shown_columns(&test),
        [
            SortColumn::Name,
            SortColumn::Modified,
            SortColumn::Type,
            SortColumn::Size
        ]
    );
}

/// With one style for all folders, a width set inside a ZIP leaves the
/// folders' columns as they were, and a resize in a folder afterwards
/// keeps it, though a save replaces all the widths.
///
/// parity: ARC-031
#[gtk::test]
fn widths_in_a_zip_and_in_a_folder_do_not_change_each_other() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    // One style for all folders: with one for each, they share no widths.
    test.context.update_preferences(
        PreferencesUpdate {
            per_folder_views: Some(false),
            ..PreferencesUpdate::default()
        },
        |result| result.expect("one style for all folders"),
    );
    wait_until("one style for all folders", || {
        !test.context.settings_data().preferences.per_folder_views
    });
    let details = test.window.folder_pane().details();
    let saved = |column: Column| {
        let widths = test.context.settings_data().preferences.column_widths;
        widths.and_then(|widths| widths.get(column))
    };
    let folder_columns = || {
        [SortColumn::Modified, SortColumn::Type, SortColumn::Size]
            .map(|column| details.column(column).expect("a column").fixed_width())
    };
    let before = folder_columns();

    details.set_column_width(SortColumn::Ratio, 150);
    wait_until("the ZIP's width to be saved", || {
        saved(Column::Ratio) == Some(150)
    });
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || details.listing() == DetailsListing::Folder);
    assert_eq!(folder_columns(), before);

    details.set_column_width(SortColumn::Type, 210);
    wait_until("the folder's width to be saved", || {
        saved(Column::Type) == Some(210)
    });
    assert_eq!(saved(Column::Ratio), Some(150));
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("the ZIP again", || details.listing() == DetailsListing::Zip);
    let ratio = details.column(SortColumn::Ratio).expect("Ratio");
    assert_eq!(
        ratio.fixed_width(),
        column_widths::fixed_width(SortColumn::Ratio, Some(150))
    );
}

/// Cut leaves the archive as it is until the items are pasted; then they
/// are gone from it, once the pasted ones are written out to their drive.
///
/// parity: ARC-030, XFER-013
#[gtk::test]
fn cut_items_leave_the_zip_once_they_are_pasted() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    let before = fs::read(&zip).expect("the ZIP");
    select_names(&test, &["Docs"]);
    assert!(is_enabled(&test, "cut"));
    test.window.copy_selection(ClipboardMode::Cut);
    wait_until("the cut on the clipboard", || is_enabled(&test, "paste"));
    assert_eq!(fs::read(&zip).expect("the ZIP"), before, "nothing changed yet");

    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    wait_until("the item to leave the ZIP", || {
        fs::read(&zip).is_ok_and(|now| now != before)
    });
    assert_eq!(
        fs::read(fixture.path("Documents/Docs/a.txt")).expect("pasted"),
        b"first"
    );
    let written_out = WRITTEN_OUT.lock().expect("the list").clone();
    assert!(
        written_out.contains(&fixture.uri_of("Documents/Docs")),
        "written out before it left the ZIP: {written_out:?}"
    );
    test.window
        .navigate(&ArchiveLocation::root(&fixture.uri_of("Bundle.zip")).uri())
        .expect("the ZIP");
    wait_until("only the other item", || test.names() == ["readme.txt"]);
}

/// Deletes "Notes 10.txt" in the folder shown, an older step for Undo.
pub(super) fn delete_a_note(test: &TestWindow) {
    select_names(test, &["Notes 10.txt"]);
    test.activate("trash", None);
    wait_until("the note to go", || {
        !test.names().contains(&"Notes 10.txt".to_owned())
    });
    wait_until("the delete to end", || !test.window.is_writing_files());
}

/// A plain copy out of a ZIP is undone as any copy.
///
/// parity: ARC-026, OPS-029
#[gtk::test]
fn a_copy_out_of_a_zip_is_undone_as_any_copy() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let before = fs::read(fixture.path("Bundle.zip")).expect("the ZIP");
    select_names(&test, &["readme.txt"]);
    test.window.copy_selection(ClipboardMode::Copy);
    wait_until("the copy on the clipboard", || is_enabled(&test, "paste"));
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    let pasted = fixture.path("Documents/readme.txt");
    wait_until("the pasted file", || {
        pasted.is_file() && !test.window.is_writing_files()
    });
    assert_eq!(
        test.window.journal_label(ox_core::ops::JournalDirection::Undo),
        "Undo Copy"
    );
    test.activate("undo", None);
    wait_until("the copy to go", || !pasted.exists());
    assert_eq!(fs::read(fixture.path("Bundle.zip")).expect("the ZIP"), before);
}

/// A move from one ZIP into another is one step for Undo, which says once
/// that it leaves it there.
///
/// parity: ARC-030, OPS-029
#[gtk::test]
fn undo_speaks_once_of_a_move_from_one_zip_into_another() {
    require_private_trash();
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let (zip, other) = (fixture.path("Bundle.zip"), fixture.path("Other.zip"));
    fs::copy(&zip, &other).expect("another ZIP");
    let other_docs = ArchiveLocation::root(&fixture.uri_of("Other.zip")).member("Docs/");
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    test.window.navigate(&fixture.uri()).expect("the folder");
    wait_until("the folder", || test.names().contains(&"Notes 10.txt".to_owned()));
    delete_a_note(&test);
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP");
    cut_and_go_to(&test, "readme.txt", &other_docs);
    test.activate("paste", None);
    wait_until("the item to leave the first ZIP", || {
        members_of(&zip) == ["Docs/", "Docs/a.txt"]
    });
    undo_stops_and_says(
        &test,
        "What you moved out of “Bundle.zip” is now only in its new place, so Undo leaves it there.",
        Some("Undo Delete"),
    );
    assert!(members_of(&other).contains(&"Docs/readme.txt".to_owned()));
}

/// An archive another program changed after the cut keeps everything.
///
/// parity: ARC-030
#[gtk::test]
fn a_zip_changed_after_the_cut_keeps_its_items() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    select_names(&test, &["readme.txt"]);
    test.window.copy_selection(ClipboardMode::Cut);
    wait_until("the cut on the clipboard", || is_enabled(&test, "paste"));
    let file = fs::File::options().append(true).open(&zip).expect("the ZIP");
    file.set_modified(std::time::SystemTime::UNIX_EPOCH)
        .expect("another time");
    let before = fs::read(&zip).expect("the ZIP");

    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    wait_until("the pasted file and the note", || {
        fixture.path("Documents/readme.txt").exists()
            && test
                .window
                .shown_message()
                .contains("Some also stay in the archive")
    });
    assert_eq!(fs::read(&zip).expect("the ZIP"), before);
}

/// The archive is looked at once more only after everything arrived. Another
/// program that changes it in the moment between that and the change itself
/// loses nothing either: only the archive looked at is changed.
///
/// parity: ARC-030
#[gtk::test]
fn a_zip_changed_at_the_last_moment_keeps_its_items() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    let uri = fixture.uri_of("Bundle.zip");
    let looked_at = ArchiveState::of(&uri).expect("the ZIP");
    let file = fs::File::options().append(true).open(&zip).expect("the ZIP");
    file.set_modified(std::time::SystemTime::UNIX_EPOCH)
        .expect("another time");
    let before = fs::read(&zip).expect("the ZIP");

    let done = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (window, results) = (test.window.clone(), std::rc::Rc::clone(&done));
    gtk::glib::spawn_future_local(async move {
        let docs = ArchiveLocation::root(&uri).member("Docs/");
        let members = || vec!["readme.txt".to_owned()];
        let start = window.operation_start();
        let is_moved = window.move_cut_members(&docs, members(), looked_at, &start).await;
        results.borrow_mut().push(is_moved);
        let remember = crate::window::archive_edit::Remember::PartOfAnother;
        let is_removed = window
            .delete_cut_members(&uri, members(), remember, looked_at)
            .await;
        results.borrow_mut().push(is_removed);
    });
    wait_until("both to be refused", || done.borrow().len() == 2);

    assert_eq!(*done.borrow(), [false, false]);
    assert_eq!(fs::read(&zip).expect("the ZIP"), before);
}

/// The names of everything in the ZIP at `path`.
pub(super) fn members_of(path: &std::path::Path) -> Vec<String> {
    let copies = tempfile::tempdir().expect("a folder");
    let browser = ox_core::archive::ArchiveBrowser::new(
        std::sync::Arc::new(ox_core::archive::GioArchiveOpener),
        copies.path().to_path_buf(),
    );
    let uri = ox_core::location::file_uri(path);
    let mut folders = vec![String::new()];
    let mut names = Vec::new();
    while let Some(folder) = folders.pop() {
        let listed = browser
            .list(&uri, &folder, &ox_core::transfer::Cancellation::new())
            .expect("the ZIP lists");
        for entry in listed.entries {
            if entry.member.ends_with('/') {
                folders.push(entry.member.clone());
            }
            names.push(entry.member);
        }
    }
    names.sort();
    names
}

/// Cuts `name` in the ZIP the window shows and goes to `folder`, a folder
/// inside an archive.
pub(super) fn cut_and_go_to(test: &TestWindow, name: &str, folder: &ArchiveLocation) {
    cut_and_go_to_uri(test, &[name], &folder.uri());
}

/// Cuts `names` in the ZIP the window shows and goes to the folder `uri`.
pub(super) fn cut_and_go_to_uri(test: &TestWindow, names: &[&str], uri: &str) {
    select_names(test, names);
    test.window.copy_selection(ClipboardMode::Cut);
    wait_until("the cut on the clipboard", || is_enabled(test, "paste"));
    test.window.navigate(uri).expect("the other folder");
    test.wait_for_listing("the other folder");
}

/// Cut and Paste between folders of one ZIP moves the item in it.
///
/// parity: ARC-030
#[gtk::test]
fn cut_items_move_to_another_folder_of_the_same_zip() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    cut_and_go_to(&test, "readme.txt", &root.member("Docs/"));
    test.activate("paste", None);
    wait_until("the item in the other folder", || {
        test.names() == ["a.txt", "readme.txt"]
    });
    assert_eq!(members_of(&zip), ["Docs/", "Docs/a.txt", "Docs/readme.txt"]);
    wait_until("the used cut to leave the clipboard", || {
        !is_enabled(&test, "paste")
    });
}

/// A change the app made since the cut is no other program's: the items move
/// into a folder made for them. One that touched them leaves them where they
/// are, and a note says so.
///
/// parity: ARC-030
#[gtk::test]
fn cut_items_move_into_a_folder_made_after_the_cut() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let edit = |folder: &str, name: &str| {
        let folder = if folder.is_empty() {
            root.clone()
        } else {
            root.member(folder)
        };
        test.window.navigate(&folder.uri()).expect("the folder");
        test.wait_for_listing("the folder");
        fs::create_dir(fixture.path(name)).expect("a folder to add");
        let (window, uris) = (test.window.clone(), vec![fixture.uri_of(name)]);
        gtk::glib::spawn_future_local(async move { window.add_to_archive(uris, &folder.uri()).await });
        wait_until("the added folder", || test.names().contains(&name.to_owned()));
        wait_until("the change to end", || !test.window.is_writing_files());
    };
    select_names(&test, &["readme.txt"]);
    test.window.copy_selection(ClipboardMode::Cut);
    wait_until("the cut on the clipboard", || is_enabled(&test, "paste"));
    edit("", "Reports");
    test.window
        .navigate(&root.member("Reports/").uri())
        .expect("the new folder");
    test.wait_for_listing("the new folder");
    test.activate("paste", None);
    wait_until("the item in the new folder", || test.names() == ["readme.txt"]);
    let moved = ["Docs/", "Docs/a.txt", "Reports/", "Reports/readme.txt"];
    assert_eq!(members_of(&zip), moved);

    // What went into a cut folder since is not among the copies.
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.wait_for_listing("the ZIP");
    select_names(&test, &["Docs"]);
    test.window.copy_selection(ClipboardMode::Cut);
    wait_until("the cut on the clipboard", || is_enabled(&test, "paste"));
    edit("Docs/", "Late");
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("Documents");
    test.activate("paste", None);
    wait_until("the note that the items stay", || {
        test.window
            .shown_message()
            .contains("Some also stay in the archive")
    });
    let stays = [
        "Docs/",
        "Docs/Late/",
        "Docs/a.txt",
        "Reports/",
        "Reports/readme.txt",
    ];
    assert_eq!(members_of(&zip), stays);
}

/// A folder moves into another ZIP that has one of its name only by what is
/// in it, as ZIPs made by Windows record folders.
///
/// parity: ARC-030, ARC-032
#[gtk::test]
fn a_cut_folder_joins_one_a_zip_does_not_record() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let (zip, other) = (fixture.path("Bundle.zip"), fixture.path("Other.zip"));
    let script = "import sys, zipfile\n\
                  zipfile.ZipFile(sys.argv[1], 'w').writestr('Docs/b.txt', 'second')\n";
    let written = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(&other)
        .status();
    assert!(written.expect("Python 3").success());
    cut_and_go_to(
        &test,
        "Docs",
        &ArchiveLocation::root(&fixture.uri_of("Other.zip")),
    );
    test.activate("paste", None);
    wait_until("the folder to leave the first ZIP", || {
        members_of(&zip) == ["readme.txt"]
    });
    assert_eq!(members_of(&other), ["Docs/", "Docs/a.txt", "Docs/b.txt"]);
}

/// Cut in one ZIP and Paste into another moves the item once the other
/// holds it. A name taken there is asked about first, and both stay as they
/// are unless it is replaced; an
/// archive changed since the cut keeps its item, and a note says so.
///
/// parity: ARC-030
#[gtk::test]
fn cut_items_move_into_another_zip_only_when_it_is_safe() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let zip = fixture.path("Bundle.zip");
    let other = fixture.path("Other.zip");
    fs::copy(&zip, &other).expect("another ZIP");
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let other_root = ArchiveLocation::root(&fixture.uri_of("Other.zip"));
    let all = ["Docs/", "Docs/a.txt", "readme.txt"];

    // Taken: nothing changes anywhere.
    let before = (
        fs::read(&zip).expect("the ZIP"),
        fs::read(&other).expect("the other"),
    );
    cut_and_go_to(&test, "readme.txt", &other_root);
    test.activate("paste", None);
    // Asked about, neither Cancel nor Don't copy changes anything.
    for answer in ["Cancel", "Don't copy"] {
        wait_until("the question", || dialog_over(&test).is_some());
        let dialog = open_dialog(&test);
        descendants::<gtk::Button>(&dialog)
            .into_iter()
            .find(|button| {
                let first = descendants::<gtk::Label>(button).into_iter().next();
                first.is_some_and(|label| label.text() == answer)
            })
            .expect(answer)
            .emit_clicked();
        wait_for_no_dialog(&test);
        wait_until("the paste to end", || is_enabled(&test, "paste"));
        if answer == "Cancel" {
            test.activate("paste", None);
        }
    }
    let after = (
        fs::read(&zip).expect("the ZIP"),
        fs::read(&other).expect("the other"),
    );
    assert!(before == after, "both archives stay as they are");

    // Free: it moves.
    test.window
        .navigate(&other_root.member("Docs/").uri())
        .expect("a folder in the other ZIP");
    test.wait_for_listing("the other folder");
    test.activate("paste", None);
    wait_until("the item to leave the first ZIP", || {
        members_of(&zip) == ["Docs/", "Docs/a.txt"]
    });
    assert_eq!(
        members_of(&other),
        ["Docs/", "Docs/a.txt", "Docs/readme.txt", "readme.txt"]
    );

    // Changed since the cut: it is copied, and stays.
    fs::write(&zip, before.0).expect("the ZIP as it was");
    fs::write(&other, before.1).expect("the other as it was");
    test.window.navigate(&root.uri()).expect("the ZIP");
    test.window.refresh();
    wait_until("the ZIP again", || test.names() == ["Docs", "readme.txt"]);
    cut_and_go_to(&test, "readme.txt", &other_root.member("Docs/"));
    let file = fs::File::options().append(true).open(&zip).expect("the ZIP");
    file.set_modified(std::time::SystemTime::UNIX_EPOCH)
        .expect("another time");
    test.activate("paste", None);
    wait_until("the note that the item stays", || {
        test.window
            .shown_message()
            .contains("Some also stay in the archive")
    });
    assert_eq!(members_of(&zip), all);
    assert_eq!(
        members_of(&other),
        ["Docs/", "Docs/a.txt", "Docs/readme.txt", "readme.txt"]
    );
}

/// parity: ARC-031
#[gtk::test]
fn an_item_in_a_zip_has_properties() {
    let fixture = fixture_with_zip();
    let test = inside_a_writable_zip(&fixture);
    let texts = || {
        let windows = test.window.properties_windows();
        let window = windows.last().expect("Properties").clone();
        let texts: Vec<String> = descendants::<gtk::Label>(&window)
            .into_iter()
            .map(|label| label.text().replace('\u{a0}', " "))
            .collect();
        (window, texts)
    };
    select_names(&test, &["readme.txt"]);
    assert!(is_enabled(&test, "properties"));
    test.activate("properties", None);
    wait_until("Properties", || !test.window.properties_windows().is_empty());
    let (window, shown) = texts();
    for expected in [
        "readme.txt Properties",
        "General",
        "7 bytes (7 bytes)",
        "Password protected:",
        "No",
    ] {
        assert!(shown.iter().any(|text| text == expected), "{expected}: {shown:?}");
    }
    window.close();

    // With a folder among the items, no size is claimed for them.
    select_names(&test, &["Docs", "readme.txt"]);
    test.activate("properties", None);
    wait_until("Properties again", || {
        !test.window.properties_windows().is_empty()
    });
    let (_, shown) = texts();
    assert!(shown.contains(&"1 Files, 1 Folders".to_owned()), "{shown:?}");
    assert!(!shown.contains(&"Size:".to_owned()), "{shown:?}");
}
