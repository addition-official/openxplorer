// SPDX-License-Identifier: AGPL-3.0-only
//! Where each row of the File Conflict window lies, known for all of them
//! while only those near the screen exist. A row's height follows from
//! its name alone: the names of one plain line are all as high, and the
//! others (a script whose font is taller, two lines) are measured as text.

/// A row's height until the first one is laid out.
const FIRST_GUESS: i32 = 100;

/// The heights of a list's rows, and where each begins.
#[derive(Debug, Default)]
pub(super) struct Heights {
    rows: Vec<i32>,
    /// Where each row begins, and at the end where the last one ends.
    tops: Vec<i32>,
}

impl Heights {
    /// The heights of `count` rows, none of them known.
    pub(super) fn new(count: usize) -> Self {
        let mut heights = Self::default();
        heights.set(vec![FIRST_GUESS; count]);
        heights
    }

    /// Takes the heights of all rows.
    pub(super) fn set(&mut self, rows: Vec<i32>) {
        let mut top = 0_i32;
        self.tops = std::iter::once(0)
            .chain(rows.iter().map(|height| {
                top = top.saturating_add(*height);
                top
            }))
            .collect();
        self.rows = rows;
    }

    /// Takes the heights of the rows that were `measured`; whether any was
    /// another.
    pub(super) fn correct(&mut self, measured: &[(usize, i32)]) -> bool {
        if measured
            .iter()
            .all(|(index, height)| self.rows[*index] == *height)
        {
            return false;
        }
        let mut rows = std::mem::take(&mut self.rows);
        for (index, height) in measured {
            rows[*index] = *height;
        }
        self.set(rows);
        true
    }

    /// Where row `index` begins; the end of the last for one past it.
    pub(super) fn top(&self, index: usize) -> i32 {
        self.tops[index.min(self.rows.len())]
    }

    /// The height of all rows.
    pub(super) fn total(&self) -> i32 {
        self.top(self.rows.len())
    }

    /// The row at `y`: the first above the list, the last below it.
    pub(super) fn at(&self, y: i32) -> usize {
        let begun = self.tops.partition_point(|top| *top <= y);
        begun.saturating_sub(1).min(self.rows.len().saturating_sub(1))
    }
}

/// Whether the name at the end of `uri` is one line of plain ASCII, which
/// no font but the window's own shows.
pub(super) fn is_plain(uri: &str) -> bool {
    let name = uri.rsplit('/').next().unwrap_or(uri);
    let escapes = name.split('%').skip(1);
    name.is_ascii()
        && escapes
            .into_iter()
            .all(|escaped| matches!(escaped.as_bytes(), [b'2'..=b'7', ..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of another height moves only those after it.
    #[test]
    fn a_corrected_height_moves_the_rows_after_it() {
        let mut heights = Heights::new(3);
        heights.set(vec![113, 113, 113]);
        assert!(!heights.correct(&[(0, 113), (2, 113)]));
        assert!(heights.correct(&[(1, 120)]));
        assert_eq!([0, 1, 2, 3].map(|index| heights.top(index)), [0, 113, 233, 346]);
        assert_eq!(heights.total(), 346);
    }

    /// Every point of the list belongs to the row that covers it, and one
    /// outside it to the nearest.
    #[test]
    fn a_point_belongs_to_the_row_that_covers_it() {
        let mut heights = Heights::new(3);
        heights.set(vec![100, 150, 100]);
        let rows = [-20, 0, 99, 100, 249, 250, 349, 350, 9000].map(|y| heights.at(y));
        assert_eq!(rows, [0, 0, 0, 1, 1, 2, 2, 2, 2]);
        assert_eq!(Heights::new(0).at(50), 0);
    }

    /// Only names of one line of ASCII pass as plain, escaped or not.
    #[test]
    fn names_that_may_be_higher_are_not_plain() {
        for plain in ["Report%20(2).txt", "100%25.txt", "a~b", "%7Bx%7D"] {
            assert!(
                is_plain(&format!("file:///home/sample/%E5%86%99/{plain}")),
                "{plain}"
            );
        }
        for other in [
            "%E5%86%99.txt",
            "two%0Alines",
            "tab%09",
            "caf\u{e9}",
            "%F0%9F%98%80",
            "x%",
        ] {
            assert!(!is_plain(&format!("file:///home/sample/{other}")), "{other}");
        }
    }
}
