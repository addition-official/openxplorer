// SPDX-License-Identifier: AGPL-3.0-only
//! No hover in the navigation pane while a menu is open (SIDE-037).
//!
//! Windows' menus take the pointer until they close: nothing under them
//! lights up. GTK's menus leave the pointer to the window they opened from,
//! so the row a menu was opened on lost its highlight as the menu came up
//! and got it back as soon as the pointer moved over it, beside the menu.
//!
//! So the window counts its open menus, submenus too, and the pane carries
//! [`MENU_OPEN_CLASS`] while there is one, under which the skin draws its
//! rows, those of the folder tree and the buttons on them as if the pointer
//! were elsewhere (`resources/skin/sidebar.css`). GTK goes on following the
//! pointer, so the row under it lights up again as soon as the last menu
//! closes, and a press still reaches the row it is on. Tooltips are off
//! while a menu is open anyway (`quiet_tooltips.rs`).

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::menu_popover::MenuPopover;
use super::BrowserWindow;

/// The class of the navigation pane while a menu of its window is open.
const MENU_OPEN_CLASS: &str = "menu-open";

/// Has the window `menu` opens in count it from when it shows until it is
/// gone.
pub(super) fn count_while_open(menu: &MenuPopover) {
    // The window it was counted in, as it may leave it before it is gone.
    let counted = std::rc::Rc::new(glib::WeakRef::<BrowserWindow>::new());
    let gone = std::rc::Rc::clone(&counted);
    menu.connect_map(move |menu| {
        let window = menu.root().and_downcast::<BrowserWindow>();
        if let Some(window) = &window {
            window.count_open_menus(1);
        }
        counted.set(window.as_ref());
    });
    menu.connect_unmap(move |_| {
        if let Some(window) = gone.upgrade() {
            window.count_open_menus(-1);
        }
        gone.set(None);
    });
}

impl BrowserWindow {
    /// Counts `more` open menus, or fewer when negative.
    fn count_open_menus(&self, more: i32) {
        let open = &self.imp().open_menus;
        open.set((open.get() + more).max(0));
        super::widget_tree::toggle_class(self.sidebar(), MENU_OPEN_CLASS, open.get() > 0);
        if open.get() == 0 && self.is_mapped() {
            // GTK looks under a resting pointer after it lays the window
            // out (`resting_pointer.rs`): the menu may have covered it.
            self.queue_allocate();
        }
    }
}
