// SPDX-License-Identifier: AGPL-3.0-only
//! Undo and Redo of a change inside an archive (ARC-030, OPS-029, OPS-031)
//! in the window: the questions and messages around
//! [`ox_core::archive::ArchiveStep`], which holds the rules.
//!
//! Added items that may be the only copies by now, as what they were copied
//! from is gone or was changed, leave the archive only after Delete's own
//! question about a permanent delete. A step that can never be taken any
//! more, as the archive was changed by another program, is said so and used
//! up; one that was cancelled or failed stays the next step.

use std::cell::Cell;

use gtk::gio;
use gtk::subclass::prelude::*;
use ox_core::archive::{ArchiveEditor, ArchiveState, ArchiveStep, StepError, StepRefusal, StepTaken};
use ox_core::location::{parent_location, same_location, ArchiveLocation};
use ox_core::ops::{
    permanent_delete_confirmation, run_transfer, DeleteItem, JournalDirection, JournalEntry,
    OperationContext, TransferRequest, UndoRecord,
};
use ox_core::transfer::{ConflictPolicy, TransferMode};

use super::delete::Needs;
use super::delete_question::Asker;
use super::journal::Walk;
use super::mark_unfinished;
use super::running::OperationStart;
use crate::window::BrowserWindow;

thread_local! {
    /// Whether a window takes a step inside an archive now.
    static IS_WALKING: Cell<bool> = const { Cell::new(false) };
}

/// Whether a step inside an archive is on its way, in any window: looked at,
/// asked about or written. The step before it stands on what that one leaves,
/// so it waits.
pub(super) fn is_walking() -> bool {
    IS_WALKING.get()
}

/// Has [`is_walking`] say so until it is dropped.
struct Walking;

impl Walking {
    fn begin() -> Self {
        IS_WALKING.set(true);
        Self
    }
}

impl Drop for Walking {
    fn drop(&mut self) {
        IS_WALKING.set(false);
    }
}

impl BrowserWindow {
    /// Takes `step`, the journal's `entry` in `direction`, which is out of
    /// the journal already.
    pub(super) async fn walk_archive_step(
        &self,
        direction: JournalDirection,
        entry: JournalEntry,
        step: ArchiveStep,
        walk: Walk,
    ) {
        let asked_at = self.operation_start();
        let walking = Walking::begin();
        let asked = step.clone();
        let only_copies = gio::spawn_blocking(move || asked.only_copies())
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if !only_copies.is_empty() {
            let items: Vec<DeleteItem> = only_copies
                .iter()
                .map(|(uri, name)| DeleteItem {
                    uri: uri.clone(),
                    name: name.clone(),
                    can_trash: Some(false),
                })
                .collect();
            // Always, whatever the settings say about deleting: the user
            // did not ask to delete anything.
            let needs = Needs::Alone(step.locations());
            let is_unexpected = self.has_moved_on(&asked_at);
            if !self
                .confirm_deletion(
                    &items,
                    permanent_delete_confirmation,
                    is_unexpected,
                    Asker::Undo,
                    &needs,
                )
                .await
            {
                self.context().put_back_journal_step(direction, entry);
                return;
            }
        }
        drop(walk);
        let label = format!("{}…", entry.label(direction));
        let Some(context) = self.begin_operation_on(&label, &step.locations()) else {
            self.context().put_back_journal_step(direction, entry);
            return;
        };
        self.began_at(asked_at);
        let start = self.running_operation_start();
        let _players = crate::media_player::hold_players_within(&step.locations()).await;
        #[cfg(test)]
        crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
        let mark = mark_unfinished(parent_location(step.archive_uri()).as_deref());
        let editor = ArchiveEditor::new()
            .with_write_guard(self.context().write_guard())
            .with_progress(self.progress_reporter(&context.cancel));
        let agreed: Vec<String> = only_copies.into_iter().map(|(place, _)| place).collect();
        let taken = step.take_in_background(editor, &agreed, &context.cancel).await;
        if let Ok(taken) = &taken {
            self.context()
                .archive_rewritten(step.before(), taken.edited.after);
            self.recycle_copies(&taken.copies_to_recycle, &context).await;
        }
        drop(mark);
        self.end_operation();
        // Nothing below waits before the journal is right again.
        drop(walking);
        match taken {
            Ok(taken) => {
                let inverse = taken.inverse.clone().map(|step| UndoRecord::InArchive {
                    operation: entry.operation,
                    step,
                });
                self.context()
                    .record_reversal(direction, entry.operation, inverse);
                self.show_archive_step(&step, &taken, &start);
            }
            Err(StepError::Failed(error)) => {
                self.context().put_back_journal_step(direction, entry);
                self.reload_archive_everywhere(step.archive_uri(), Vec::new(), &start);
                if !error.is_cancelled() {
                    self.show_failure(
                        ox_core::i18n::gettext_static(crate::window::archive_edit::NOT_CHANGED),
                        &error.to_string(),
                    );
                }
            }
            Err(StepError::Refused(refusal)) => {
                // The archive is as the app left it: older steps about it
                // go on from there.
                if refusal != StepRefusal::ArchiveChanged {
                    self.context().archive_rewritten(step.before(), step.now());
                }
                self.reload_archive_everywhere(step.archive_uri(), Vec::new(), &start);
                let archive_uri = step.archive_uri().to_owned();
                let now = gio::spawn_blocking(move || ArchiveState::of(&archive_uri)).await;
                let is_own_change = refusal == StepRefusal::ContentsChanged
                    || now
                        .ok()
                        .flatten()
                        .is_some_and(|now| self.context().has_written_archive(now));
                let said = self.refusal_text(&step, &refusal, direction, is_own_change);
                let before = self.context().reversible_label(direction);
                self.say_and_go_on(&entry.label(direction), said, before, direction)
                    .await;
            }
        }
    }

    /// Moves `copies`, whose items are in their archive again, to the
    /// Recycle Bin. One that cannot go is asked about, and stays.
    async fn recycle_copies(&self, copies: &[String], context: &OperationContext) {
        if copies.is_empty() {
            return;
        }
        let request = TransferRequest {
            mode: TransferMode::Trash,
            uris: copies.to_vec(),
            destination_folder: None,
            policy: ConflictPolicy::Skip,
        };
        let progress = self.progress_reporter(&context.cancel);
        // Each failure was asked about; nothing is lost, as the archive has
        // the items.
        let _ = run_transfer(&request, context, progress).await;
        let changed = crate::search::changed_folders(None, copies.iter().map(String::as_str));
        self.context().search_cache().folders_written(changed);
    }

    /// Shows the archive as `taken` left it, and says what is left to know.
    fn show_archive_step(&self, step: &ArchiveStep, taken: &StepTaken, start: &OperationStart) {
        let name = self.archive_name(step.archive_uri());
        if let Some(previous) = &taken.edited.previous_left_at {
            self.show_message(&ox_core::i18n::format_message(
                "The archive was changed, but its previous copy could not be removed from {location}.",
                &[("location", previous)],
            ));
        }
        if taken.copies_stay {
            self.show_message(&ox_core::i18n::format_message(
                "The items are in “{name}” again. Their copies stay too, because they could not be compared.",
                &[("name", &name)],
            ));
        }
        for window in self.browser_windows() {
            window.leave_archive_folders(step);
        }
        self.reload_archive_everywhere(step.archive_uri(), taken.edited.changed.clone(), start);
    }

    /// Moves each tab of this window that shows a folder `step` took away
    /// from its place, or one inside it, to the folder it was in.
    fn leave_archive_folders(&self, step: &ArchiveStep) {
        let leaving = step.folders_leaving();
        let root = ArchiveLocation::root(step.archive_uri());
        let tabs: Vec<_> = {
            let session = self.imp().session.borrow();
            let tabs = session.panes().filter_map(|tab| {
                let shown = ArchiveLocation::from_uri(tab.uri())?;
                let folder = shown.listing_prefix();
                let is_here = same_location(&shown.archive_uri, step.archive_uri());
                let (_, parent) = leaving
                    .iter()
                    .find(|(left, _)| is_here && folder.starts_with(left.as_str()))?;
                Some((tab.id, tab.uri().to_owned(), root.member(parent).uri()))
            });
            tabs.collect()
        };
        for (id, shown, parent) in tabs {
            self.move_tab_out_of_removed_folder(id, &shown, &parent);
        }
    }

    /// Lists the archive at `archive_uri` again in every tab that shows it,
    /// selecting its `members` where the active tab shows their folder. A
    /// tab in a folder that is gone goes to the one it was in. What the user
    /// chose since `start` stays selected.
    fn reload_archive_everywhere(&self, archive_uri: &str, members: Vec<String>, start: &OperationStart) {
        let shown = self.current_uri();
        let shown = shown.as_deref().and_then(ArchiveLocation::from_uri);
        if let Some(shown) = shown.filter(|shown| same_location(&shown.archive_uri, archive_uri)) {
            let folder = shown.listing_prefix();
            let here = members.into_iter().filter(|member| {
                member
                    .strip_prefix(&folder)
                    .is_some_and(|rest| !rest.trim_end_matches('/').contains('/'))
            });
            let selected = here.map(|member| shown.member(&member).uri()).collect();
            self.show_archive_result(selected, start);
        } else {
            self.list_again_as_it_is(start);
        }
        self.reload_tabs_showing_archive(archive_uri);
    }

    /// Why `step` was not taken in `direction`. With `is_own_change` the
    /// archive is not as the step left it by what the user did in the app,
    /// such as a move into another archive, and no other program is blamed.
    fn refusal_text(
        &self,
        step: &ArchiveStep,
        refusal: &StepRefusal,
        direction: JournalDirection,
        is_own_change: bool,
    ) -> String {
        match (refusal, direction) {
            (StepRefusal::ArchiveChanged | StepRefusal::ContentsChanged, JournalDirection::Undo)
                if is_own_change =>
            {
                ox_core::i18n::format_message(
                    "You changed “{name}” again since then, so Undo left it as it is.",
                    &[("name", &self.archive_name(step.archive_uri()))],
                )
            }
            (StepRefusal::ArchiveChanged | StepRefusal::ContentsChanged, JournalDirection::Redo)
                if is_own_change =>
            {
                ox_core::i18n::format_message(
                    "You changed “{name}” again since then, so Redo left it as it is.",
                    &[("name", &self.archive_name(step.archive_uri()))],
                )
            }
            (StepRefusal::ArchiveChanged | StepRefusal::ContentsChanged, JournalDirection::Undo) => {
                ox_core::i18n::format_message(
                    "“{name}” was changed or moved in the meantime, so Undo left it as it is.",
                    &[("name", &self.archive_name(step.archive_uri()))],
                )
            }
            (StepRefusal::ArchiveChanged | StepRefusal::ContentsChanged, JournalDirection::Redo) => {
                ox_core::i18n::format_message(
                    "“{name}” was changed or moved in the meantime, so Redo left it as it is.",
                    &[("name", &self.archive_name(step.archive_uri()))],
                )
            }
            (StepRefusal::ItemChanged(name), JournalDirection::Undo) => ox_core::i18n::format_message(
                "“{name}” was changed or moved in the meantime, so Undo can't put it back into the archive.",
                &[("name", name)],
            ),
            (StepRefusal::ItemChanged(name), JournalDirection::Redo) => ox_core::i18n::format_message(
                "“{name}” was changed or moved in the meantime, so Redo can't add it to the archive again.",
                &[("name", name)],
            ),
        }
    }

    /// The name of the archive at `uri`, as the app shows it.
    fn archive_name(&self, uri: &str) -> String {
        self.imp().locations.borrow().base_name(uri)
    }
}
