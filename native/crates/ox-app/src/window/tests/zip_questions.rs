// SPDX-License-Identifier: AGPL-3.0-only
//! The question for a name an archive holds already (ARC-032): a file
//! dropped on or pasted into a ZIP, TAR or 7z that has one of its name.

use std::fs;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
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
        assert!(!dialog.is_modal(), "the folder window stays usable");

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

/// Waits until `text` shows in any window.
fn wait_for_text(text: &str) {
    wait_until(text, || {
        gtk::Window::list_toplevels().iter().any(|window| {
            let labels = descendants::<gtk::Label>(window);
            labels
                .iter()
                .any(|label| label.is_mapped() && label.text().contains(text))
        })
    });
}

/// The bytes of `Bundle.zip`.
fn bundle(fixture: &Fixture) -> Vec<u8> {
    fs::read(fixture.path("Bundle.zip")).expect("the archive")
}

/// As in Windows, the folder window can go elsewhere while the question is
/// open, and its tab can be closed: the answer is for the archive it was
/// asked about.
///
/// parity: ARC-032
#[gtk::test]
fn the_answer_is_for_the_archive_asked_about_wherever_the_window_is() {
    for closes_tab in [false, true] {
        let fixture = fixture_with_taken("Bundle.zip", &["report.txt"]);
        let elsewhere = fixture_with_taken("Bundle.zip", &["report.txt"]);
        let test = TestWindow::open(&fixture.uri());
        drop_on(&test, &fixture, &["report.txt"], "Bundle.zip");
        let dialog = question(&test);
        assert!(!dialog.is_modal());
        let (before, other) = (bundle(&fixture), bundle(&elsewhere));
        if closes_tab {
            let asked_in = test.window.imp().session.borrow().active_id().expect("a tab");
            test.activate("new-tab", None);
            test.show(&elsewhere.uri());
            test.window.close_tab(asked_in);
        } else {
            test.window.navigate(&elsewhere.uri()).expect("an address");
            test.wait_for_listing("the other folder");
        }
        assert!(dialog.is_visible(), "the question stays");
        assert_eq!(bundle(&fixture), before);

        press(&dialog, "Copy and Replace");
        wait_until("the archive to change", || bundle(&fixture) != before);
        wait_for_the_end(&test);
        assert_eq!(
            text_in(&fixture, "Bundle.zip", "report.txt"),
            "new text of report.txt"
        );
        assert_eq!(bundle(&elsewhere), other, "the ZIP shown now is left alone");
        assert_eq!(test.window.current_uri(), Some(elsewhere.uri()));
    }
}

/// While the question is open the app changes the archive in no other way:
/// another drop on it, also in a second window, and its new name are
/// refused, and the question stays as it was. Other files can be copied.
///
/// parity: ARC-032, OPS-025
#[gtk::test]
fn the_archive_asked_about_is_in_use() {
    let fixture = fixture_with_taken("Bundle.zip", &["report.txt"]);
    fs::copy(fixture.path("Bundle.zip"), fixture.path("Other.zip")).expect("copied");
    let test = TestWindow::open(&fixture.uri());
    let beside = test.open_beside(&fixture.uri());
    drop_on(&test, &fixture, &["report.txt"], "Bundle.zip");
    let dialog = question(&test);
    let before = bundle(&fixture);
    // The window works as usual with everything else.
    let other = fs::read(fixture.path("Other.zip")).expect("the archive");
    drop_on(&test, &fixture, &["Notes 2.txt"], "Other.zip");
    wait_until("the other archive to change", || {
        fs::read(fixture.path("Other.zip")).is_ok_and(|now| now != other)
    });
    wait_until("the operation to end", || is_enabled(&test, "new-folder"));
    for window in [&test, &beside] {
        drop_on(window, &fixture, &["Notes 2.txt"], "Bundle.zip");
        wait_for_text(crate::window::file_ops::IN_USE);
    }
    assert!(dialog_over(&beside).is_none(), "no second question");
    let renamed = glib::MainContext::default().block_on(test.window.rename_item_at(
        test.window.upcast_ref(),
        &fixture.uri_of("Bundle.zip"),
        "Bundle.zip",
        "Renamed.zip",
        false,
    ));
    assert_eq!(renamed, Err(crate::window::file_ops::IN_USE.to_owned()));
    assert_eq!(bundle(&fixture), before);

    assert!(dialog.is_visible());
    press(&dialog, "Copy and Replace");
    wait_until("the archive to change", || bundle(&fixture) != before);
    wait_for_the_end(&test);
    // It is free again.
    let before = bundle(&fixture);
    drop_on(&beside, &fixture, &["Notes 2.txt"], "Bundle.zip");
    wait_until("the archive to change", || bundle(&fixture) != before);
    wait_for_the_end(&beside);
}

/// An archive that another program renamed, deleted or changed while the
/// question was open is left alone, and the app says so.
///
/// parity: ARC-032
#[gtk::test]
fn an_archive_another_program_changed_is_left_alone() {
    for change in ["renamed", "deleted", "changed"] {
        let fixture = fixture_with_taken("Bundle.zip", &["report.txt"]);
        let test = TestWindow::open(&fixture.uri());
        drop_on(&test, &fixture, &["report.txt"], "Bundle.zip");
        let dialog = question(&test);
        let (zip, moved) = (fixture.path("Bundle.zip"), fixture.path("Moved.zip"));
        let before = bundle(&fixture);
        match change {
            "renamed" => fs::rename(&zip, &moved).expect("renamed"),
            "deleted" => fs::remove_file(&zip).expect("deleted"),
            _ => fs::write(&zip, [&before[..], b"more"].concat()).expect("changed"),
        }
        press(&dialog, "Copy and Replace");
        wait_for_text(crate::window::archive_edit::NOT_CHANGED);
        match change {
            "renamed" => assert_eq!(fs::read(&moved).expect("the archive"), before),
            "deleted" => assert!(!zip.exists()),
            _ => assert_eq!(bundle(&fixture), [&before[..], b"more"].concat()),
        }
    }
}

/// A file that changed while the question was open is asked about again, as
/// it is now; one that is gone changes nothing.
///
/// parity: ARC-032
#[gtk::test]
fn a_file_that_changed_meanwhile_is_asked_about_again() {
    let fixture = fixture_with_taken("Bundle.zip", &["report.txt"]);
    let test = TestWindow::open(&fixture.uri());
    let before = bundle(&fixture);
    drop_on(&test, &fixture, &["report.txt"], "Bundle.zip");
    let first = question(&test);
    fs::write(fixture.path("report.txt"), "another text, and longer").expect("written");
    press(&first, "Copy and Replace");
    wait_until("the second question", || {
        dialog_over(&test).is_some_and(|dialog| dialog != first)
    });
    let second = question(&test);
    assert!(texts(&second).contains(&"Size: 24\u{a0}bytes (larger)".to_owned()));
    assert_eq!(bundle(&fixture), before);

    fs::remove_file(fixture.path("report.txt")).expect("removed");
    press(&second, "Copy and Replace");
    wait_for_text(crate::window::archive_edit::NOT_CHANGED);
    assert_eq!(bundle(&fixture), before);
}

/// Closing the folder window cancels the question over it: it is gone, and
/// the archive is as it was and free for other windows.
///
/// parity: ARC-032
#[gtk::test]
fn closing_the_window_cancels_its_question() {
    let fixture = fixture_with_taken("Bundle.zip", &["a.txt", "b.txt"]);
    let test = TestWindow::open(&fixture.uri());
    let beside = test.open_beside(&fixture.uri());
    let before = bundle(&fixture);
    drop_on(&test, &fixture, &["a.txt", "b.txt"], "Bundle.zip");
    let first = question(&test);
    press(&first, "Copy and Replace");
    wait_until("the second question", || {
        dialog_over(&test).is_some_and(|dialog| dialog != first)
    });
    let second = question(&test);
    test.window.close();
    wait_until("the question to go", || !second.is_visible());
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));
    assert_eq!(bundle(&fixture), before);
    drop_on(&beside, &fixture, &["Notes 2.txt"], "Bundle.zip");
    wait_until("the archive to change", || bundle(&fixture) != before);
    wait_for_the_end(&beside);
}

/// An answer given while the window writes other files is not lost: the
/// question says so and takes the choice again afterwards.
///
/// parity: ARC-032
#[gtk::test]
fn an_answer_waits_for_another_operation() {
    let fixture = fixture_with_taken("Bundle.zip", &["report.txt"]);
    let test = TestWindow::open(&fixture.uri());
    let before = bundle(&fixture);
    drop_on(&test, &fixture, &["report.txt"], "Bundle.zip");
    let dialog = question(&test);
    let operation = test.window.begin_operation("Preparing copy…");
    assert!(operation.is_some());
    press(&dialog, "Copy and Replace");
    wait_until("the question to say so", || {
        dialog
            .error_text()
            .is_some_and(|text| text.starts_with("Another file operation is running."))
    });
    assert!(dialog.is_visible());
    assert_eq!(bundle(&fixture), before);
    test.window.end_operation();
    press(&dialog, "Copy and Replace");
    wait_until("the archive to change", || bundle(&fixture) != before);
    wait_for_the_end(&test);
}
