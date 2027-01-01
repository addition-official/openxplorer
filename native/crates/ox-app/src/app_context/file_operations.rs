// SPDX-License-Identifier: AGPL-3.0-only
//! What the file operations of every window share: the undo journal
//! (OPS-029, OPS-031). Their previous-versions protection (XFER-020) is
//! [`super::previous_versions`]'s.
//!
//! The Python app had no Undo. Like Dolphin's undo manager, the journal
//! here belongs to the application: Undo in any window reverses the newest
//! operation of any window, and every window hears `journal-changed` to
//! relabel its Undo and Redo commands.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::{FinalChange, JournalDirection, JournalEntry, Operation, StepItems, UndoRecord};

use super::{AppContext, JOURNAL_CHANGED};

impl AppContext {
    /// The label of the Undo or Redo command, such as `Undo Rename`;
    /// `None` while it has nothing to do.
    pub(crate) fn journal_label(&self, direction: JournalDirection) -> Option<String> {
        self.imp().undo_journal.borrow().label(direction)
    }

    /// Remembers a finished operation for Undo.
    pub(crate) fn record_operation(&self, record: UndoRecord) {
        crate::thumbnails::follow_moves(record.moved_items());
        self.imp().undo_journal.borrow_mut().record(record.clone());
        self.note_step_items(record);
        self.notify_journal_changed();
    }

    /// Takes the step Undo or Redo carries out now, so no other window
    /// takes it too.
    pub(crate) fn take_journal_step(&self, direction: JournalDirection) -> Option<JournalEntry> {
        let step = self.imp().undo_journal.borrow_mut().take(direction);
        self.notify_journal_changed();
        step
    }

    /// Remembers that files were changed in a way nothing can take back, so
    /// Undo stops there and says so.
    pub(crate) fn record_final(&self, change: FinalChange) {
        self.record_operation(UndoRecord::Final { change });
    }

    /// The step `direction` takes next when nothing can take it back, what
    /// it changed, and the label of the step before it, if any.
    pub(crate) fn final_change_ahead(
        &self,
        direction: JournalDirection,
    ) -> Option<(JournalEntry, FinalChange, Option<String>)> {
        let journal = self.imp().undo_journal.borrow();
        let step = journal.next(direction)?;
        let UndoRecord::Final { change } = &step.record else {
            return None;
        };
        Some((step.clone(), change.clone(), journal.label_after_next(direction)))
    }

    /// Forgets the change the user was told Undo cannot take back.
    pub(crate) fn forget_journal_step(&self, step: &JournalEntry) {
        self.imp().undo_journal.borrow_mut().forget(step);
        self.notify_journal_changed();
    }

    /// Returns a step whose reversal was refused before anything changed,
    /// or the rest of one the user cancelled.
    pub(crate) fn put_back_journal_step(&self, direction: JournalDirection, step: JournalEntry) {
        self.imp().undo_journal.borrow_mut().put_back(direction, step);
        self.notify_journal_changed();
    }

    /// Records what a reversal in `direction` did, so the other command
    /// can take it back.
    #[cfg(test)]
    pub(crate) fn record_reversal(
        &self,
        direction: JournalDirection,
        operation: Operation,
        inverse: Option<UndoRecord>,
    ) {
        self.record_reversal_since(direction, operation, None, inverse);
    }

    /// [`Self::record_reversal`] of an operation that was recorded at
    /// `recorded_at`, else now, which tells what changed since.
    pub(crate) fn record_reversal_since(
        &self,
        direction: JournalDirection,
        operation: Operation,
        recorded_at: Option<u64>,
        inverse: Option<UndoRecord>,
    ) {
        // What the reversal did is what its inverse would undo.
        if let Some(inverse) = &inverse {
            crate::thumbnails::follow_moves(inverse.moved_items());
        }
        let mut journal = self.imp().undo_journal.borrow_mut();
        match recorded_at {
            Some(time) => journal.record_reversal_since(direction, operation, time, inverse.clone()),
            None => journal.record_reversal(direction, operation, inverse.clone()),
        }
        drop(journal);
        if let Some(inverse) = inverse {
            self.note_step_items(inverse);
        }
        self.notify_journal_changed();
    }

    /// Notes which items the step just recorded, `record`, is about, so
    /// that taking it back never touches another one in the place of one.
    fn note_step_items(&self, record: UndoRecord) {
        let order = self.imp().undo_journal.borrow().latest_order();
        let context = self.downgrade();
        glib::spawn_future_local(async move {
            let items = StepItems::of(&record).await;
            if let Some(context) = context.upgrade() {
                context.imp().undo_journal.borrow_mut().note_items(order, items);
            }
        });
    }

    fn notify_journal_changed(&self) {
        self.emit_by_name::<()>(JOURNAL_CHANGED, &[]);
    }

    /// Calls `callback` whenever Undo or Redo would now do something else.
    pub(crate) fn connect_journal_changed(&self, callback: impl Fn() + 'static) -> glib::SignalHandlerId {
        self.connect_local(JOURNAL_CHANGED, false, move |_| {
            callback();
            None
        })
    }
}
