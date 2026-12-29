// SPDX-License-Identifier: AGPL-3.0-only
//! The saved places follow what the app renames and moves (SIDE-036): a
//! folder pinned to Quick access keeps its pin under its new name and
//! place, also when a folder above it was renamed, and after Undo and Redo.
//! Favorites, Gallery's folders, the startup folder and the folders' own
//! display styles follow in the same way
//! ([`ox_core::settings::Settings::follow_moves`]).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk::glib;
use ox_core::location::MovedItems;

use super::AppContext;
use crate::settings_store::Change;

impl AppContext {
    /// Has the saved places follow every rename and move from now on.
    pub(super) fn follow_moved_places(&self) {
        self.connect_items_moved(glib::clone!(
            #[weak(rename_to = context)]
            self,
            move |moved| context.move_saved_places(moved.clone())
        ));
    }

    /// Saves the places that are among the `moved` items, or inside one,
    /// under their new addresses, off the main thread; every window then
    /// shows them. Nothing is written or announced when none is.
    fn move_saved_places(&self, moved: MovedItems) {
        let changed = Arc::new(AtomicBool::new(false));
        let answer = Arc::clone(&changed);
        let change: Change = Box::new(move |settings| {
            answer.store(settings.follow_moves(&moved)?, Ordering::Relaxed);
            Ok(())
        });
        // Best effort: a place that could not be saved stays as it was.
        self.settings().change(
            change,
            Box::new(glib::clone!(
                #[weak(rename_to = context)]
                self,
                move |_| {
                    if changed.load(Ordering::Relaxed) {
                        context.notify_places_changed();
                    }
                }
            )),
        );
    }
}
