// SPDX-License-Identifier: AGPL-3.0-only
//! Tabs whose folder went elsewhere with a folder further up (NAV-039).
//!
//! What the app itself renamed or moved, also with Undo and Redo, takes its
//! tabs along: each goes on showing the same folder under its new address,
//! with its selection, scroll position and history. When something else
//! did, only the old address is known, so what is there now is listed: the
//! new folder of that name, or none, and the tab then leaves for the
//! nearest folder that exists ([`super::removed_folder`]).

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::MovedItems;

use super::{waits_until_shown, LoadMode};
use crate::folder_view::watch::FolderMove;
use crate::history::follow_location;
use crate::window::listing_state::ListingState;
use crate::window::session::TabId;
use crate::window::BrowserWindow;

/// How often a tab whose folder is gone looks whether the operation that
/// may have moved it has ended.
const OPERATION_CHECK: Duration = Duration::from_millis(200);

impl BrowserWindow {
    /// Has every tab follow the items the app renamed or moved.
    pub(in crate::window) fn follow_moved_items(&self, moved: &MovedItems) {
        let shown_folder = self.current_uri();
        let shown_moves = shown_folder.is_some_and(|uri| follow_location(&uri, moved).is_some());
        if shown_moves {
            self.save_selection();
        }
        let mut reload = Vec::new();
        {
            let mut session = self.imp().session.borrow_mut();
            let shown = [session.active_id(), session.beside_active()];
            session.change_panes(|tab| {
                if !tab.follow(moved) || tab.listing_state == ListingState::NotListed {
                    return;
                }
                if waits_until_shown(shown.contains(&Some(tab.id)), tab.uri()) {
                    tab.changed_while_hidden = true;
                    return;
                }
                // Rows of a folder that never finished listing are no
                // listing to merge into.
                let is_listed = tab.error.is_none() && !tab.listing_state.is_listing();
                reload.push((tab.id, is_listed));
            });
        }
        if shown_moves {
            self.render_navigation();
        } else if !reload.is_empty() {
            self.render_tabs();
        }
        for (id, is_listed) in reload {
            let mode = if is_listed {
                LoadMode::Reload
            } else {
                LoadMode::Navigate
            };
            self.load_tab(id, mode);
        }
    }

    /// The folder of tab `id`, or one further up, was renamed, moved or
    /// deleted: its watch tells of the folder that left, so it ends, and
    /// what is at the address now is listed and watched.
    pub(super) fn folder_moved(&self, id: TabId, how: FolderMove) {
        if let Some(tab) = self.imp().session.borrow_mut().tab_mut(id) {
            // A listing that runs finds a missing folder by itself, and one
            // that failed already said so.
            let is_shown = tab.error.is_none() && tab.listing_state == ListingState::Listed;
            if how == FolderMove::MissingAtStart && !is_shown {
                return;
            }
            tab.watch = None;
        }
        self.folder_changed(id);
    }

    /// Waits until no operation of the app may be moving or deleting the
    /// folder at `uri`: the tabs in it follow a move once it is done.
    pub(super) async fn wait_for_moves_of(&self, uri: &str) {
        let is_moving = || {
            let windows = self.application().map(|app| app.windows()).unwrap_or_default();
            let mut windows = windows.iter().filter_map(|window| window.downcast_ref::<Self>());
            self.may_be_moving(uri) || windows.any(|window| window.may_be_moving(uri))
        };
        while is_moving() {
            glib::timeout_future(OPERATION_CHECK).await;
        }
    }
}
