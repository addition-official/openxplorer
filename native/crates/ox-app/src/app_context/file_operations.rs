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
use ox_core::archive::{ArchiveState, ArchiveStep};
use ox_core::ops::{
    FinalChange, JournalDirection, JournalEntry, KeptCopies, Operation, StepItems, UndoRecord,
};

use super::{AppContext, ITEMS_MOVED, JOURNAL_CHANGED};

impl AppContext {
    /// The label of the Undo or Redo command, such as `Undo Rename`;
    /// `None` while it has nothing to do.
    pub(crate) fn journal_label(&self, direction: JournalDirection) -> Option<String> {
        self.imp().undo_journal.borrow().label(direction)
    }

    /// Remembers a finished operation for Undo.
    pub(crate) fn record_operation(&self, record: UndoRecord) {
        self.notify_items_moved(record.moved_items());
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

    /// Whether the step `direction` takes next is one inside an archive.
    pub(crate) fn is_next_in_archive(&self, direction: JournalDirection) -> bool {
        let journal = self.imp().undo_journal.borrow();
        let next = journal.next(direction);
        next.is_some_and(|step| matches!(step.record, UndoRecord::InArchive { .. }))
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

    /// The label of the step `direction` takes next, when it can be
    /// reversed.
    pub(crate) fn reversible_label(&self, direction: JournalDirection) -> Option<String> {
        let journal = self.imp().undo_journal.borrow();
        let step = journal.next(direction)?;
        (step.operation != Operation::Final).then(|| step.label(direction))
    }

    /// Forgets the change the user was told Undo cannot take back.
    pub(crate) fn forget_journal_step(&self, step: &JournalEntry) {
        self.imp().undo_journal.borrow_mut().forget(step);
        self.notify_journal_changed();
    }

    /// The step whose Undo would take away a copy at one of `places`.
    pub(crate) fn step_copying_to(&self, places: &[String]) -> Option<JournalEntry> {
        let journal = self.imp().undo_journal.borrow();
        journal.step_copying_to(places).cloned()
    }

    /// The copies at `places` stay whatever Undo does: they are about to
    /// be the only ones ([`ox_core::ops::UndoJournal::keep_copies`]).
    pub(crate) fn keep_copies(&self, places: &[String]) -> KeptCopies {
        let kept = self.imp().undo_journal.borrow_mut().keep_copies(places);
        self.notify_journal_changed();
        kept
    }

    /// Undo takes back `kept` again: what they were copied from stays.
    pub(crate) fn release_copies(&self, kept: KeptCopies) {
        self.imp().undo_journal.borrow_mut().release_copies(kept);
        self.notify_journal_changed();
    }

    /// The items `step` added to an archive stay there whatever Undo does,
    /// as they leave the archive at `from`; false when they were taken out
    /// again already ([`ox_core::ops::UndoJournal::keep_added`]).
    pub(crate) fn keep_added(&self, step: &ArchiveStep, from: &str) -> bool {
        let is_kept = self.imp().undo_journal.borrow_mut().keep_added(step, from);
        self.notify_journal_changed();
        is_kept
    }

    /// Undo takes `step` again: nothing left the archive at `from`.
    pub(crate) fn release_added(&self, step: ArchiveStep, from: &str) {
        self.imp().undo_journal.borrow_mut().release_added(step, from);
        self.notify_journal_changed();
    }

    /// The app wrote the archive `from` anew as `to`: older steps about it
    /// go on from there.
    pub(crate) fn archive_rewritten(&self, from: ArchiveState, to: ArchiveState) {
        self.imp().undo_journal.borrow_mut().archive_rewritten(from, to);
    }

    /// Whether the archive is in `state` by a change of the app itself.
    pub(crate) fn has_written_archive(&self, state: ArchiveState) -> bool {
        self.imp().undo_journal.borrow().has_written(state)
    }

    /// Returns a step whose reversal was refused before anything changed,
    /// or the rest of one the user cancelled.
    pub(crate) fn put_back_journal_step(&self, direction: JournalDirection, step: JournalEntry) {
        self.imp().undo_journal.borrow_mut().put_back(direction, step);
        self.notify_journal_changed();
    }

    /// Records what a reversal in `direction` did, so the other command
    /// can take it back.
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
            self.notify_items_moved(inverse.moved_items());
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

    /// Has what keeps an item's address follow the `moved` items: their
    /// thumbnails, and whatever listens to [`Self::connect_items_moved`].
    fn notify_items_moved(&self, moved: Vec<(String, String)>) {
        let items = ox_core::location::MovedItems::new(&moved);
        crate::thumbnails::follow_moves(moved);
        if !items.is_empty() {
            self.emit_by_name::<()>(ITEMS_MOVED, &[&glib::BoxedAnyObject::new(items)]);
        }
    }

    /// Calls `callback` with the items an operation, an Undo or a Redo
    /// renamed or moved, once it is done.
    pub(crate) fn connect_items_moved(
        &self,
        callback: impl Fn(&ox_core::location::MovedItems) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_local(ITEMS_MOVED, false, move |values| {
            if let Ok(items) = values[1].get::<glib::BoxedAnyObject>() {
                callback(&items.borrow::<ox_core::location::MovedItems>());
            }
            None
        })
    }
}
