// SPDX-License-Identifier: AGPL-3.0-only
//! Undo (Ctrl+Z) and Redo (Ctrl+Shift+Z, Ctrl+Y) (OPS-029, OPS-031).
//!
//! New in the native app; the Python app had neither. The journal belongs
//! to the application ([`crate::app_context::AppContext`]), as Dolphin's
//! undo manager does, so Undo in any window reverses the newest operation
//! of any window. A step is taken from the journal before its reversal
//! runs, so two windows can never take the same one; a reversal refused
//! before it changed anything goes back, and Cancel leaves what was not
//! reversed as the next step, beside what was, which the other command
//! takes back. A change inside an archive is taken back by the opposite one
//! (`archive_step`). One nothing can take back, as a permanent delete, is a
//! step too: Undo stops at it and says so, and only the next Undo goes on with the step before it.
//! Each reversal runs as the
//! window's one operation, with the transfer panel and Cancel, and reuses
//! the safety rules of the operation that reverses it (see
//! [`ox_core::ops::undo`]). The commands are labelled with the operation
//! they reverse ("Undo Rename"). Before Undo moves copies to the Trash
//! that may have changed after the copy, it asks in Delete's dialog (OPS-030).
//! A Replace that overwrote files, as Windows 11 does and as Replace does
//! here with "When replacing a file, move the old one to the Recycle Bin"
//! off, can't bring them back: Undo says so plainly first (OPS-028).
//! Items that cannot go to the Recycle Bin, as on a share, are deleted
//! permanently only after Delete's own question there (OPS-016). An Undo
//! that brings items back from the Recycle Bin onto names that are taken
//! again asks "Replace or Skip Files", as Restore there does (OPS-041).
//! While Undo asks, its step is out of the journal, so no other one is taken,
//! in any window: Undo or Redo then brings the question forward ([`Walk`]).

use std::cell::RefCell;
use std::collections::HashSet;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt as _;
use ox_core::ops::{
    changed_since_step, items_still_there, made_by_step, merge_results, not_agreed, note_chosen_items,
    note_shown_items, permanent_delete_confirmation, plan_delete, recycle_confirmation, removed_by_undo,
    reverse_deleting, trashed_items_for_taken_names, DeleteConfirmation, DeleteItem, DeleteSubject,
    FailureAsker, FinalChange, JournalDirection, JournalEntry, Operation, OperationContext, OpsError,
    Reversal, TransferOutcome, TrashedItems, UndoRecord, STOPPED_TITLE,
};
use ox_core::transfer::{Cancellation, ChosenItems, FailedItem, FailureAnswer, TransferMode, TransferResult};

use super::delete::{named_items, Needs};
use super::delete_question::Asker;
use super::running::OperationStart;
use super::unfinished::mark_folders_of;
use super::worker_question::worker_question;
use super::FileCommand;
use crate::app_context::Uses;
use crate::dialog::{self, Dialog};
use crate::window::BrowserWindow;
use crate::window::ButtonStyle;

thread_local! {
    /// The window that takes a step out of the journal and asks about it.
    static WALKING: RefCell<Option<glib::WeakRef<BrowserWindow>>> = const { RefCell::new(None) };
}

/// A step on its way from the journal to the operation that takes it back.
pub(super) struct Walk;

impl Walk {
    /// Begins one in `window`; `None` while another one is on its way, whose
    /// question comes forward.
    fn begin(window: &BrowserWindow) -> Option<Self> {
        let asking = WALKING.with(|walking| walking.borrow().as_ref().map(glib::WeakRef::upgrade));
        if let Some(asking) = asking {
            if let Some(question) = asking.as_ref().and_then(BrowserWindow::undo_question) {
                question.present();
            }
            return None;
        }
        WALKING.with(|walking| walking.replace(Some(window.downgrade())));
        Some(Self)
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        WALKING.with(|walking| walking.replace(None));
    }
}

/// What the user said when Undo named the files a Replace overwrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverwrittenAnswer {
    /// The step overwrote nothing: nothing was said.
    Nothing,
    /// The step does nothing more, and the user was told with OK.
    Told,
    /// The user chose to undo the rest of the step.
    UndoTheRest,
    /// The user cancelled: the step stays to undo.
    Cancelled,
}

/// A step reversed, and the items to select afterwards.
struct Reversed {
    reversal: Reversal,
    select: Vec<String>,
}

/// Says that `changed`, which Undo of `operation` permanently deletes, may
/// have changed since it was made or copied.
fn changed_since_text(changed: &[DeleteItem], operation: Operation) -> String {
    let first = changed.first().map_or("", |item| item.name.as_str());
    if operation == Operation::New {
        return ox_core::i18n::format_message(
            "“{first}” may have changed after it was made. Undo permanently deletes it anyway?",
            &[("first", first)],
        );
    }
    if changed.len() == 1 {
        return ox_core::i18n::format_message(
            "“{first}” may have changed after it was copied. Undo permanently deletes it anyway?",
            &[("first", first)],
        );
    }
    ox_core::i18n::format_message("{len} copies, such as “{first}”, may have changed after they were copied. Undo permanently deletes them anyway?", &[("len", &changed.len().to_string()), ("first", first)])
}

/// The question before Undo of `operation` permanently deletes `changed`, which
/// may have changed. When Delete's own question `was_asked` about them right
/// before, the same words again would look like that one, so it says what is
/// new.
fn permanent_words(
    changed: &[DeleteItem],
    operation: Operation,
    was_asked: bool,
    subject: DeleteSubject,
) -> DeleteConfirmation {
    let mut confirmation = permanent_delete_confirmation(subject);
    if was_asked {
        confirmation.body = changed_since_text(changed, operation);
    }
    confirmation
}

/// One step for what a cancelled Undo of a delete left in both of its
/// parts, `first` and `then`.
fn left_of_both(first: Option<UndoRecord>, then: Option<UndoRecord>) -> Option<UndoRecord> {
    match (first, then) {
        (
            Some(UndoRecord::Trash {
                mut original_paths,
                trashed_since,
                files,
            }),
            Some(UndoRecord::Trash {
                original_paths: more, ..
            }),
        ) => {
            original_paths.extend(more);
            Some(UndoRecord::Trash {
                original_paths,
                trashed_since,
                files,
            })
        }
        (first, then) => first.or(then),
    }
}

/// One record that takes back both `first` and `then`, the reversals of
/// one step of the journal, so its Redo (or Undo) covers every item.
fn joined(first: Option<UndoRecord>, then: Option<UndoRecord>) -> Option<UndoRecord> {
    match (first, then) {
        (None, record) | (record, None) => record,
        (Some(UndoRecord::Restore { mut restored }), Some(UndoRecord::Restore { restored: more })) => {
            restored.extend(more);
            Some(UndoRecord::Restore { restored })
        }
        (
            Some(first),
            Some(UndoRecord::Replace {
                operation,
                mut steps,
                replaced,
                replaced_files,
                replaced_since,
                overwritten,
            }),
        ) => {
            steps.insert(0, first);
            Some(UndoRecord::Replace {
                operation,
                steps,
                replaced,
                replaced_files,
                replaced_since,
                overwritten,
            })
        }
        (Some(first), Some(then)) => Some(UndoRecord::Replace {
            operation: then.operation(),
            steps: vec![first, then],
            replaced: Vec::new(),
            replaced_files: ox_core::transfer::TrashedFiles::default(),
            replaced_since: 0,
            overwritten: Vec::new(),
        }),
    }
}

/// The command that walks the journal in `direction`.
const fn command_for(direction: JournalDirection) -> FileCommand {
    match direction {
        JournalDirection::Undo => FileCommand::Undo,
        JournalDirection::Redo => FileCommand::Redo,
    }
}

impl BrowserWindow {
    /// The question Undo brings forward, for tests.
    #[cfg(test)]
    pub(in crate::window) fn undo_question_in_front(&self) -> Option<Dialog> {
        self.undo_question()
    }

    /// Undo or Redo: reverses the newest step in `direction`.
    pub(crate) async fn walk_journal(&self, direction: JournalDirection) {
        if !self.allows(command_for(direction)) {
            return;
        }
        let Some(walk) = Walk::begin(self) else {
            return;
        };
        let start = self.operation_start();
        if self.stops_at_a_final_change(direction).await {
            return;
        }
        if super::archive_step::is_walking() && self.context().is_next_in_archive(direction) {
            return;
        }
        let Some(step) = self.context().take_journal_step(direction) else {
            return;
        };
        if let UndoRecord::InArchive { step: change, .. } = &step.record {
            let change = change.clone();
            self.walk_archive_step(direction, step, change, walk).await;
            return;
        }
        let mut delete_permanently = Vec::new();
        let mut chosen = ChosenItems::default();
        if direction == JournalDirection::Undo {
            match self.tell_what_undo_cannot_bring_back(&step).await {
                OverwrittenAnswer::Nothing | OverwrittenAnswer::UndoTheRest => {}
                OverwrittenAnswer::Cancelled => {
                    self.context().put_back_journal_step(direction, step);
                    return;
                }
                // Nothing else to undo: the step is used up, so the next
                // Undo reverses the operation before it.
                OverwrittenAnswer::Told => return,
            }
            // What Undo removes is what the user is asked about.
            chosen = note_chosen_items(removed_by_undo(&step.record)).await;
            let agreed = self.confirm_undo_without_recycle_bin(&step, &start).await;
            let Some((without_recycle_bin, as_shown)) = agreed else {
                self.context().put_back_journal_step(direction, step);
                return;
            };
            // The permanent delete was just confirmed, but not that there is
            // somebody's later work in what goes.
            if !self
                .confirm_undoing_changed_copies(&step, &without_recycle_bin, &chosen, &start)
                .await
            {
                self.context().put_back_journal_step(direction, step);
                return;
            }
            // Those that did not change since the step, so that nothing more
            // was asked: one written into from now on, or while the question
            // about the others was open, is no more what the user heard of.
            chosen.expect_unchanged(&as_shown);
            delete_permanently = without_recycle_bin;
        }
        // Another operation may have begun since the last Yes, as the delete of
        // a question beside Undo's.
        let uses = Uses::items(&step.record.locations());
        if !self.has_its_turn(|| self.operation_refusal(&uses)).await {
            self.context().put_back_journal_step(direction, step);
            return;
        }
        // From here on the operation itself keeps others waiting.
        drop(walk);
        let label = format!("{}…", step.label(direction));
        let Some(mut context) = self.begin_operation_on(&label, &step.record.locations()) else {
            self.context().put_back_journal_step(direction, step);
            return;
        };
        self.began_at(start);
        context.chosen = chosen;
        let context = step.items.guarding(self.asking_again(context, &step));
        // A player of a file the reversal renames, moves back or deletes
        // stops before it starts.
        let _players = crate::media_player::hold_players_within(&step.record.locations()).await;
        #[cfg(test)]
        crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
        let outcome = self.reverse_step(&step, &delete_permanently, &context).await;
        self.end_operation();
        match outcome {
            Ok(Reversed { reversal, select }) => {
                let (operation, recorded_at) = (step.operation, step.recorded_at);
                // Cancelled: what was not reversed stays the next step.
                if let Some(record) = reversal.remaining {
                    self.context()
                        .put_back_journal_step(direction, JournalEntry { record, ..step });
                }
                self.context().record_reversal_since(
                    direction,
                    operation,
                    Some(recorded_at),
                    reversal.inverse,
                );
                // Each failure was asked about while the reversal ran:
                // nothing more is said, as in Windows Explorer.
                self.show_result(select, &self.running_operation_start());
            }
            Err(error) => {
                self.context().put_back_journal_step(direction, step);
                self.show_result(Vec::new(), &self.running_operation_start());
                if error.is_cancelled() {
                    return;
                }
                dialog::show_failure(
                    self,
                    ox_core::i18n::gettext_static(STOPPED_TITLE),
                    &error.to_string(),
                )
                .await;
            }
        }
    }

    /// Reverses `step` as the operation of `context`. Items that come back
    /// from the Recycle Bin onto a name that is taken now are restored as
    /// Restore restores them, which asks about each taken name; the user's
    /// answers are taken back by Redo with the rest.
    async fn reverse_step(
        &self,
        step: &JournalEntry,
        delete_permanently: &[String],
        context: &OperationContext,
    ) -> Result<Reversed, OpsError> {
        let _mark = mark_folders_of(&step.record.locations());
        let taken = trashed_items_for_taken_names(&step.record, &context.cancel).await?;
        let Some(TrashedItems { items, gone }) = taken else {
            let progress = self.progress_reporter(&context.cancel);
            let reversal = reverse_deleting(&step.record, delete_permanently, context, progress).await?;
            let select = reversal.result.done.clone();
            return Ok(Reversed { reversal, select });
        };
        let mut earlier = Reversal::default();
        if let Some(gone) = gone {
            // Each is looked up again, as the Recycle Bin may list an item
            // late: one there now comes back and Redo takes it too; each
            // other one is asked about, as no longer in the Recycle Bin.
            let progress = self.progress_reporter(&context.cancel);
            earlier = reverse_deleting(&gone, &[], context, progress).await?;
        }
        // What stays to undo when the user cancels: the items not back.
        let waiting = |restored: &TransferResult| {
            let UndoRecord::Trash {
                original_paths: deleted,
                trashed_since,
                files,
            } = &step.record
            else {
                return None;
            };
            let left: HashSet<_> = items
                .iter()
                .filter(|item| !restored.done.contains(&item.uri))
                .map(|item| &item.original_path)
                .collect();
            let left: Vec<_> = deleted
                .iter()
                .filter(|path| left.contains(path))
                .cloned()
                .collect();
            (!left.is_empty()).then_some(UndoRecord::Trash {
                original_paths: left,
                trashed_since: *trashed_since,
                files: files.clone(),
            })
        };
        if earlier.result.cancelled || items.is_empty() {
            let select = earlier.result.done.clone();
            if earlier.result.cancelled {
                earlier.remaining =
                    left_of_both(earlier.remaining.take(), waiting(&TransferResult::default()));
            }
            return Ok(Reversed {
                reversal: earlier,
                select,
            });
        }
        // Each is restored only while its address still holds the item
        // found, as Undo of a delete onto a free name checks too.
        let uris: Vec<String> = items.iter().map(|item| item.uri.clone()).collect();
        let items = items.iter().cloned().map(Into::into).collect();
        let restored = match self.restore_asking(&uris, None, items, context).await {
            // Cancelled before the first one came back; the items above did.
            Err(error) if error.is_cancelled() => TransferOutcome {
                result: TransferResult {
                    cancelled: true,
                    ..TransferResult::default()
                },
                ..TransferOutcome::default()
            },
            outcome => outcome?,
        };
        let remaining = if restored.result.cancelled || context.cancel.is_cancelled() {
            left_of_both(earlier.remaining, waiting(&restored.result))
        } else {
            None
        };
        let mut select = earlier.result.done.clone();
        select.extend(restored.created);
        let mut result = earlier.result;
        merge_results(&mut result, restored.result);
        Ok(Reversed {
            reversal: Reversal {
                result,
                inverse: joined(earlier.inverse, restored.undo),
                remaining,
            },
            select,
        })
    }

    /// Whether nothing can take back the next step: says so, with OK alone,
    /// and does nothing else, as for a Replace that only overwrote files.
    /// The step is used up then, so the next Undo goes on with the one
    /// before it, which the message names.
    async fn stops_at_a_final_change(&self, direction: JournalDirection) -> bool {
        let Some((step, change, before)) = self.context().final_change_ahead(direction) else {
            return false;
        };
        let said = self.final_change_text(&change);
        self.say_and_go_on(&step.label(direction), said, before, direction)
            .await;
        self.context().forget_journal_step(&step);
        true
    }

    /// Says why a step was not taken, with OK alone, under `title`, and
    /// names the step `before` it, which only the next Undo or Redo takes.
    pub(super) async fn say_and_go_on(
        &self,
        title: &str,
        mut said: String,
        before: Option<String>,
        direction: JournalDirection,
    ) {
        if let Some(before) = before.filter(|_| direction == JournalDirection::Undo) {
            said.push(' ');
            said.push_str(&ox_core::i18n::format_message(
                "Use Undo again to go on with the step before that: “{step}”.",
                &[("step", &before)],
            ));
        }
        let dialog = Dialog::message_box(self, title, &said);
        dialog.add_button(&ox_core::i18n::gettext("OK"), ButtonStyle::Accent);
        dialog.open();
        dialog.next_response().await;
        dialog.finish();
    }

    /// What Undo says of `change`.
    fn final_change_text(&self, change: &FinalChange) -> String {
        let name = |archive_uri: &str| self.imp().locations.borrow().base_name(archive_uri);
        match change {
            FinalChange::DeletedInArchive { archive_uri } => ox_core::i18n::format_message(
                "What you deleted from “{name}” is gone for good, because an archive has no Recycle Bin.",
                &[("name", &name(archive_uri))],
            ),
            FinalChange::MovedOutOfArchive { archive_uri } => ox_core::i18n::format_message(
                "What you moved out of “{name}” is now only in its new place, so Undo leaves it there.",
                &[("name", &name(archive_uri))],
            ),
            FinalChange::Deleted => {
                ox_core::i18n::gettext("Permanently deleted items are gone for good, so they can't come back.")
            }
            FinalChange::Formatted => {
                ox_core::i18n::gettext("Formatting erased everything on the drive, so there is nothing to bring back.")
            }
            FinalChange::Properties => ox_core::i18n::gettext(
                "The old properties were not saved, so Undo can't bring them back. You can change them again in Properties.",
            ),
            FinalChange::Rotated => ox_core::i18n::gettext(
                "Undo doesn't work for rotated pictures, because the files were saved again. Rotate them the other way instead.",
            ),
        }
    }

    /// Says that Undo of `step` can't bring back the files its Replace
    /// overwrote, as Windows 11 overwrites them: with OK alone when there
    /// is nothing else to undo, else asking whether to undo the rest.
    async fn tell_what_undo_cannot_bring_back(&self, step: &JournalEntry) -> OverwrittenAnswer {
        let overwritten = step.record.overwritten();
        let Some(first) = overwritten.first() else {
            return OverwrittenAnswer::Nothing;
        };
        let said = if overwritten.len() == 1 {
            let name = gtk::prelude::FileExt::basename(&gtk::gio::File::for_uri(first))
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            ox_core::i18n::format_message(
                "“{name}” was replaced, so Undo can't bring back the old file.",
                &[("name", &name)],
            )
        } else {
            // Through ngettext, so each count takes its language's form.
            let count = overwritten.len();
            ox_core::i18n::ngettext(
                "{count} file was replaced, so Undo can't bring back the old file.",
                "{count} files were replaced, so Undo can't bring back the old files.",
                u64::try_from(count).unwrap_or(u64::MAX),
            )
            .replace("{count}", &count.to_string())
        };
        let title = step.label(JournalDirection::Undo);
        // A Windows message box, as the app's other file questions are:
        // the caption names the step, the icon stands beside the words.
        if !step.record.undoes_more_than_overwrites() {
            let dialog = Dialog::message_box(self, &title, &said);
            dialog.add_button(&ox_core::i18n::gettext("OK"), ButtonStyle::Accent);
            dialog.open();
            dialog.next_response().await;
            dialog.finish();
            return OverwrittenAnswer::Told;
        }
        let message = format!("{said} {}", ox_core::i18n::gettext("Undo the rest anyway?"));
        let dialog = Dialog::message_box(self, &title, &message);
        let undo = dialog.add_button(ox_core::i18n::gettext_static("Undo"), ButtonStyle::Accent);
        dialog.add_cancel_button();
        dialog.open();
        let answer = dialog.next_response().await;
        dialog.finish();
        if answer == Some(undo) {
            OverwrittenAnswer::UndoTheRest
        } else {
            OverwrittenAnswer::Cancelled
        }
    }

    /// The items Undo of `step` removes that cannot go to the Recycle
    /// Bin, as on a share, once the user agreed to delete them
    /// permanently with Delete's own question there ("Are you sure you
    /// want to permanently delete this file?"); empty when every item can
    /// go to the Recycle Bin; with them, as they were then. `None` when the
    /// user answered No.
    ///
    /// An item that changed while the question was open is asked about again:
    /// Yes covers only what the user saw.
    async fn confirm_undo_without_recycle_bin(
        &self,
        step: &JournalEntry,
        start: &OperationStart,
    ) -> Option<(Vec<String>, ChosenItems)> {
        let agreed = ChosenItems::default();
        let removed = removed_by_undo(&step.record);
        if removed.is_empty() {
            return Some((Vec::new(), agreed));
        }
        // Only a cancellation fails the plan, and nothing cancels it here.
        let plan = plan_delete(&named_items(removed), &Cancellation::new())
            .await
            .ok()?;
        // One that is gone counts as one without a Recycle Bin, but there is
        // nothing to delete: the Undo itself says it could not be found.
        let to_delete = items_still_there(plan.to_delete).await;
        if to_delete.is_empty() {
            return Some((Vec::new(), agreed));
        }
        let needs = Needs::Alone(step.record.locations());
        let mut unanswered = to_delete.clone();
        let mut is_unexpected = self.has_moved_on(start);
        while !unanswered.is_empty() {
            let shown = note_shown_items(unanswered.clone()).await;
            let items = named_items(unanswered);
            if !self
                .confirms_permanent_delete(&items, is_unexpected, Asker::Undo, &needs)
                .await
            {
                return None;
            }
            agreed.agree(shown);
            if !self.asks_before_deleting() {
                break;
            }
            unanswered = not_agreed(&agreed, to_delete.clone()).await;
            is_unexpected = true;
        }
        Some((to_delete, agreed))
    }

    /// True when Undo may move the copies of `step` to the Trash, and
    /// permanently delete those in `deleted`: none was modified after the
    /// copy, or the user confirmed in Delete's dialog, which shows what is
    /// there now (OPS-030). `chosen` notes what they agreed to. The settings
    /// may say not to ask, but never about a permanent delete.
    async fn confirm_undoing_changed_copies(
        &self,
        step: &JournalEntry,
        deleted: &[String],
        chosen: &ChosenItems,
        start: &OperationStart,
    ) -> bool {
        // Never the next question for a key held down at the first.
        let is_unexpected = |was_asked| was_asked || self.has_moved_on(start);
        if !deleted.is_empty() {
            let mut kept = removed_by_undo(&step.record);
            kept.retain(|uri| !deleted.contains(uri));
            let was_asked = self.asks_before_deleting();
            let words = |changed: &[DeleteItem], subject| {
                permanent_words(changed, step.operation, was_asked, subject)
            };
            let is_unexpected = is_unexpected(was_asked);
            if !self
                .confirm_changed_copies(step, &kept, chosen, words, is_unexpected)
                .await
            {
                return false;
            }
        }
        // As in Windows: what is there goes to the Recycle Bin at once, and
        // Redo brings it back.
        if !self.context().settings_data().preferences.confirm_undo_changed {
            let mut made = made_by_step(step);
            made.retain(|uri| !deleted.contains(uri));
            step.items.take_as_they_are(chosen, &made);
            return true;
        }
        let words = |_: &[DeleteItem], subject| recycle_confirmation(subject);
        let is_unexpected = is_unexpected(!deleted.is_empty());
        self.confirm_changed_copies(step, deleted, chosen, words, is_unexpected)
            .await
    }

    /// Asks, in `words`, about the copies of `step` that may have changed,
    /// but not those in `skip`. What changed while the question was open is
    /// asked about again: Yes covers only what the user saw.
    async fn confirm_changed_copies(
        &self,
        step: &JournalEntry,
        skip: &[String],
        chosen: &ChosenItems,
        words: impl Fn(&[DeleteItem], DeleteSubject) -> DeleteConfirmation,
        mut is_unexpected: bool,
    ) -> bool {
        let needs = Needs::Alone(step.record.locations());
        let mut asked: Vec<String> = Vec::new();
        loop {
            let mut changed = changed_since_step(step, skip).await;
            // Another one in the place of one of these may be older.
            asked.retain(|uri| !changed.contains(uri));
            changed.append(&mut asked);
            let unanswered = not_agreed(chosen, changed.clone()).await;
            if unanswered.is_empty() {
                return true;
            }
            asked = changed;
            let shown = note_shown_items(unanswered.clone()).await;
            let items = named_items(unanswered);
            if !self
                .confirm_deletion(
                    &items,
                    |subject| words(&items, subject),
                    is_unexpected,
                    Asker::Undo,
                    &needs,
                )
                .await
            {
                return false;
            }
            is_unexpected = true;
            chosen.agree(shown);
        }
    }

    /// `context`, in which an item that changed after the user agreed that it
    /// goes with `step` is asked about again, as it is now, in place of the
    /// question about a failed item. No stops the Undo there.
    fn asking_again(&self, context: OperationContext, step: &JournalEntry) -> OperationContext {
        let Some(about_failure) = context.item_failure.clone() else {
            return context;
        };
        let (chosen, operation) = (context.chosen.clone(), step.operation);
        let again = worker_question(self, FailureAnswer::Cancel, move |window, item: FailedItem| {
            let chosen = chosen.clone();
            async move {
                let shown = note_shown_items(vec![item.uri.clone()]).await;
                let items = named_items(vec![item.uri]);
                let was_asked = window.asks_before_deleting();
                let words = |subject| match item.mode {
                    TransferMode::Delete => permanent_words(&items, operation, was_asked, subject),
                    _ => recycle_confirmation(subject),
                };
                // The Undo runs already, and the user may be typing.
                let is_yes = window.confirm_deletion(&items, words, true, Asker::Undo, &Needs::Nothing);
                if is_yes.await {
                    chosen.agree(shown);
                    FailureAnswer::Retry
                } else {
                    FailureAnswer::Cancel
                }
            }
        });
        let chosen = context.chosen.clone();
        let asker = FailureAsker::new(move |item: &FailedItem| {
            if chosen.take_outdated(&item.uri) {
                again(item)
            } else {
                about_failure.ask(item)
            }
        });
        OperationContext {
            item_failure: Some(asker),
            ..context
        }
    }

    /// Whether the settings have a permanent delete asked about first.
    fn asks_before_deleting(&self) -> bool {
        self.context().settings_data().preferences.confirm_delete
    }

    /// The label of the Undo or Redo command now, such as "Undo Rename",
    /// or its plain name while it has nothing to do.
    pub(crate) fn journal_label(&self, direction: JournalDirection) -> String {
        self.context()
            .journal_label(direction)
            .unwrap_or_else(|| direction.command_name().to_owned())
    }
}

#[cfg(test)]
mod tests {
    /// How many old files Undo can't bring back is said through
    /// `ngettext`, so a translation can give each count its own form: the
    /// message template has the plural.
    ///
    /// parity: OPS-028
    #[test]
    fn the_count_of_replaced_files_has_plural_forms() {
        let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../po/openxplorer.pot");
        let template = std::fs::read_to_string(template).expect("the message template");
        let plural = "msgid \"{count} file was replaced, so Undo can't bring back the old file.\"\n\
                      msgid_plural \"{count} files were replaced, so Undo can't bring back the old files.\"";
        assert!(template.contains(plural), "a plural entry in the template");
    }

    use ox_core::ops::{Operation, UndoRecord};

    fn restore(uris: &[&str]) -> UndoRecord {
        UndoRecord::Restore {
            restored: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        }
    }

    /// Redo after an Undo of a delete takes back every item that came
    /// back: those looked up again as no longer in the Recycle Bin and
    /// found after all, and those restored past "Replace or Skip Files".
    ///
    /// parity: OPS-029, OPS-031
    #[test]
    fn redo_takes_back_the_items_of_both_parts_of_the_undo() {
        let (late, asked) = ("file:///tmp/example/late.txt", "file:///tmp/example/asked.txt");
        assert_eq!(super::joined(None, None), None);
        assert_eq!(
            super::joined(Some(restore(&[late])), None),
            Some(restore(&[late]))
        );
        assert_eq!(
            super::joined(None, Some(restore(&[asked]))),
            Some(restore(&[asked]))
        );
        assert_eq!(
            super::joined(Some(restore(&[late])), Some(restore(&[asked]))),
            Some(restore(&[late, asked]))
        );
        let replaced = UndoRecord::Replace {
            operation: Operation::Restore,
            steps: vec![restore(&[asked])],
            replaced: vec![std::path::PathBuf::from("/tmp/example/asked.txt")],
            replaced_files: ox_core::transfer::TrashedFiles::default(),
            replaced_since: 7,
            overwritten: Vec::new(),
        };
        assert_eq!(
            super::joined(Some(restore(&[late])), Some(replaced)),
            Some(UndoRecord::Replace {
                operation: Operation::Restore,
                steps: vec![restore(&[late]), restore(&[asked])],
                replaced: vec![std::path::PathBuf::from("/tmp/example/asked.txt")],
                replaced_files: ox_core::transfer::TrashedFiles::default(),
                replaced_since: 7,
                overwritten: Vec::new(),
            })
        );
    }
}
