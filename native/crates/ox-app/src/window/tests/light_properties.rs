// SPDX-License-Identifier: AGPL-3.0-only
//! Settings' "Always show Properties in light colors": Properties and the
//! windows opened from them are light while the app is dark.

use gtk::prelude::*;
use ox_core::settings::{PreferencesUpdate, Theme};

use super::file_ops_support::select_names;
use crate::properties::PropertiesWindow;
use crate::test_support::harness::{
    descendants, skin, wait_for_frames, wait_until, Fixture, TestWindow, ThemeGuard,
};
use crate::theme::Skin;

/// How bright `widget`'s text is drawn, from 0 for black to 1.
fn brightness(widget: &impl IsA<gtk::Widget>) -> f32 {
    let color = widget.color();
    (color.red() + color.green() + color.blue()) / 3.0
}

/// Every label and field in `window` that shows on its page is dark text,
/// as on a light page, but in a selected row.
fn assert_dark_text(window: &impl IsA<gtk::Widget>, what: &str) {
    let labels = descendants::<gtk::Label>(window).into_iter().map(Cast::upcast);
    let fields = descendants::<gtk::Text>(window).into_iter().map(Cast::upcast);
    let mut seen = 0;
    for text in labels.chain(fields).collect::<Vec<gtk::Widget>>() {
        let is_selected = std::iter::successors(Some(text.clone()), WidgetExt::parent)
            .any(|widget| widget.state_flags().contains(gtk::StateFlags::SELECTED));
        if !text.is_mapped() || is_selected {
            continue;
        }
        seen += 1;
        assert!(
            brightness(&text) < 0.66,
            "{what}: {text:?} is {}",
            brightness(&text)
        );
    }
    assert!(seen > 2, "{what} shows text");
}

/// A dark window on `fixture` with the setting `light`.
fn dark_window(fixture: &Fixture, light: bool) -> TestWindow {
    skin().set_theme(Theme::Dark);
    let test = TestWindow::open(&fixture.uri());
    test.change_preferences(&PreferencesUpdate {
        light_properties: Some(light),
        ..PreferencesUpdate::default()
    });
    test
}

fn properties(test: &TestWindow, name: &str) -> PropertiesWindow {
    select_names(test, &[name]);
    test.activate("properties", None);
    let window = test.wait_for_properties(&format!("{name} Properties"));
    wait_for_frames(&window, 3);
    window
}

/// Off, as it comes, Properties follow the dark theme.
///
/// parity: PROP-042
#[gtk::test]
fn properties_follow_the_theme_by_default() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = dark_window(&fixture, false);
    let window = properties(&test, "Documents");
    let label = descendants::<gtk::Label>(&window)
        .into_iter()
        .find(|label| label.text().starts_with("Location"))
        .expect("a label");
    assert!(brightness(&label) > 0.66, "light text on dark");
}

/// On, every tab, and the dialogs opened from them, are light; the
/// browsing window stays dark, and the window keeps its size.
///
/// parity: PROP-042
#[gtk::test]
fn properties_and_their_dialogs_are_light_in_the_dark_theme() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = dark_window(&fixture, true);
    let window = properties(&test, "Documents");
    for name in ["general", "sharing", "security", "versions", "customize"] {
        window.select_tab(name);
        wait_for_frames(&window, 3);
        assert_dark_text(&window, name);
    }
    assert_eq!(window.height(), PropertiesWindow::HEIGHT);
    let status = test.window.status_bar();
    let count = descendants::<gtk::Label>(status)
        .into_iter()
        .next()
        .expect("a count");
    assert!(brightness(&count) > 0.5, "the browsing window stays dark");

    for (tab, button) in [
        ("security", "Edit..."),
        ("security", "Advanced"),
        ("customize", "Change Icon..."),
    ] {
        window.select_tab(tab);
        wait_until(button, || press(&window, button));
        let opened = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
                .find(|other| {
                    other.transient_for().as_ref() == Some(window.upcast_ref()) && other.is_mapped()
                })
        };
        wait_until("the dialog", || opened().is_some());
        let dialog = opened().expect("the dialog");
        wait_for_frames(&dialog, 3);
        assert_dark_text(&dialog, button);
        dialog.close();
        wait_until("the dialog to close", || opened().is_none());
    }
}

/// Presses the button labelled `label`, if it can be pressed now.
fn press(window: &PropertiesWindow, label: &str) -> bool {
    let button = descendants::<gtk::Button>(window).into_iter().find(|button| {
        let shown = descendants::<gtk::Label>(button);
        button.is_sensitive() && button.is_mapped() && shown.iter().any(|text| text.text() == label)
    });
    if let Some(button) = &button {
        button.emit_clicked();
    }
    button.is_some()
}

/// The skin needs no light copy before a window asks for one.
///
/// parity: PROP-042
#[gtk::test]
fn a_skin_without_a_display_lights_nothing() {
    let window = gtk::Window::new();
    Skin::detached().draw_light(&window);
    assert!(!window.has_css_class("ox-light"));
}
