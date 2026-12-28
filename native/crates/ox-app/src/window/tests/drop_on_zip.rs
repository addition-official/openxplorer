// SPDX-License-Identifier: AGPL-3.0-only
//! Drags onto archives (ARC-026, ARC-030, DND-011). Windows adds dropped
//! items to a zipped folder ("To add files or folders to a zipped folder
//! you created earlier, drag them to the zipped folder",
//! support.microsoft.com, Zip and unzip files), and so does the app: onto
//! the archive in the file list, and into it once it is opened like a
//! folder. An archive that may not be changed, such as a read-only one,
//! refuses the drag, and the window says why while it hovers, as GTK
//! delivers no drop to a place that takes none.

use std::fs;

use gtk::prelude::*;
use ox_core::archive::{CompressionRequest, ZipCompressor};
use ox_core::location::ArchiveLocation;
use ox_core::transfer::Cancellation;

use super::archives::{fixture_with_zip, mark_encrypted};
use super::file_ops_support::is_enabled;
use super::right_drag::{item_on_screen, HOLD, PROBE};
use crate::test_support::harness::{descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};
use crate::window::file_drag::shown_drag_label;
use crate::window::file_drop::{DragOrigin, DropAction, DropDestination};

/// What the window says when items are dragged onto a read-only archive.
const READ_ONLY: &str = "An archive is read-only. Extract it to add items.";

/// A real drag of a file onto a window that shows a read-only ZIP like a
/// folder adds nothing to the ZIP, keeps the file, and says why while it hovers.
///
/// parity: ARC-026, DND-011
#[gtk::test]
fn a_drag_onto_an_open_read_only_zip_says_so() {
    let fixture = fixture_with_zip();
    let zip_bytes = std::fs::read(fixture.path("Bundle.zip")).expect("the fixture ZIP");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    let root = ArchiveLocation::root(&fixture.uri_of("Bundle.zip"));
    let other = test.open_beside(&root.uri());
    wait_until("the ZIP in the other window", || {
        other.window.current_uri() == Some(root.uri())
    });
    wait_for_frames(&other.window, 3);
    // The new window covers the first: drag it down by its blank title
    // bar, so the first window's items show above it.
    let blank = descendants::<gtk::Box>(&other.window.titlebar().expect("a title bar"))
        .into_iter()
        .find(|child| child.has_css_class("title-drag"))
        .expect("the bar has its blank drag area");
    let middle = (f64::from(blank.width()) / 2.0, f64::from(blank.height()) / 2.0);
    let grab = screen_point(&mut pointer, &blank, middle, PROBE);
    pointer.move_to(grab.0, grab.1);
    pointer.press(Button::Primary);
    pointer.glide(grab, (grab.0, grab.1 + 420), 20);
    wait_for(HOLD);
    pointer.release(Button::Primary);
    wait_for(HOLD);
    wait_for_frames(&other.window, 3);

    let from = item_on_screen(&mut pointer, &test, "Notes 2.txt");
    let zip_view = other.window.folder_pane().input_widget();
    let onto = screen_point(&mut pointer, &zip_view, (80.0, 60.0), PROBE);
    pointer.move_to(from.0, from.1);
    pointer.press(Button::Primary);
    pointer.glide(from, (from.0 + 12, from.1 + 12), 4);
    pointer.glide((from.0 + 12, from.1 + 12), onto, 12);
    wait_until("the window to say why while the drag hovers", || {
        other.window.shown_message() == READ_ONLY
    });
    let said_while_hovering = other.window.shown_message();
    pointer.release(Button::Primary);
    wait_for(HOLD);
    pointer.move_to(720, 500);

    assert_eq!(said_while_hovering, READ_ONLY);
    assert!(fixture.path("Notes 2.txt").is_file(), "the file stayed");
    assert_eq!(
        std::fs::read(fixture.path("Bundle.zip")).expect("the fixture ZIP"),
        zip_bytes,
        "nothing was added to the ZIP"
    );
}

/// The standard fixture with `archive`, which holds `kept.txt`, writable.
fn fixture_with_archive(archive: &str) -> Fixture {
    let fixture = Fixture::standard();
    let sources = tempfile::tempdir().expect("a folder for the sources");
    fs::write(sources.path().join("kept.txt"), b"kept").expect("fixture file");
    let request = CompressionRequest {
        uris: vec![ox_core::location::file_uri(&sources.path().join("kept.txt"))],
        destination_uri: fixture.uri(),
        archive_name: archive.to_owned(),
    };
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .expect("the fixture archive is written");
    fs::write(fixture.path("Documents/plan.txt"), b"plan").expect("fixture file");
    fixture
}

/// Drops the items `names` on `archive` in the list, asking for `action`;
/// true when the drop is taken.
fn drop_on(test: &TestWindow, fixture: &Fixture, names: &[&str], archive: &str, action: DropAction) -> bool {
    let uris: Vec<String> = names.iter().map(|name| fixture.uri_of(name)).collect();
    test.window
        .drop_files(&uris, Some(test.position_of(archive)), action)
}

/// What the window's own dialog about a refused change says; closes it.
fn refusal_shown(test: &TestWindow) -> String {
    wait_until("the refusal", || test.window.dialog_layer().shown().is_some());
    let dialog = test.window.dialog_layer().shown().expect("shown");
    let texts = crate::test_support::harness::shown_texts(&test.window);
    dialog.close();
    let texts: Vec<String> = texts.into_iter().map(|(_, text)| text).collect();
    texts.join("\n")
}

/// The names in the top folder of `archive`, as the app lists them.
fn names_in(test: &TestWindow, fixture: &Fixture, archive: &str) -> Vec<String> {
    let shown = test.window.current_uri().expect("a folder");
    let root = ArchiveLocation::root(&fixture.uri_of(archive));
    test.window.navigate(&root.uri()).expect("the archive");
    test.wait_for_listing("the archive");
    let mut names = test.names();
    names.sort();
    test.window.navigate(&shown).expect("the folder again");
    test.wait_for_listing("the folder again");
    names
}

/// Files and folders dropped on an archive in the list are added to it,
/// whichever format, and stay where they are, also when the drop asks for
/// a move.
///
/// parity: ARC-030, DND-011
#[gtk::test]
fn items_dropped_on_an_archive_in_the_list_are_added_and_stay() {
    for archive in ["Bundle.zip", "Bundle.7z", "Bundle.tar.gz"] {
        for action in [DropAction::Copy, DropAction::Move] {
            let fixture = fixture_with_archive(archive);
            let test = TestWindow::open(&fixture.uri());
            let root = ArchiveLocation::root(&fixture.uri_of(archive)).uri();
            assert_eq!(
                test.window
                    .folder_view_destination(Some(test.position_of(archive))),
                Some(DropDestination::Folder(root)),
                "the archive, not the folder shown"
            );
            let before = fs::read(fixture.path(archive)).expect("the archive");

            assert!(drop_on(
                &test,
                &fixture,
                &["Notes 2.txt", "Documents"],
                archive,
                action
            ));

            wait_until("the archive to change", || {
                fs::read(fixture.path(archive)).is_ok_and(|now| now != before)
            });
            wait_until("the operation to end", || is_enabled(&test, "new-folder"));
            assert_eq!(
                names_in(&test, &fixture, archive),
                ["Documents", "Notes 2.txt", "kept.txt"],
                "{archive}, {action:?}"
            );
            assert!(fixture.path("Notes 2.txt").is_file(), "{archive}, {action:?}");
            assert!(fixture.path("Documents/plan.txt").is_file());
        }
    }
}

/// A right-button drop asks first, offering a copy alone, and Cancel adds
/// nothing.
///
/// parity: ARC-030, DND-027
#[gtk::test]
fn a_right_button_drop_on_an_archive_offers_a_copy_alone() {
    let fixture = fixture_with_archive("Bundle.zip");
    let before = fs::read(fixture.path("Bundle.zip")).expect("the archive");
    let test = TestWindow::open(&fixture.uri());
    let ask = DropAction::Ask(DragOrigin::ThisApp);

    assert!(drop_on(&test, &fixture, &["Notes 2.txt"], "Bundle.zip", ask));

    let menu = test.window.drop_menu();
    wait_until("the menu", || menu.is_mapped());
    assert_eq!(menu.row_labels(), ["Copy here", "-", "Cancel"]);
    menu.click_row("Cancel");
    wait_for(HOLD);
    assert_eq!(fs::read(fixture.path("Bundle.zip")).expect("the archive"), before);
}

/// An archive that cannot be changed, for whatever reason, says why; it
/// and the dropped items stay as they are, and nothing goes into the
/// folder shown instead.
///
/// parity: ARC-026, ARC-030, DND-011
#[gtk::test]
fn an_archive_that_cannot_be_changed_refuses_the_drop_and_says_why() {
    /// Makes the archive at a path one that cannot be changed.
    type Spoil = fn(&std::path::Path);
    let damaged = |path: &std::path::Path| fs::write(path, b"PK not an archive").expect("damaged");
    let cases: [(Spoil, &str); 2] = [(mark_encrypted, "password-protected"), (damaged, "")];
    for (spoil, said) in cases {
        let fixture = fixture_with_archive("Bundle.zip");
        spoil(&fixture.path("Bundle.zip"));
        let writable = std::os::unix::fs::PermissionsExt::from_mode(0o644);
        fs::set_permissions(fixture.path("Bundle.zip"), writable).expect("writable");
        let before = fs::read(fixture.path("Bundle.zip")).expect("the archive");
        let test = TestWindow::open(&fixture.uri());
        assert!(drop_on(
            &test,
            &fixture,
            &["Documents/plan.txt"],
            "Bundle.zip",
            DropAction::Move
        ));
        let text = refusal_shown(&test);
        assert!(
            text.contains("The archive was not changed") && text.contains(said),
            "{text}"
        );
        assert_eq!(fs::read(fixture.path("Bundle.zip")).expect("the archive"), before);
        assert_eq!(
            fs::read(fixture.path("Documents/plan.txt")).expect("kept"),
            b"plan"
        );
        assert!(!fixture.path("plan.txt").exists());
    }

    // A name taken inside it refuses the whole change.
    let fixture = fixture_with_archive("Bundle.zip");
    fixture.write("kept.txt");
    let before = fs::read(fixture.path("Bundle.zip")).expect("the archive");
    let test = TestWindow::open(&fixture.uri());
    assert!(drop_on(
        &test,
        &fixture,
        &["kept.txt", "Notes 2.txt"],
        "Bundle.zip",
        DropAction::Copy
    ));
    let text = refusal_shown(&test);
    assert!(text.contains("already holds an item named kept.txt"), "{text}");
    assert_eq!(fs::read(fixture.path("Bundle.zip")).expect("the archive"), before);
}

/// Another program can drop the archive on itself: nothing happens to it.
///
/// parity: ARC-030, DND-011
#[gtk::test]
fn an_archive_dropped_on_itself_is_refused() {
    let fixture = fixture_with_archive("Bundle (1).zip");
    let before = fs::read(fixture.path("Bundle (1).zip")).expect("the archive");
    let test = TestWindow::open(&fixture.uri());
    let itself = ["Bundle (1).zip"];
    assert!(!drop_on(
        &test,
        &fixture,
        &itself,
        "Bundle (1).zip",
        DropAction::Copy
    ));
    assert_eq!(
        test.window.shown_message(),
        "A folder cannot be copied into itself."
    );
    assert_eq!(
        fs::read(fixture.path("Bundle (1).zip")).expect("the archive"),
        before
    );
}

/// A real drag within the list lights up the archive's row, not the whole
/// folder, says Copy also while Shift is held, and adds the file; over a
/// read-only archive it says why it takes nothing.
///
/// parity: ARC-026, ARC-030, DND-011, DND-028
#[gtk::test]
fn a_real_drag_onto_an_archive_lights_it_up_and_copies() {
    let fixture = fixture_with_archive("Bundle.zip");
    fs::copy(fixture.path("Bundle.zip"), fixture.path("Locked.zip")).expect("another archive");
    let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o444);
    fs::set_permissions(fixture.path("Locked.zip"), read_only).expect("read-only");
    let locked = fs::read(fixture.path("Locked.zip")).expect("the archive");
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    wait_for_frames(&test.window, 3);
    let from = item_on_screen(&mut pointer, &test, "Notes 2.txt");
    let onto = item_on_screen(&mut pointer, &test, "Bundle.zip");
    let onto_locked = item_on_screen(&mut pointer, &test, "Locked.zip");
    let is_lit = |name: &str| {
        let owners = test.window.folder_pane().owners();
        owners.is_shown_drop_target(test.position_of(name)) == Some(true)
    };
    let view = test.window.folder_pane().view_widget();
    let whole_folder_is_lit = || view.has_css_class("file-drop-active");

    pointer.move_to(from.0, from.1);
    pointer.press(Button::Primary);
    pointer.glide(from, (from.0 + 12, from.1 + 12), 4);
    pointer.glide((from.0 + 12, from.1 + 12), onto_locked, 12);
    wait_until("the window to say why", || {
        test.window.shown_message() == READ_ONLY
    });
    assert!(!is_lit("Locked.zip") && !whole_folder_is_lit());
    pointer.glide(onto_locked, onto, 12);
    wait_until("the archive to light up", || is_lit("Bundle.zip"));
    assert!(!whole_folder_is_lit());
    let label = shown_drag_label();
    pointer.hold_key(gtk::gdk::Key::Shift_L);
    pointer.glide(onto, (onto.0 + 4, onto.1), 3);
    wait_for(HOLD);
    let label_with_shift = shown_drag_label();
    pointer.release(Button::Primary);
    wait_for(HOLD);
    pointer.let_go_key(gtk::gdk::Key::Shift_L);

    assert!(
        label
            .as_deref()
            .is_some_and(|label| label.starts_with("Copy to Bundle")),
        "{label:?}"
    );
    assert_eq!(label_with_shift, label, "Shift still copies");
    wait_until("the operation to end", || is_enabled(&test, "new-folder"));
    wait_until("the file in the archive", || {
        names_in(&test, &fixture, "Bundle.zip") == ["Notes 2.txt", "kept.txt"]
    });
    assert!(fixture.path("Notes 2.txt").is_file(), "the file stayed");
    assert_eq!(fs::read(fixture.path("Locked.zip")).expect("the archive"), locked);
}
