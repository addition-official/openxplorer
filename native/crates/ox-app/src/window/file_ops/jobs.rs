// SPDX-License-Identifier: AGPL-3.0-only
//! Bounded concurrent transfers. The items of each and the names it writes
//! stay exclusive, also between windows ([`AppContext::use_places`]); two
//! may write other names into one folder.
//! Each job is an action of the application's progress window.
//!
//! [`AppContext::use_places`]: crate::app_context::AppContext::use_places
use crate::app_context::{BusyPlaces, Uses};
use crate::window::transfer_panel::{Action, TransferKind, TransferPanel, Verb};
use crate::window::BrowserWindow;
use gtk::gio;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::OperationContext;
use ox_core::transfer::{Cancellation, TransferMode};
use std::time::Duration;

pub(in crate::window) const MAX_JOBS: usize = 4;

/// Said when an operation would meet one that runs in any window.
pub(in crate::window) const IN_USE: &str =
    crate::i18n::message_id("Wait for the operation using these files or folders to finish.");

/// Said in a question that is answered while the window writes files, and
/// stays open.
pub(in crate::window) const ANOTHER_RUNS: &str =
    crate::i18n::message_id("Another file operation is running. Choose again when it has finished.");

/// Said while the answer Yes waits for the operation that runs, and for a paste
/// that cannot begin beside it.
pub(super) const WAITS_FOR_ANOTHER: &str =
    crate::i18n::message_id("Wait for the running file operation to finish.");

/// Why an operation the user agreed to cannot start now.
#[derive(Debug)]
pub(in crate::window) struct Refusal {
    pub(in crate::window) text: String,
    /// Whether it starts by itself once what runs now ended. Not after an
    /// update, which waits for a restart.
    pub(in crate::window) passes: bool,
}

/// How often an operation that waits looks whether it may start.
pub(super) const TURN_POLL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub(super) struct Job {
    cancel: Cancellation,
    pub(super) panel: TransferPanel,
    /// The files and folders it uses, kept from every window's operations.
    _places: BusyPlaces,
    /// The job's items, then the folder they go to.
    locations: Vec<String>,
    /// How many of `locations` are its items.
    item_count: usize,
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
    /// `MAX_JOBS`. Exclusive writes, update locks and items or names that an
    /// operation of any window uses refuse new jobs, saying why: Ctrl+V comes
    /// here also while Paste is disabled.
    pub(in crate::window) fn begin_transfer(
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
            drop(operations);
            self.show_message(ox_core::i18n::gettext_static(WAITS_FOR_ANOTHER));
            return None;
        }
        let locations: Vec<String> = uris
            .iter()
            .cloned()
            .chain(destination.map(str::to_owned))
            .collect();
        let uses = Uses::transfer(uris, destination);
        let Some(places) = self.context().use_places(&uses) else {
            drop(operations);
            self.show_message(ox_core::i18n::gettext_static(IN_USE));
            return None;
        };
        let mut context = OperationContext::new(self.context().write_protection());
        context.unstorable = Some(self.unstorable_asker());
        context.move_by_copying = Some(self.move_by_copying_asker());
        context.folder_links = self.context().folder_links();
        context.uncertain_links = Some(self.uncertain_links_asker());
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
            _places: places,
            locations,
            item_count: uris.len(),
        });
        drop(operations);
        self.update_file_commands();
        Some(context)
    }

    /// Why [`Self::begin_transfer`] would refuse a job on `uses` now.
    pub(super) fn transfer_refusal(&self, uses: &Uses) -> Option<Refusal> {
        let is_busy = {
            let operations = self.imp().file_operations.borrow();
            operations.is_busy()
                || operations.jobs.len() >= MAX_JOBS
                || (operations.jobs.is_empty() && self.transfer_panel().is_busy())
        };
        self.refusal_unless_free(is_busy, uses)
    }

    /// Why an operation on `uses` that runs alone could not start now.
    pub(super) fn operation_refusal(&self, uses: &Uses) -> Option<Refusal> {
        self.refusal_unless_free(self.is_writing_files(), uses)
    }

    /// Why no operation on `uses` may start now, where `is_busy` says
    /// whether this window has no room for it.
    pub(in crate::window) fn refusal_unless_free(&self, is_busy: bool, uses: &Uses) -> Option<Refusal> {
        let waiting = |text| Refusal {
            text: ox_core::i18n::gettext_static(text).to_owned(),
            passes: true,
        };
        if is_busy {
            return Some(waiting(WAITS_FOR_ANOTHER));
        }
        if let Some(text) = self.write_refusal() {
            return Some(Refusal { text, passes: false });
        }
        self.context().is_in_use(uses).then(|| waiting(IN_USE))
    }

    /// Waits until `refusal` has nothing against an operation the user agreed
    /// to, and says meanwhile what it waits for: their Yes is never dropped
    /// without a word. False when it may not start at all, after saying why,
    /// and once the window closes. The caller starts the operation at once,
    /// before anything else can.
    pub(in crate::window) async fn has_its_turn(&self, refusal: impl Fn() -> Option<Refusal>) -> bool {
        let mut is_told = false;
        while let Some(Refusal { text, passes }) = refusal() {
            if !std::mem::replace(&mut is_told, true) || !passes {
                self.show_message(&text);
            }
            if !passes {
                return false;
            }
            gtk::glib::timeout_future(TURN_POLL).await;
            if !self.is_visible() || self.is_closing_when_idle() {
                return false;
            }
        }
        true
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

    pub(in crate::window) fn end_transfer(&self, cancel: &Cancellation) {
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

    /// An operation of one window keeps its files and folders from every
    /// other window: a second window may not delete, rename or move the
    /// folder a copy writes into, says why, and may once the copy ended.
    /// Files the copy does not use stay free, in that folder too.
    ///
    /// parity: OPS-024, OPS-025
    #[gtk::test]
    fn another_window_leaves_the_files_of_a_running_operation_alone() {
        use gtk::prelude::{EditableExt, EntryExt};

        use crate::test_support::harness::{wait_until, Fixture};
        use crate::window::tests::file_ops_support::{
            dialog_over, is_renaming_in_place, name_editor, require_private_trash, select_names,
        };

        const REFUSED: &str = "Wait for the operation using these files or folders to finish.";
        require_private_trash();
        let fixture = Fixture::standard();
        let first = TestWindow::open(&fixture.uri_of("Documents"));
        let second = first.open_beside(&fixture.uri());
        second.wait_for_listing("the folder");
        let copy = first
            .window
            .begin_transfer(
                "Copying",
                &["file:///else/large.bin".into()],
                Some(&fixture.uri_of("Documents")),
            )
            .expect("the copy starts");

        for command in ["trash", "rename"] {
            second.window.show_message("");
            select_names(&second, &["Documents"]);
            second.activate(command, None);
            if command == "rename" {
                let field = name_editor(&second);
                field.set_text("Papers");
                field.emit_activate();
            }
            wait_until("the refusal", || second.window.shown_message() == REFUSED);
            wait_until("the name box to go", || !is_renaming_in_place(&second));
            assert!(dialog_over(&second).is_none(), "{command}");
            assert!(fixture.path("Documents").is_dir(), "{command}");
        }
        // Operations that run alone in their window ask too.
        let uses = |uri: String| {
            let started = second.window.begin_operation_on("Renaming", &[uri]).is_some();
            if started {
                second.window.end_operation();
            }
            started
        };
        assert!(!uses(fixture.uri_of("Documents")));
        assert!(!uses(fixture.uri_of("Documents/large.bin")), "the name it writes");
        assert!(uses(fixture.uri_of("Documents/Plan.txt")), "another file there");
        assert!(!uses(fixture.uri()), "the folder around it");
        assert!(uses(fixture.uri_of("Notes 2.txt")), "another file");

        first.window.end_transfer(&copy.cancel);
        select_names(&second, &["Documents"]);
        second.activate("rename", None);
        let field = name_editor(&second);
        field.set_text("Papers");
        field.emit_activate();
        wait_until("the rename", || fixture.path("Papers").is_dir());

        // The other way round: an operation that runs alone in one window.
        assert!(second
            .window
            .begin_operation_on("Renaming", &[fixture.uri_of("Papers")])
            .is_some());
        let into = fixture.uri_of("Papers");
        assert!(first
            .window
            .begin_transfer("Copying", &["file:///else/a.txt".into()], Some(&into))
            .is_none());
        assert_eq!(first.window.shown_message(), REFUSED);
        second.window.end_operation();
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
