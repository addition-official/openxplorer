// SPDX-License-Identifier: AGPL-3.0-only
//! The overview of Settings: every category by its glyph, its name and
//! what it holds, one under the other.
//!
//! Settings is a location of the browsing window, as Control Panel is one
//! of Windows 11's File Explorer, and like Control Panel it opens on its
//! categories: "Settings" in the address bar, each category one step
//! below it ("Settings › Appearance"). Choosing a category, with a click
//! or with Enter, opens its page; the arrow keys move through the list,
//! which is one Tab stop, and never open a category on their own. The
//! overview says only what the pages' own headings say, so it adds no
//! text.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::pages::{Category, SettingsView};
use super::parts::CHEVRON_GLYPH;
use super::section::{PageKind, SettingsSection};
use super::SettingsPage;
use crate::icons::{self, Icon};
use crate::locations::Page;

/// A category's glyph on the overview.
const CATEGORY_GLYPH: i32 = 24;

impl SettingsPage {
    /// Builds the overview and adds it to the pages.
    pub(super) fn add_overview(&self) {
        let overview = SettingsSection::new(
            Page::Settings.title(),
            Page::Settings.subtitle(),
            PageKind::Category,
        );
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["group-rows", "settings-overview"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Settings categories",
        ))]);
        for category in Category::ALL {
            list.append(&category_row(category));
        }
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, row| {
                let at = usize::try_from(row.index()).ok();
                if let Some(category) = at.and_then(|at| Category::ALL.get(at)) {
                    page.show_view(SettingsView::Category(*category));
                    page.focus_chosen_category();
                }
            }
        ));
        overview.append_text(&list);
        self.add_named_page(SettingsView::Overview.as_str(), &overview);
        self.imp()
            .overview_list
            .set(list)
            .expect("the overview is built once");
    }

    /// The overview's rows, top to bottom, for tests.
    #[cfg(test)]
    pub(crate) fn overview_rows(&self) -> Vec<gtk::ListBoxRow> {
        self.build_page(SettingsView::Overview);
        let list = self.imp().overview_list.get().expect("the overview is built");
        crate::window::children(list)
            .filter_map(|row| row.downcast::<gtk::ListBoxRow>().ok())
            .collect()
    }
}

/// The overview's row of `category`: its glyph in its colour, its name
/// over what it holds, and a chevron, named for screen readers by both
/// texts.
fn category_row(category: Category) -> gtk::ListBoxRow {
    let title = ox_core::i18n::gettext(category.title());
    let lead = ox_core::i18n::gettext(category.lead());
    let glyph = icons::image(category.icon(), CATEGORY_GLYPH);
    glyph.add_css_class(category.css_class());
    glyph.set_valign(gtk::Align::Center);
    let title_label = gtk::Label::builder()
        .label(&title)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["setting-title"])
        .build();
    let lead_label = gtk::Label::builder()
        .label(&lead)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["setting-description"])
        .build();
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    texts.append(&title_label);
    texts.append(&lead_label);
    let chevron = icons::image(Icon::ChevronRight16, CHEVRON_GLYPH);
    chevron.add_css_class("overview-chevron");
    chevron.set_valign(gtk::Align::Center);
    let content = gtk::Box::builder().spacing(16).build();
    content.append(&glyph);
    content.append(&texts);
    content.append(&chevron);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.update_property(&[
        gtk::accessible::Property::Label(&title),
        gtk::accessible::Property::Description(&lead),
    ]);
    row
}
