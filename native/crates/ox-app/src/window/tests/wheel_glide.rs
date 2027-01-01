// SPDX-License-Identifier: AGPL-3.0-only
//! "Smooth scrolling with the mouse wheel" (VIEW-078) with a real wheel: a
//! list glides to the place the jump goes to, notches on the way add up or
//! turn it round, and whatever else is used ends it where it is.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use ox_core::settings::{turn_on, PreferencesUpdate, Settings};

use super::right_drag::PROBE;
use super::wheel::{Wheel, VIEWS};
use crate::folder_view::grid::IconSize;
use crate::test_support::harness::{wait_for, wait_for_frames, wait_until, Fixture};
use crate::test_support::pointer::{screen_point, Button};
use crate::window::folder_pane::FolderView;
use crate::window::session::Direction;

/// Longer than a glide takes.
const OVER: Duration = Duration::from_millis(350);
/// How far from the middle of the list the pointer clicks: at the middle
/// itself two rows meet once the list has gone six notches.
const OFF_THE_LINE: f64 = 9.0;
/// A part of a glide.
const PART: Duration = Duration::from_millis(45);

fn choose(wheel: &Wheel, smooth: bool) {
    wheel.test.change_preferences(&PreferencesUpdate {
        smooth_wheel_scrolling: Some(smooth),
        ..PreferencesUpdate::default()
    });
}

#[expect(clippy::cast_possible_truncation, reason = "a place in a window")]
fn f64_to_f32(place: f64) -> f32 {
    place as f32
}

/// Turns the wheel without waiting for the view.
fn flick(wheel: &mut Wheel, notches: i32) {
    let button = if notches < 0 {
        Button::WheelUp
    } else {
        Button::WheelDown
    };
    for _ in 0..notches.abs() {
        wheel.pointer.press(button);
        wheel.pointer.release(button);
    }
}

/// The places `adjustment` is drawn at from now on, each once.
fn drawn(wheel: &Wheel, adjustment: &gtk::Adjustment) -> Rc<RefCell<Vec<f64>>> {
    let places = Rc::new(RefCell::new(vec![adjustment.value()]));
    let clock = wheel.test.window.frame_clock().expect("the window draws");
    let (seen, adjustment) = (Rc::clone(&places), adjustment.clone());
    clock.connect_after_paint(move |_| {
        let mut seen = seen.borrow_mut();
        if seen.last() != Some(&adjustment.value()) {
            seen.push(adjustment.value());
        }
    });
    places
}

/// Where the list is after each of these turns, given `time` to end.
fn places_after(wheel: &mut Wheel, turns: &[i32], time: Duration) -> Vec<f64> {
    wheel.adjustment().set_value(0.0);
    wait_for_frames(&wheel.test.window, 4);
    let mut places = Vec::new();
    for notches in turns {
        flick(wheel, *notches);
        wait_for(time);
        wait_for_frames(&wheel.test.window, 3);
        places.push(wheel.adjustment().value());
    }
    places
}

/// Every view ends at the same place as the jump, one notch at a time or
/// several, down and up, also with groups and in Compact view.
///
/// parity: VIEW-078
#[gtk::test]
fn a_glide_ends_where_the_jump_does_in_every_view() {
    let fixture = Fixture::with_files(900);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    let turns = [1, 4, -2, 1];
    for (compact, group) in [(false, "none"), (true, "name")] {
        wheel.test.change_preferences(&PreferencesUpdate {
            compact_density: Some(compact),
            ..PreferencesUpdate::default()
        });
        wheel.test.activate("group-by", Some(group));
        for (view, _) in VIEWS {
            wheel.show(view);
            choose(&wheel, false);
            let jumped = places_after(&mut wheel, &turns, PART);
            choose(&wheel, true);
            let glided = places_after(&mut wheel, &turns, OVER);
            assert_eq!(glided, jumped, "{view:?}, Compact view {compact}");
        }
    }
}

/// The view passes places on the way, only ever onwards, and notches
/// before it is there add up: none is lost and it never turns back.
///
/// parity: VIEW-078
#[gtk::test]
fn notches_during_a_glide_add_up() {
    let fixture = Fixture::with_files(900);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    for view in [
        FolderView::Details,
        FolderView::Icons(IconSize::LARGE),
        FolderView::Compact,
    ] {
        wheel.show(view);
        choose(&wheel, false);
        let jumped = places_after(&mut wheel, &[6, -6], PART);
        choose(&wheel, true);
        let places = drawn(&wheel, &wheel.adjustment());
        for turn in [1, -1] {
            for _ in 0..6 {
                flick(&mut wheel, turn);
                wait_for(PART);
            }
            wait_for(OVER);
        }
        let places = places.borrow().clone();
        let furthest = places.iter().copied().fold(0.0, f64::max);
        assert!((furthest - jumped[0]).abs() < 0.5, "{view:?}: {places:?}");
        assert!(places.len() > 16, "{view:?} glides: {places:?}");
        let turned = places
            .iter()
            .position(|place| (*place - furthest).abs() < 0.5)
            .expect("it got there");
        assert!(
            places[..=turned].windows(2).all(|pair| pair[1] > pair[0]),
            "{places:?}"
        );
        assert!(
            places[turned..].windows(2).all(|pair| pair[1] < pair[0]),
            "{places:?}"
        );
        assert!((wheel.adjustment().value() - jumped[1]).abs() < 0.5, "{view:?}");
    }
}

/// Turning the other way during a glide turns the view round at once, to a
/// row at the edge.
///
/// parity: VIEW-078
#[gtk::test]
fn turning_back_during_a_glide_turns_the_view_at_once() {
    let fixture = Fixture::with_files(900);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    choose(&wheel, true);
    wheel.turn(3);
    wait_for(OVER);
    let start = wheel.adjustment().value();
    for (down, up, back) in [(1, -1, true), (8, -1, false)] {
        flick(&mut wheel, down);
        wait_for(PART);
        let places = drawn(&wheel, &wheel.adjustment());
        flick(&mut wheel, up);
        wait_for(OVER);
        let places = places.borrow().clone();
        // The frame the notch comes in may already be on its way.
        let on = places.windows(2).filter(|pair| pair[1] > pair[0]).count();
        assert!(on <= 1, "it turned round at once: {places:?}");
        assert!(wheel.edge().off.abs() < 0.5, "a row at the edge");
        if back {
            assert!(
                (wheel.adjustment().value() - start).abs() < 0.5,
                "back where it was"
            );
        }
    }
}

/// A click takes the file under the pointer; a click, a key, the scroll
/// bar, another tab, Back and another folder each end a glide, and nothing
/// moves the list afterwards.
///
/// parity: VIEW-078
#[gtk::test]
fn whatever_else_is_used_ends_a_glide() {
    let fixture = Fixture::with_files(900);
    let other = Fixture::with_files(300);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    choose(&wheel, true);
    let stays = |wheel: &Wheel, what: &str| {
        wait_for_frames(&wheel.test.window, 4);
        let at = wheel.adjustment().value();
        wait_for(OVER);
        let later = wheel.adjustment().value();
        assert!((at - later).abs() < 0.5, "{what}: {at}, later {later}");
        at
    };

    // A click, in the middle of the list; a busy computer may draw the
    // whole glide before it.
    let middle = wheel.area();
    let (x, y) = screen_point(
        &mut wheel.pointer,
        &middle,
        (
            f64::from(middle.width()) / 2.0,
            f64::from(middle.height()) / 2.0 + OFF_THE_LINE,
        ),
        PROBE,
    );
    wheel.pointer.move_to(x, y);
    let mut on_the_way = false;
    for _ in 0..10 {
        wheel.adjustment().set_value(0.0);
        wait_for_frames(&wheel.test.window, 3);
        flick(&mut wheel, 6);
        wheel.pointer.press(Button::Primary);
        wheel.pointer.release(Button::Primary);
        wait_for(OVER);
        let at = stays(&wheel, "a click");
        let pane = wheel.test.window.folder_pane();
        let (area, view) = (wheel.area(), pane.view_widget());
        let middle = gtk::graphene::Point::new(
            f64_to_f32(f64::from(area.width()) / 2.0),
            f64_to_f32(f64::from(area.height()) / 2.0 + OFF_THE_LINE),
        );
        let point = area
            .compute_point(&view, &middle)
            .expect("the rows are in the view");
        let under = pane
            .owners()
            .position_at(&view, f64::from(point.x()), f64::from(point.y()));
        assert_eq!(pane.model().first_selected(), under, "the file under the pointer");
        on_the_way = at < 18.0 * 32.0;
        if on_the_way {
            break;
        }
    }
    assert!(on_the_way, "a click ended the glide");

    // A key.
    flick(&mut wheel, 4);
    wait_for(PART);
    wheel.pointer.tap_key(gdk::Key::Shift_L);
    stays(&wheel, "a key");

    // The scroll bar.
    flick(&mut wheel, 4);
    wait_for(PART);
    wheel.adjustment().set_value(3200.0);
    let at = stays(&wheel, "the scroll bar");
    assert!((at - 3200.0).abs() < 0.5, "{at}");

    // Another folder, and Back.
    flick(&mut wheel, 4);
    wait_for(PART);
    wheel.test.window.navigate(&other.uri()).expect("valid folder");
    wheel.test.wait_for_listing("another folder");
    assert!(stays(&wheel, "another folder") < 0.5, "it starts at its top");
    flick(&mut wheel, 4);
    wait_for(PART);
    wheel.test.window.go_history(Direction::Backward);
    wheel.test.wait_for_listing("the first folder");
    let at = stays(&wheel, "Back");
    assert!((at - 3200.0).abs() < 16.0 * 32.0, "where it was left: {at}");

    // Another tab, and back to this one.
    flick(&mut wheel, 4);
    wait_for(PART);
    wheel.test.activate("open-tab", Some(&other.uri()));
    wait_for(OVER);
    wheel.test.wait_for_listing("the new tab");
    assert!(stays(&wheel, "a new tab") < 0.5, "it starts at its top");
}

/// Items that come or go on the way do not leave the list inside a row.
///
/// parity: VIEW-078
#[gtk::test]
fn files_that_come_on_the_way_leave_a_row_at_the_edge() {
    let fixture = Fixture::with_files(900);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    choose(&wheel, true);
    for time in 0..4 {
        fixture.write(&format!("a new file {time}.txt"));
        for _ in 0..12 {
            flick(&mut wheel, 1);
            wait_for(PART);
        }
        wait_for(OVER);
        assert!(wheel.edge().off.abs() < 0.5, "{:?}", wheel.edge());
    }
}

/// The choice counts at once in an open window, also with Pure Windows mode
/// on, which leaves it off; without the desktop's animations the list
/// jumps.
///
/// parity: VIEW-078
#[gtk::test]
fn the_choice_counts_at_once_and_the_desktop_can_turn_it_off() {
    let fixture = Fixture::with_files(900);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    let steps = |wheel: &mut Wheel| {
        let places = drawn(wheel, &wheel.adjustment());
        flick(wheel, 1);
        wait_for(OVER);
        let steps = places.borrow().len() - 1;
        steps
    };
    assert_eq!(steps(&mut wheel), 1, "off by default");
    let mut settings = Settings::open(wheel.test.settings_directory());
    let mode = turn_on(&settings.data().preferences);
    settings.update_preferences(&mode).expect("the mode is saved");
    wheel.test.context.reload_settings();
    assert_eq!(steps(&mut wheel), 1, "off in Pure Windows mode");
    choose(&wheel, true);
    assert!(steps(&mut wheel) > 1, "on");

    let desktop = gtk::Settings::default().expect("a display");
    let before = desktop.is_gtk_enable_animations();
    desktop.set_gtk_enable_animations(false);
    let without = steps(&mut wheel);
    desktop.set_gtk_enable_animations(before);
    assert_eq!(without, 1, "the desktop turns animations off");
    assert!(steps(&mut wheel) > 1, "on again");

    // Turned off on the way, it goes there at once.
    flick(&mut wheel, 4);
    wait_for(PART);
    choose(&wheel, false);
    wait_for_frames(&wheel.test.window, 3);
    let at = wheel.adjustment().value();
    wait_for(OVER);
    assert!((wheel.adjustment().value() - at).abs() < 0.5);
    assert!(wheel.edge().off.abs() < 0.5);
    assert_eq!(steps(&mut wheel), 1, "off");
}

/// Home glides too.
///
/// parity: VIEW-078
#[gtk::test]
fn home_glides_to_where_it_jumps() {
    let fixture = Fixture::with_files(3);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    super::home_page::open_quick_access_on_home(&wheel.test, true);
    for number in 0..40 {
        let name = format!("Folder {number:02}");
        std::fs::create_dir(fixture.path(&name)).expect("fixture folder");
        wheel.test.activate("pin-location", Some(&fixture.uri_of(&name)));
        wheel.test.wait_for_saves();
    }
    wheel.test.activate("home", None);
    let page = wheel.test.window.folder_pane().landing().clone();
    let tiles = || crate::test_support::harness::descendants::<gtk::FlowBoxChild>(&page);
    wait_until("the Home page with its tiles", || {
        tiles().iter().filter(|tile| tile.is_mapped()).count() >= 40
    });
    wait_for_frames(&wheel.test.window, 4);
    let scroller = page
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("the page scrolls");
    let adjustment = scroller.vadjustment();
    let mut after = |smooth: bool| {
        choose(&wheel, smooth);
        let places = drawn(&wheel, &adjustment);
        let mut ends = Vec::new();
        for notches in [1, 1, -1, -1] {
            flick(&mut wheel, notches);
            wait_for(OVER);
            ends.push(adjustment.value());
        }
        let steps = places.borrow().len();
        (ends, steps)
    };
    let (jumped, few) = after(false);
    let (glided, many) = after(true);
    assert_eq!(glided, jumped);
    assert!(jumped[0] > 0.0 && many > few + 8, "{few} and {many} steps");
}
