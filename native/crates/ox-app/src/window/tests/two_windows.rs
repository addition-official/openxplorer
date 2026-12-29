// SPDX-License-Identifier: AGPL-3.0-only
//! Two windows working in one folder at once (OPS-024, OPS-025): a real
//! copy, held to 10 MiB a second, runs in the first.

use std::cell::Cell;
use std::fs;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::PreferencesUpdate;
use ox_core::transfer::TransferMode;

use super::file_ops_support::{name_editor, require_private_trash, select_names};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::file_ops::IncomingItems;

const REFUSED: &str = "Wait for the operation using these files or folders to finish.";
/// So large that its copy still runs when all else here is done.
const LARGE: u64 = 1 << 30;

/// A file of [`LARGE`] bytes, which takes no room of its own.
fn write_large(path: &std::path::Path) {
    let file = fs::File::create(path).expect("a large file");
    file.set_len(LARGE).expect("its size");
}

/// Copies or moves `uris` into `folder` in the window of `test`; whether it
/// has ended.
fn transfer(test: &TestWindow, mode: TransferMode, uris: &[String], folder: &str) -> Rc<Cell<bool>> {
    let ended = Rc::new(Cell::new(false));
    let (window, done) = (test.window.clone(), Rc::clone(&ended));
    let incoming = IncomingItems {
        mode,
        uris: uris.to_vec(),
        destination_folder: folder.to_owned(),
    };
    glib::spawn_future_local(async move {
        window.transfer_with_conflicts(incoming).await;
        done.set(true);
    });
    ended
}

/// The staging folders in `folder`.
fn staging(folder: &std::path::Path) -> usize {
    let items = fs::read_dir(folder).expect("the folder");
    let names = items.flatten().map(|item| item.file_name());
    names
        .filter(|name| name.to_string_lossy().starts_with(".winspace-"))
        .count()
}

/// While one window copies into a folder, another one may copy, move and
/// delete other files there, as in Windows Explorer; the name being written
/// and the folder itself, or one around it, are refused. Cancel of the copy
/// then removes what it had written and nothing else.
///
/// parity: OPS-024, OPS-025
#[gtk::test]
fn another_window_works_in_the_folder_a_copy_writes_into() {
    require_private_trash();
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("Outer/Target")).expect("folders");
    fs::create_dir_all(fixture.path("From")).expect("a folder");
    write_large(&fixture.path("large.bin"));
    fixture.write("From/large.bin");
    fixture.write("From/copied.bin");
    fixture.write("From/moved.txt");
    fixture.write("Outer/Target/old.txt");
    let (target, into) = (fixture.path("Outer/Target"), fixture.uri_of("Outer/Target"));
    let first = TestWindow::open(&fixture.uri());
    first.change_preferences(&PreferencesUpdate {
        copy_speed_limit_mib: Some(10),
        ..PreferencesUpdate::default()
    });
    let second = first.open_beside(&into);
    second.wait_for_listing("the target");

    let large = transfer(&first, TransferMode::Copy, &[fixture.uri_of("large.bin")], &into);
    wait_until("the copy to write", || staging(&target) == 1);

    // Other files, of both kinds.
    for (mode, name) in [
        (TransferMode::Copy, "copied.bin"),
        (TransferMode::Move, "moved.txt"),
    ] {
        let from = fixture.uri_of(&format!("From/{name}"));
        let ended = transfer(&second, mode, &[from], &into);
        wait_until("the other window's transfer", || ended.get());
        assert!(target.join(name).is_file(), "{name}");
    }
    assert!(!fixture.path("From/moved.txt").exists());
    wait_until("both in the list", || {
        ["copied.bin", "moved.txt", "old.txt"]
            .iter()
            .all(|name| second.names().contains(&(*name).to_owned()))
    });
    select_names(&second, &["old.txt"]);
    second.activate("trash", None);
    wait_until("the unrelated file to go", || !target.join("old.txt").exists());

    // The name being written.
    second.window.show_message("");
    let same = transfer(
        &second,
        TransferMode::Copy,
        &[fixture.uri_of("From/large.bin")],
        &into,
    );
    wait_until("the refusal", || same.get());
    assert_eq!(second.window.shown_message(), REFUSED);
    second.window.show_message("");
    select_names(&second, &["copied.bin"]);
    second.activate("rename", None);
    let field = name_editor(&second);
    field.set_text("large.bin");
    field.emit_activate();
    wait_until("the refusal of the name", || {
        second.window.shown_message() == REFUSED
    });
    assert!(target.join("copied.bin").is_file());

    // The folder itself, and the one around it.
    for (folder, name) in [("Outer", "Target"), ("", "Outer")] {
        let folder = if folder.is_empty() {
            fixture.uri()
        } else {
            fixture.uri_of(folder)
        };
        second.window.navigate(&folder).expect("a folder");
        second.wait_for_listing("the folder around");
        for command in ["trash", "rename"] {
            second.window.show_message("");
            select_names(&second, &[name]);
            second.activate(command, None);
            if command == "rename" {
                let field = name_editor(&second);
                field.set_text("Elsewhere");
                field.emit_activate();
            }
            wait_until(&format!("the refusal of {command} {name}"), || {
                second.window.shown_message() == REFUSED
            });
            assert!(target.is_dir(), "{command} {name}");
        }
    }

    assert!(!large.get(), "the copy still runs");
    first.window.cancel_operation();
    wait_until("the copy to end", || large.get());
    assert_eq!(staging(&target), 0, "nothing of it is left");
    let mut left: Vec<_> = fs::read_dir(&target)
        .expect("the target")
        .flatten()
        .map(|item| item.file_name().into_string().expect("a name"))
        .collect();
    left.sort();
    assert_eq!(left, ["copied.bin", "moved.txt"], "the other window's files");
    let source = fs::metadata(fixture.path("large.bin")).expect("the original");
    assert_eq!(source.len(), LARGE);
}

/// Cancel in the other window leaves the copy of the first alone, which
/// ends whole.
///
/// parity: OPS-025
#[gtk::test]
fn cancel_in_one_window_leaves_the_other_windows_copy() {
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("Target")).expect("a folder");
    let contents: Vec<u8> = (0..=250).cycle().take(40 << 20).collect();
    fs::write(fixture.path("kept.bin"), &contents).expect("a file");
    write_large(&fixture.path("cancelled.bin"));
    let (target, into) = (fixture.path("Target"), fixture.uri_of("Target"));
    let first = TestWindow::open(&fixture.uri());
    first.change_preferences(&PreferencesUpdate {
        copy_speed_limit_mib: Some(10),
        ..PreferencesUpdate::default()
    });
    let second = first.open_beside(&fixture.uri());
    second.wait_for_listing("the folder");
    let kept = transfer(&first, TransferMode::Copy, &[fixture.uri_of("kept.bin")], &into);
    let cancelled = transfer(
        &second,
        TransferMode::Copy,
        &[fixture.uri_of("cancelled.bin")],
        &into,
    );
    wait_until("both to write", || staging(&target) == 2);

    second.window.cancel_operation();
    wait_until("the second copy to end", || cancelled.get());
    assert!(!kept.get(), "the first still runs");
    assert_eq!(staging(&target), 1, "its own staging folder");
    wait_until("the first copy to end", || kept.get());
    assert_eq!(fs::read(target.join("kept.bin")).expect("copied"), contents);
    assert!(!target.join("cancelled.bin").exists());
    assert_eq!(staging(&target), 0);
}
