// SPDX-License-Identifier: AGPL-3.0-only
//! The column beside a Settings category, where the navigation pane is
//! for a folder, and the one-time hint that the settings search moved.
//!
//! Windows 11 shows Control Panel in File Explorer without the folders
//! pane: its overview fills the window, and inside a category a column at
//! the left starts with "Control Panel Home" and lists the categories.
//! Settings does the same. While a tab is at Settings the navigation pane
//! hides; on the overview nothing takes its place, and inside a category
//! or a page one of its rows opens, a column does: "Settings" leads to the
//! overview, then the nine categories, the one shown marked. The column is
//! in the navigation pane's own slot (`window.ui`), so it has that pane's
//! width and resizer, hides where that pane is hidden, and the content
//! beside it starts where a folder's files start. A click or Enter opens
//! an entry; the arrow keys only move, so one visit is one step of Back.
//! The navigation pane itself is untouched meanwhile, and shows as it was
//! the moment the tab shows a folder again.
//!
//! The hint, "Search has moved here.", is a teaching tip as Windows 11
//! shows them: a bubble right under the search box, flush with its right
//! end, with a pointer on its top edge at the box's magnifier, and the
//! box drawn as it is with the keyboard in it. It shows the
//! first time Settings opens in a profile that had the earlier Settings,
//! whose search field was on the page. It goes for good when it is
//! closed (its button, or Escape), when the search box is used and when
//! Settings is left. It is an ordinary widget over the page, not a
//! pop-up: the keyboard stays where it was, and nothing animates.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::icons::{self, Icon};
use crate::settings_page::SettingsView;

use super::BrowserWindow;

/// The glyph before an entry, as big as the navigation pane's.
const ENTRY_GLYPH: i32 = 16;
/// The class of the entry of the category shown.
const CURRENT_CLASS: &str = "current";
/// The class of the search box while the hint points at it.
const HINTED_CLASS: &str = "hinted";
/// The close button's glyph.
const CLOSE_GLYPH: i32 = 12;

/// The views the column lists, top to bottom: the overview, then the
/// categories.
fn listed_views() -> Vec<SettingsView> {
    SettingsView::all()
        .filter(|view| !matches!(view, SettingsView::Subpage(_)))
        .collect()
}

/// The column's entry for `view`, laid out as a row of the navigation
/// pane is.
fn entry_row(view: SettingsView) -> gtk::ListBoxRow {
    let title = ox_core::i18n::gettext(view.title());
    let glyph = icons::image(view.icon(), ENTRY_GLYPH);
    glyph.add_css_class("side-glyph");
    let name = gtk::Label::builder()
        .label(&title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["name"])
        .build();
    let content = gtk::Box::builder().css_classes(["side-entry"]).build();
    content.append(&glyph);
    content.append(&name);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.update_property(&[gtk::accessible::Property::Label(&title)]);
    row
}

impl BrowserWindow {
    /// Fills the Settings column and the hint, and connects them.
    pub(super) fn install_settings_column(&self) {
        let imp = self.imp();
        let list = &imp.settings_list;
        list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Settings categories",
        ))]);
        for view in listed_views() {
            list.append(&entry_row(view));
        }
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, row| {
                let at = usize::try_from(row.index()).ok();
                if let Some(view) = at.and_then(|at| listed_views().get(at).copied()) {
                    window.navigate_or_report(&view.uri());
                }
            }
        ));
        // The navigation pane shown or hidden shows or hides the column.
        self.sidebar().connect_visible_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.fit_side_slot()
        ));
        self.build_search_hint();
    }

    /// Shows, in the navigation pane's slot, what the tab in front calls
    /// for: the navigation pane for a folder, the Settings column inside
    /// a category, nothing on the Settings overview. Whatever shows does
    /// so only while the navigation pane itself is not hidden.
    pub(super) fn fit_side_slot(&self) {
        let imp = self.imp();
        let view = self.current_uri().and_then(|uri| SettingsView::from_uri(&uri));
        let in_category = view.is_some_and(|view| view != SettingsView::Overview);
        let pane_shown = self.sidebar().get_visible();
        let shown = pane_shown && (view.is_none() || in_category);
        if in_category {
            imp.side_slot.set_visible_child(&*imp.settings_column);
        } else {
            imp.side_slot.set_visible_child(self.sidebar());
        }
        imp.side_slot.set_visible(shown);
        self.sidebar_resizer().set_visible(shown);
        let current = view.and_then(SettingsView::category);
        for (row, listed) in crate::window::children(&*imp.settings_list).zip(listed_views()) {
            let is_current = current.is_some() && listed.category() == current;
            if is_current {
                row.add_css_class(CURRENT_CLASS);
            } else {
                row.remove_css_class(CURRENT_CLASS);
            }
        }
    }

    /// Whether the Settings column shows.
    pub(super) fn shows_settings_column(&self) -> bool {
        let imp = self.imp();
        imp.side_slot.is_visible()
            && imp.side_slot.visible_child().as_ref() == Some(imp.settings_column.upcast_ref())
    }

    /// The column, as a region F6 visits.
    pub(super) fn settings_column_widget(&self) -> gtk::Widget {
        self.imp().settings_column.clone().upcast()
    }

    /// Gives the column the keyboard: the entry of the category shown.
    pub(super) fn focus_settings_column(&self) -> bool {
        let list = &self.imp().settings_list;
        let current = crate::window::children(&**list).find(|row| row.has_css_class(CURRENT_CLASS));
        match current {
            Some(row) => row.grab_focus(),
            None => list.child_focus(gtk::DirectionType::TabForward),
        }
    }

    /// The column's entries, for tests.
    #[cfg(test)]
    pub(crate) fn settings_column_rows(&self) -> Vec<gtk::ListBoxRow> {
        crate::window::children(&*self.imp().settings_list)
            .filter_map(|row| row.downcast::<gtk::ListBoxRow>().ok())
            .collect()
    }

    /// Builds the hint: its text and a close button, hidden until due.
    fn build_search_hint(&self) {
        let hint = &self.imp().search_hint;
        let text = ox_core::i18n::gettext("Search has moved here.");
        let label = gtk::Label::builder().label(&text).xalign(0.0).build();
        let close = gtk::Button::builder()
            .child(&icons::image(Icon::Dismiss16, CLOSE_GLYPH))
            .valign(gtk::Align::Center)
            .css_classes(["search-hint-close"])
            .build();
        close.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext("Close"))]);
        // A teaching tip, as Windows 11 shows them: the bubble, and on its
        // top edge a pointer at the search box's magnifier.
        let bubble = gtk::Box::builder()
            .spacing(10)
            .css_classes(["search-hint"])
            .build();
        bubble.append(&label);
        bubble.append(&close);
        let beak = gtk::Box::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["search-tip-beak"])
            .build();
        let tip = gtk::Overlay::builder().child(&bubble).build();
        tip.add_overlay(&beak);
        hint.append(&tip);
        hint.update_property(&[gtk::accessible::Property::Label(&text)]);
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.dismiss_search_hint()
        ));
        // Escape closes it wherever the keyboard is, before anything else
        // takes the key.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let shortcut = gtk::accelerator_get_default_mod_mask();
                if key != gdk::Key::Escape || modifiers.intersects(shortcut) || !window.shows_search_hint() {
                    return glib::Propagation::Proceed;
                }
                window.dismiss_search_hint();
                glib::Propagation::Stop
            }
        ));
        self.add_controller(keys);
        // Using the search box, by a click, Ctrl+F or typing, is seeing it.
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.dismiss_search_hint()
        ));
        self.search_box().add_controller(focus);
    }

    /// Shows the hint as Settings opens, while this profile has yet to
    /// see it.
    pub(super) fn offer_search_hint(&self) {
        if self.context().search_hint_due() && !self.is_picking() {
            self.imp().search_hint.set_visible(true);
            // The search box looks as it does with the keyboard in it,
            // so the eye lands on it; the keyboard stays where it is.
            self.search_box().add_css_class(HINTED_CLASS);
        }
    }

    /// Whether the hint shows.
    pub(super) fn shows_search_hint(&self) -> bool {
        self.imp().search_hint.is_visible()
    }

    /// Puts the hint away for good, when it shows.
    pub(super) fn dismiss_search_hint(&self) {
        if !self.shows_search_hint() {
            return;
        }
        self.imp().search_hint.set_visible(false);
        self.search_box().remove_css_class(HINTED_CLASS);
        self.context().dismiss_search_hint();
    }
}
