// SPDX-License-Identifier: AGPL-3.0-only
//! Which sides of each conflict the user keeps: the File Conflict
//! window's answers, held for every file whether or not its row exists.

use ox_core::ops::Resolution;

/// A side of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    /// The file that comes in.
    Incoming,
    /// The one already there.
    Existing,
}

/// What is chosen for one file.
#[derive(Debug, Clone, Copy, Default)]
struct Choice {
    incoming: bool,
    existing: bool,
    /// Both files have the same date and size.
    same: bool,
}

/// How many files are free to choose for, and how many of them have each
/// side, or none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Tally {
    pub(super) free: usize,
    pub(super) incoming: usize,
    pub(super) existing: usize,
    pub(super) unanswered: usize,
}

/// The choices of every file, in the order of the conflicts.
#[derive(Debug, Default)]
pub(super) struct Choices {
    files: Vec<Choice>,
    /// "Skip … same date and size" is checked.
    skips_same: bool,
}

impl Choices {
    /// Nothing chosen yet, for files that are the `same` or not.
    pub(super) fn new(same: impl Iterator<Item = bool>) -> Self {
        let files = same.map(|same| Choice {
            same,
            ..Choice::default()
        });
        Self {
            files: files.collect(),
            skips_same: false,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    /// How many files have the same date and size.
    pub(super) fn same(&self) -> usize {
        self.files.iter().filter(|file| file.same).count()
    }

    /// Whether file `index` can be chosen for: it is not skipped for its
    /// date and size.
    pub(super) fn is_free(&self, index: usize) -> bool {
        self.takes_a_side(self.files[index])
    }

    fn takes_a_side(&self, file: Choice) -> bool {
        !(self.skips_same && file.same)
    }

    /// Whether file `index` keeps `side`.
    pub(super) fn keeps(&self, index: usize, side: Side) -> bool {
        match side {
            Side::Incoming => self.files[index].incoming,
            Side::Existing => self.files[index].existing,
        }
    }

    /// Keeps `side` of file `index`, or no longer.
    pub(super) fn choose(&mut self, index: usize, side: Side, keep: bool) {
        let file = &mut self.files[index];
        match side {
            Side::Incoming => file.incoming = keep,
            Side::Existing => file.existing = keep,
        }
    }

    /// Keeps `side` of every free file, or no longer.
    pub(super) fn choose_for_all(&mut self, side: Side, keep: bool) {
        for index in 0..self.files.len() {
            if self.is_free(index) {
                self.choose(index, side, keep);
            }
        }
    }

    /// Skips the files with the same date and size whatever is chosen for
    /// them, or no longer.
    pub(super) fn skip_same(&mut self, skip: bool) {
        self.skips_same = skip;
    }

    /// The first free file from `index` on.
    pub(super) fn free_from(&self, index: usize) -> Option<usize> {
        (index..self.len()).find(|index| self.is_free(*index))
    }

    /// The last free file before `index`.
    pub(super) fn free_before(&self, index: usize) -> Option<usize> {
        (0..index.min(self.len()))
            .rev()
            .find(|index| self.is_free(*index))
    }

    pub(super) fn tally(&self) -> Tally {
        let mut tally = Tally::default();
        for file in self.files.iter().filter(|file| self.takes_a_side(**file)) {
            tally.free += 1;
            tally.incoming += usize::from(file.incoming);
            tally.existing += usize::from(file.existing);
            tally.unanswered += usize::from(!file.incoming && !file.existing);
        }
        tally
    }

    /// The answer for every file, in order.
    pub(super) fn answers(&self) -> Vec<Resolution> {
        self.files
            .iter()
            .map(|file| resolution(file.incoming, file.existing, !self.takes_a_side(*file)))
            .collect()
    }
}

/// What each file's check boxes answer: both kept, the incoming one, or
/// the existing one; a file skipped for its same date and size, or with
/// no side, is skipped.
fn resolution(incoming: bool, existing: bool, skipped_as_same: bool) -> Resolution {
    match (incoming, existing) {
        _ if skipped_as_same => Resolution::Skip,
        (true, true) => Resolution::KeepBoth,
        (true, false) => Resolution::Replace,
        _ => Resolution::Skip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One side replaces or skips, both keep both, and a file skipped for
    /// its date and size is skipped whatever its check boxes say.
    ///
    /// parity: OPS-028
    #[test]
    fn the_check_boxes_answer_as_windows_does() {
        assert_eq!(resolution(true, false, false), Resolution::Replace);
        assert_eq!(resolution(false, true, false), Resolution::Skip);
        assert_eq!(resolution(true, true, false), Resolution::KeepBoth);
        assert_eq!(resolution(true, true, true), Resolution::Skip);
    }

    /// A side for all leaves the files skipped for their date and size as
    /// they were, and they are back with their own choice once they are no
    /// longer skipped.
    ///
    /// parity: OPS-028
    #[test]
    fn a_side_for_all_leaves_skipped_files_as_they_were() {
        let mut choices = Choices::new([false, true, false, true].into_iter());
        choices.choose(1, Side::Existing, true);
        choices.skip_same(true);
        choices.choose_for_all(Side::Incoming, true);
        assert_eq!(choices.same(), 2);
        assert_eq!((choices.free_from(1), choices.free_before(2)), (Some(2), Some(0)));
        assert_eq!((choices.free_from(3), choices.free_before(0)), (None, None));
        let tally = Tally {
            free: 2,
            incoming: 2,
            existing: 0,
            unanswered: 0,
        };
        assert_eq!(choices.tally(), tally);
        let (replace, skip) = (Resolution::Replace, Resolution::Skip);
        assert_eq!(choices.answers(), [replace, skip, replace, skip]);

        choices.skip_same(false);
        assert!(choices.keeps(1, Side::Existing) && !choices.keeps(1, Side::Incoming));
        let tally = Tally {
            free: 4,
            incoming: 2,
            existing: 1,
            unanswered: 1,
        };
        assert_eq!(choices.tally(), tally);
    }
}
