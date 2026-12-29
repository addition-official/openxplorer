// SPDX-License-Identifier: AGPL-3.0-only
//! Which list of the window has the keyboard, so the selection of every
//! other one is drawn fainter, as Windows 11 File Explorer draws it while
//! a menu, another window or another part of its own window is in use
//! (ui-spec.md §3.1, C19 items).
//!
//! A folder view gets [`SELECTION_AWAY_CLASS`] while something in it is
//! selected and the keyboard is elsewhere. A view without a selection
//! never gets it: a class a view gains or loses makes GTK restyle all its
//! rows, so moving the keyboard in and out costs nothing until something
//! is selected. The navigation pane and the landing pages, whose rows are
//! few, carry [`KEYBOARD_HERE_CLASS`] while they have the keyboard.

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::folder_pane::FolderPane;
use super::widget_tree::toggle_class;
use super::BrowserWindow;

/// The class of a folder view whose selection is drawn as an inactive
/// list's (`resources/skin/folder-views.css`).
pub(super) const SELECTION_AWAY_CLASS: &str = "selection-away";

/// The class of the navigation pane, and of a landing page, while the
/// keyboard is in it (`resources/skin/sidebar.css`, `landing.css`).
pub(super) const KEYBOARD_HERE_CLASS: &str = "keyboard-here";

impl BrowserWindow {
    /// Follows the keyboard: marks the list that has it and the selections
    /// that are away from it. `focus` is the focused widget while the
    /// window is active, else none.
    pub(super) fn mark_active_list(&self, focus: Option<&gtk::Widget>) {
        let list = focus.and_then(list_of);
        let marked = &self.imp().keyboard_list;
        let old = marked.upgrade();
        if old != list {
            if let Some(old) = &old {
                old.remove_css_class(KEYBOARD_HERE_CLASS);
            }
            if let Some(list) = list.as_ref().filter(|list| !is_folder_view(list)) {
                list.add_css_class(KEYBOARD_HERE_CLASS);
            }
            marked.set(list.as_ref());
        }
        for pane in self.folder_panes() {
            self.mark_selection_away(pane);
        }
    }

    /// Marks the views of `pane` as holding a selection the keyboard is
    /// away from, or not.
    pub(super) fn mark_selection_away(&self, pane: &FolderPane) {
        let keyboard_list = self.imp().keyboard_list.upgrade();
        let selected = !pane.model().selection().selection().is_empty();
        let details = pane.details().column_view().upcast_ref::<gtk::Widget>();
        let icons = pane.icon_view().grid().upcast_ref::<gtk::Widget>();
        for view in [details, icons] {
            let away = selected && keyboard_list.as_ref() != Some(view);
            toggle_class(view, SELECTION_AWAY_CLASS, away);
        }
    }
}

/// Whether `list` is a folder's Details list or icon view.
fn is_folder_view(list: &gtk::Widget) -> bool {
    list.is::<gtk::ColumnView>() || list.is::<gtk::GridView>()
}

/// The list `focus` is in: a folder view, the navigation pane or a landing
/// page. None in a menu, which takes the keyboard from the list it opened
/// over.
fn list_of(focus: &gtk::Widget) -> Option<gtk::Widget> {
    let mut widget = focus.clone();
    loop {
        if widget.is::<gtk::Popover>() {
            return None;
        }
        let is_list = (is_folder_view(&widget) && widget.has_css_class("files"))
            || widget.has_css_class("sidebar")
            || widget.has_css_class("landing");
        if is_list {
            return Some(widget);
        }
        widget = widget.parent()?;
    }
}
