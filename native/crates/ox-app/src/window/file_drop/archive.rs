// SPDX-License-Identifier: AGPL-3.0-only
//! Dropping items onto an archive in the file list adds them to it
//! (ARC-030), as Windows does: "To add files or folders to a zipped folder
//! you created earlier, drag them to the zipped folder"
//! (support.microsoft.com, Zip and unzip files). The drop goes to the top
//! folder of the archive, through the code that pastes into the opened
//! archive.
//!
//! Safety rule "an archive takes copies": whatever keys are held, the
//! items stay where they are, so nothing is lost should the archive refuse
//! them, and the drag says Copy. A drag of another program that would move
//! its items is refused, as that program may delete what it is told was
//! moved.
//!
//! A ZIP, TAR or 7z that may not be changed, such as a read-only one or
//! one on a share, takes no drop and says so. Any other file, a RAR or an
//! ISO image included, is no target of its own: a drop on it goes into the
//! folder shown.

use gtk::gdk;
use gtk::subclass::prelude::*;
use ox_core::archive::{can_edit_archive, is_editable_archive_name};
use ox_core::entry::Entry;
use ox_core::location::{is_archive_location, ArchiveLocation};

use super::action::{DragOrigin, DropAction, DropRun, OfferedDrop};
use super::targets::dragged_from_recycle_bin;
use super::{is_file_location, DropDestination};
use crate::bounded_io::{wait_for, MAIN_THREAD_WAIT};
use crate::window::BrowserWindow;

/// What a drop on an archive in the file list does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ArchiveTarget {
    /// Adds the items to its top folder, at this location.
    Takes(String),
    /// Nothing: the archive may not be changed.
    ReadOnly,
}

/// Whether `destination` is a folder inside an archive.
fn is_in_archive(destination: &DropDestination) -> bool {
    matches!(destination, DropDestination::Folder(folder) if is_archive_location(folder))
}

impl BrowserWindow {
    /// What a drop on `entry` does, when it is an archive that items can be
    /// added to; `None` for any other item. Whether it may be changed is
    /// asked once for each archive a drag passes, for at most a moment, as
    /// a share that stopped answering must not hold up the drag.
    pub(super) fn archive_under_drag(&self, entry: &Entry) -> Option<ArchiveTarget> {
        if entry.is_dir || !is_file_location(&entry.uri) || !is_editable_archive_name(&entry.name) {
            return None;
        }
        let known = self.imp().program_checks.borrow().archive(&entry.uri);
        if known.is_some() {
            return known;
        }
        let uri = entry.uri.clone();
        let may_change = wait_for(&entry.uri, MAIN_THREAD_WAIT, move || can_edit_archive(&uri));
        let answer = if may_change == Some(true) {
            ArchiveTarget::Takes(ArchiveLocation::root(&entry.uri).uri())
        } else {
            ArchiveTarget::ReadOnly
        };
        let mut checks = self.imp().program_checks.borrow_mut();
        checks.record_archive(&entry.uri, answer.clone());
        Some(answer)
    }

    /// [`Self::drop_run`] for a drop that goes to `destination`: into an
    /// archive items are only copied, or asked about with the drop menu.
    pub(super) fn drop_run_into(
        &self,
        drop: &impl OfferedDrop,
        destination: &DropDestination,
    ) -> Option<DropRun> {
        let run = self.drop_run(drop)?;
        if !is_in_archive(destination) {
            return Some(run);
        }
        let own = drop.origin() == DragOrigin::ThisApp;
        let only_moves = drop.offered() == gdk::DragAction::MOVE;
        if (own && dragged_from_recycle_bin()) || (!own && only_moves) {
            return None;
        }
        Some(match run {
            DropRun::Run(DropAction::Ask(_)) => run,
            _ => DropRun::Run(DropAction::Copy),
        })
    }
}
