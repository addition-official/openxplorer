// SPDX-License-Identifier: AGPL-3.0-only
//! The File Conflict window with thousands of made-up conflicts: no file
//! exists. What is chosen must stay with its file however the list is
//! scrolled, as the answers decide which files are overwritten.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::DirectionType;
use ox_core::ops::{ConflictScan, ItemFacts, NameConflict, Resolution};
use ox_core::transfer::{Cancellation, TransferMode};

use super::{header_markup, skip_same_label, title, FileConflictWindow};
use crate::test_support::harness::{descendants, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::window::progress_window::ProgressWindow;
use crate::window::transfer_panel::{TransferKind, TransferPanel};

const SOURCE: &str = "file:///home/sample/Photos";
const DESTINATION: &str = "file:///home/sample/Backup";

/// The name of file `index`; some take a taller font.
fn name_of(index: usize) -> String {
    match index % 11 {
        3 => format!("{index} 写真 ภาพ"),
        7 => format!("{index} two\nlines"),
        _ => format!("{index} photo"),
    }
}

/// Whether file `index` has the same date and size on both sides.
fn is_same(index: usize) -> bool {
    index % 5 < 2 || (600..1200).contains(&index)
}

fn scan(count: usize) -> ConflictScan {
    let conflict = |index: usize| {
        let facts = |modified| ItemFacts {
            is_folder: false,
            size: Some(2048),
            modified: Some(modified),
        };
        let name = gtk::glib::Uri::escape_string(&name_of(index), None, false);
        NameConflict {
            incoming_uri: format!("{SOURCE}/{name}"),
            existing_uri: format!("{DESTINATION}/{name}"),
            incoming: facts(1_790_000_000),
            existing: facts(if is_same(index) {
                1_790_000_000
            } else {
                1_780_000_000
            }),
        }
    };
    ConflictScan {
        mode: TransferMode::Copy,
        destination_folder: DESTINATION.to_owned(),
        selection: Vec::new(),
        items: Vec::new(),
        conflicts: (0..count).map(conflict).collect(),
        merged_folders: Vec::new(),
        renamed_folders: Vec::new(),
    }
}

/// The window of `count` conflicts, laid out, over the progress window of
/// an action of `test`.
fn open(test: &TestWindow, count: usize) -> FileConflictWindow {
    let progress = ProgressWindow::of(&test.context);
    let action = TransferPanel::for_window(&test.window);
    action.start(TransferKind::Files, "Preparing copy…", Cancellation::new());
    progress.show_now();
    let window = FileConflictWindow::new(&progress, &action, &scan(count), SOURCE, DESTINATION);
    wait_until("the window to be laid out", || {
        scroll(&window).page_size() > 100.0 && window.rows().height() > 100
    });
    wait_for_frames(&window, 2);
    window
}

fn scroll(window: &FileConflictWindow) -> gtk::Adjustment {
    let scroller = window.rows().ancestor(gtk::ScrolledWindow::static_type());
    let scroller = scroller.and_downcast::<gtk::ScrolledWindow>();
    scroller.expect("the rows scroll").vadjustment()
}

fn skip_same(window: &FileConflictWindow) -> gtk::CheckButton {
    let check = window.imp().skip_same.borrow().clone();
    check.expect("some files are the same")
}

/// The row that `widget` is in.
fn row_of(widget: &gtk::Widget) -> Option<gtk::Widget> {
    let mut row = Some(widget.clone());
    while let Some(widget) = row.take_if(|widget| !widget.has_css_class("file-conflict")) {
        row = widget.parent();
    }
    row
}

/// The conflict of the row that `widget` is in, by the name it shows.
fn shown_file(widget: &gtk::Widget) -> Option<usize> {
    let labels = descendants::<gtk::Label>(&row_of(widget)?);
    let name = labels
        .iter()
        .find(|label| label.has_css_class("file-conflict-name"));
    let text = name.expect("its name").text();
    let index = text.split(' ').next().and_then(|number| number.parse().ok());
    assert_eq!(Some(text.to_string()), index.map(name_of));
    index
}

/// The check boxes of the row that `widget` is in, the incoming side's
/// first.
fn checks_of_row(widget: &gtk::Widget) -> Vec<gtk::CheckButton> {
    descendants(&row_of(widget).expect("in a row"))
}

fn button(window: &FileConflictWindow, text: &str) -> gtk::Button {
    let mut buttons = descendants::<gtk::Button>(window).into_iter();
    buttons
        .find(|button| button.label().as_deref() == Some(text))
        .expect("the button")
}

/// The window's words are Windows', singular and plural.
///
/// parity: OPS-028
#[test]
fn the_window_takes_windows_wording() {
    assert_eq!(title(1), "1 File Conflict");
    assert_eq!(title(3), "3 File Conflicts");
    assert_eq!(skip_same_label(1), "Skip 1 file with the same date and size");
    assert_eq!(skip_same_label(2), "Skip 2 files with the same date and size");
    let markup = header_markup("Files from {folder}", "file:///home/sample/Down%26loads");
    assert_eq!(
        markup,
        "Files from <a href=\"file:///home/sample/Down%26loads\">Down&amp;loads</a>"
    );
}

/// A paste over thousands of names builds the rows near the screen, not
/// all of them, wherever it is scrolled to; a few names have all their
/// rows, so nothing is still to load when they are scrolled to.
///
/// parity: OPS-028
#[gtk::test]
fn only_the_rows_near_the_screen_exist() {
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());

    let window = open(&test, 5000);
    let rows = window.rows();
    assert_eq!(window.title().as_deref(), Some("5000 File Conflicts"));
    assert!(rows.built().len() <= 40, "{:?}", rows.built());
    let bar = scroll(&window);
    let height = bar.upper();
    for place in [0.5, 1.0, 0.2] {
        bar.set_value(bar.upper() * place);
        wait_for_frames(&window, 3);
        assert!(rows.built().len() <= 40, "{:?}", rows.built());
        let middle = bar.value() + bar.page_size() / 2.0;
        let seen = rows.pick(200.0, middle, gtk::PickFlags::DEFAULT);
        assert!(seen.as_ref().and_then(shown_file).is_some(), "a row at {place}");
    }
    bar.set_value(bar.upper());
    wait_for_frames(&window, 3);
    assert!((bar.value() + bar.page_size() - bar.upper()).abs() < 1.0);
    assert_eq!(
        rows.built().last(),
        Some(&4999),
        "the end of the list is its last file"
    );
    // The height of all rows was right before they existed, so nothing
    // moves when they are built.
    assert!((bar.upper() - height).abs() < 0.5, "{} was {height}", bar.upper());
    for index in rows.built() {
        let row = row_of(rows.checks(index).0.upcast_ref()).expect("in a row");
        for relation in [
            gtk::AccessibleRelation::PosInSet,
            gtk::AccessibleRelation::SetSize,
        ] {
            assert!(
                gtk::test_accessible_has_relation(&row, relation),
                "the row tells its place among all files"
            );
        }
    }
    window.cancel();

    let few = open(&test, 12);
    assert_eq!(few.rows().built(), (0..12).collect::<Vec<_>>());
    few.cancel();

    let closed = [window.downgrade(), few.downgrade()];
    let lists = [rows.downgrade(), few.rows().downgrade()];
    drop((window, rows, few));
    wait_until("the closed windows and their rows to be freed", || {
        closed.iter().all(|window| window.upgrade().is_none())
            && lists.iter().all(|rows| rows.upgrade().is_none())
    });
}

/// Tab, Up and Down reach files whose rows do not exist yet, pass those
/// that are skipped, and come back to the focused file after scrolling
/// away from it.
///
/// parity: OPS-028
#[gtk::test]
fn the_keyboard_reaches_files_whose_rows_do_not_exist_yet() {
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    // Scrolling to the focus takes no time, so each step starts settled.
    let settings = gtk::Settings::default().expect("a display");
    let animations = settings.is_gtk_enable_animations();
    settings.set_gtk_enable_animations(false);
    let window = open(&test, 3000);
    let rows = window.rows();
    let bar = scroll(&window);
    let focus = |direction: DirectionType| {
        assert!(rows.child_focus(direction), "{direction:?} moves the focus");
        let check = GtkWindowExt::focus(&window).expect("a check box has the focus");
        let in_view = || {
            let bounds = check.compute_bounds(&rows).expect("it is laid out");
            let top = f64::from(bounds.y());
            top >= bar.value() && top + f64::from(bounds.height()) <= bar.value() + bar.page_size()
        };
        wait_until(&format!("{direction:?} to scroll to the focus"), in_view);
        // Building the rows around it leaves it in view, and GTK scrolls to
        // the next focus from where a frame laid them out.
        wait_for_frames(&window, 3);
        assert!(in_view(), "{direction:?}: the focus stays in view");
        let index = shown_file(&check).expect("in a row");
        let incoming = checks_of_row(&check)[0] == check.downcast::<gtk::CheckButton>().unwrap();
        (index, if incoming { "incoming" } else { "existing" })
    };

    assert_eq!(focus(DirectionType::TabForward), (0, "incoming"));
    assert_eq!(focus(DirectionType::TabForward), (0, "existing"));
    bar.set_value(bar.upper());
    wait_for_frames(&window, 3);
    assert_eq!(focus(DirectionType::TabForward), (1, "incoming"));
    assert_eq!(focus(DirectionType::Right), (1, "existing"));
    assert_eq!(focus(DirectionType::Down), (2, "existing"));
    assert!(!rows.child_focus(DirectionType::Right), "nothing beside it");
    assert_eq!(focus(DirectionType::Up), (1, "existing"));
    assert_eq!(focus(DirectionType::Down), (2, "existing"));

    let skip = skip_same(&window);
    skip.set_active(true);
    for index in [3, 4, 7, 8] {
        assert_eq!(
            focus(DirectionType::Down),
            (index, "existing"),
            "5 and 6 are skipped"
        );
    }
    GtkWindowExt::set_focus(&window, Some(&button(&window, "Cancel")));
    assert_eq!(
        focus(DirectionType::Up).0,
        2999,
        "from under the list, its last file"
    );
    GtkWindowExt::set_focus(&window, Some(&button(&window, "Cancel")));
    assert_eq!(focus(DirectionType::TabBackward), (2999, "existing"));
    // Rows 600 to 1199 are skipped: 599 is followed by 1202.
    bar.set_value(bar.upper() * 599.0 / 3000.0);
    wait_for_frames(&window, 3);
    rows.checks(599).1.grab_focus();
    assert_eq!(focus(DirectionType::TabForward), (1202, "incoming"));
    assert_eq!(focus(DirectionType::TabBackward), (599, "existing"));
    window.cancel();
    settings.set_gtk_enable_animations(animations);
}

/// What the window must answer, kept apart from it in the plainest way.
struct Plain {
    sides: Vec<[bool; 2]>,
    skips_same: bool,
}

impl Plain {
    fn free(&self) -> Vec<usize> {
        let all = 0..self.sides.len();
        all.filter(|index| !(self.skips_same && is_same(*index)))
            .collect()
    }

    fn answer(&self, index: usize) -> Resolution {
        match self.sides[index] {
            _ if self.skips_same && is_same(index) => Resolution::Skip,
            [true, true] => Resolution::KeepBoth,
            [true, false] => Resolution::Replace,
            _ => Resolution::Skip,
        }
    }
}

/// Checks everything the window shows against `plain`: each row on hand,
/// the two check boxes for all files, mixed when only some have a side,
/// and Continue.
fn assert_shows(window: &FileConflictWindow, plain: &Plain, step: &str) {
    let free = plain.free();
    for index in window.rows().built() {
        let (incoming, existing) = window.rows().checks(index);
        for (side, check) in [incoming, existing].iter().enumerate() {
            assert_eq!(shown_file(check.upcast_ref()), Some(index), "{step}");
            assert_eq!(
                check.is_active(),
                plain.sides[index][side],
                "{step}: file {index}"
            );
            assert_eq!(
                check.get_sensitive(),
                free.binary_search(&index).is_ok(),
                "{step}: file {index}"
            );
        }
    }
    let (incoming, existing) = window.header_checks();
    for (side, header) in [incoming, existing].iter().enumerate() {
        let have = free.iter().filter(|index| plain.sides[**index][side]).count();
        assert_eq!(header.is_active(), have == free.len(), "{step}");
        assert_eq!(header.is_inconsistent(), have > 0 && have < free.len(), "{step}");
    }
    let answered = free.iter().all(|index| plain.sides[*index] != [false, false]);
    assert_eq!(button(window, "Continue").get_sensitive(), answered, "{step}");
}

/// Random clicks, key presses, sides for all and jumps through
/// a long list, each on the file its row names, give the answers that
/// a plain list of choices gives, file by file.
///
/// parity: OPS-028
#[gtk::test]
fn every_answer_belongs_to_the_file_its_row_named() {
    const COUNT: usize = 1500;
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    let window = open(&test, COUNT);
    let rows = window.rows();
    let bar = scroll(&window);
    let skip = skip_same(&window);
    let mut plain = Plain {
        sides: vec![[false; 2]; COUNT],
        skips_same: false,
    };
    let mut state = 0x9e37_79b9_u32;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        usize::try_from(state).unwrap() % below
    };
    let toggle = |check: &gtk::CheckButton, plain: &mut Plain| {
        let index = shown_file(check.upcast_ref()).expect("in a row");
        let side = usize::from(checks_of_row(check.upcast_ref())[0] != *check);
        if check.get_sensitive() {
            check.activate();
            plain.sides[index][side] ^= true;
        }
        format!("toggled side {side} of file {index}")
    };

    for turn in 0..200 {
        let page = bar.page_size();
        let step = match random(20) {
            0..=3 => {
                #[expect(clippy::cast_precision_loss, reason = "a place in the list")]
                bar.set_value(bar.upper() * random(1001) as f64 / 1000.0);
                "jumped".to_owned()
            }
            4..=7 => {
                let by = [page, -page, 120.0, -330.0][random(4)];
                bar.set_value(bar.value() + by);
                format!("scrolled by {by}")
            }
            8..=14 => {
                #[expect(clippy::cast_precision_loss, reason = "a place in the page")]
                let y = bar.value() + page * random(100) as f64 / 100.0;
                let seen = rows.pick([40.0, 400.0][random(2)], y, gtk::PickFlags::INSENSITIVE);
                match seen.filter(|widget| shown_file(widget).is_some()) {
                    Some(widget) => toggle(&checks_of_row(&widget)[random(2)], &mut plain),
                    None => "between two rows".to_owned(),
                }
            }
            15..=17 => {
                use DirectionType::{Down, Left, Right, TabBackward, TabForward, Up};
                let direction = [Down, Left, Right, TabBackward, TabForward, Up][random(6)];
                rows.child_focus(direction);
                let focused = GtkWindowExt::focus(&window).and_downcast::<gtk::CheckButton>();
                match focused.filter(|check| shown_file(check.upcast_ref()).is_some()) {
                    Some(check) => toggle(&check, &mut plain),
                    None => "no focus".to_owned(),
                }
            }
            18 => {
                let side = random(2);
                let (incoming, existing) = window.header_checks();
                let header = [incoming, existing][side].clone();
                let keep = !header.is_active();
                header.activate();
                for index in plain.free() {
                    plain.sides[index][side] = keep;
                }
                format!("side {side} for all: {keep}")
            }
            _ => {
                skip.activate();
                plain.skips_same ^= true;
                format!("skips the same: {}", plain.skips_same)
            }
        };
        // Often the next step comes before the list is laid out again.
        if turn % 4 == 0 {
            wait_for_frames(&window, 1);
        }
        assert_shows(&window, &plain, &format!("turn {turn}, {step}"));
        assert!(rows.built().len() <= 42, "{:?}", rows.built());
    }

    let (incoming, _) = window.header_checks();
    if !incoming.is_active() {
        incoming.activate();
        for index in plain.free() {
            plain.sides[index][0] = true;
        }
    }
    button(&window, "Continue").emit_clicked();
    let answers = gtk::glib::MainContext::default()
        .block_on(window.answers())
        .expect("it is answered");
    assert_eq!(answers.len(), COUNT);
    for (index, answer) in answers.into_iter().enumerate() {
        assert_eq!(answer, plain.answer(index), "file {index}");
    }
}
