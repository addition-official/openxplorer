// SPDX-License-Identifier: AGPL-3.0-only
//! The parts of the app's own command and menu glyphs drawn in the accent
//! colour, as Windows 11 File Explorer draws parts of its own blue.
//!
//! The glyphs are the bundled Fluent icons, shipped byte for byte: nothing
//! is redrawn, and nothing of Windows' artwork is used. A part is a
//! rectangle of the icon's 20-unit square that holds one of the shapes the
//! icon is made of and nothing of the others, so the same icon in the
//! accent colour, clipped to it, tints that shape
//! ([`super::accented_image`]). Which shape is blue follows Windows: New's
//! plus, Cut's rings, Copy's front sheet, Rename's text cursor, Share's
//! arrow, Sort's down arrow, Open with's tilted square (Windows has an
//! arrow there), the star of Add to Favorites, Compress to's zipper, the
//! bar in Copy as path's link and Show more options' arrow.

use super::Icon;

/// A rectangle of an icon's 20-unit square: left, top, right, bottom.
pub(super) type Part = (f64, f64, f64, f64);

/// The parts of `icon`'s bundled drawing in the accent colour; none for a
/// glyph of one colour. Paste is one of them, as its blue could not be
/// measured on Windows.
pub(super) const fn of(icon: Icon) -> &'static [Part] {
    match icon {
        Icon::AddCircle => &[(5.5, 5.5, 14.5, 14.5)],
        Icon::Cut => &[(2.0, 12.0, 18.0, 18.5)],
        Icon::Copy => &[(7.8, 2.5, 17.5, 14.4)],
        // The cursor's bar and its two ends, which reach over the box's.
        Icon::Rename => &[
            (9.0, 2.0, 11.0, 18.5),
            (7.5, 1.5, 12.5, 3.4),
            (7.5, 16.6, 12.5, 18.5),
        ],
        // The head, and the tail inside the box.
        Icon::Share => &[(10.2, 1.5, 19.5, 12.0), (5.2, 4.4, 10.2, 14.5)],
        Icon::ArrowSort => &[(10.0, 2.5, 19.0, 18.0)],
        Icon::OpenWith => &[(10.6, 1.0, 19.0, 9.6)],
        Icon::Star => &[(0.0, 0.0, 20.0, 20.0)],
        Icon::FolderZip => &[(10.8, 6.6, 15.2, 18.5)],
        Icon::CopyAsPath => &[(5.0, 9.0, 15.0, 11.0)],
        Icon::ShowMoreOptions => &[(10.6, 2.5, 17.5, 9.4)],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::icon::ALL_ICONS;

    /// Every part lies in the icon's square, and every glyph whose symbol
    /// font drawing has a part in the accent colour has one in the app's
    /// own drawing too, so both looks tint the same commands.
    ///
    /// parity: LOOK-015
    #[test]
    fn the_same_glyphs_have_accent_parts_with_and_without_the_font() {
        for icon in ALL_ICONS {
            let parts = of(icon);
            for (left, top, right, bottom) in parts {
                assert!(0.0 <= *left && left < right && *right <= 20.0, "{icon:?}");
                assert!(0.0 <= *top && top < bottom && *bottom <= 20.0, "{icon:?}");
            }
            let in_font = crate::icons::user_glyphs::accent_of(icon).is_some();
            assert_eq!(!parts.is_empty(), in_font, "{icon:?}");
        }
    }
}
