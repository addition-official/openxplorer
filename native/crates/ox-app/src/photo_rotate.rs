// SPDX-License-Identifier: AGPL-3.0-only
//! Rotate left and Rotate right (HOME-032), as Windows 11 File Explorer
//! offers them for photos: a quarter turn of the file itself.
//!
//! A JPEG is turned without touching its pixels: only its EXIF
//! orientation changes, which every viewer (and the app's own previews)
//! applies, so nothing is lost. The orientation is changed in place when
//! the JPEG has one; else IFD0 is copied, with an orientation added, to
//! the end of the EXIF block and the header pointed at the copy, so no
//! value moves and every offset in the block stays right; a JPEG without
//! EXIF gets a small EXIF block that holds only the orientation. A PNG
//! has no orientation viewers agree on, so its samples are moved, at their
//! own depth, and everything else in it is kept
//! ([`ox_core::pictures::turn_png`]). Other types are not turned.
//!
//! The new file is written beside the photo and renamed over it, keeping
//! its permissions, owner and extended attributes, so a failure leaves the
//! photo as it was; a read-only photo is refused
//! ([`ox_core::pictures::replace_picture`]).

use std::path::Path;

use ox_core::pictures::{is_read_only, read_picture, replace_picture, turn_png};

/// Why a photo was not turned.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RotateError {
    #[error("{}", ox_core::system_error::describe_io(.0))]
    Io(std::io::Error),
    /// The file, or the disk it is on, is read-only.
    #[error("{}", ox_core::i18n::gettext("The file is read-only."))]
    ReadOnly,
    /// The folder is read-only, though the file is not.
    #[error("{}", ox_core::i18n::gettext("This folder is read-only."))]
    FolderReadOnly,
    /// Another program changed the file since it was read.
    #[error(
        "{}",
        ox_core::i18n::gettext("The file was changed by another program. Try again.")
    )]
    Changed,
    /// Not a JPEG or PNG, damaged, or a kind a turn would lose something of.
    #[error(
        "{}",
        ox_core::i18n::gettext("This picture can't be rotated without losing part of it.")
    )]
    Unsupported,
}

impl From<std::io::Error> for RotateError {
    fn from(error: std::io::Error) -> Self {
        if is_read_only(&error) {
            RotateError::ReadOnly
        } else if error.kind() == std::io::ErrorKind::ResourceBusy {
            RotateError::Changed
        } else {
            RotateError::Io(error)
        }
    }
}

/// The kinds of picture Rotate turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rotatable {
    Jpeg,
    Png,
}

impl Rotatable {
    /// The kind for a content type, if Rotate turns it.
    pub(crate) fn of_type(content_type: &str) -> Option<Self> {
        match content_type {
            "image/jpeg" | "image/pjpeg" => Some(Rotatable::Jpeg),
            "image/png" => Some(Rotatable::Png),
            _ => None,
        }
    }

    fn of_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0xff, 0xd8]) {
            Some(Rotatable::Jpeg)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Rotatable::Png)
        } else {
            None
        }
    }
}

/// Turns the photo at `path` a quarter turn clockwise, or anticlockwise
/// with `clockwise` false. Blocks: run it off the main thread.
pub(crate) fn rotate_file(path: &Path, clockwise: bool) -> Result<(), RotateError> {
    // One turn at a time: two quick presses each read the file the other
    // writes.
    static TURNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turning = TURNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let picture = read_picture(path)?;
    let bytes = &picture.bytes;
    let turned = match Rotatable::of_bytes(bytes).ok_or(RotateError::Unsupported)? {
        Rotatable::Jpeg => {
            let quarters = if clockwise { 1 } else { 3 };
            turn_jpeg(bytes, quarters).ok_or(RotateError::Unsupported)?
        }
        Rotatable::Png => turn_png(bytes, clockwise).ok_or(RotateError::Unsupported)?,
    };
    replace_picture(&picture, &turned).map_err(|error| {
        if is_read_only(&error) && picture.is_folder_read_only() {
            RotateError::FolderReadOnly
        } else {
            error.into()
        }
    })
}

/// EXIF orientation as (quarter turns clockwise, mirrored first).
fn orientation_parts(orientation: u16) -> (u8, bool) {
    match orientation {
        2 => (0, true),
        3 => (2, false),
        4 => (2, true),
        5 => (3, true),
        6 => (1, false),
        7 => (1, true),
        8 => (3, false),
        _ => (0, false),
    }
}

/// The EXIF orientation for `quarters` clockwise after `mirrored`.
fn orientation_of(quarters: u8, mirrored: bool) -> u16 {
    match (quarters % 4, mirrored) {
        (0, false) => 1,
        (1, false) => 6,
        (2, false) => 3,
        (3, false) => 8,
        (0, true) => 2,
        (1, true) => 7,
        (2, true) => 4,
        _ => 5,
    }
}

/// The orientation `orientation` turned `quarters` more clockwise.
pub(crate) fn turned_orientation(orientation: u16, quarters: u8) -> u16 {
    let (turns, mirrored) = orientation_parts(orientation);
    orientation_of(turns + quarters, mirrored)
}

/// The orientation tag.
const ORIENTATION: u16 = 0x0112;
/// TIFF's SHORT type.
const SHORT: u16 = 3;

/// Turns `bytes` as Rotate right and Rotate left turn a JPEG, and checks
/// the result turns back, for the fuzz targets.
///
/// # Panics
///
/// When a turned JPEG does not turn back.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_turn(bytes: &[u8]) {
    // Rotate turns only files that start as a JPEG does (`of_bytes`).
    if Rotatable::of_bytes(bytes) != Some(Rotatable::Jpeg) {
        return;
    }
    for quarters in 1..=3 {
        if let Some(turned) = turn_jpeg(bytes, quarters) {
            if let Some(back) = turn_jpeg(&turned, 4 - quarters) {
                assert_eq!(turn_jpeg(&back, quarters).as_deref(), Some(turned.as_slice()));
            }
        }
    }
}

/// The JPEG `bytes` turned `quarters` clockwise by its EXIF orientation;
/// `None` for a JPEG whose segments or EXIF cannot be read.
pub(crate) fn turn_jpeg(bytes: &[u8], quarters: u8) -> Option<Vec<u8>> {
    let mut position = 2;
    let mut insert_at = 2;
    // The markers before the picture: APP0 (JFIF) stays first.
    while position + 4 <= bytes.len() && bytes[position] == 0xff {
        let marker = bytes[position + 1];
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        let length = usize::from(u16::from_be_bytes([bytes[position + 2], bytes[position + 3]]));
        if length < 2 || position + 2 + length > bytes.len() {
            return None;
        }
        let body = &bytes[position + 4..position + 2 + length];
        if marker == 0xe1 && body.starts_with(b"Exif\0\0") {
            let tiff = &body[6..];
            let turned = turn_tiff(tiff, quarters)?;
            let mut out = Vec::with_capacity(bytes.len() + 64);
            out.extend_from_slice(&bytes[..position]);
            out.extend(app1(&turned)?);
            out.extend_from_slice(&bytes[position + 2 + length..]);
            return Some(out);
        }
        if marker == 0xe0 && position == 2 {
            insert_at = position + 2 + length;
        }
        position += 2 + length;
    }
    // No EXIF: a block with only the orientation.
    let tiff = orientation_only_tiff(turned_orientation(1, quarters));
    let mut out = Vec::with_capacity(bytes.len() + 64);
    out.extend_from_slice(&bytes[..insert_at]);
    out.extend(app1(&tiff)?);
    out.extend_from_slice(&bytes[insert_at..]);
    Some(out)
}

/// An APP1 segment holding the TIFF block `tiff`.
fn app1(tiff: &[u8]) -> Option<Vec<u8>> {
    let length = u16::try_from(2 + 6 + tiff.len()).ok()?;
    let mut segment = vec![0xff, 0xe1];
    segment.extend_from_slice(&length.to_be_bytes());
    segment.extend_from_slice(b"Exif\0\0");
    segment.extend_from_slice(tiff);
    Some(segment)
}

/// A little-endian TIFF block whose IFD0 holds only `orientation`.
fn orientation_only_tiff(orientation: u16) -> Vec<u8> {
    let mut tiff = b"II*\0".to_vec();
    tiff.extend_from_slice(&8_u32.to_le_bytes());
    tiff.extend_from_slice(&1_u16.to_le_bytes());
    tiff.extend_from_slice(&ORIENTATION.to_le_bytes());
    tiff.extend_from_slice(&SHORT.to_le_bytes());
    tiff.extend_from_slice(&1_u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0_u32.to_le_bytes());
    tiff
}

/// Reads and writes a TIFF block's numbers in its byte order.
#[derive(Clone, Copy)]
struct Order(bool);

impl Order {
    fn u16(self, bytes: &[u8], at: usize) -> Option<u16> {
        let pair: [u8; 2] = bytes.get(at..at + 2)?.try_into().ok()?;
        Some(if self.0 {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        })
    }

    fn u32(self, bytes: &[u8], at: usize) -> Option<u32> {
        let quad: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if self.0 {
            u32::from_le_bytes(quad)
        } else {
            u32::from_be_bytes(quad)
        })
    }

    fn put_u16(self, value: u16) -> [u8; 2] {
        if self.0 {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }

    fn put_u32(self, value: u32) -> [u8; 4] {
        if self.0 {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    }
}

/// The TIFF block `tiff` with IFD0's orientation turned `quarters`.
fn turn_tiff(tiff: &[u8], quarters: u8) -> Option<Vec<u8>> {
    let order = match tiff.get(..4)? {
        b"II*\0" => Order(true),
        b"MM\0*" => Order(false),
        _ => return None,
    };
    let ifd = usize::try_from(order.u32(tiff, 4)?).ok()?;
    let count = usize::from(order.u16(tiff, ifd)?);
    let entries = ifd + 2;
    let next_at = entries + count * 12;
    let next = order.u32(tiff, next_at)?;
    let mut out = tiff.to_vec();
    for index in 0..count {
        let entry = entries + index * 12;
        if order.u16(tiff, entry)? != ORIENTATION {
            continue;
        }
        if order.u16(tiff, entry + 2)? != SHORT || order.u32(tiff, entry + 4)? != 1 {
            return None;
        }
        let turned = turned_orientation(order.u16(tiff, entry + 8)?, quarters);
        out[entry + 8..entry + 10].copy_from_slice(&order.put_u16(turned));
        return Some(out);
    }
    // No orientation: IFD0 with one more entry, at the end of the block.
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let moved = u32::try_from(out.len()).ok()?;
    let mut rows: Vec<[u8; 12]> = (0..count)
        .map(|index| {
            let entry = entries + index * 12;
            tiff[entry..entry + 12].try_into().expect("twelve bytes")
        })
        .collect();
    let mut orientation = [0_u8; 12];
    orientation[0..2].copy_from_slice(&order.put_u16(ORIENTATION));
    orientation[2..4].copy_from_slice(&order.put_u16(SHORT));
    orientation[4..8].copy_from_slice(&order.put_u32(1));
    orientation[8..10].copy_from_slice(&order.put_u16(turned_orientation(1, quarters)));
    rows.push(orientation);
    rows.sort_by_key(|row| order.u16(row, 0).unwrap_or(u16::MAX));
    out.extend_from_slice(&order.put_u16(u16::try_from(rows.len()).ok()?));
    for row in rows {
        out.extend_from_slice(&row);
    }
    out.extend_from_slice(&order.put_u32(next));
    out[4..8].copy_from_slice(&order.put_u32(moved));
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn orientation_in(bytes: &[u8]) -> Option<u32> {
        let exif = exif::Reader::new()
            .read_from_container(&mut std::io::Cursor::new(bytes))
            .ok()?;
        exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)?
            .value
            .get_uint(0)
    }

    /// Four quarter turns come back, and a mirrored photo stays mirrored.
    ///
    /// parity: HOME-032
    #[test]
    fn orientations_turn_a_quarter_at_a_time() {
        assert_eq!(turned_orientation(1, 1), 6);
        assert_eq!(turned_orientation(6, 1), 3);
        assert_eq!(turned_orientation(3, 1), 8);
        assert_eq!(turned_orientation(8, 1), 1);
        assert_eq!(turned_orientation(1, 3), 8);
        for start in 1..=8 {
            assert_eq!(turned_orientation(turned_orientation(start, 1), 3), start);
            let (_, mirrored) = orientation_parts(start);
            assert_eq!(orientation_parts(turned_orientation(start, 1)).1, mirrored);
        }
    }

    /// A JPEG without EXIF gets one with the orientation, a JPEG with
    /// EXIF but no orientation keeps its other fields, and one with an
    /// orientation has it changed in place; the picture's own bytes never
    /// change.
    ///
    /// parity: HOME-032
    #[gtk::test]
    fn jpegs_turn_by_their_orientation_alone() {
        let plain = crate::test_support::pictures::jpeg_bytes(0x0011_2233, None);
        let scan = |bytes: &[u8]| {
            let start = bytes
                .windows(2)
                .position(|pair| pair == [0xff, 0xda])
                .expect("a scan");
            bytes[start..].to_vec()
        };
        let turned = turn_jpeg(&plain, 1).expect("turned");
        assert_eq!(orientation_in(&turned), Some(6));
        assert_eq!(scan(&turned), scan(&plain));

        let dated = crate::test_support::pictures::jpeg_bytes(0x0011_2233, Some("2025:12:24 10:00:00"));
        let turned = turn_jpeg(&dated, 3).expect("turned");
        assert_eq!(orientation_in(&turned), Some(8));
        assert_eq!(
            crate::folder_view::gallery::date_taken_in(&turned),
            crate::folder_view::gallery::date_taken_in(&dated),
            "the date taken is kept"
        );
        let again = turn_jpeg(&turned, 1).expect("turned again");
        assert_eq!(orientation_in(&again), Some(1));
        assert_eq!(again.len(), turned.len(), "changed in place");
        assert_eq!(scan(&again), scan(&dated));

        assert!(turn_jpeg(b"\xff\xd8\xff\xe1\x00\x10Exif\0\0XX*\0", 1).is_none());
    }

    /// A photo in a folder that may not be written says that it is the
    /// folder, and a photo that may not be written that it is the file; both
    /// stay as they were.
    ///
    /// parity: HOME-032
    #[gtk::test]
    fn a_read_only_folder_and_a_read_only_file_are_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("chart.png");
        fs::write(
            &path,
            crate::test_support::pictures::png_sized(30, 10, 0x0012_3456),
        )
        .expect("a PNG");
        let before = fs::read(&path).expect("the PNG");
        let set_mode = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("the permissions");
        };

        set_mode(folder.path(), 0o555);
        let may_write = rustix::fs::access(folder.path(), rustix::fs::Access::WRITE_OK).is_ok();
        // Root may write anywhere.
        if !may_write {
            let error = rotate_file(&path, true).expect_err("not turned");
            assert!(matches!(error, RotateError::FolderReadOnly), "{error:?}");
            assert_eq!(error.to_string(), "This folder is read-only.");
        }
        set_mode(folder.path(), 0o755);
        if !may_write {
            assert_eq!(fs::read(&path).expect("the PNG"), before);
        }
        set_mode(&path, 0o444);
        let error = rotate_file(&path, true).expect_err("not turned");
        assert_eq!(error.to_string(), "The file is read-only.");

        let full = RotateError::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert_eq!(full.to_string(), "There is not enough space on the disk.");
    }

    /// A PNG's pixels turn and its file is replaced whole.
    ///
    /// parity: HOME-032
    #[gtk::test]
    fn a_png_turns_by_its_pixels() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("chart.png");
        fs::write(
            &path,
            crate::test_support::pictures::png_sized(30, 10, 0x0012_3456),
        )
        .expect("a PNG");
        rotate_file(&path, true).expect("turned");
        let turned = gtk::gdk_pixbuf::Pixbuf::from_file(&path).expect("a PNG");
        assert_eq!((turned.width(), turned.height()), (10, 30));
        let names: Vec<_> = fs::read_dir(folder.path()).expect("listed").collect();
        assert_eq!(names.len(), 1, "nothing is left beside it");
        fs::write(&path, b"not a picture").expect("a file");
        assert!(matches!(rotate_file(&path, true), Err(RotateError::Unsupported)));
    }
}
