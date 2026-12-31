// SPDX-License-Identifier: AGPL-3.0-only
//! The question for a name an archive holds already (ARC-032): a file
//! dropped on or pasted into a ZIP, TAR or 7z that has one of its name.

use std::fs;

use gtk::glib;
use gtk::prelude::*;
use ox_core::archive::{CompressionRequest, ZipCompressor};
use ox_core::location::{file_uri, ArchiveLocation};
use ox_core::transfer::Cancellation;

use super::file_ops_support::{dialog_over, is_enabled, open_dialog, wait_for_no_dialog};
use crate::dialog::Dialog;
use crate::test_support::harness::{
    capture_in_both_themes, descendants, wait_for_frames, wait_until, Fixture, TestWindow,
};
use crate::window::file_drop::DropAction;

/// The standard fixture with `archive`, which holds the three `names` with
/// the text "old", and newer, larger files of those names beside it.
fn fixture_with_taken(archive: &str, names: &[&str]) -> Fixture {
    let fixture = Fixture::standard();
    let sources = tempfile::tempdir().expect("a folder for the sources");
    for name in names {
        let old = sources.path().join(name);
        fs::write(&old, "old").expect("written");
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_hours(48);
        fs::File::open(&old)
            .and_then(|file| file.set_modified(long_ago))
            .expect("aged");
        fs::write(fixture.path(name), format!("new text of {name}")).expect("written");
    }
    let request = CompressionRequest {
        uris: names
            .iter()
            .map(|name| file_uri(&sources.path().join(name)))
            .collect(),
        destination_uri: fixture.uri(),
        archive_name: archive.to_owned(),
    };
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .expect("the archive");
    fixture
}

fn drop_on(test: &TestWindow, fixture: &Fixture, names: &[&str], archive: &str) {
    let uris: Vec<String> = names.iter().map(|name| fixture.uri_of(name)).collect();
    let position = Some(test.position_of(archive));
    assert!(test.window.drop_files(&uris, position, DropAction::Copy));
}

/// The open question, once it is there.
fn question(test: &TestWindow) -> Dialog {
    wait_until("the question", || dialog_over(test).is_some());
    open_dialog(test)
}

fn texts(dialog: &Dialog) -> Vec<String> {
    let labels = descendants::<gtk::Label>(dialog);
    labels
        .iter()
        .filter(|label| label.is_mapped())
        .map(|label| label.text().to_string())
        .collect()
}

/// Presses the choice or button that starts with `name`.
fn press(dialog: &Dialog, name: &str) {
    descendants::<gtk::Button>(dialog)
        .into_iter()
        .find(|button| {
            let first = descendants::<gtk::Label>(button).into_iter().next();
            first.is_some_and(|label| label.text() == name)
        })
        .unwrap_or_else(|| panic!("a choice {name}: {:?}", texts(dialog)))
        .emit_clicked();
}

/// The text of `name` in `archive`, read back by opening it like a folder.
fn text_in(fixture: &Fixture, archive: &str, name: &str) -> String {
    let member = ArchiveLocation::root(&fixture.uri_of(archive)).member(name);
    let copies = tempfile::tempdir().expect("a folder");
    let copy = copies.path().join(name);
    let matches = ["old".to_owned(), format!("new text of {name}")]
        .into_iter()
        .find(|text| {
            fs::write(&copy, text).expect("written");
            ox_core::archive::archive_holds(&member.archive_uri, "", std::slice::from_ref(&copy))
        });
    matches.unwrap_or_else(|| panic!("{name} is in {archive}"))
}

fn wait_for_the_end(test: &TestWindow) {
    wait_for_no_dialog(test);
    wait_until("the operation to end", || is_enabled(test, "new-folder"));
}

/// Windows' question with both files, their sizes and dates, the larger and
/// the newer one marked; Copy and Replace replaces, in each kind of archive,
/// and Undo brings the old file back.
///
/// parity: ARC-032, OPS-029
#[gtk::test]
fn copy_and_replace_replaces_and_undo_brings_the_old_file_back() {
    for archive in ["Bundle.zip", "Bundle.7z", "Bundle.tar.gz"] {
        let fixture = fixture_with_taken(archive, &["report.txt"]);
        let test = TestWindow::open(&fixture.uri());
        let before = fs::read(fixture.path(archive)).expect("the archive");
        drop_on(&test, &fixture, &["report.txt", "Notes 2.txt"], archive);
        let dialog = question(&test);
        assert_eq!(dialog.title().as_deref(), Some("Copy File"));
        let said = texts(&dialog);
        for line in [
            "There is already a file with the same name in this location.",
            "Click the file you want to keep",
            "Copy and Replace",
            "Replace the file in the destination folder with the file you are copying:",
            "Don't copy",
            "No files will be changed. Leave this file in the destination folder:",
            "Size: 3\u{a0}bytes",
            "Size: 22\u{a0}bytes (larger)",
        ] {
            assert!(said.iter().any(|text| text == line), "{line}: {said:?}");
        }
        let newer = said.iter().filter(|text| text.ends_with("(newer)")).count();
        assert_eq!(newer, 1, "{said:?}");
        assert!(
            !said.iter().any(|text| text.starts_with("Do this for")),
            "only one is asked about"
        );
        assert_eq!(fs::read(fixture.path(archive)).expect("the archive"), before);

        press(&dialog, "Copy and Replace");
        wait_until("the archive to change", || {
            fs::read(fixture.path(archive)).is_ok_and(|now| now != before)
        });
        wait_for_the_end(&test);
        assert_eq!(
            text_in(&fixture, archive, "report.txt"),
            "new text of report.txt",
            "{archive}"
        );
        let changed = fs::read(fixture.path(archive)).expect("the archive");
        wait_until("Undo", || is_enabled(&test, "undo"));
        test.activate("undo", None);
        wait_until("the archive to change back", || {
            fs::read(fixture.path(archive)).is_ok_and(|now| now != changed)
        });
        wait_for_the_end(&test);
        assert_eq!(text_in(&fixture, archive, "report.txt"), "old", "{archive}");
    }
}

/// Don't copy leaves out that file alone, the check box answers for the
/// rest, and Cancel leaves the archive as it was, whatever was answered
/// before.
///
/// parity: ARC-032
#[gtk::test]
fn do_not_copy_the_check_box_and_cancel() {
    let names = ["a.txt", "b.txt", "c.txt"];
    let fixture = fixture_with_taken("Bundle.zip", &names);
    let test = TestWindow::open(&fixture.uri());
    let before = fs::read(fixture.path("Bundle.zip")).expect("the archive");
    drop_on(&test, &fixture, &names, "Bundle.zip");
    let first = question(&test);
    assert!(
        texts(&first).contains(&"Do this for the next 2 items too".to_owned()),
        "{:?}",
        texts(&first)
    );
    press(&first, "Copy and Replace");
    wait_until("the second question", || {
        dialog_over(&test).is_some_and(|dialog| dialog != first)
    });
    press(&question(&test), "Cancel");
    wait_for_the_end(&test);
    assert_eq!(
        fs::read(fixture.path("Bundle.zip")).expect("the archive"),
        before,
        "Cancel changes nothing"
    );

    drop_on(&test, &fixture, &names, "Bundle.zip");
    let first = question(&test);
    press(&first, "Don't copy");
    wait_until("the second question", || {
        dialog_over(&test).is_some_and(|dialog| dialog != first)
    });
    let second = question(&test);
    let check = descendants::<gtk::CheckButton>(&second).remove(0);
    check.set_active(true);
    press(&second, "Copy and Replace");
    wait_until("the archive to change", || {
        fs::read(fixture.path("Bundle.zip")).is_ok_and(|now| now != before)
    });
    wait_for_the_end(&test);
    let texts = names.map(|name| text_in(&fixture, "Bundle.zip", name));
    assert_eq!(texts, ["old", "new text of b.txt", "new text of c.txt"]);
}

/// A folder onto a file of its name cannot replace it: the dialog says so in
/// one sentence and offers Don't copy alone.
///
/// parity: ARC-032
#[gtk::test]
fn a_folder_cannot_take_a_files_place() {
    let fixture = fixture_with_taken("Bundle.zip", &["Plans"]);
    fs::remove_file(fixture.path("Plans")).expect("removed");
    fs::create_dir(fixture.path("Plans")).expect("made");
    let test = TestWindow::open(&fixture.uri());
    drop_on(&test, &fixture, &["Plans"], "Bundle.zip");
    let dialog = question(&test);
    let said = texts(&dialog);
    assert!(
        said.contains(
            &"A folder cannot take the place of a file, so Plans cannot be copied here.".to_owned()
        ),
        "{said:?}"
    );
    assert!(!said.contains(&"Copy and Replace".to_owned()));
    press(&dialog, "Don't copy");
    wait_for_the_end(&test);
}

/// Where `widget` is in `dialog`, borders included: left, top, right and
/// bottom.
fn place(dialog: &Dialog, widget: &impl IsA<gtk::Widget>) -> [f32; 4] {
    let bounds = widget.compute_bounds(dialog).expect("in the window");
    [
        bounds.x(),
        bounds.y(),
        bounds.x() + bounds.width(),
        bounds.y() + bounds.height(),
    ]
}

fn with_class<W: IsA<gtk::Widget>>(within: &impl IsA<gtk::Widget>, class: &str) -> Vec<W> {
    descendants::<W>(within)
        .into_iter()
        .filter(|widget| widget.has_css_class(class))
        .collect()
}

/// The question laid out as Windows' window: a title bar that says "Copy
/// File", then two links, one under the other, without a border or a fill of
/// their own; the file being copied has its picture, Cancel is at the right
/// of a low footer, and the check box at its left.
///
/// parity: ARC-032
#[gtk::test]
fn the_question_is_laid_out_as_windows_window() {
    for names in [&["report.txt"][..], &["report.txt", "a.txt", "b.txt"]] {
        let fixture = fixture_with_taken("Bundle.zip", names);
        let test = TestWindow::open(&fixture.uri());
        drop_on(&test, &fixture, names, "Bundle.zip");
        let dialog = question(&test);
        wait_for_frames(&dialog, 2);
        let caption: gtk::Label = with_class(&dialog, "dialog-window-title").remove(0);
        assert_eq!(caption.text(), "Copy File");
        assert!(dialog.is_modal(), "the folder window waits for the answer");

        let choices: Vec<gtk::Button> = with_class(&dialog, "archive-question-choice");
        let [replace, leave] = choices.as_slice() else {
            panic!("two choices: {choices:?}");
        };
        let (first, second) = (place(&dialog, replace), place(&dialog, leave));
        assert!(first[0].total_cmp(&second[0]).is_eq() && first[2].total_cmp(&second[2]).is_eq());
        assert!(first[3] < second[1], "one under the other");
        assert_eq!(descendants::<crate::icons::ArtImage>(replace).len(), 1);
        assert_eq!(descendants::<crate::icons::ArtImage>(leave).len(), 0);
        let folder = fixture.root().display().to_string();
        let name = fixture.root().file_name().expect("a name").to_string_lossy();
        let expected = format!("{name} ({folder})");
        assert!(texts(&dialog).contains(&expected), "{:?}", texts(&dialog));

        let cancel: gtk::Button = with_class(&dialog, "message-box-button").remove(0);
        let [left, top, right, bottom] = place(&dialog, &cancel);
        assert!(
            (bottom - top - 24.0).abs() < 0.5,
            "as low as Windows': {}",
            bottom - top
        );
        assert!(
            (right - left - 90.0).abs() < 0.5,
            "as wide as Windows': {}",
            right - left
        );
        let checks = descendants::<gtk::CheckButton>(&dialog);
        assert_eq!(checks.len(), usize::from(names.len() > 1));
        for check in checks {
            assert!(place(&dialog, &check)[2] < left, "left of Cancel");
        }
        assert_eq!(
            GtkWindowExt::focus(&dialog).as_ref(),
            Some(leave.upcast_ref()),
            "Don't copy has the keyboard"
        );
        capture_in_both_themes(&dialog, &format!("zip-question-{}", names.len()));
        press(&dialog, "Cancel");
        wait_for_the_end(&test);
    }
}

/// A long name ends in "…", with all of it in a tooltip, and does not widen
/// the window; the screen reader hears all of it.
///
/// parity: ARC-032
#[gtk::test]
fn a_long_name_does_not_widen_the_question() {
    let long = format!("{}.txt", "quarterly report ".repeat(9).trim_end());
    let mut widths = Vec::new();
    for name in ["report.txt", long.as_str()] {
        let fixture = fixture_with_taken("Bundle.zip", &[name]);
        let test = TestWindow::open(&fixture.uri());
        drop_on(&test, &fixture, &[name], "Bundle.zip");
        let dialog = question(&test);
        wait_for_frames(&dialog, 2);
        widths.push(dialog.width());
        let lines: Vec<gtk::Label> = with_class(&dialog, "archive-question-file");
        assert_eq!(lines.len(), 2);
        for line in lines {
            assert_eq!(line.text(), name);
            assert_eq!(line.layout().is_ellipsized(), name == long);
            let tooltip = glib::Object::new::<gtk::Tooltip>();
            let shows = line.emit_by_name::<bool>("query-tooltip", &[&1, &1, &false, &tooltip]);
            assert_eq!(shows, name == long);
        }
        if name == long {
            capture_in_both_themes(&dialog, "zip-question-long");
        }
        press(&dialog, "Cancel");
        wait_for_the_end(&test);
    }
    assert_eq!(widths[0], widths[1]);
}
