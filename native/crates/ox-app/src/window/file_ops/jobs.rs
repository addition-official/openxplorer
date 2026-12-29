// SPDX-License-Identifier: AGPL-3.0-only
//! Bounded concurrent transfers. Conflicting source/destination trees stay exclusive.
//! Each job is an action of the application's progress window.
use crate::window::transfer_panel::{Action, TransferKind, TransferPanel, Verb};
use crate::window::BrowserWindow;
use gtk::gio;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::OperationContext;
use ox_core::transfer::{Cancellation, TransferMode};

pub(in crate::window) const MAX_JOBS: usize = 4;

#[derive(Debug)]
pub(super) struct Job {
    cancel: Cancellation,
    pub(super) panel: TransferPanel,
    /// The job's items, then the folder they go to.
    locations: Vec<String>,
    /// How many of `locations` are its items.
    item_count: usize,
}

fn overlaps(left: &str, right: &str) -> bool {
    let left = gio::File::for_uri(left);
    let right = gio::File::for_uri(right);
    left == right || left.has_prefix(&right) || right.has_prefix(&left)
}

/// The files a transfer of `uris` into `destination` in `mode` may change:
/// the sources unless they are copied, and the namesakes in the
/// destination that a Replace overwrites. An item already in the
/// destination changes nothing: copied, it is kept as "name - Copy";
/// moved, it stays where it is.
pub(super) fn changed_locations(
    mode: TransferMode,
    uris: &[String],
    destination: Option<&str>,
) -> Vec<String> {
    let elsewhere = |uri: &&String| {
        destination.is_none_or(|destination| {
            ox_core::location::parent_location(uri)
                .is_none_or(|parent| !ox_core::location::same_location(&parent, destination))
        })
    };
    let sources = uris
        .iter()
        .filter(elsewhere)
        .filter(|_| mode != TransferMode::Copy)
        .cloned();
    let namesakes = destination.into_iter().flat_map(move |destination| {
        let folder = gio::File::for_uri(destination);
        uris.iter().filter(elsewhere).filter_map(move |uri| {
            gio::File::for_uri(uri)
                .basename()
                .map(|name| folder.child(name).uri().to_string())
        })
    });
    sources.chain(namesakes).collect()
}

impl BrowserWindow {
    /// Admits a transfer with its own panel and cancellation token, up to
    /// `MAX_JOBS`. Exclusive writes, update locks and overlapping source or
    /// destination paths refuse new jobs.
    pub(super) fn begin_transfer(
        &self,
        label: &str,
        uris: &[String],
        destination: Option<&str>,
    ) -> Option<OperationContext> {
        if self.refuses_writes() {
            return None;
        }
        let mut operations = self.imp().file_operations.borrow_mut();
        if operations.is_busy()
            || operations.jobs.len() >= MAX_JOBS
            || (operations.jobs.is_empty() && self.transfer_panel().is_busy())
        {
            return None;
        }
        let locations: Vec<String> = uris
            .iter()
            .cloned()
            .chain(destination.map(str::to_owned))
            .collect();
        if operations.jobs.iter().any(|job| {
            job.locations
                .iter()
                .any(|active| locations.iter().any(|next| overlaps(active, next)))
        }) {
            drop(operations);
            self.show_message(ox_core::i18n::gettext_static(
                "Wait for the operation using these files or folders to finish.",
            ));
            return None;
        }
        let mut context = OperationContext::new(self.context().write_protection());
        context.unstorable = Some(self.unstorable_asker());
        context.move_by_copying = Some(self.move_by_copying_asker());
        context.item_failure = Some(self.failure_asker(&context.cancel));
        context.replaced_files = self.replaced_files();
        context.copy_options = self.copy_options();
        let panel = if self.transfer_panel().is_busy() {
            TransferPanel::for_window(self)
        } else {
            self.transfer_panel().clone()
        };
        panel.start(TransferKind::Files, label, context.cancel.clone());
        operations.jobs.push(Job {
            cancel: context.cancel.clone(),
            panel,
            locations,
            item_count: uris.len(),
        });
        drop(operations);
        self.update_file_commands();
        Some(context)
    }

    /// Whether an operation of this window may be moving or deleting the
    /// folder at `uri` right now: one of its items is that folder or holds
    /// it. The folder the items go to does not count, as it stays.
    pub(in crate::window) fn may_be_moving(&self, uri: &str) -> bool {
        let folder = gio::File::for_uri(uri);
        self.imp().file_operations.borrow().jobs.iter().any(|job| {
            job.locations.iter().take(job.item_count).any(|item| {
                let item = gio::File::for_uri(item);
                folder == item || folder.has_prefix(&item)
            })
        })
    }

    pub(super) fn panel_for_operation(&self, cancel: &Cancellation) -> TransferPanel {
        self.imp()
            .file_operations
            .borrow()
            .jobs
            .iter()
            .find(|job| job.cancel.cancellable() == cancel.cancellable())
            .map_or_else(|| self.transfer_panel().clone(), |job| job.panel.clone())
    }

    pub(super) fn end_transfer(&self, cancel: &Cancellation) {
        let mut operations = self.imp().file_operations.borrow_mut();
        if let Some(index) = operations
            .jobs
            .iter()
            .position(|job| job.cancel.cancellable() == cancel.cancellable())
        {
            let job = operations.jobs.remove(index);
            job.panel.finish();
        }
        drop(operations);
        self.update_file_commands();
    }

    /// Says what the operation that `cancel` stops does, in its action.
    pub(in crate::window) fn describe_operation(&self, cancel: &Cancellation, action: Option<Action>) {
        if let Some(action) = action {
            self.panel_for_operation(cancel).describe(action);
        }
    }

    /// Says that the operation `cancel` stops extracts `request`'s
    /// archive into its folder.
    pub(in crate::window) fn describe_extraction(
        &self,
        cancel: &Cancellation,
        request: &ox_core::archive::ExtractionRequest,
    ) {
        let archive = [request.archive_uri.clone()];
        let action = Action::of(Verb::Extracting, &archive, Some(&request.destination_uri));
        self.describe_operation(cancel, action);
    }

    /// Says that the operation `cancel` stops compresses `request`'s
    /// items.
    pub(in crate::window) fn describe_compression(
        &self,
        cancel: &Cancellation,
        request: &ox_core::archive::CompressionRequest,
    ) {
        let action = Action::of(Verb::Compressing, &request.uris, Some(&request.destination_uri));
        self.describe_operation(cancel, action);
    }

    /// Ends the window's actions in the progress window when it goes:
    /// their operations are cancelled, and closing asked first while they
    /// ran (TAB-049).
    pub(in crate::window) fn end_progress_actions(&self) {
        let jobs: Vec<TransferPanel> = self
            .imp()
            .file_operations
            .borrow()
            .jobs
            .iter()
            .map(|job| job.panel.clone())
            .collect();
        let primary = self.imp().transfer_panel.get().cloned();
        for panel in jobs.into_iter().chain(primary) {
            panel.cancel();
            panel.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::changed_locations;
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};
    use ox_core::transfer::TransferMode;

    #[test]
    fn a_transfer_changes_its_moved_sources_and_their_namesakes_only() {
        let uris = [
            "file:///work/Clip.ogv".to_owned(),
            "file:///other/Song.ogg".to_owned(),
        ];
        assert_eq!(
            changed_locations(TransferMode::Copy, &uris, Some("file:///work")),
            ["file:///work/Song.ogg"],
            "a copy into its own folder makes a new name and changes nothing"
        );
        assert_eq!(
            changed_locations(TransferMode::Move, &uris, Some("file:///work")),
            ["file:///other/Song.ogg", "file:///work/Song.ogg"],
            "an item moved into its own folder stays as it is"
        );
        assert_eq!(
            changed_locations(TransferMode::Trash, &uris, None),
            ["file:///work/Clip.ogv", "file:///other/Song.ogg"]
        );
    }

    /// parity: OPS-025, OPS-033
    #[gtk::test]
    fn separate_jobs_have_independent_cancel_and_release_their_slots() {
        let test = TestWindow::without_tabs();
        let first = test
            .window
            .begin_transfer("Copying", &["file:///tmp/one".into()], Some("file:///tmp/first"))
            .unwrap();
        let second = test
            .window
            .begin_transfer("Moving", &["file:///tmp/two".into()], Some("file:///tmp/second"))
            .unwrap();
        assert!(test
            .window
            .begin_transfer("Copying", &["file:///tmp/one/child".into()], None)
            .is_none());
        test.window.panel_for_operation(&first.cancel).cancel();
        assert!(first.cancel.is_cancelled());
        assert!(!second.cancel.is_cancelled());
        let third = test
            .window
            .begin_transfer("Copying", &["file:///tmp/three".into()], None)
            .unwrap();
        let fourth = test
            .window
            .begin_transfer("Copying", &["file:///tmp/four".into()], None)
            .unwrap();
        assert!(test
            .window
            .begin_transfer("Copying", &["file:///tmp/five".into()], None)
            .is_none());
        test.window.end_transfer(&third.cancel);
        test.window.end_transfer(&fourth.cancel);
        test.window.end_transfer(&first.cancel);
        assert!(test.window.is_writing_files());
        assert!(test.window.begin_operation("Exclusive archive").is_none());
        test.window.end_transfer(&second.cancel);
        assert!(!test.window.is_writing_files());
    }

    /// While a transfer runs, a tab waits in a folder that is gone only
    /// when one of the transfer's items was that folder or held it: one
    /// that only writes into a folder further up does not hold it there.
    ///
    /// parity: NAV-039
    #[gtk::test]
    fn a_running_copy_into_a_folder_further_up_keeps_no_tab_in_a_deleted_one() {
        let fixture = Fixture::standard();
        std::fs::create_dir_all(fixture.path("P/Q")).expect("fixture folders");
        let test = TestWindow::open(&fixture.uri_of("P/Q"));
        let sources = [fixture.uri_of("Documents")];
        let copying = test
            .window
            .begin_transfer("Copying", &sources, Some(&fixture.uri_of("P")));
        let copying = copying.expect("the copy starts");
        assert!(test.window.may_be_moving(&fixture.uri_of("Documents/Inside")));

        std::fs::remove_dir_all(fixture.path("P/Q")).expect("deleted by another program");

        wait_until("the nearest existing folder", || {
            test.window.current_uri() == Some(fixture.uri_of("P"))
        });
        test.window.end_transfer(&copying.cancel);
    }
}
