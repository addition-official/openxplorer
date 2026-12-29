// SPDX-License-Identifier: AGPL-3.0-only
//! A ZIP as Windows 11 lists and shows it: Open in new tab and window,
//! the columns inside it, a Cut that takes items out of it, and the
//! Properties of its items.

use std::fs;

use gtk::prelude::*;
use ox_core::clipboard::ClipboardMode;
use ox_core::location::ArchiveLocation;
use ox_core::settings::{Column, PreferencesUpdate};

use super::archives::fixture_with_zip;
use super::context_menus::position_of;
use super::file_ops_support::{is_enabled, select_names};
use crate::folder_view::column_widths;
use crate::folder_view::details::DetailsListing;
use crate::folder_view::sorting::SortColumn;
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::widget_tree::descendants;
use crate::window::zip_copies::WRITTEN_OUT;

/// A window inside `Bundle.zip`, which may be changed.
fn inside_a_writable_zip(fixture: &Fixture) -> TestWindow {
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
