// SPDX-License-Identifier: AGPL-3.0-only
//! The look every popup shares (ui-spec.md §4.11), on the ones an ordinary
//! user meets most: a window of its own with a title bar over plain text,
//! never a large heading nor a layer that dims the browser window.
//!
//! With `OX_NATIVE_CAPTURE_DIR` set these save `popup-<name>-light.png` and
//! `popup-<name>-dark.png` there.

use std::os::unix::fs::PermissionsExt;

use gtk::glib;
use gtk::prelude::*;
use ox_core::ops::OpsError;

use super::archives::fixture_with_zip;
use super::file_ops_support::open_dialog;
use crate::test_support::harness::{
    capture_in_both_themes, descendants, settle, wait_until, Fixture, TestWindow,
};

/// The popup over `test`'s window, whatever shows it.
fn popup(test: &TestWindow, name: &str) -> gtk::Window {
    let find = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<gtk::Window>().ok())
            .find(|window| {
                window.is_visible() && window.transient_for().as_ref() == Some(test.window.upcast_ref())
            })
    };
    wait_until(name, || find().is_some_and(|window| window.is_mapped()));
    settle();
    find().expect("just found")
}

/// Checks the parts every popup has, saves its pictures and closes it as
/// its close button does: `title` in the title bar, a close button that is
/// no Tab stop, no heading at the old size, and a window that can be moved
/// and blocks only its own, or none.
fn check(test: &TestWindow, name: &str, title: &str) {
    let window = popup(test, name);
    capture_in_both_themes(&window, &format!("popup-{name}"));
    assert_eq!(window.title().as_deref(), Some(title), "{name}");
    // As in Windows, only Delete's questions leave the window usable.
    let is_about_deleting = ["delete-file", "delete-folder", "recycle-file"].contains(&name);
    assert_eq!(window.is_modal(), !is_about_deleting, "{name}");
    assert!(
        window.has_css_class("csd") || window.has_css_class("solid-csd"),
        "{name} has GTK's frame"
    );
    assert!(
        window.child().and_downcast::<gtk::WindowHandle>().is_some(),
        "{name} is dragged by its title bar"
    );
    let shown = |class: &str| {
        descendants::<gtk::Label>(&window)
            .into_iter()
            .find(|label| label.has_css_class(class) && label.is_mapped())
    };
    let caption = shown("dialog-window-title").expect("a title bar");
    assert_eq!(caption.text(), title, "{name}");
    assert!(!caption.layout().is_ellipsized(), "{name} shows its whole title");
    if let Some(heading) = shown("dialog-title") {
        assert!(
            heading
                .ancestor(crate::dialog::DialogFrame::static_type())
                .is_some_and(|frame| frame.has_css_class("main-instruction")),
            "{name} has no heading but a main instruction"
        );
    }
    let close = descendants::<gtk::Button>(&window)
        .into_iter()
        .find(|button| button.has_css_class("close") && button.is_mapped())
        .expect("a close button");
    assert!(!close.is_focusable(), "{name}: no Tab stop, as in Windows");
    close.emit_clicked();
    wait_until("the popup to close", || !window.is_visible());
}

/// "Delete File" and the Rename question, whose places are Windows' own
/// (dialogs.css); their pictures are measured against Windows by script.
#[gtk::test]
fn the_measured_questions_are_captured() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    test.select_named("Notes 2.txt");
    test.activate("delete-permanently", None);
    let window = popup(&test, "delete-file");
    let frame = descendants::<crate::dialog::DialogFrame>(&window).remove(0);
    let size = (WidgetExt::width(&frame), frame.height());
    check(&test, "delete-file", "Delete File");
    test.select_named("Documents");
    test.activate("delete-permanently", None);
    check(&test, "delete-folder", "Delete Folder");
    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        confirm_trash: Some(true),
        ..ox_core::settings::PreferencesUpdate::default()
    });
    test.select_named("Notes 2.txt");
    test.activate("trash", None);
    check(&test, "recycle-file", "Delete File");
    let window = test.window.clone();
    glib::spawn_future_local(async move { window.confirm_extension_change("a.txt", "a.md", false).await });
    let rename = popup(&test, "rename-question");
    capture_in_both_themes(&rename, "popup-rename-question");
    rename.close();
    assert_eq!(size, (480, 180), "482 by 182 with the edge");
}

#[gtk::test]
fn questions_about_files_look_like_windows() {
    let fixture = Fixture::with_files(16);
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    let model = test.window.folder_pane().model();
    model.select_positions(&(0..model.n_items()).collect::<Vec<_>>());
    test.window.open_selection();
    check(&test, "open-many", "Open");

    test.window
        .report_item_not_found(&fixture.uri_of("Holiday plan.txt"));
    check(&test, "item-not-found", "Item Not Found");

    test.window.show_failure(
        "Extraction stopped",
        "The archive “Holiday.zip” is damaged or not complete.",
    );
    check(&test, "extraction-stopped", "OpenXplorer");

    let name = "Quarterly report.txt";
    fixture.write(name);
    let uri = fixture.uri_of(name);
    let window = test.window.clone();
    glib::spawn_future_local(async move {
        let busy = OpsError::PermissionDenied("denied".to_owned());
        window.ask_to_rename_again(&uri, name, false, &busy).await;
    });
    check(&test, "rename-failed", "File Access Denied");

    let window = test.window.clone();
    let (from, to) = (fixture.path("Old"), fixture.path("New"));
    let item = fixture.path(name);
    glib::spawn_future_local(async move { window.offer_to_move_files(&from, &to, vec![item]).await });
    check(&test, "move-files", "Move files");
}

#[gtk::test]
fn archive_dialogs_look_like_windows() {
    let fixture = fixture_with_zip();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    test.select_named("Bundle.zip");
    test.activate("extract-all", None);
    let extract = popup(&test, "extract");
    wait_until("the folder field to have the keyboard", || {
        gtk::prelude::GtkWindowExt::focus(&extract).is_some_and(|focus| focus.is::<gtk::Text>())
    });
    check(&test, "extract", "Extract Bundle.zip");

    let uris = vec![fixture.uri_of("Notes 2.txt")];
    test.window.ask_compress(uris, &fixture.uri(), "Notes 2.txt");
    check(&test, "create-archive", "Create archive");

    let window = test.window.clone();
    glib::spawn_future_local(async move { window.ask_archive_password("Bundle.zip", false).await });
    check(&test, "password", "Password needed");
}

#[gtk::test]
fn questions_about_the_app_look_like_windows() {
    let fixture = Fixture::standard();
    let program = fixture.path("Install tool");
    std::fs::write(&program, b"#!/bin/sh\n").expect("a script");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");

    test.change_preferences(&ox_core::settings::PreferencesUpdate {
        ask_to_run_programs: Some(true),
        confirm_close_tabs: Some(true),
        ..ox_core::settings::PreferencesUpdate::default()
    });
    let position = test.position_of("Install tool");
    test.window.activate_item(position);
    check(&test, "run-program", "Open File - Security Warning");

    test.window
        .add_tab(&fixture.uri_of("Documents"))
        .expect("a folder");
    test.wait_for_listing("the second tab");
    test.window.close();
    check(&test, "close-tabs", "OpenXplorer");
}

#[gtk::test]
fn the_first_start_looks_like_windows() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the folder");
    test.context.mark_first_start();
    assert!(test.window.offer_first_start_choice());
    let dialog = open_dialog(&test);
    assert_eq!(
        dialog.title_text(),
        "How should OpenXplorer look and work?",
        "the question stays"
    );
    check(&test, "first-start", "OpenXplorer");
}
