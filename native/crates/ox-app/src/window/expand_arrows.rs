// SPDX-License-Identifier: AGPL-3.0-only
//! When the navigation pane's expand arrows show (SIDE-032): the chevrons
//! of This PC, the drives and Network and the folder tree's arrows. As in
//! Windows 11 File Explorer they always show, except in Compact view,
//! where they show only while the pointer is over the pane or keyboard
//! focus is in it. Settings > Appearance > Navigation pane > "Hide expand
//! arrows in the sidebar", off by default, hides them so in every view.
//! The file list's folder arrows are the "Expandable folders" switch's.
//!
//! While they hide, the window carries the [`HIDE_CLASS`] class and
//! `resources/skin/sidebar.css` draws those arrows transparent, keeping
//! their room so nothing moves, and fades them in. A class on the window
//! reaches every arrow at once, whichever rows are shown or built later,
//! and nothing is reloaded.

use super::widget_tree::toggle_class;
use super::BrowserWindow;

/// The window's class while the navigation pane's arrows are hidden.
const HIDE_CLASS: &str = "hide-expand-arrows";

impl BrowserWindow {
    /// Hides or shows the navigation pane's arrows as the preference and
    /// the window's Compact view say, at start and whenever either changes.
    pub(super) fn follow_expand_arrows_preference(&self) {
        let hidden = self.context().settings_data().preferences.hide_expand_arrows;
        toggle_class(self, HIDE_CLASS, hidden || self.shows_compact_density());
    }

    /// Whether the navigation pane's arrows are hidden, for tests.
    #[cfg(test)]
    pub(crate) fn hides_expand_arrows(&self) -> bool {
        use gtk::prelude::*;

        self.has_css_class(HIDE_CLASS)
    }
}
