// SPDX-License-Identifier: AGPL-3.0-only
//! Properties of items inside an archive opened like a folder (ARC-031):
//! a General tab with what the archive records of them. They have no file
//! of their own, so there is nothing to change and no other tab.

use ox_core::entry::Entry;
use ox_core::format;

use super::item_window::PropertiesContext;
use super::selection_view::{common_location, common_type, selection_title};
use super::window::{divider, page, PropertiesWindow, Rows};
use super::PropertiesTab;
use crate::icons::{Art, ArtImage};
use crate::window::BrowserWindow;
use gtk::prelude::*;

/// Opens the Properties of `entries`, at least one, listed inside an
/// archive.
pub(crate) fn open_archived_properties(
    opener: &BrowserWindow,
    entries: &[Entry],
    context: &PropertiesContext,
) -> PropertiesWindow {
    let names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
    let title = match names.as_slice() {
        [name] => ox_core::i18n::format_message("{title} Properties", &[("title", name)]),
        names => selection_title(names),
    };
    let window = PropertiesWindow::new(&title, entries.first().map(Art::for_entry), Some(opener));
    window.hold_sheet_size();
    window.show_single_tab();
    let general = page();
    window.add_tab(
        PropertiesTab::General.page_name(),
        PropertiesTab::General.label(),
        &general,
    );
    fill(&general, entries, context);
    window
}

/// Fills the General tab.
fn fill(panel: &gtk::Box, entries: &[Entry], context: &PropertiesContext) {
    let folders = entries.iter().filter(|entry| entry.is_dir).count() as u64;
    let files = entries.len() as u64 - folders;
    let header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["properties-header"])
        .build();
    if let Some(first) = entries.first() {
        header.append(&ArtImage::new(Art::for_entry(first), 32));
    }
    let heading = match entries {
        [only] => only.name.clone(),
        _ => format::contents_text(files, folders),
    };
    let heading = gtk::Label::builder()
        .label(heading)
        .xalign(0.0)
        .hexpand(true)
        .selectable(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    header.append(&heading);
    panel.append(&header);
    panel.append(&divider());

    let kind = Rows::new();
    let label = |text: &str| ox_core::i18n::gettext(text);
    if let [only] = entries {
        let name = if only.is_dir { "Type" } else { "Type of file" };
        kind.add(&label(name), &only.type_label);
        let parent = ox_core::location::parent_location(&only.uri).unwrap_or_default();
        kind.add_line(&label("Location"), &context.locations.display_location(&parent));
    } else {
        kind.add(&label("Type"), &common_type(entries));
        kind.add_line(&label("Location"), &common_location(entries, context));
    }
    panel.append(kind.widget());

    // The archive has no size of its own for a folder, so a selection
    // with one says none rather than too little.
    if folders == 0 {
        panel.append(&divider());
        let sizes = Rows::new();
        let size: u64 = entries.iter().filter_map(|entry| entry.size).sum();
        sizes.add(&label("Size"), &format::exact_size_text(size));
        let zipped: Option<Vec<_>> = entries.iter().map(|entry| entry.meta.zipped).collect();
        if let Some(zipped) = zipped {
            let together = ox_core::entry::ZippedFacts {
                compressed_size: zipped.iter().map(|item| item.compressed_size).sum(),
                is_encrypted: false,
            };
            sizes.add(
                &label("Compressed size"),
                &format::exact_size_text(together.compressed_size),
            );
            sizes.add(&label("Ratio"), &format!("{}%", together.saved_percent(size)));
            let encrypted = zipped.iter().filter(|item| item.is_encrypted).count();
            let protected = match encrypted {
                0 => label("No"),
                all if all == zipped.len() => label("Yes"),
                _ => label("Multiple"),
            };
            sizes.add(&label("Password protected"), &protected);
        }
        panel.append(sizes.widget());
    }
    if let [only] = entries {
        if only.modified.is_some() {
            panel.append(&divider());
            let dates = Rows::new();
            dates.add(&label("Modified"), &format::weekday_date_time_text(only.modified));
            panel.append(dates.widget());
        }
    }
}
