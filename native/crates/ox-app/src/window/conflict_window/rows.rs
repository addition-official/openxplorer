// SPDX-License-Identifier: AGPL-3.0-only
//! The rows of the File Conflict window, as high as all of them, of which
//! only those near the part on screen exist: a paste can meet thousands of
//! taken names.
//!
//! A row's widgets belong to one conflict for as long as they exist, and
//! go once it is far off the screen; they never come to show another, so a
//! click can't answer for a file other than the one it was made on. What
//! is chosen lives in [`Choices`]. The row with the keyboard focus stays
//! wherever the list is scrolled to, and Tab and the arrow keys go to the
//! next file whether or not its row exists yet.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::{NameConflict, Resolution};

use super::choices::{Choices, Side, Tally};
use super::heights::{is_plain, Heights};
use super::{conflict_row, load_pictures, THUMBNAIL_SIZE};

/// About the height of the part on screen as the window opens, until GTK
/// has laid it out.
const FIRST_PAGE: i32 = 380;

/// How many rows may exist without being near the screen. A list of no
/// more is built whole, so each of its thumbnails is there before the user
/// scrolls to it.
const KEPT: usize = 40;

/// The widgets of one conflict's row.
#[derive(Debug)]
pub(super) struct Row {
    pub(super) widget: gtk::Box,
    /// The label with its name.
    pub(super) name: gtk::Label,
    pub(super) incoming: gtk::CheckButton,
    pub(super) existing: gtk::CheckButton,
    /// The thumbnails of the two sides.
    pub(super) pictures: [gtk::Image; 2],
    /// The reading of the thumbnails, which ends with the row.
    pub(super) loading: Vec<glib::JoinHandle<()>>,
}

impl Drop for Row {
    fn drop(&mut self) {
        for task in &self.loading {
            task.abort();
        }
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::collections::BTreeMap;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use ox_core::ops::NameConflict;

    use super::super::choices::Choices;
    use super::super::heights::Heights;
    use super::Row;

    /// Private state of [`super::ConflictRows`].
    #[derive(Default)]
    pub(crate) struct ConflictRows {
        pub(super) conflicts: OnceCell<Vec<NameConflict>>,
        /// What the folders of the two sides are called.
        pub(super) folders: OnceCell<[String; 2]>,
        pub(super) scroll: OnceCell<gtk::Adjustment>,
        pub(super) choices: RefCell<Choices>,
        pub(super) heights: RefCell<Heights>,
        /// The heights of a row without its name and of a plain name, which
        /// `heights` was worked out with.
        pub(super) row_parts: Cell<(i32, i32)>,
        /// The rows that exist, by their conflicts.
        pub(super) rows: RefCell<BTreeMap<usize, Row>>,
        /// The widest a row was, at least and by choice.
        pub(super) widths: Cell<(i32, i32)>,
        /// Set while the rows' check boxes are set to what was chosen.
        pub(super) updating: Cell<bool>,
        /// Runs when the user chose something in a row.
        pub(super) on_chosen: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl std::fmt::Debug for ConflictRows {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("ConflictRows")
                .field("choices", &self.choices)
                .field("rows", &self.rows.borrow().len())
                .finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ConflictRows {
        const NAME: &'static str = "OxConflictRows";
        type Type = super::ConflictRows;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("box");
            klass.set_accessible_role(gtk::AccessibleRole::List);
        }
    }

    impl ObjectImpl for ConflictRows {
        fn dispose(&self) {
            for row in self.rows.take().into_values() {
                row.widget.unparent();
            }
        }
    }

    impl WidgetImpl for ConflictRows {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let rows = self.obj();
            if orientation == gtk::Orientation::Horizontal {
                let (least, natural) = rows.measure_widths();
                return (least, natural, -1, -1);
            }
            rows.measure_heights();
            let height = self.heights.borrow().total();
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _height: i32, _baseline: i32) {
            self.obj().place(width);
        }

        fn focus(&self, direction: gtk::DirectionType) -> bool {
            self.obj().move_focus_to(direction)
        }
    }
}

glib::wrapper! {
    /// The File Conflict window's rows, one per conflict.
    pub(crate) struct ConflictRows(ObjectSubclass<imp::ConflictRows>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl ConflictRows {
    /// The rows of `conflicts` between the folders called `source` and
    /// `destination`, scrolled by `scroll`.
    pub(super) fn new(
        conflicts: Vec<NameConflict>,
        source: &str,
        destination: &str,
        scroll: gtk::Adjustment,
    ) -> Self {
        let rows: Self = glib::Object::new();
        let imp = rows.imp();
        let same = conflicts.iter().map(NameConflict::same_date_and_size);
        imp.choices.replace(Choices::new(same));
        imp.heights.replace(Heights::new(conflicts.len()));
        imp.conflicts.set(conflicts).expect("set once");
        imp.folders
            .set([source, destination].map(str::to_owned))
            .expect("set once");
        scroll.connect_value_changed(glib::clone!(
            #[weak]
            rows,
            move |_| rows.build_shown()
        ));
        imp.scroll.set(scroll).expect("set once");
        rows.build_shown();
        rows
    }

    /// Runs `on_chosen` when the user chose something in a row.
    pub(super) fn connect_chosen(&self, on_chosen: impl Fn() + 'static) {
        self.imp().on_chosen.replace(Some(Box::new(on_chosen)));
    }

    /// How many files have the same date and size.
    pub(super) fn same(&self) -> usize {
        self.imp().choices.borrow().same()
    }

    pub(super) fn tally(&self) -> Tally {
        self.imp().choices.borrow().tally()
    }

    /// The answer for every file, in order.
    pub(super) fn answers(&self) -> Vec<Resolution> {
        self.imp().choices.borrow().answers()
    }

    /// Keeps `side` of every free file, or no longer.
    pub(super) fn choose_for_all(&self, side: Side, keep: bool) {
        self.imp().choices.borrow_mut().choose_for_all(side, keep);
        self.show_choices();
    }

    /// Skips the files with the same date and size, or no longer.
    pub(super) fn skip_same(&self, skip: bool) {
        self.imp().choices.borrow_mut().skip_same(skip);
        self.show_choices();
    }

    /// Sets the check boxes of the rows that exist to what is chosen.
    fn show_choices(&self) {
        let imp = self.imp();
        // Greying the focused check box moves the focus, which may build a
        // row: none is borrowed meanwhile.
        let checks = |(index, row): (&usize, &Row)| (*index, [row.incoming.clone(), row.existing.clone()]);
        let shown: Vec<_> = imp.rows.borrow().iter().map(checks).collect();
        imp.updating.set(true);
        for (index, checks) in shown {
            self.show_choice(index, &checks);
        }
        imp.updating.set(false);
    }

    /// Sets the `checks` of file `index`, the incoming side's first.
    fn show_choice(&self, index: usize, checks: &[gtk::CheckButton; 2]) {
        for (side, check) in [Side::Incoming, Side::Existing].into_iter().zip(checks) {
            let (keep, free) = {
                let choices = self.imp().choices.borrow();
                (choices.keeps(index, side), choices.is_free(index))
            };
            check.set_active(keep);
            check.set_sensitive(free);
        }
    }

    /// Builds the rows of the part on screen and of a page around it, and
    /// once there are many lets the others go, but the one with the
    /// keyboard focus.
    fn build_shown(&self) {
        let imp = self.imp();
        let count = imp.choices.borrow().len();
        let wanted = if count <= KEPT {
            0..count
        } else {
            let (top, page) = self.shown_span();
            let heights = imp.heights.borrow();
            heights.at(top - page)..heights.at(top + 2 * page) + 1
        };
        for index in wanted.clone() {
            self.build_row(index);
        }
        if imp.rows.borrow().len() <= KEPT.max(wanted.len()) {
            return;
        }
        let focused = self.focused_row();
        let far: Vec<usize> = imp
            .rows
            .borrow()
            .keys()
            .copied()
            .filter(|index| !wanted.contains(index) && Some(*index) != focused)
            .collect();
        for index in far {
            let row = imp.rows.borrow_mut().remove(&index);
            if let Some(row) = row {
                row.widget.unparent();
            }
        }
    }

    /// Builds the row of conflict `index` unless it exists.
    fn build_row(&self, index: usize) {
        let imp = self.imp();
        if imp.rows.borrow().contains_key(&index) {
            return;
        }
        let conflicts = imp.conflicts.get().expect("new sets them");
        let [source, destination] = imp.folders.get().expect("new sets them");
        let mut row = conflict_row(&conflicts[index], source, destination);
        let checks = [row.incoming.clone(), row.existing.clone()];
        self.show_choice(index, &checks);
        for (side, check) in [Side::Incoming, Side::Existing].into_iter().zip(checks) {
            check.connect_toggled(glib::clone!(
                #[weak(rename_to = rows)]
                self,
                move |check| rows.choose(index, side, check.is_active())
            ));
        }
        // Its place among all files, not among the rows that exist, for the
        // GTK versions that pass it on to assistive technologies.
        let number = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
        row.widget.update_relation(&[
            gtk::accessible::Relation::PosInSet(number(index + 1)),
            gtk::accessible::Relation::SetSize(number(conflicts.len())),
        ]);
        let above = imp
            .rows
            .borrow()
            .range(..index)
            .next_back()
            .map(|(_, row)| row.widget.clone());
        row.widget.insert_after(self, above.as_ref());
        row.loading = load_pictures(&conflicts[index], &row.pictures, THUMBNAIL_SIZE);
        imp.rows.borrow_mut().insert(index, row);
    }

    /// The user toggled the check box of `side` in the row of `index`.
    fn choose(&self, index: usize, side: Side, keep: bool) {
        let imp = self.imp();
        if imp.updating.get() {
            return;
        }
        imp.choices.borrow_mut().choose(index, side, keep);
        if let Some(on_chosen) = imp.on_chosen.borrow().as_ref() {
            on_chosen();
        }
    }

    /// The scroll position and the height of the part on screen.
    #[expect(clippy::cast_possible_truncation, reason = "GTK lays widgets out in i32")]
    fn shown_span(&self) -> (i32, i32) {
        let scroll = self.scroll();
        match scroll.page_size() as i32 {
            0 => (0, FIRST_PAGE),
            page => (scroll.value() as i32, page),
        }
    }

    fn scroll(&self) -> &gtk::Adjustment {
        self.imp().scroll.get().expect("new sets it")
    }

    /// The width of the widest row so far, so that the window's least
    /// width does not follow the scrolling both ways.
    fn measure_widths(&self) -> (i32, i32) {
        let imp = self.imp();
        let widest = imp
            .rows
            .borrow()
            .values()
            .map(|row| row.widget.measure(gtk::Orientation::Horizontal, -1))
            .fold(imp.widths.get(), |(least, natural), row| {
                (least.max(row.0), natural.max(row.1))
            });
        imp.widths.set(widest);
        widest
    }

    /// Works out the height of every row when the text size is new, and
    /// takes those of the rows that exist. The rows on screen stay where
    /// they are.
    fn measure_heights(&self) {
        let imp = self.imp();
        let measured: Vec<(usize, i32)> = imp
            .rows
            .borrow()
            .iter()
            .map(|(index, row)| (*index, row_height(row)))
            .collect();
        let all = self.heights_from_names();
        let (top, page) = self.shown_span();
        let mut heights = imp.heights.borrow_mut();
        let first = heights.at(top);
        let (first_top, total) = (heights.top(first), heights.total());
        let is_new = all.is_some();
        if let Some(all) = all {
            heights.set(all);
        }
        if !heights.correct(&measured) && !is_new {
            return;
        }
        let moved = if top > 0 && top + page >= total {
            heights.total() - page
        } else {
            top + heights.top(first) - first_top
        };
        let total = heights.total();
        drop(heights);
        if moved != top {
            let scroll = self.scroll();
            scroll.configure(
                f64::from(moved),
                0.0,
                f64::from(total),
                scroll.step_increment(),
                scroll.page_increment(),
                scroll.page_size(),
            );
        }
    }

    /// The height of every row by its name, unless they were worked out
    /// for this text size already. A row is as high as one that exists, but
    /// for its name.
    fn heights_from_names(&self) -> Option<Vec<i32>> {
        let imp = self.imp();
        let (label, height) = {
            let rows = imp.rows.borrow();
            let row = rows.values().next()?;
            (row.name.clone(), row_height(row))
        };
        let text = label.create_pango_layout(None);
        let height_of = |name: &str| {
            text.set_text(name);
            text.pixel_size().1
        };
        let around = height - height_of(&label.text());
        let plain = height_of("x");
        if imp.row_parts.replace((around, plain)) == (around, plain) {
            return None;
        }
        let conflicts = imp.conflicts.get().expect("new sets them").iter();
        let heights = conflicts.map(|conflict| {
            let name = if is_plain(&conflict.existing_uri) {
                plain
            } else {
                height_of(&conflict.name())
            };
            around + name
        });
        Some(heights.collect())
    }

    /// Lays out the rows near the part on screen.
    fn place(&self, width: i32) {
        let imp = self.imp();
        // The window may have grown since they were built.
        self.build_shown();
        let measured: Vec<(usize, i32)> = imp
            .rows
            .borrow()
            .iter()
            .map(|(index, row)| (*index, self.place_row(*index, row, width)))
            .collect();
        let known = imp.heights.borrow();
        if measured
            .iter()
            .any(|(index, height)| known.top(index + 1) - known.top(*index) != *height)
        {
            glib::idle_add_local_full(
                glib::Priority::HIGH,
                glib::clone!(
                    #[weak(rename_to = rows)]
                    self,
                    #[upgrade_or]
                    glib::ControlFlow::Break,
                    move || {
                        rows.queue_resize();
                        glib::ControlFlow::Break
                    }
                ),
            );
        }
    }

    /// Lays out `row`, the one of conflict `index`; its height.
    fn place_row(&self, index: usize, row: &Row, width: i32) -> i32 {
        let height = row_height(row);
        let top = self.imp().heights.borrow().top(index);
        row.widget
            .size_allocate(&gtk::Allocation::new(0, top, width, height), -1);
        height
    }

    /// The conflict whose row holds the keyboard focus.
    fn focused_row(&self) -> Option<usize> {
        let focus = self.root().and_then(|root| root.focus())?;
        let rows = self.imp().rows.borrow();
        let mut focused = rows.iter().filter(|(_, row)| focus.is_ancestor(&row.widget));
        focused.next().map(|(index, _)| *index)
    }

    /// Moves the keyboard focus in `direction` as GTK does among widgets
    /// that all exist. From one of the rows it goes to the next file, by
    /// Tab as by Up and Down. From outside the first file comes first, or
    /// going back the last; Left and Right come to the one nearest to
    /// where the focus was. A file that is skipped takes no focus.
    fn move_focus_to(&self, direction: gtk::DirectionType) -> bool {
        use gtk::DirectionType::{Down, TabBackward, TabForward, Up};
        let next = if let Some(index) = self.focused_row() {
            let row = self.imp().rows.borrow()[&index].widget.clone();
            if row.child_focus(direction) {
                return true;
            }
            let choices = self.imp().choices.borrow();
            match direction {
                TabForward | Down => choices.free_from(index + 1),
                TabBackward | Up => choices.free_before(index),
                _ => None,
            }
        } else {
            let choices = self.imp().choices.borrow();
            match direction {
                TabForward | Down => choices.free_from(0),
                TabBackward | Up => choices.free_before(choices.len()),
                _ => self.nearest_free(&choices),
            }
        };
        next.is_some_and(|index| self.focus_into(index, direction))
    }

    /// The free file whose row is level with the focused widget, or the
    /// nearest to it; to the middle of the list when none has the focus.
    fn nearest_free(&self, choices: &Choices) -> Option<usize> {
        let heights = self.imp().heights.borrow();
        let bounds = self
            .root()
            .and_then(|root| root.focus())
            .and_then(|focus| focus.compute_bounds(self));
        #[expect(clippy::cast_possible_truncation, reason = "GTK lays widgets out in i32")]
        let level = bounds.map_or(heights.total() / 2, |bounds| bounds.center().y() as i32);
        let nearest = heights.at(level);
        let distance = |index: &usize| {
            let middle = i32::midpoint(heights.top(*index), heights.top(index + 1));
            (middle - level).abs()
        };
        let around = [choices.free_before(nearest), choices.free_from(nearest)];
        around.into_iter().flatten().min_by_key(distance)
    }

    /// Moves the focus into the row of `index`, coming in `direction`. The
    /// row is laid out first: GTK chooses the check box by where they are,
    /// and the scrolled window brings it into view.
    fn focus_into(&self, index: usize, direction: gtk::DirectionType) -> bool {
        self.build_row(index);
        let row = {
            let rows = self.imp().rows.borrow();
            self.place_row(index, &rows[&index], self.width());
            rows[&index].widget.clone()
        };
        row.child_focus(direction)
    }

    /// The conflicts whose rows exist, for tests.
    #[cfg(test)]
    pub(super) fn built(&self) -> Vec<usize> {
        self.imp().rows.borrow().keys().copied().collect()
    }

    /// The two check boxes of the row of `index`, for tests.
    #[cfg(test)]
    pub(super) fn checks(&self, index: usize) -> (gtk::CheckButton, gtk::CheckButton) {
        self.build_row(index);
        let rows = self.imp().rows.borrow();
        (rows[&index].incoming.clone(), rows[&index].existing.clone())
    }
}

/// The height of `row`, whose words are all of one line.
fn row_height(row: &Row) -> i32 {
    row.widget.measure(gtk::Orientation::Vertical, -1).0
}
