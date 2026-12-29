// SPDX-License-Identifier: AGPL-3.0-only
//! What the file list's menus offer for pictures and for several files, as
//! Windows 11 lists them: Set as desktop background, Rotate right and
//! Rotate left, Add to Favorites for several files, and no Open for files
//! of different types.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk_pixbuf, gio};
use ox_core::integration::{PLASMA_SHELL_INTERFACE, PLASMA_SHELL_PATH};

use super::context_menus::position_of;
use super::file_ops_support::select_names;
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::test_support::pictures::png_sized;
use crate::test_support::portal::session_connection;
use crate::window::share::NO_PORTAL;

/// The labels of the menu a right-click on `name` opens, which keeps a
/// selection it is in.
fn menu_on(test: &TestWindow, name: &str) -> Vec<String> {
    test.window.right_click(Some(position_of(test, name)));
    let menu = test.window.context_menu();
    wait_until("the menu", || menu.is_visible());
    let labels = menu.items_labels();
    menu.popdown();
    wait_until("the menu to close", || !menu.is_visible());
    labels
}

fn has(labels: &[String], label: &str) -> bool {
    labels.iter().any(|shown| shown == label)
}

/// parity: CMD-028, HOME-032
#[gtk::test]
fn a_picture_in_the_file_list_rotates_and_a_text_file_does_not() {
    let fixture = Fixture::standard();
    for name in ["Harbour.png", "Pier.png"] {
        fs::write(fixture.path(name), png_sized(30, 10, 0x0012_3456)).expect("a PNG");
    }
    let test = TestWindow::open(&fixture.uri());
    let labels = menu_on(&test, "Harbour.png");
    let at = |label: &str| labels.iter().position(|shown| shown == label);
    assert!(at("Rotate right").is_some(), "{labels:?}");
    assert_eq!(at("Rotate left"), at("Rotate right").map(|at| at + 1));
    assert!(
        !has(&labels, "Set as desktop background"),
        "nobody can set it here: {labels:?}"
    );
    assert!(!has(&menu_on(&test, "Notes 2.txt"), "Rotate right"));

    let size = |name: &str| {
        gdk_pixbuf::Pixbuf::from_file(fixture.path(name)).map(|picture| (picture.width(), picture.height()))
    };
    select_names(&test, &["Harbour.png", "Pier.png"]);
    assert!(has(&menu_on(&test, "Harbour.png"), "Rotate right"));
    test.activate("rotate-right", None);
    for name in ["Harbour.png", "Pier.png"] {
        wait_until("the picture turned", || {
            size(name).is_ok_and(|size| size == (10, 30))
        });
    }

    // A read-only picture stays as it is, and the window says why.
    let harbour = fixture.path("Harbour.png");
    fs::set_permissions(&harbour, fs::Permissions::from_mode(0o444)).expect("read-only");
    let before = fs::read(&harbour).expect("the picture");
    select_names(&test, &["Harbour.png"]);
    test.activate("rotate-left", None);
    wait_until("the reason", || {
        test.window.shown_message().contains("The file is read-only.")
    });
    assert_eq!(fs::read(&harbour).expect("the picture"), before);

    // One in a folder that takes no new file is not read-only itself. Root
    // may write there all the same.
    fs::set_permissions(&harbour, fs::Permissions::from_mode(0o644)).expect("writable");
    let folder = fixture.path("");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).expect("no new files");
    let may_write = fs::write(folder.join("probe"), "").is_ok();
    if !may_write {
        test.window.show_message("");
        select_names(&test, &["Harbour.png"]);
        test.activate("rotate-left", None);
        wait_until("the other reason", || !test.window.shown_message().is_empty());
    }
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("as before");
    if !may_write {
        assert_eq!(
            test.window.shown_message(),
            "Could not rotate Harbour.png: Access is denied."
        );
    }
    assert_eq!(fs::read(&harbour).expect("the picture"), before);
}

/// On KDE Plasma, whose portal may have no Wallpaper interface, the entry
/// shows and Plasma's shell is asked with the picture's address.
///
/// parity: CMD-028
#[gtk::test]
fn plasma_sets_the_background_where_the_portal_cannot() {
    let fixture = Fixture::standard();
    fs::write(
        fixture.path("Harbour's \"view\".png"),
        png_sized(30, 10, 0x0012_3456),
    )
    .expect("a PNG");
    let test = TestWindow::open(&fixture.uri());
    let name = "Harbour's \"view\".png";

    let connection = session_connection();
    let node = gio::DBusNodeInfo::for_xml(&format!(
        "<node><interface name='{PLASMA_SHELL_INTERFACE}'><method name='evaluateScript'>\
         <arg type='s' direction='in'/><arg type='s' direction='out'/></method></interface></node>"
    ))
    .expect("valid XML");
    let scripts = Rc::new(RefCell::new(Vec::<String>::new()));
    let asked = Rc::clone(&scripts);
    let registration = connection
        .register_object(
            PLASMA_SHELL_PATH,
            &node.lookup_interface(PLASMA_SHELL_INTERFACE).expect("declared"),
        )
        .method_call(move |_, _, _, _, _, parameters, invocation| {
            asked
                .borrow_mut()
                .push(parameters.child_value(0).get().unwrap_or_default());
            invocation.return_value(Some(&(String::new(),).to_variant()));
        })
        .build()
        .expect("exported");
    let shell = connection.unique_name().expect("a name").to_string();
    test.window.imp().share.plasma.replace(Some(shell));
    test.window.follow_share_service(NO_PORTAL);
    wait_until("Plasma to be found", || test.window.background_setter().is_some());

    let labels = menu_on(&test, name);
    assert!(has(&labels, "Set as desktop background"), "{labels:?}");
    assert!(!has(&menu_on(&test, "Notes 2.txt"), "Set as desktop background"));
    select_names(&test, &[name]);
    test.activate("set-as-background", None);
    wait_until("Plasma to be asked", || !scripts.borrow().is_empty());
    let script = scripts.borrow()[0].clone();
    assert!(script.contains("org.kde.image"), "{script}");
    assert!(script.contains("%22view%22.png\""), "{script}");
    assert!(test.shown_dialog().is_none());
    connection.unregister_object(registration).expect("unexported");
}

/// Several files are added to Favorites, and removed again, together; files
/// of different types have no Open.
///
/// parity: CMD-010, HOME-014
#[gtk::test]
fn several_files_join_favorites_together_and_mixed_types_have_no_open() {
    let fixture = Fixture::standard();
    fs::write(fixture.path("Contacts.csv"), "a,b\n").expect("a file");
    let test = TestWindow::open(&fixture.uri());
    let names = ["Notes 2.txt", "Notes 10.txt"];
    select_names(&test, &names);
    let labels = menu_on(&test, "Notes 2.txt");
    assert!(
        has(&labels, "Open") && has(&labels, "Add to Favorites"),
        "{labels:?}"
    );
    let menu = test.window.context_menu();
    test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
    wait_until("the menu", || menu.is_visible());
    menu.click_row("Add to Favorites");
    let favorites = || test.context.settings_data().preferences.favorites;
    wait_until("both to be favorites", || favorites().len() == 2);
    for name in names {
        assert!(test
            .window
            .is_favorite(&gio::File::for_path(fixture.path(name)).uri()));
    }
    assert!(has(&menu_on(&test, "Notes 2.txt"), "Remove from Favorites"));

    select_names(&test, &["Notes 2.txt", "Contacts.csv"]);
    let labels = menu_on(&test, "Contacts.csv");
    assert!(!has(&labels, "Open"), "{labels:?}");
    assert!(
        has(&labels, "Add to Favorites"),
        "one is not a favorite yet: {labels:?}"
    );
    select_names(&test, &["Notes 2.txt", "Documents"]);
    assert!(
        !has(&menu_on(&test, "Notes 2.txt"), "Add to Favorites"),
        "a folder"
    );
}
