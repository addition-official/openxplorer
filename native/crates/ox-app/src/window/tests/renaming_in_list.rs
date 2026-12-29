// SPDX-License-Identifier: AGPL-3.0-only
//! The rename field in List, whose columns are as wide as their names
//! (OPS-010).

use gtk::prelude::*;

use crate::test_support::harness::{wait_for_frames, Fixture, TestWindow};

/// List's columns are only as wide as the names in them, yet the field has
/// room for the whole name beside its padding, grows while a longer one is
/// typed, and stays in the view, scrolled there at its right edge; a name
/// longer than the view fills it. Right to left too.
///
/// parity: OPS-010
#[gtk::test]
fn the_rename_field_in_list_has_room_for_the_whole_name_and_stays_in_view() {
    /// Gives back the left-to-right default however the test ends.
    struct LeftToRight;
    impl Drop for LeftToRight {
        fn drop(&mut self) {
            gtk::Widget::set_default_direction(gtk::TextDirection::Ltr);
        }
    }
    let _left_to_right = LeftToRight;
    let fixture = Fixture::with_files(700);
    fixture.write(&format!("{}end.txt", "Notes from the harbour ".repeat(6)));
    for direction in [gtk::TextDirection::Ltr, gtk::TextDirection::Rtl] {
        gtk::Widget::set_default_direction(direction);
        for name in ["file 0003", "file 0450", "file 0699", "Notes from"] {
            let test = TestWindow::open(&fixture.uri());
            test.activate("view", Some("compact"));
            wait_for_frames(&test.window, 5);
            let position = test.names().iter().position(|item| item.starts_with(name));
            let position = u32::try_from(position.expect("listed")).expect("a small folder");
            test.window.folder_pane().select_and_reveal(position);
            wait_for_frames(&test.window, 8);
            test.activate("rename", None);
            let field = super::file_ops_support::name_editor(&test);
            let scroller = field
                .ancestor(gtk::ScrolledWindow::static_type())
                .expect("the list scrolls");
            let was = field.text();
            for text in [
                was.as_str(),
                "a much longer name than it had before",
                &"far longer than the view is wide ".repeat(12),
                was.as_str(),
            ] {
                field.set_text(text);
                wait_for_frames(&test.window, 6);
                let what = format!("{direction:?} {name}, {} letters", text.len());
                let wanted = field.create_pango_layout(Some(text)).pixel_size().0;
                // The least a view of this width has room for.
                let wanted = wanted.min(scroller.width() - 120);
                assert!(field.width() >= wanted, "{what}: {} of {wanted}", field.width());
                let place = field.compute_bounds(&scroller).expect("in the list");
                #[expect(clippy::cast_precision_loss, reason = "a window's width")]
                let width = scroller.width() as f32;
                assert!(
                    place.x() >= 0.0 && place.x() + place.width() <= width + 0.5,
                    "{what}: {place:?} in {width}"
                );
            }
        }
    }
}
