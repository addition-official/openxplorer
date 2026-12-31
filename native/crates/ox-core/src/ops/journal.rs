// SPDX-License-Identifier: AGPL-3.0-only
//! The undo journal: the operations Undo can reverse and the reversals
//! Redo can take back (OPS-029, OPS-031).
//!
//! New in the native app; the Python app has no Undo or Redo. Like the undo
//! managers of Dolphin and Nautilus, the journal keeps two stacks. Undo
//! takes the newest operation, and once its reversal ran, the record that
//! reverses the reversal ([`UndoRecord::inverse`]) goes onto the Redo stack;
//! Redo does the same the other way round. Each entry keeps the title of
//! the operation the user started, so both commands keep naming it ("Undo
//! New", "Redo New", as Windows Explorer words them) whatever record
//! reverses it now. A new
//! operation empties the Redo stack, as in every editor. A change that
//! nothing can reverse is a step too: Undo stops at it and says so, instead of reversing the operation before it.

use std::collections::VecDeque;

use super::run_transfer::unix_seconds_now;
use crate::archive::{ArchiveState, ArchiveStep};
use crate::network::Places;

use super::step_items::StepItems;
use super::undo::{FinalChange, Operation, UndoRecord};

/// How many operations the journal remembers; older ones are dropped.
pub const UNDO_LIMIT: usize = 100;

/// Which way the journal is walked: back through the operations (Undo) or
/// forward through the undone ones (Redo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalDirection {
    /// Reverses the newest operation (Ctrl+Z).
    Undo,
    /// Takes back the newest Undo (Ctrl+Shift+Z, Ctrl+Y).
    Redo,
}

impl JournalDirection {
    /// The command's name, `Undo` or `Redo`.
    pub fn command_name(self) -> &'static str {
        match self {
            JournalDirection::Undo => crate::i18n::gettext_static("Undo"),
            JournalDirection::Redo => crate::i18n::gettext_static("Redo"),
        }
    }

    /// The other direction: a finished Undo can be redone, and a finished
    /// Redo undone.
    fn opposite(self) -> Self {
        match self {
            JournalDirection::Undo => JournalDirection::Redo,
            JournalDirection::Redo => JournalDirection::Undo,
        }
    }
}

/// One step either command can take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    /// The operation the user started, which names both commands.
    pub operation: Operation,
    /// What reverses the operation's current effect.
    pub record: UndoRecord,
    /// When the operation was recorded, in seconds since the Unix epoch, so
    /// Undo can tell which copies changed since (OPS-030). Undo and Redo keep
    /// it: they change no item.
    pub recorded_at: u64,
    /// Its place among all the journal ever recorded: a later one is higher,
    /// also within one second.
    pub order: u64,
    /// The items it is about, once they are noted.
    pub items: StepItems,
}

impl JournalEntry {
    /// The entry of a finished operation, titled after it.
    fn of_operation(record: UndoRecord, order: u64) -> Self {
        Self {
            operation: record.operation(),
            record,
            recorded_at: unix_seconds_now(),
            order,
            items: StepItems::default(),
        }
    }

    /// The command label for this step, such as `Undo Rename`.
    pub fn label(&self, direction: JournalDirection) -> String {
        self.operation.label(direction).to_owned()
    }
}

/// The steps [`UndoJournal::keep_copies`] changed: each one's place, oldest
/// first, the step as it was, and what was left of it.
#[derive(Debug, Default)]
pub struct KeptCopies {
    steps: Vec<(usize, JournalEntry, Option<JournalEntry>)>,
}

/// The steps Undo and Redo can take, newest last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoJournal {
    undo: VecDeque<JournalEntry>,
    redo: VecDeque<JournalEntry>,
    /// The files archives became by the app's own changes, newest last.
    written: VecDeque<ArchiveState>,
    /// The order of the step recorded last.
    latest: u64,
}

impl UndoJournal {
    /// An empty journal: Undo and Redo are disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remembers a finished operation. A new operation makes the undone
    /// ones impossible to redo, so the Redo stack is emptied. Changes of
    /// one kind that cannot be undone, in a row, are one step: Undo says once
    /// that it cannot take them back ([`Self::forget`]).
    pub fn record(&mut self, record: UndoRecord) {
        self.redo.clear();
        // Not across a step taken meanwhile, which may come back between them.
        let is_repeated = matches!(record, UndoRecord::Final { .. })
            && self
                .undo
                .back()
                .is_some_and(|last| last.order == self.latest && last.record == record);
        if is_repeated {
            self.undo.pop_back();
        }
        if let UndoRecord::InArchive { step, .. } = &record {
            self.remember_written(step.now());
        }
        let order = self.next_order();
        push_bounded(&mut self.undo, JournalEntry::of_operation(record, order));
    }

    /// The order of a step recorded now.
    fn next_order(&mut self) -> u64 {
        self.latest += 1;
        self.latest
    }

    fn remember_written(&mut self, state: ArchiveState) {
        if self.written.len() == UNDO_LIMIT {
            self.written.pop_front();
        }
        self.written.push_back(state);
    }

    /// Whether an archive is in `state` by a change of the app itself, so a
    /// step that no longer fits it was not put out of date by another
    /// program.
    pub fn has_written(&self, state: ArchiveState) -> bool {
        self.written.contains(&state)
    }

    /// The order of the step recorded last, to note its items by.
    pub fn latest_order(&self) -> u64 {
        self.latest
    }

    /// Notes `items` as those of the step recorded as `order`, unless it was
    /// taken or forgotten by now.
    pub fn note_items(&mut self, order: u64, items: StepItems) {
        let mut steps = self.undo.iter_mut().chain(&mut self.redo);
        if let Some(step) = steps.find(|step| step.order == order) {
            step.items = items;
        }
    }

    /// The operation Undo would reverse next.
    pub fn last(&self) -> Option<&UndoRecord> {
        self.undo.back().map(|entry| &entry.record)
    }

    /// Removes and returns the operation to reverse now, forgetting its
    /// title; [`Self::take`] keeps it for Redo.
    pub fn take_last(&mut self) -> Option<UndoRecord> {
        self.undo.pop_back().map(|entry| entry.record)
    }

    /// True when there is nothing to undo, so the command is disabled.
    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    /// The number of operations that can be undone.
    pub fn len(&self) -> usize {
        self.undo.len()
    }

    /// The label of the command walking `direction`, such as `Undo
    /// Rename`; `None` when it has nothing to do and is disabled.
    pub fn label(&self, direction: JournalDirection) -> Option<String> {
        let entry = self.stack(direction).back()?;
        Some(entry.label(direction))
    }

    /// The step `direction` takes next, left where it is.
    pub fn next(&self, direction: JournalDirection) -> Option<&JournalEntry> {
        self.stack(direction).back()
    }

    /// The label of the step `direction` takes after the next one, when it
    /// has one that can be reversed.
    pub fn label_after_next(&self, direction: JournalDirection) -> Option<String> {
        let mut steps = self.stack(direction).iter().rev();
        let next = steps.next()?;
        let entry = steps.find(|entry| !is_repeated(entry, next))?;
        (entry.operation != Operation::Final).then(|| entry.label(direction))
    }

    /// Forgets `entry`, a step nothing can reverse, and the same change right
    /// before it, once the user was told so; nothing happens when it is not
    /// the step Undo takes next any more.
    pub fn forget(&mut self, entry: &JournalEntry) {
        if self.undo.back() != Some(entry) {
            return;
        }
        while self.undo.back().is_some_and(|last| is_repeated(last, entry)) {
            self.undo.pop_back();
        }
    }

    /// The newest step whose Undo would take away a copy at one of `places`
    /// or inside it.
    pub fn step_copying_to(&self, places: &[String]) -> Option<&JournalEntry> {
        let places = Places::new(places);
        self.undo.iter().rev().find(|step| {
            step.operation == Operation::Copy
                && step.record.clone().without_copies_at(&places).as_ref() != Some(&step.record)
        })
    }

    /// Takes the copies at `places`, or inside them, out of the copies
    /// Undo would take back: they are about to be the only ones, as what
    /// they were cut from leaves its archive. Every step that copied there
    /// lets go of them, also an older one. What changed, for
    /// [`Self::release_copies`] when nothing left the archive after all.
    #[must_use]
    pub fn keep_copies(&mut self, places: &[String]) -> KeptCopies {
        let places = Places::new(places);
        let mut kept = KeptCopies::default();
        let steps = std::mem::take(&mut self.undo);
        for (place, step) in steps.into_iter().enumerate() {
            if step.operation != Operation::Copy {
                self.undo.push_back(step);
                continue;
            }
            let left = step
                .record
                .clone()
                .without_copies_at(&places)
                .map(|record| JournalEntry {
                    record,
                    ..step.clone()
                });
            self.undo.extend(left.clone());
            if left.as_ref() != Some(&step) {
                kept.steps.push((place, step, left));
            }
        }
        kept
    }

    /// Lets Undo take back again what [`Self::keep_copies`] took out of its
    /// steps. A step Undo took meanwhile stays gone.
    pub fn release_copies(&mut self, kept: KeptCopies) {
        for (place, step, left) in kept.steps {
            match left {
                None if self.undo.len() == UNDO_LIMIT => {}
                None => self.undo.insert(place.min(self.undo.len()), step),
                Some(left) => {
                    if let Some(now) = self.undo.iter_mut().rev().find(|now| **now == left) {
                        *now = step;
                    }
                }
            }
        }
    }

    /// Has no Undo take the items `step` added to an archive out of it
    /// again: they are about to be the only ones, as they leave the archive
    /// they were cut from. The step stays as one nothing can take back, a
    /// move out of `from`. False, and nothing is changed, when the step is
    /// not waiting for Undo any more: it was undone meanwhile.
    #[must_use]
    pub fn keep_added(&mut self, step: &ArchiveStep, from: &str) -> bool {
        let Some(entry) = self.undo.iter_mut().rev().find(|entry| is_step(entry, step)) else {
            return false;
        };
        entry.operation = Operation::Final;
        entry.record = moved_out_of(from);
        true
    }

    /// Lets Undo take `step` again after [`Self::keep_added`], as nothing
    /// left the archive `from` after all.
    pub fn release_added(&mut self, step: ArchiveStep, from: &str) {
        let kept = moved_out_of(from);
        if let Some(entry) = self.undo.iter_mut().rev().find(|entry| entry.record == kept) {
            entry.operation = Operation::Copy;
            entry.record = UndoRecord::InArchive {
                operation: Operation::Copy,
                step,
            };
        }
    }

    /// The archive's file `from` was written anew as `to` by the app: every
    /// step about `from` goes on from there.
    pub fn archive_rewritten(&mut self, from: ArchiveState, to: ArchiveState) {
        self.remember_written(to);
        for entry in self.undo.iter_mut().chain(&mut self.redo) {
            if let UndoRecord::InArchive { step, .. } = &mut entry.record {
                step.follow(from, to);
            }
        }
    }

    /// Removes and returns the step `direction` takes now. Take it before
    /// the reversal starts, so no other window can take the same step;
    /// give it back with [`Self::put_back`] when the reversal changed
    /// nothing, or record what it did with [`Self::record_reversal`].
    pub fn take(&mut self, direction: JournalDirection) -> Option<JournalEntry> {
        self.stack_mut(direction).pop_back()
    }

    /// Returns a step taken in `direction` whose reversal was refused
    /// before it changed anything, or what a reversal the user cancelled
    /// left of it, so the command can go on with it. It goes back to its
    /// place: below what another window did since the step was taken, as
    /// while a question of the Undo was open.
    pub fn put_back(&mut self, direction: JournalDirection, entry: JournalEntry) {
        let stack = self.stack_mut(direction);
        let is_newer = |other: &&JournalEntry| other.order > entry.order;
        let newer = stack.iter().rev().take_while(is_newer).count();
        let newest = stack.split_off(stack.len() - newer);
        push_bounded(stack, entry);
        for entry in newest {
            push_bounded(stack, entry);
        }
    }

    /// Records that the step of `operation` was reversed in `direction`:
    /// `inverse` (see [`UndoRecord::inverse`]) goes onto the other stack,
    /// so the other command can take the reversal back. Nothing is recorded
    /// when nothing was reversed.
    pub fn record_reversal(
        &mut self,
        direction: JournalDirection,
        operation: Operation,
        inverse: Option<UndoRecord>,
    ) {
        self.record_reversal_since(direction, operation, unix_seconds_now(), inverse);
    }

    /// [`Self::record_reversal`] of an operation that was recorded at
    /// `recorded_at` ([`JournalEntry::recorded_at`]).
    pub fn record_reversal_since(
        &mut self,
        direction: JournalDirection,
        operation: Operation,
        recorded_at: u64,
        inverse: Option<UndoRecord>,
    ) {
        let Some(record) = inverse else {
            return;
        };
        let entry = JournalEntry {
            operation,
            record,
            recorded_at,
            order: self.next_order(),
            items: StepItems::default(),
        };
        push_bounded(self.stack_mut(direction.opposite()), entry);
    }

    fn stack(&self, direction: JournalDirection) -> &VecDeque<JournalEntry> {
        match direction {
            JournalDirection::Undo => &self.undo,
            JournalDirection::Redo => &self.redo,
        }
    }

    fn stack_mut(&mut self, direction: JournalDirection) -> &mut VecDeque<JournalEntry> {
        match direction {
            JournalDirection::Undo => &mut self.undo,
            JournalDirection::Redo => &mut self.redo,
        }
    }
}

/// Whether `entry` takes back what `step` does.
fn is_step(entry: &JournalEntry, wanted: &ArchiveStep) -> bool {
    matches!(&entry.record, UndoRecord::InArchive { step, .. } if step == wanted)
}

/// The record of a move out of the archive `from` nothing can take back.
fn moved_out_of(from: &str) -> UndoRecord {
    UndoRecord::Final {
        change: FinalChange::MovedOutOfArchive {
            archive_uri: from.to_owned(),
        },
    }
}

/// Whether `entry` is the change `told` that nothing can take back, of which
/// Undo tells once for all in a row.
fn is_repeated(entry: &JournalEntry, told: &JournalEntry) -> bool {
    matches!(told.record, UndoRecord::Final { .. }) && entry.record == told.record
}

/// Pushes `entry` onto `stack`, forgetting the oldest entry beyond
/// [`UNDO_LIMIT`].
fn push_bounded(stack: &mut VecDeque<JournalEntry>, entry: JournalEntry) {
    if stack.len() == UNDO_LIMIT {
        stack.pop_front();
    }
    stack.push_back(entry);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::ItemKind;
    use crate::ops::FinalChange;

    fn rename(number: usize) -> UndoRecord {
        UndoRecord::Rename {
            original_uri: format!("file:///tmp/{number}"),
            renamed_uri: format!("file:///tmp/{number}-renamed"),
        }
    }

    fn new_folder() -> UndoRecord {
        UndoRecord::Create {
            uri: "file:///tmp/New%20folder".into(),
            kind: ItemKind::Folder,
        }
    }

    /// What reversing the new folder's creation did: it went to the Trash,
    /// so the inverse restores it.
    fn restore_new_folder() -> UndoRecord {
        UndoRecord::Trash {
            original_paths: vec![std::path::PathBuf::from("/tmp/New folder")],
            trashed_since: 7,
            files: crate::transfer::TrashedFiles::default(),
        }
    }

    /// One record of every kind of operation Undo can reverse.
    fn one_of_each_operation() -> Vec<UndoRecord> {
        vec![
            rename(1),
            UndoRecord::BatchRename { items: Vec::new() },
            UndoRecord::Link { links: Vec::new() },
            new_folder(),
            UndoRecord::Create {
                uri: "file:///tmp/New%20file.txt".into(),
                kind: ItemKind::File,
            },
            UndoRecord::Copy { copies: Vec::new() },
            UndoRecord::Duplicate { copies: Vec::new() },
            UndoRecord::Move { items: Vec::new() },
            restore_new_folder(),
            UndoRecord::Restore { restored: Vec::new() },
        ]
    }

    /// Each Undo and Redo label is one message of its own in the
    /// translation template, so a translator words the whole phrase: in
    /// Polish, for example, the operation's name changes inside "Undo …",
    /// which a composed "{command} {title}" from the standalone command
    /// names cannot express.
    #[test]
    fn every_undo_and_redo_label_is_translated_as_one_phrase() {
        let template = include_str!("../../../../po/openxplorer.pot");

        for record in one_of_each_operation() {
            let entry = JournalEntry::of_operation(record, 1);
            for direction in [JournalDirection::Undo, JournalDirection::Redo] {
                let label = entry.label(direction);
                let message = format!("\nmsgid \"{label}\"\n");
                assert!(template.contains(&message), "{label} is not one message");
            }
        }
        assert!(!template.contains("msgid \"{command} {title}\""));
        assert!(!template.contains("msgid \"Undo {title}\""));
    }

    #[test]
    fn undo_reverses_the_newest_operation_first() {
        let mut journal = UndoJournal::new();
        assert!(journal.is_empty());

        journal.record(rename(1));
        journal.record(rename(2));

        assert_eq!(journal.last(), Some(&rename(2)));
        assert_eq!(journal.take_last(), Some(rename(2)));
        assert_eq!(journal.take_last(), Some(rename(1)));
        assert_eq!(journal.take_last(), None);
    }

    #[test]
    fn the_journal_forgets_the_oldest_operation_beyond_its_limit() {
        let mut journal = UndoJournal::new();

        for number in 0..=UNDO_LIMIT {
            journal.record(rename(number));
        }

        assert_eq!(journal.len(), UNDO_LIMIT);
        let oldest = std::iter::from_fn(|| journal.take_last()).last();
        assert_eq!(oldest, Some(rename(1)));
    }

    /// parity: OPS-029, OPS-031
    #[test]
    fn undo_and_redo_keep_naming_the_operation_the_user_started() {
        let mut journal = UndoJournal::new();
        journal.record(new_folder());
        assert_eq!(journal.label(JournalDirection::Undo).as_deref(), Some("Undo New"));
        assert_eq!(journal.label(JournalDirection::Redo), None);

        let undone = journal
            .take(JournalDirection::Undo)
            .expect("an operation to undo");
        journal.record_reversal(
            JournalDirection::Undo,
            undone.operation,
            Some(restore_new_folder()),
        );

        assert_eq!(journal.label(JournalDirection::Undo), None);
        assert_eq!(journal.label(JournalDirection::Redo).as_deref(), Some("Redo New"));
        let redone = journal.take(JournalDirection::Redo).expect("an undo to redo");
        assert_eq!(redone.record, restore_new_folder());
        let restored = UndoRecord::Restore {
            restored: vec!["file:///tmp/New%20folder".into()],
        };
        journal.record_reversal(JournalDirection::Redo, redone.operation, Some(restored));
        assert_eq!(journal.label(JournalDirection::Undo).as_deref(), Some("Undo New"));
    }

    #[test]
    fn a_new_operation_cannot_be_followed_by_an_older_redo() {
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        let undone = journal
            .take(JournalDirection::Undo)
            .expect("an operation to undo");
        journal.record_reversal(JournalDirection::Undo, undone.operation, Some(rename(9)));

        journal.record(rename(2));

        assert_eq!(journal.label(JournalDirection::Redo), None);
        assert_eq!(
            journal.label(JournalDirection::Undo).as_deref(),
            Some("Undo Rename")
        );
    }

    fn change_in(archive: &str) -> UndoRecord {
        UndoRecord::Final {
            change: FinalChange::DeletedInArchive {
                archive_uri: format!("file:///tmp/{archive}"),
            },
        }
    }

    /// A change inside an archive is the step Undo comes to first, under
    /// the command's plain name, and nothing undone before it can be
    /// redone; several in a row in one archive are one step.
    ///
    /// parity: OPS-029, OPS-031
    #[test]
    fn a_change_inside_an_archive_stands_before_the_older_steps() {
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        let undone = journal.take(JournalDirection::Undo).expect("a step");
        journal.record_reversal(JournalDirection::Undo, undone.operation, Some(rename(9)));
        journal.record(rename(2));
        journal.record(change_in("box.zip"));
        journal.record(change_in("box.zip"));
        journal.record(change_in("other.zip"));

        assert_eq!(journal.label(JournalDirection::Undo).as_deref(), Some("Undo"));
        assert_eq!(journal.label(JournalDirection::Redo), None);
        for archive in ["other.zip", "box.zip"] {
            let told = journal.next(JournalDirection::Undo).expect("a step").clone();
            assert_eq!(told.record, change_in(archive));
            journal.forget(&told);
            journal.forget(&told);
        }
        assert_eq!(journal.last(), Some(&rename(2)), "the older step waits");
    }

    fn copies(uris: &[&str]) -> UndoRecord {
        UndoRecord::Copy {
            copies: uris.iter().map(|uri| (*uri).to_owned()).collect(),
        }
    }

    /// Items cut out of an archive, once pasted, leave the step that would
    /// take them away: whole folders too, older steps too, and with them
    /// the files they replaced. What stays in the archive is undone as
    /// before, and everything is when nothing left the archive.
    ///
    /// parity: OPS-029, ARC-030
    #[test]
    fn the_only_copies_of_items_cut_from_an_archive_are_never_undone() {
        let deleted = |path: &str| std::path::PathBuf::from(path);
        let replacing = |copy: &[&str], replaced: Vec<_>, overwritten: Vec<String>| UndoRecord::Replace {
            operation: Operation::Copy,
            steps: if copy.is_empty() {
                Vec::new()
            } else {
                vec![copies(copy)]
            },
            replaced,
            replaced_files: crate::transfer::TrashedFiles::default(),
            replaced_since: 5,
            overwritten,
        };
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        journal.record(copies(&["file:///t/a.txt"]));
        journal.record(replacing(
            &["file:///t/a.txt", "file:///t/Docs/b.txt", "file:///t/Docs2/c.txt"],
            vec![deleted("/t/a.txt"), deleted("/t/d.txt")],
            vec!["file:///t/Docs/o.txt".into()],
        ));
        let before = journal.clone();
        let places = ["file:///t/a.txt".to_owned(), "file:///t/Docs".to_owned()];
        assert!(journal.step_copying_to(&places).is_some());

        let kept = journal.keep_copies(&places);
        assert_eq!(journal.len(), 2, "the older copy has nothing left to undo");
        assert_eq!(
            journal.last(),
            Some(&replacing(
                &["file:///t/Docs2/c.txt"],
                vec![deleted("/t/d.txt")],
                Vec::new()
            ))
        );
        assert!(journal.step_copying_to(&places).is_none());

        journal.release_copies(kept);
        assert_eq!(journal, before);
        assert!(journal
            .keep_copies(&["file:///elsewhere".into()])
            .steps
            .is_empty());
        assert_eq!(journal, before);
    }

    #[test]
    fn a_refused_reversal_is_put_back_and_a_reversal_of_nothing_is_not_recorded() {
        let mut journal = UndoJournal::new();
        journal.record(rename(1));

        let refused = journal
            .take(JournalDirection::Undo)
            .expect("an operation to undo");
        journal.put_back(JournalDirection::Undo, refused);
        let nothing_done = journal.take(JournalDirection::Undo).expect("the step is back");
        journal.record_reversal(JournalDirection::Undo, nothing_done.operation, None);

        assert!(journal.is_empty());
        assert_eq!(journal.label(JournalDirection::Redo), None);
    }

    /// Undo in one window asks a question; meanwhile another window renames
    /// a file. After Cancel the rename is the newest operation, and Undo
    /// takes it first.
    ///
    /// parity: OPS-029
    #[test]
    fn a_step_put_back_goes_below_what_another_window_did_meanwhile() {
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        journal.record(rename(2));
        let step = journal
            .take(JournalDirection::Undo)
            .expect("an operation to undo");
        journal.record(rename(3));
        journal.put_back(JournalDirection::Undo, step);

        assert_eq!(journal.len(), 3);
        for number in [3, 2, 1] {
            assert_eq!(journal.take_last(), Some(rename(number)));
        }
    }

    /// Properties are changed, a file is renamed, and while Undo of the
    /// rename asks a question another window changes properties. After Cancel
    /// that change is the newest, and Undo stops at it first; the first
    /// change stays below the rename.
    ///
    /// parity: OPS-029
    #[test]
    fn a_change_made_while_undo_asks_is_the_newest_and_not_joined_to_an_older_one() {
        let properties = || UndoRecord::Final {
            change: FinalChange::Properties,
        };
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        journal.record(properties());
        journal.record(rename(2));
        let step = journal.take(JournalDirection::Undo).expect("the rename");
        journal.record(properties());
        journal.put_back(JournalDirection::Undo, step);

        let told = journal.next(JournalDirection::Undo).expect("a step").clone();
        assert_eq!(told.record, properties(), "the change comes first");
        assert_eq!(
            journal.label_after_next(JournalDirection::Undo).as_deref(),
            Some("Undo Rename")
        );
        journal.forget(&told);
        for step in [rename(2), properties(), rename(1)] {
            assert_eq!(journal.take_last(), Some(step));
        }
        assert!(journal.is_empty());
    }

    /// Two changes nothing can take back with nothing left between them are
    /// told once; one made while the message is up is told again.
    ///
    /// parity: OPS-029
    #[test]
    fn changes_in_a_row_are_told_once() {
        let mut journal = UndoJournal::new();
        journal.record(rename(1));
        journal.record(change_in("box.zip"));
        journal.record(rename(2));
        let undone = journal.take(JournalDirection::Undo).expect("the rename");
        journal.record_reversal(JournalDirection::Undo, undone.operation, Some(rename(9)));
        journal.record(change_in("box.zip"));

        let told = journal.next(JournalDirection::Undo).expect("a step").clone();
        assert_eq!(
            journal.label_after_next(JournalDirection::Undo).as_deref(),
            Some("Undo Rename")
        );
        journal.record(change_in("box.zip"));
        journal.forget(&told);
        let told = journal.next(JournalDirection::Undo).expect("told again").clone();
        assert_eq!(told.record, change_in("box.zip"));
        journal.forget(&told);
        assert_eq!(journal.take_last(), Some(rename(1)));
    }

    /// parity: OPS-030
    #[test]
    fn a_step_is_the_same_once_its_items_are_noted() {
        let temp = tempfile::tempdir().expect("a folder");
        let uri = crate::location::file_uri(temp.path());
        let record = UndoRecord::Copy { copies: vec![uri] };
        let mut journal = UndoJournal::new();
        journal.record(record.clone());
        let before = journal.next(JournalDirection::Undo).cloned().expect("a step");

        let items = glib::MainContext::new().block_on(StepItems::of(&record));
        journal.note_items(journal.latest_order(), items);

        assert_eq!(journal.next(JournalDirection::Undo), Some(&before));
    }
}
