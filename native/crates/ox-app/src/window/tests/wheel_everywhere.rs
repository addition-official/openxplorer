// SPDX-License-Identifier: AGPL-3.0-only
//! "Smooth scrolling with the mouse wheel" (VIEW-078) outside the folder
//! lists, with a real wheel (`wheel_glide.rs` of the app): with the setting
//! on a notch glides to the place GTK's jump goes to, with it off it jumps,
//! and what takes the wheel for itself still does.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::PreferencesUpdate;

use super::right_drag::PROBE;
use crate::settings_page::{Category, SettingsView};
use crate::test_support::harness::{
    descendants, put_away, wait_for, wait_for_frames, wait_until, Fixture, TestWindow,
};
use crate::test_support::pointer::{screen_point, Button, Pointer};

/// Longer than a glide takes, and a part of one.
const OVER: Duration = Duration::from_millis(350);
const PART: Duration = Duration::from_millis(45);
/// How long GTK springs back from an end it was turned against.
const SPRINGS_BACK: Duration = Duration::from_millis(1200);

fn choose(test: &TestWindow, smooth: bool) {
    test.change_preferences(&PreferencesUpdate {
        smooth_wheel_scrolling: Some(smooth),
        ..PreferencesUpdate::default()
    });
}

fn flick(pointer: &mut Pointer, notches: i32) {
    let button = if notches < 0 {
        Button::WheelUp
    } else {
        Button::WheelDown
    };
    for _ in 0..notches.abs() {
        pointer.press(button);
        pointer.release(button);
    }
}

/// How far `scroller` scrolls down.
fn furthest(scroller: &gtk::ScrolledWindow) -> f64 {
    let adjustment = scroller.vadjustment();
    adjustment.upper() - adjustment.page_size()
}

/// The area inside `widget` that scrolls down furthest.
fn longest(widget: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let find = || {
        descendants::<gtk::ScrolledWindow>(widget)
            .into_iter()
            .filter(|scroller| scroller.is_mapped() && furthest(scroller) > 1.0)
            .max_by(|one, other| furthest(one).total_cmp(&furthest(other)))
    };
    wait_until("something that scrolls", || find().is_some());
    let found = find().expect("it was there");
    wait_for_frames(&found, 6);
    found
}

/// Puts the pointer on `widget`, `down` of its height from its top.
fn point_at(pointer: &mut Pointer, widget: &impl IsA<gtk::Widget>, down: f64) {
    let widget = widget.as_ref();
    let place = (
        f64::from(widget.width()) / 2.0,
        (f64::from(widget.height()) * down).round(),
    );
    let (x, y) = screen_point(pointer, widget, place, PROBE);
    pointer.move_to(x - 1, y);
    pointer.move_to(x, y);
    wait_for_frames(widget, 3);
}

/// The places `scroller` is drawn at from now on, each once.
fn drawn(scroller: &gtk::ScrolledWindow) -> Rc<RefCell<Vec<f64>>> {
    let adjustment = scroller.vadjustment();
    let places = Rc::new(RefCell::new(vec![adjustment.value()]));
    let clock = scroller.frame_clock().expect("the window draws");
    let seen = Rc::clone(&places);
    clock.connect_after_paint(move |_| {
        let mut seen = seen.borrow_mut();
        if seen.last() != Some(&adjustment.value()) {
            seen.push(adjustment.value());
        }
    });
    places
}

/// The places `scroller` is drawn at for each of `turns` from its top, the
/// pointer `down` of its height from there. GTK finds what a set place put
/// under the pointer only once that moves, and on X11 the first notch in a
/// new window scrolls nothing.
fn places(pointer: &mut Pointer, scroller: &gtk::ScrolledWindow, down: f64, turns: &[i32]) -> Vec<Vec<f64>> {
    point_at(pointer, scroller, down);
    flick(pointer, 1);
    wait_for(OVER);
    scroller.vadjustment().set_value(0.0);
    wait_for(OVER);
    point_at(pointer, scroller, down);
    turns
        .iter()
        .map(|turn| {
            let places = drawn(scroller);
            flick(pointer, *turn);
            wait_for(OVER);
            if *turn > 6 {
                // GTK's jump against the end springs back for a while.
                wait_for(SPRINGS_BACK);
            }
            let places = places.borrow().clone();
            places
        })
        .collect()
}

/// Checks `scroller`, whose middle is under the pointer: off it jumps, on
/// it glides to the same places, never past the end, and off again it jumps
/// as before.
fn check(test: &TestWindow, pointer: &mut Pointer, scroller: &gtk::ScrolledWindow, what: &str) {
    check_with(test, pointer, scroller, what, 40);
}

/// [`check`] with `quick` notches at once.
fn check_with(
    test: &TestWindow,
    pointer: &mut Pointer,
    scroller: &gtk::ScrolledWindow,
    what: &str,
    quick: i32,
) {
    let ends = |turns: &[Vec<f64>]| -> Vec<f64> {
        turns.iter().filter_map(|places| places.last().copied()).collect()
    };
    let turns = [1, quick, -1];
    let same = |one: &[f64], other: &[f64]| {
        one.len() == other.len()
            && one
                .iter()
                .zip(other)
                .all(|(one, other)| (one - other).abs() < 1.0)
    };
    choose(test, false);
    let jumped = places(pointer, scroller, 0.5, &turns);
    assert_eq!(
        jumped[0].len(),
        2,
        "{what} jumps with the setting off: {jumped:?}"
    );
    choose(test, true);
    let glided = places(pointer, scroller, 0.5, &turns);
    assert!(
        glided[0].len() > 3 && glided[2].len() > 3,
        "{what} glides: {glided:?}"
    );
    assert!(
        same(&ends(&glided), &ends(&jumped)),
        "{what}: {glided:?}, jumped {jumped:?}"
    );
    assert!(
        glided[1].windows(2).all(|pair| pair[1] > pair[0]),
        "{what} goes on only: {glided:?}"
    );
    assert!(
        glided
            .iter()
            .flatten()
            .all(|place| *place <= furthest(scroller) + 0.01),
        "{what} never goes past the end: {glided:?}"
    );
    choose(test, false);
    let again = places(pointer, scroller, 0.5, &turns);
    assert_eq!(again[0].len(), 2, "{what} jumps again: {again:?}");
    assert!(
        same(&ends(&again), &ends(&jumped)),
        "{what}: {again:?}, before {jumped:?}"
    );
}

/// Settings glides, also a page opened while the setting is on already.
///
/// parity: VIEW-078
#[gtk::test]
fn settings_glides() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let mut pointer = Pointer::connect();
    for category in [Category::Appearance, Category::FilesAndFolders] {
        test.window.open_settings(Some(SettingsView::Category(category)));
        wait_for(OVER);
        let page = longest(&test.window.imp().settings_page.get());
        point_at(&mut pointer, &page, 0.5);
        check(&test, &mut pointer, &page, "Settings");
    }
}

/// The navigation pane and the folder tree under it glide.
///
/// parity: VIEW-078
#[gtk::test]
fn the_navigation_pane_glides() {
    let fixture = Fixture::empty();
    for folder in 0..60 {
        std::fs::create_dir(fixture.path(&format!("Folder {folder}"))).expect("a folder");
    }
    let test = TestWindow::open(&fixture.uri());
    test.window.set_default_size(1000, 420);
    let mut pointer = Pointer::connect();
    wait_for_frames(&test.window, 4);
    let list = test.window.sidebar().list().clone();
    let places = list
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("the pane scrolls");
    wait_until("the pane to be too short", || furthest(&places) > 20.0);
    point_at(&mut pointer, &places, 0.5);
    check(&test, &mut pointer, &places, "the navigation pane");
    test.activate("folder-tree", None);
    let tree = test.window.folder_tree().clone();
    // Open down to the folder shown, inside the many of this one.
    test.activate("folder-tree-option", Some("expand-to-current"));
    test.show(&fixture.uri_of("Folder 30"));
    wait_until("the folder tree", || tree.is_mapped());
    let tree = longest(&tree);
    // Not as far as its end, which moves as folders beside the test's come
    // and go. GTK keeps a list at whole pixels: after so many notches a
    // glide that kept the fractions would end pixels further.
    check_with(&test, &mut pointer, &tree, "the folder tree", 20);
}

/// Both parts of Help glide.
///
/// parity: VIEW-078
#[gtk::test]
fn help_glides() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let mut pointer = Pointer::connect();
    test.window.show_help();
    let help = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .find(|window| window.has_css_class("ox-help") && window.is_mapped())
            .and_downcast::<gtk::Window>()
    };
    wait_until("Help", || help().is_some());
    let help = help().expect("Help is open");
    let page = longest(&help);
    point_at(&mut pointer, &page, 0.5);
    check(&test, &mut pointer, &page, "Help");
    put_away(&help);
}

/// The preview pane glides over a text and over a table.
///
/// parity: VIEW-078
#[gtk::test]
fn the_preview_pane_glides() {
    let fixture = Fixture::empty();
    let lines = "A line of a text\n".repeat(400);
    std::fs::write(fixture.path("text.txt"), lines).expect("a text");
    let rows = "1,maple,larch\n".repeat(400);
    std::fs::write(fixture.path("table.csv"), rows).expect("a table");
    let test = super::geometry::laid_out_with_details_pane(&fixture.uri());
    test.activate("preview-pane", None);
    let mut pointer = Pointer::connect();
    for name in ["text.txt", "table.csv"] {
        test.select_named(name);
        wait_for(OVER);
        let page = longest(&test.window.imp().details_pane.get());
        point_at(&mut pointer, &page, 0.5);
        check(&test, &mut pointer, &page, name);
    }
}

/// A window with a long page that holds what takes the wheel for itself.
struct Page {
    window: gtk::Window,
    outer: gtk::ScrolledWindow,
    inner: gtk::ScrolledWindow,
    short: gtk::ScrolledWindow,
    number: gtk::SpinButton,
    slider: gtk::Scale,
    choice: gtk::DropDown,
}

impl Page {
    fn open() -> Self {
        let tall = |height: i32| gtk::Box::builder().height_request(height).build();
        let area = |height: i32| {
            gtk::ScrolledWindow::builder()
                .child(&tall(height))
                .height_request(120)
                .build()
        };
        let (inner, short) = (area(600), area(40));
        let number = gtk::SpinButton::with_range(0.0, 100.0, 1.0);
        let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 1.0);
        let names: Vec<String> = (0..80).map(|name| format!("Choice {name}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let choice = gtk::DropDown::from_strings(&names);
        let page = gtk::Box::new(gtk::Orientation::Vertical, 6);
        page.append(&inner);
        page.append(&short);
        page.append(&number);
        page.append(&slider);
        page.append(&choice);
        page.append(&tall(3000));
        let outer = gtk::ScrolledWindow::builder().child(&page).build();
        let window = gtk::Window::builder()
            .child(&outer)
            .default_width(400)
            .default_height(600)
            .build();
        window.present();
        wait_until("the page", || window.is_active() && furthest(&outer) > 0.0);
        wait_for_frames(&window, 4);
        Self {
            window,
            outer,
            inner,
            short,
            number,
            slider,
            choice,
        }
    }

    fn at(&self) -> f64 {
        self.outer.vadjustment().value()
    }
}

/// An inner area takes the wheel, also at its end, and one with nothing to
/// scroll leaves it to the page; number boxes and sliders keep it; Ctrl and
/// Shift with the wheel stay GTK's.
///
/// parity: VIEW-078
#[gtk::test]
fn what_takes_the_wheel_for_itself_still_does() {
    let test = TestWindow::open(&Fixture::standard().uri());
    let mut pointer = Pointer::connect();
    let page = Page::open();
    point_at(&mut pointer, &page.short, 0.5);
    // What each turn does with the setting off, then on.
    let mut turns = |smooth: bool| -> Vec<(String, i64)> {
        choose(&test, smooth);
        let mut seen = Vec::new();
        let mut note = |what: &str, value: f64| {
            #[expect(clippy::cast_possible_truncation, reason = "a small place")]
            seen.push((what.to_owned(), value.round() as i64));
        };
        let reset = || {
            page.outer.vadjustment().set_value(0.0);
            page.inner.vadjustment().set_value(0.0);
            page.number.set_value(50.0);
            page.slider.set_value(50.0);
            wait_for(OVER);
        };
        reset();
        point_at(&mut pointer, &page.inner, 0.5);
        flick(&mut pointer, 1);
        wait_for(OVER);
        note("the inner area", page.inner.vadjustment().value());
        flick(&mut pointer, 40);
        wait_for(OVER);
        note("the inner area at its end", page.inner.vadjustment().value());
        note("the page around it", page.at());
        reset();
        point_at(&mut pointer, &page.short, 0.5);
        flick(&mut pointer, 1);
        wait_for(OVER);
        note("the page over a short area", page.at());
        reset();
        for (what, widget) in [
            ("a number box", page.number.upcast_ref::<gtk::Widget>()),
            ("a slider", page.slider.upcast_ref()),
        ] {
            point_at(&mut pointer, widget, 0.5);
            flick(&mut pointer, 1);
            wait_for(OVER);
            note(what, page.at());
        }
        note("the number", page.number.value());
        note("the slider", page.slider.value());
        for key in [gdk::Key::Control_L, gdk::Key::Shift_L] {
            reset();
            point_at(&mut pointer, &page.short, 0.5);
            pointer.hold_key(key);
            flick(&mut pointer, 1);
            // GTK's way: at once, not gliding.
            wait_for(PART);
            pointer.let_go_key(key);
            note("with a key", page.at());
            wait_for(OVER);
            note("and later", page.at());
        }
        seen
    };
    let off = turns(false);
    assert_eq!(turns(true), off);
    assert!(off[0].1 > 0 && off[2].1 == 0 && off[3].1 > 0, "{off:?}");
    put_away(&page.window);
}

/// Quick notches add up, one back turns the page round at once, and a click
/// or the page put elsewhere ends the glide.
///
/// parity: VIEW-078
#[gtk::test]
fn notches_add_up_turn_round_and_end_with_a_click() {
    let test = TestWindow::open(&Fixture::standard().uri());
    let mut pointer = Pointer::connect();
    let page = Page::open();
    point_at(&mut pointer, &page.short, 0.5);
    choose(&test, false);
    let jumped = places(&mut pointer, &page.outer, 0.9, &[6]);
    let far = *jumped[0].last().expect("a place");
    choose(&test, true);
    page.outer.vadjustment().set_value(0.0);
    wait_for(OVER);
    page.outer.vadjustment().set_value(500.0);
    // Over the empty rest of the page, which moves nothing under the wheel.
    point_at(&mut pointer, &page.outer, 0.9);
    let seen = drawn(&page.outer);
    for _ in 0..6 {
        flick(&mut pointer, 1);
        wait_for(PART);
    }
    wait_for(OVER);
    let seen = seen.borrow().clone();
    assert!((page.at() - 500.0 - far).abs() < 1.0, "{seen:?}, jumped {far}");
    assert!(seen.windows(2).all(|pair| pair[1] > pair[0]), "{seen:?}");

    flick(&mut pointer, 8);
    wait_for(PART);
    let seen = drawn(&page.outer);
    flick(&mut pointer, -1);
    wait_for(OVER);
    let seen = seen.borrow().clone();
    let on = seen.windows(2).filter(|pair| pair[1] > pair[0]).count();
    assert!(on <= 1, "it turned round at once: {seen:?}");

    for what in ["a click", "a place set"] {
        flick(&mut pointer, 4);
        if what == "a click" {
            pointer.press(Button::Primary);
            pointer.release(Button::Primary);
        } else {
            page.outer.vadjustment().set_value(900.0);
        }
        wait_for_frames(&page.window, 3);
        let at = page.at();
        wait_for(OVER);
        assert!((page.at() - at).abs() < 0.01, "{what} ends it");
    }
    assert!((page.at() - 900.0).abs() < 0.01);
    put_away(&page.window);
}

/// The long list a drop-down box opens glides, though GTK keeps the wheel
/// over it from the window.
///
/// parity: VIEW-078
#[gtk::test]
fn the_list_of_a_drop_down_box_glides() {
    let test = TestWindow::open(&Fixture::standard().uri());
    let mut pointer = Pointer::connect();
    let page = Page::open();
    point_at(&mut pointer, &page.choice, 0.5);
    pointer.press(Button::Primary);
    pointer.release(Button::Primary);
    let popover = || {
        descendants::<gtk::Popover>(&page.choice)
            .into_iter()
            .find(WidgetExt::is_mapped)
    };
    wait_until("the list", || popover().is_some());
    let list = longest(&popover().expect("the open list"));
    point_at(&mut pointer, &list, 0.5);
    check(&test, &mut pointer, &list, "a drop-down list");
    assert!(page.at() < 0.01, "the page under it stays");
    pointer.tap_key(gdk::Key::Escape);
    wait_until("the list to close", || popover().is_none());
    put_away(&page.window);
}

/// Without the desktop's animations everything jumps.
///
/// parity: VIEW-078
#[gtk::test]
fn the_desktop_can_turn_it_off() {
    let test = TestWindow::open(&Fixture::standard().uri());
    let mut pointer = Pointer::connect();
    let page = Page::open();
    point_at(&mut pointer, &page.short, 0.5);
    choose(&test, true);
    let desktop = gtk::Settings::default().expect("a display");
    let before = desktop.is_gtk_enable_animations();
    desktop.set_gtk_enable_animations(false);
    let jumped = places(&mut pointer, &page.outer, 0.9, &[1]);
    desktop.set_gtk_enable_animations(before);
    let glided = places(&mut pointer, &page.outer, 0.9, &[1]);
    assert_eq!(jumped[0].len(), 2, "{jumped:?}");
    assert!(glided[0].len() > 3, "{glided:?}");
    put_away(&page.window);
}
