// SPDX-License-Identifier: AGPL-3.0-only
//! The navigation pane under an open menu (SIDE-037), with a real pointer:
//! no row and no button lights up until the menu is closed, then the row
//! under the pointer does at once.

use std::time::Duration;

use gtk::gdk;
use gtk::prelude::*;
use ox_core::location::same_location;

use super::nav_tree::{chevron_of, stick_at, stick_fixture};
use super::right_drag::PROBE;
use crate::test_support::harness::{descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};
use crate::window::menu_popover::MenuPopover;

/// Longer than a row takes to fade its highlight in or out (83 ms).
const FADE: Duration = Duration::from_millis(200);

/// The colour `widget` draws itself in, near its right end, over nothing:
/// red, green, blue and how opaque it is.
fn fill(test: &TestWindow, widget: &impl IsA<gtk::Widget>) -> [u8; 4] {
    let paintable = gtk::WidgetPaintable::new(Some(widget));
    let (width, height) = (paintable.intrinsic_width(), paintable.intrinsic_height());
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    // A spot between a row's parts, and beside a button's glyph.
    #[expect(clippy::cast_precision_loss, reason = "a widget is small")]
    let spot = gtk::graphene::Rect::new(width as f32 - 4.0, height as f32 / 2.0, 1.0, 1.0);
    let Some(node) = snapshot.to_node() else {
        return [0; 4];
    };
    let renderer = test.window.renderer().expect("a drawn window");
    let mut pixel = [0; 4];
    renderer
        .render_texture(&node, Some(&spot))
        .download(&mut pixel, 4);
    pixel
}

fn row(test: &TestWindow, label: &str) -> gtk::Widget {
    let sidebar = test.window.sidebar();
    let index = sidebar.labels().iter().position(|shown| shown == label);
    let index = index
        .and_then(|index| i32::try_from(index).ok())
        .expect("the row");
    sidebar.list().row_at_index(index).expect("the row").upcast()
}

fn open_menu(test: &TestWindow) -> Option<MenuPopover> {
    descendants::<MenuPopover>(&test.window)
        .into_iter()
        .find(WidgetExt::is_mapped)
}

/// A window with a drive that can be ejected, and the real pointer.
struct Pane {
    test: TestWindow,
    pointer: Pointer,
    folders: [Fixture; 2],
}

impl Pane {
    fn open() -> Self {
        let (shown, stick) = (Fixture::standard(), stick_fixture());
        let pointer = Pointer::connect();
        let test = TestWindow::open(&shown.uri());
        stick_at(&test, &stick.uri());
        wait_for_frames(&test.window, 3);
        Self {
            test,
            pointer,
            folders: [shown, stick],
        }
    }

    /// Moves the pointer to `x` pixels into `widget`, halfway down, or from
    /// its end when negative, and gives a highlight time to fade.
    fn move_onto(&mut self, widget: &gtk::Widget, x: f64) {
        let bounds = widget.compute_bounds(widget).expect("a shown widget");
        let x = if x < 0.0 { f64::from(bounds.width()) + x } else { x };
        let to = (x, f64::from(bounds.height()) / 2.0);
        let (x, y) = screen_point(&mut self.pointer, widget, to, PROBE);
        // Two movements, as GTK takes the first over a new widget as entering.
        self.pointer.move_to(x - 1, y);
        self.pointer.move_to(x, y);
        wait_for(FADE);
    }

    /// Opens the menu of what is under the pointer.
    fn right_click(&mut self) -> MenuPopover {
        self.pointer.press(Button::Secondary);
        self.pointer.release(Button::Secondary);
        wait_until("the menu", || open_menu(&self.test).is_some());
        wait_for(FADE);
        open_menu(&self.test).expect("the open menu")
    }

    fn escape(&mut self) {
        self.pointer.tap_key(gdk::Key::Escape);
        wait_until("the menu to close", || open_menu(&self.test).is_none());
        wait_for(FADE);
    }
}

/// With its menu open the row that was right-clicked is as if the pointer
/// were elsewhere, also when the pointer moves over it, over another row,
/// its chevron or its eject button, and with a submenu open. Once the menu
/// is closed the row under the pointer lights up without a movement.
///
/// parity: SIDE-037
#[gtk::test]
fn nothing_in_the_pane_lights_up_while_a_menu_is_open() {
    let mut pane = Pane::open();
    let (stick, network) = (row(&pane.test, "STICK"), row(&pane.test, "Network"));
    let chevron = || chevron_of(&pane.test, "STICK").expect("the drive's chevron");
    let chevron = chevron().upcast::<gtk::Widget>();
    let eject = descendants::<gtk::Button>(&stick)
        .into_iter()
        .find(|button| button.has_css_class("side-eject"))
        .expect("the drive's eject button")
        .upcast::<gtk::Widget>();
    pane.move_onto(&network, 90.0);
    let (plain, plain_chevron, plain_eject) = (
        fill(&pane.test, &stick),
        fill(&pane.test, &chevron),
        fill(&pane.test, &eject),
    );
    pane.move_onto(&stick, 90.0);
    let lit = fill(&pane.test, &stick);
    assert_ne!(lit, plain, "the row lights up under the pointer");
    pane.move_onto(&chevron, 6.0);
    assert_ne!(fill(&pane.test, &chevron), plain_chevron, "its chevron too");
    pane.move_onto(&eject, 6.0);
    assert_ne!(fill(&pane.test, &eject), plain_eject, "its eject button too");

    pane.move_onto(&stick, 90.0);
    let menu = pane.right_click();
    assert_eq!(fill(&pane.test, &stick), plain, "the menu came up");
    pane.move_onto(&stick, 60.0);
    assert_eq!(fill(&pane.test, &stick), plain, "a little to the left");
    pane.move_onto(&chevron, 6.0);
    assert_eq!(fill(&pane.test, &stick), plain, "the row, on its chevron");
    assert_eq!(fill(&pane.test, &chevron), plain_chevron, "the chevron");
    pane.move_onto(&network, 60.0);
    assert_eq!(fill(&pane.test, &network), plain, "another row");
    let submenu = menu.items().into_iter().find(|item| {
        menu.open_submenu_labelled(&item.label) && {
            wait_for(FADE);
            menu.open_submenu_menu().is_some()
        }
    });
    if submenu.is_some() {
        pane.move_onto(&stick, 60.0);
        assert_eq!(fill(&pane.test, &stick), plain, "with a submenu open");
        pane.pointer.tap_key(gdk::Key::Escape);
        wait_until("the submenu to close", || menu.open_submenu_menu().is_none());
        wait_for(FADE);
        assert_eq!(fill(&pane.test, &stick), plain, "the menu is still open");
    }

    pane.move_onto(&stick, 60.0);
    pane.escape();
    assert_eq!(fill(&pane.test, &stick), lit, "at once after Escape");

    // The menu covers the row under the pointer itself.
    pane.right_click();
    pane.escape();
    assert_eq!(fill(&pane.test, &stick), lit, "under where the menu was");
}

/// A press outside the menu closes it, and the row it is on lights up
/// without a movement; the next right-click opens that row's menu.
///
/// parity: SIDE-037
#[gtk::test]
fn the_row_under_a_press_outside_the_menu_lights_up() {
    let mut pane = Pane::open();
    let (stick, network) = (row(&pane.test, "STICK"), row(&pane.test, "Network"));
    pane.move_onto(&stick, 90.0);
    let plain = fill(&pane.test, &network);
    let lit = fill(&pane.test, &stick);
    let of_the_drive = pane.right_click().items().len();
    pane.move_onto(&network, 30.0);
    assert_eq!(fill(&pane.test, &network), plain, "not while the menu is open");
    // A right press, which opens no folder.
    pane.pointer.press(Button::Secondary);
    pane.pointer.release(Button::Secondary);
    wait_for(FADE);
    // Where the press goes on to the row (KDE Plasma), it opened its menu.
    if open_menu(&pane.test).is_none() {
        assert_eq!(fill(&pane.test, &network), lit, "at once after the press");
        pane.right_click();
    }
    let menu = open_menu(&pane.test).expect("the other row's menu");
    assert_ne!(menu.items().len(), of_the_drive, "the menu of the row pressed");
    pane.escape();
    assert_eq!(fill(&pane.test, &network), lit, "and after its own menu");
}

/// The place shown keeps its look under a menu, and the command bar's menus
/// keep the pane still too.
///
/// parity: SIDE-037
#[gtk::test]
fn the_place_shown_keeps_its_look_under_a_menu() {
    let mut pane = Pane::open();
    let stick = row(&pane.test, "STICK");
    let uri = pane.folders[1].uri();
    pane.test.show(&uri);
    wait_until("the drive to be the place shown", || {
        pane.test
            .window
            .current_uri()
            .is_some_and(|shown| same_location(&shown, &uri))
            && pane.test.window.sidebar().list().selected_row().is_some()
    });
    pane.move_onto(&stick, 90.0);
    let selected = fill(&pane.test, &stick);
    pane.right_click();
    pane.move_onto(&stick, 60.0);
    assert_eq!(fill(&pane.test, &stick), selected);
    pane.escape();
    assert_eq!(fill(&pane.test, &stick), selected);
}

/// The folder tree's rows do as the pane's.
///
/// parity: SIDE-037
#[gtk::test]
fn the_folder_tree_does_not_light_up_under_a_menu() {
    let mut pane = Pane::open();
    pane.test.activate("folder-tree", None);
    let tree = pane.test.window.folder_tree().clone();
    let rows = || -> Vec<gtk::Widget> {
        let list = descendants::<gtk::ListView>(&tree).remove(0);
        std::iter::successors(list.first_child(), WidgetExt::next_sibling)
            .filter(|row| row.is_child_visible() && row.height() > 0)
            .collect()
    };
    wait_until("the tree's rows", || tree.is_mapped() && !rows().is_empty());
    wait_for_frames(&pane.test.window, 6);
    let first = rows().remove(0);
    let network = row(&pane.test, "Network");
    pane.move_onto(&network, 90.0);
    let plain = fill(&pane.test, &first);
    pane.move_onto(&first, 90.0);
    let lit = fill(&pane.test, &first);
    assert_ne!(lit, plain);
    pane.right_click();
    pane.move_onto(&first, 60.0);
    assert_eq!(fill(&pane.test, &first), plain, "under a menu");
    pane.escape();
    assert_eq!(fill(&pane.test, &first), lit, "after it");
}
