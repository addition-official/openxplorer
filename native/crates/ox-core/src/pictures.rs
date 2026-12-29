// SPDX-License-Identifier: AGPL-3.0-only
//! Changing a picture file without losing any of it: a PNG turned by its
//! own samples ([`turn_png`]), and a file replaced by its changed form with
//! everything that belongs to it kept ([`read_picture`],
//! [`replace_picture`]). Rotate right and Rotate left use both (HOME-032).

use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use rustix::fs::{Access, Gid, Mode, Uid};
use xattr::FileExt as _;

/// The most pixels a PNG may have to be turned in memory.
const PIXEL_LIMIT: u64 = 100_000_000;
/// The most bytes its samples may take.
const SAMPLE_LIMIT: u64 = 512 * 1024 * 1024;
const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The size of the IDAT chunks written.
const DATA_CHUNK: usize = 1 << 20;
/// The access list of a file, kept beside the user's own attributes.
const ACCESS_LIST: &str = "system.posix_acl_access";

/// The first pixel and the steps of each pass of an interlaced PNG, as
/// (x, y, x step, y step).
const PASSES: [(usize, usize, usize, usize); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// A picture read to be changed: its bytes, and the file they came from.
#[derive(Debug)]
pub struct PictureFile {
    /// The file itself, a link followed.
    path: PathBuf,
    file: File,
    metadata: Metadata,
    /// What it holds.
    pub bytes: Vec<u8>,
}

/// Reads the picture at `path`, a link's target for a link, to be changed
/// and put back with [`replace_picture`].
///
/// # Errors
///
/// One [`is_read_only`] tells for a file nobody may write, by its
/// permissions; [`ErrorKind::PermissionDenied`] for one this user may not
/// write; and any error of reading it.
pub fn read_picture(path: &Path) -> std::io::Result<PictureFile> {
    let path = path.canonicalize()?;
    let mut file = File::open(&path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    // Replacing a file asks only the folder for permission, so the file's
    // own is asked here; no write permission at all counts for root too.
    if metadata.mode() & 0o222 == 0 {
        return Err(Error::new(ErrorKind::PermissionDenied, MarkedReadOnly));
    }
    rustix::fs::access(&path, Access::WRITE_OK)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(PictureFile {
        path,
        file,
        metadata,
        bytes,
    })
}

/// Puts `bytes` in the place of `picture`: written beside it, then renamed
/// over it in one step, with its permissions, owner and extended
/// attributes (colour tags among them). On any error the file stays as it
/// was and nothing is left beside it.
///
/// # Errors
///
/// Any error of writing, one of keeping the owner, and
/// [`ErrorKind::ResourceBusy`] when the file changed since it was read.
pub fn replace_picture(picture: &PictureFile, bytes: &[u8]) -> std::io::Result<()> {
    let folder = picture.path.parent().ok_or(ErrorKind::InvalidInput)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".openxplorer-picture-")
        .tempfile_in(folder)
        // Without its path: nobody asked about a file of this name.
        .map_err(|error| Error::from(error.kind()))?;
    temporary.as_file_mut().write_all(bytes)?;
    let output = temporary.as_file();
    let made = output.metadata()?;
    if (made.uid(), made.gid()) != (picture.metadata.uid(), picture.metadata.gid()) {
        rustix::fs::fchown(
            output,
            Some(Uid::from_raw(picture.metadata.uid())),
            Some(Gid::from_raw(picture.metadata.gid())),
        )?;
    }
    if let Ok(names) = picture.file.list_xattr() {
        for name in names.filter(|name| name.as_bytes().starts_with(b"user.") || name == ACCESS_LIST) {
            if let Some(value) = picture.file.get_xattr(&name)? {
                output.set_xattr(&name, &value)?;
            }
        }
    }
    rustix::fs::fchmod(output, Mode::from_raw_mode(picture.metadata.mode() & 0o7777))?;
    output.sync_all()?;
    let now = std::fs::symlink_metadata(&picture.path)?;
    let state = |file: &Metadata| {
        (
            file.dev(),
            file.ino(),
            file.len(),
            file.mtime(),
            file.mtime_nsec(),
        )
    };
    if state(&now) != state(&picture.metadata) {
        return Err(ErrorKind::ResourceBusy.into());
    }
    temporary.persist(&picture.path).map_err(|error| error.error)?;
    Ok(())
}

/// How a PNG's samples are laid out.
#[derive(Debug, Clone, Copy)]
struct Layout {
    width: usize,
    height: usize,
    /// Bits one pixel takes: 1 to 64.
    bits: usize,
}

impl Layout {
    /// The bytes a row of `width` pixels takes, without its filter byte.
    fn row(self) -> usize {
        (self.width * self.bits).div_ceil(8)
    }

    /// The bytes before the same sample of the previous pixel.
    fn step(self) -> usize {
        self.bits.div_ceil(8)
    }

    /// Copies the pixel at `from` (x, y) of `source`, laid out so, to `to`
    /// of `target`, laid out as `other`.
    fn copy(self, source: &[u8], from: (usize, usize), other: Self, target: &mut [u8], to: (usize, usize)) {
        if self.bits >= 8 {
            let size = self.bits / 8;
            let from = from.1 * self.row() + from.0 * size;
            let to = to.1 * other.row() + to.0 * size;
            target[to..to + size].copy_from_slice(&source[from..from + size]);
            return;
        }
        let place = |layout: Self, (x, y): (usize, usize)| {
            let bit = x * self.bits;
            (y * layout.row() + bit / 8, 8 - self.bits - bit % 8)
        };
        let mask = (1_u8 << self.bits) - 1;
        let (at, shift) = place(self, from);
        let value = (source[at] >> shift) & mask;
        let (at, shift) = place(other, to);
        target[at] |= value << shift;
    }
}

/// The PNG `bytes` turned a quarter clockwise, or anticlockwise with
/// `clockwise` false; `None` for one that is damaged, animated, too large
/// or holds data this code does not know and which a turn could make wrong.
///
/// Nothing of the picture is lost: the samples are moved as they are, at
/// their own depth and with their palette, and every other chunk (colour
/// profile, gamma, text, EXIF, date) is kept, the pixel density with its
/// axes exchanged. An interlaced picture is written without interlacing.
/// Apple's `iDOT`, a decoding hint for the old data, is left out.
pub fn turn_png(bytes: &[u8], clockwise: bool) -> Option<Vec<u8>> {
    let mut rest = bytes.strip_prefix(SIGNATURE)?;
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut data = Vec::new();
    let mut header = None;
    loop {
        let length = usize::try_from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?)).ok()?;
        let kind: [u8; 4] = rest.get(4..8)?.try_into().ok()?;
        let body = rest.get(8..length.checked_add(8)?)?;
        let check = rest.get(8 + length..length.checked_add(12)?)?;
        if crc32fast::hash(&rest[4..8 + length]).to_be_bytes() != check {
            return None;
        }
        rest = &rest[length + 12..];
        if header.is_none() != (&kind == b"IHDR") {
            return None;
        }
        match &kind {
            b"IHDR" => header = Some(<[u8; 13]>::try_from(body).ok()?),
            b"IDAT" => data.extend_from_slice(body),
            b"IEND" => break,
            b"iDOT" => {}
            _ => {
                let mut body = body.to_vec();
                match &kind {
                    b"pHYs" if body.len() == 9 => body[..8].rotate_left(4),
                    b"PLTE" | b"tRNS" | b"cHRM" | b"gAMA" | b"iCCP" | b"sBIT" | b"sRGB" | b"cICP"
                    | b"mDCV" | b"cLLI" | b"bKGD" | b"hIST" | b"sPLT" | b"eXIf" | b"tIME" | b"iTXt"
                    | b"tEXt" | b"zTXt" => {}
                    // Lowercase letters say that a chunk is not needed to
                    // show the picture and stays right when it changes.
                    _ if kind[0].is_ascii_lowercase()
                        && kind[3].is_ascii_lowercase()
                        && !is_animation(kind) => {}
                    _ => return None,
                }
                let kept = if data.is_empty() { &mut before } else { &mut after };
                put_chunk(kept, kind, &body)?;
            }
        }
    }
    let mut header = header?;
    let layout = layout_of(&header)?;
    let samples = read_samples(&data, layout, header[12] == 1)?;
    let turned = Layout {
        width: layout.height,
        height: layout.width,
        ..layout
    };
    let mut target = vec![0; turned.row() * turned.height];
    for y in 0..layout.height {
        for x in 0..layout.width {
            let to = if clockwise {
                (layout.height - 1 - y, x)
            } else {
                (y, layout.width - 1 - x)
            };
            layout.copy(&samples, (x, y), turned, &mut target, to);
        }
    }
    header[..8].rotate_left(4);
    header[12] = 0;
    let filters = header[9] != 3 && layout.bits >= 8;
    let mut out = SIGNATURE.to_vec();
    put_chunk(&mut out, *b"IHDR", &header)?;
    out.extend(before);
    for part in packed(&target, turned, filters)?.chunks(DATA_CHUNK) {
        put_chunk(&mut out, *b"IDAT", part)?;
    }
    out.extend(after);
    put_chunk(&mut out, *b"IEND", &[])?;
    // What some programs write behind the picture stays there.
    out.extend_from_slice(rest);
    Some(out)
}

/// Whether `kind` belongs to an animated PNG, whose frames would not turn.
fn is_animation(kind: [u8; 4]) -> bool {
    matches!(&kind, b"acTL" | b"fcTL" | b"fdAT")
}

/// Appends a chunk of `kind` holding `body` to `out`.
fn put_chunk(out: &mut Vec<u8>, kind: [u8; 4], body: &[u8]) -> Option<()> {
    out.extend_from_slice(&u32::try_from(body.len()).ok()?.to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    let check = crc32fast::hash(&out[start..]);
    out.extend_from_slice(&check.to_be_bytes());
    Some(())
}

/// The layout an IHDR chunk names; `None` for one PNG does not allow or
/// that is too large.
fn layout_of(header: &[u8; 13]) -> Option<Layout> {
    let number = |at: usize| Some(u32::from_be_bytes(header[at..at + 4].try_into().ok()?));
    let (width, height) = (number(0)?, number(4)?);
    let channels = match (header[9], header[8]) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return None,
    };
    if header[10] != 0 || header[11] != 0 || header[12] > 1 || width == 0 || height == 0 {
        return None;
    }
    let layout = Layout {
        width: usize::try_from(width).ok()?,
        height: usize::try_from(height).ok()?,
        bits: usize::from(header[8]) * channels,
    };
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    let sizes = [(width, height), (height, width)];
    let fits = sizes.iter().all(|(across, down)| {
        let row = (u64::from(*across) * layout.bits as u64).div_ceil(8);
        row.checked_mul(u64::from(*down))
            .is_some_and(|size| size <= SAMPLE_LIMIT)
    });
    (pixels <= PIXEL_LIMIT && fits).then_some(layout)
}

/// The samples of the compressed `data`, row after row without filters or
/// interlacing.
fn read_samples(data: &[u8], layout: Layout, interlaced: bool) -> Option<Vec<u8>> {
    let mut input = ZlibDecoder::new(data);
    if !interlaced {
        return read_pass(&mut input, layout);
    }
    let mut samples = vec![0; layout.row() * layout.height];
    for (left, top, across, down) in PASSES {
        let pass = Layout {
            width: layout.width.saturating_sub(left).div_ceil(across),
            height: layout.height.saturating_sub(top).div_ceil(down),
            ..layout
        };
        if pass.width == 0 || pass.height == 0 {
            continue;
        }
        let part = read_pass(&mut input, pass)?;
        for y in 0..pass.height {
            for x in 0..pass.width {
                let to = (left + x * across, top + y * down);
                pass.copy(&part, (x, y), layout, &mut samples, to);
            }
        }
    }
    Some(samples)
}

/// Reads the rows of one pass from `input` and takes their filters off.
fn read_pass(input: &mut impl Read, layout: Layout) -> Option<Vec<u8>> {
    let (row, step) = (layout.row(), layout.step());
    let mut samples = Vec::new();
    let mut above = vec![0; row];
    let mut line = vec![0; row];
    for _ in 0..layout.height {
        let mut filter = [0];
        input.read_exact(&mut filter).ok()?;
        input.read_exact(&mut line).ok()?;
        for at in 0..row {
            let left = if at < step { 0 } else { line[at - step] };
            let corner = if at < step { 0 } else { above[at - step] };
            line[at] = line[at].wrapping_add(predicted(filter[0], left, above[at], corner)?);
        }
        samples.extend_from_slice(&line);
        above.copy_from_slice(&line);
    }
    Some(samples)
}

/// What the PNG filter `filter` expects a byte to be from its neighbours.
fn predicted(filter: u8, left: u8, up: u8, corner: u8) -> Option<u8> {
    Some(match filter {
        0 => 0,
        1 => left,
        2 => up,
        3 => left.midpoint(up),
        4 => {
            let sum = i16::from(left) + i16::from(up) - i16::from(corner);
            let far = |value: u8| (sum - i16::from(value)).abs();
            if far(left) <= far(up) && far(left) <= far(corner) {
                left
            } else if far(up) <= far(corner) {
                up
            } else {
                corner
            }
        }
        _ => return None,
    })
}

/// `samples` compressed, each row with the filter that makes it smallest by
/// the usual estimate, or none without `filters`.
fn packed(samples: &[u8], layout: Layout, filters: bool) -> Option<Vec<u8>> {
    let (row, step) = (layout.row(), layout.step());
    let mut out = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let mut above = vec![0; row];
    let mut best = Vec::with_capacity(row + 1);
    let mut line = Vec::with_capacity(row + 1);
    for current in samples.chunks_exact(row) {
        let mut least = u64::MAX;
        for filter in 0..if filters { 5 } else { 1 } {
            line.clear();
            line.push(filter);
            for at in 0..row {
                let left = if at < step { 0 } else { current[at - step] };
                let corner = if at < step { 0 } else { above[at - step] };
                line.push(current[at].wrapping_sub(predicted(filter, left, above[at], corner)?));
            }
            let cost = line[1..]
                .iter()
                .map(|byte| u64::from(byte.cast_signed().unsigned_abs()))
                .sum();
            if cost < least {
                least = cost;
                std::mem::swap(&mut best, &mut line);
            }
        }
        out.write_all(&best).ok()?;
        above.copy_from_slice(current);
    }
    out.finish().ok()
}

/// The file's permissions let nobody write it.
#[derive(Debug, thiserror::Error)]
#[error("the file is read-only")]
struct MarkedReadOnly;

/// Whether `error` says that the picture itself, or the disk it is on, is
/// read-only; not one that only this user may not change, as another
/// user's file or one in a folder without write permission.
pub fn is_read_only(error: &Error) -> bool {
    error.kind() == ErrorKind::ReadOnlyFilesystem
        || error
            .get_ref()
            .is_some_and(<dyn std::error::Error + Send + Sync>::is::<MarkedReadOnly>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// A PNG of `header`'s size and type with `chunks` before its data, its
    /// samples counted up from byte to byte.
    fn png(header: [u8; 13], chunks: &[([u8; 4], &[u8])]) -> (Vec<u8>, Vec<u8>) {
        let layout = layout_of(&header).expect("a layout");
        let mut samples: Vec<u8> = (0..layout.row() * layout.height)
            .map(|at| u8::try_from(at * 37 % 251).expect("a byte"))
            .collect();
        // The bits a row does not use are zero, as an encoder writes them.
        let spare = layout.row() * 8 - layout.width * layout.bits;
        for row in samples.chunks_exact_mut(layout.row()) {
            *row.last_mut().expect("a byte") &= u8::MAX << spare;
        }
        let mut out = SIGNATURE.to_vec();
        put_chunk(&mut out, *b"IHDR", &header).expect("a header");
        for (kind, body) in chunks {
            put_chunk(&mut out, *kind, body).expect("a chunk");
        }
        let data = packed(&samples, layout, layout.bits >= 8).expect("data");
        put_chunk(&mut out, *b"IDAT", &data).expect("data");
        put_chunk(&mut out, *b"tEXt", b"Comment\0harbour").expect("text");
        put_chunk(&mut out, *b"IEND", &[]).expect("an end");
        (out, samples)
    }

    fn header(width: u8, height: u8, depth: u8, colour: u8) -> [u8; 13] {
        [0, 0, 0, width, 0, 0, 0, height, depth, colour, 0, 0, 0]
    }

    /// A chunk's kind and what it holds.
    type Chunk = ([u8; 4], Vec<u8>);

    /// The header, the samples and the other chunks of the PNG `bytes`.
    fn parts(bytes: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<Chunk>) {
        let mut rest = &bytes[8..];
        let (mut data, mut others) = (Vec::new(), Vec::new());
        while !rest.is_empty() {
            let length = usize::try_from(u32::from_be_bytes(rest[..4].try_into().unwrap())).unwrap();
            let kind: [u8; 4] = rest[4..8].try_into().unwrap();
            if &kind == b"IDAT" {
                data.extend_from_slice(&rest[8..8 + length]);
            } else {
                others.push((kind, rest[8..8 + length].to_vec()));
            }
            rest = &rest[length + 12..];
        }
        let head = others.remove(0).1;
        let layout = layout_of(head.as_slice().try_into().unwrap()).unwrap();
        let samples = read_samples(&data, layout, head[12] == 1).unwrap();
        (head, samples, others)
    }

    /// Every depth and colour type turns with its samples as they are, and
    /// comes back byte for byte.
    ///
    /// parity: HOME-032
    #[test]
    fn a_png_of_any_depth_turns_and_turns_back_exactly() {
        for (depth, colour) in [
            (1, 0),
            (2, 0),
            (4, 0),
            (8, 0),
            (16, 0),
            (8, 2),
            (16, 2),
            (1, 3),
            (2, 3),
            (4, 3),
            (8, 3),
            (8, 4),
            (16, 4),
            (8, 6),
            (16, 6),
        ] {
            let palette = [7_u8; 6];
            let (bytes, samples) = png(header(13, 5, depth, colour), &[(*b"PLTE", &palette)]);
            let right = turn_png(&bytes, true).expect("turned");
            let (head, _, _) = parts(&right);
            assert_eq!((head[3], head[7], head[8], head[9]), (5, 13, depth, colour));
            let back = turn_png(&right, false).expect("turned back");
            assert_eq!(parts(&back).1, samples, "depth {depth}, type {colour}");
            let mut round = bytes.clone();
            for _ in 0..4 {
                round = turn_png(&round, true).expect("turned");
            }
            assert_eq!(parts(&round).1, samples);
        }
    }

    /// The left column goes to the top row, from the bottom up.
    ///
    /// parity: HOME-032
    #[test]
    fn a_clockwise_turn_puts_the_left_side_on_top() {
        let (bytes, samples) = png(header(3, 2, 8, 0), &[]);
        let turned = parts(&turn_png(&bytes, true).expect("turned")).1;
        let expected = [3, 0, 4, 1, 5, 2].map(|at: usize| samples[at]);
        assert_eq!(turned, expected);
        let turned = parts(&turn_png(&bytes, false).expect("turned")).1;
        assert_eq!(turned, [2, 5, 1, 4, 0, 3].map(|at: usize| samples[at]));
    }

    /// The colour profile, the text and the date stay, the density's axes
    /// change places, and what an animation or an unknown chunk would lose
    /// is refused.
    ///
    /// parity: HOME-032
    #[test]
    fn a_pngs_other_data_is_kept_or_the_turn_refused() {
        let density = [0, 0, 0, 1, 0, 0, 0, 2, 1];
        let kept: [([u8; 4], &[u8]); 4] = [
            (*b"iCCP", b"profile\0\0data"),
            (*b"pHYs", &density),
            (*b"tIME", &[7, 234, 12, 28, 9, 30, 0]),
            (*b"prVt", b"a program's own"),
        ];
        let (bytes, _) = png(header(4, 3, 8, 2), &kept);
        let mut with_tail = bytes.clone();
        with_tail.extend_from_slice(b"tail");
        let turned = turn_png(&with_tail, true).expect("turned");
        assert!(turned.ends_with(b"tail"));
        let others = parts(&turned[..turned.len() - 4]).2;
        let names: Vec<_> = others.iter().map(|(kind, _)| kind).collect();
        assert_eq!(names, [b"iCCP", b"pHYs", b"tIME", b"prVt", b"tEXt", b"IEND"]);
        assert_eq!(others[0].1, kept[0].1);
        assert_eq!(others[1].1, [0, 0, 0, 2, 0, 0, 0, 1, 1]);
        assert_eq!(others[4].1, b"Comment\0harbour");

        for refused in [*b"acTL", *b"unKN", *b"CRIT"] {
            let (bytes, _) = png(header(4, 3, 8, 2), &[(refused, b"data")]);
            assert!(turn_png(&bytes, true).is_none(), "{refused:?}");
        }
        let mut damaged = bytes;
        let middle = damaged.len() / 2;
        damaged[middle] ^= 1;
        assert!(turn_png(&damaged, true).is_none());
        assert!(turn_png(&damaged[..middle], true).is_none());
    }

    /// An interlaced PNG turns by the same picture without interlacing.
    ///
    /// parity: HOME-032
    #[test]
    fn an_interlaced_png_turns_like_a_plain_one() {
        for depth in [1, 8] {
            let head = header(11, 9, depth, 0);
            let layout = layout_of(&head).expect("a layout");
            let (plain, samples) = png(head, &[]);
            let mut data = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            for (left, top, across, down) in PASSES {
                let pass = Layout {
                    width: (layout.width - left).div_ceil(across),
                    height: (layout.height - top).div_ceil(down),
                    ..layout
                };
                let mut part = vec![0; pass.row() * pass.height];
                for y in 0..pass.height {
                    for x in 0..pass.width {
                        let from = (left + x * across, top + y * down);
                        layout.copy(&samples, from, pass, &mut part, (x, y));
                    }
                }
                for row in part.chunks_exact(pass.row()) {
                    data.write_all(&[0]).unwrap();
                    data.write_all(row).unwrap();
                }
            }
            let mut interlaced = SIGNATURE.to_vec();
            let mut head = head;
            head[12] = 1;
            put_chunk(&mut interlaced, *b"IHDR", &head).unwrap();
            put_chunk(&mut interlaced, *b"IDAT", &data.finish().unwrap()).unwrap();
            put_chunk(&mut interlaced, *b"IEND", &[]).unwrap();
            let turned = parts(&turn_png(&interlaced, true).expect("turned"));
            let expected = parts(&turn_png(&plain, true).expect("turned"));
            assert_eq!((turned.0, turned.1), (expected.0, expected.1));
        }
    }

    /// The changed file keeps its permissions and attributes, a link stays
    /// a link to it, a read-only file is refused, and one changed meanwhile
    /// is left alone.
    ///
    /// parity: HOME-032
    #[test]
    fn a_replaced_picture_keeps_what_belongs_to_it() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("harbour.png");
        let link = folder.path().join("link.png");
        std::fs::write(&path, b"old").unwrap();
        std::os::unix::fs::symlink("harbour.png", &link).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let tagged = xattr::set(&path, "user.xdg.tags", b"Red").is_ok();

        let picture = read_picture(&link).expect("read");
        replace_picture(&picture, b"new").expect("replaced");
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        if tagged {
            assert_eq!(xattr::get(&path, "user.xdg.tags").unwrap().unwrap(), b"Red");
        }

        let picture = read_picture(&path).expect("read");
        std::fs::write(&path, b"changed by another program").unwrap();
        let error = replace_picture(&picture, b"lost").expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::ResourceBusy);
        assert_eq!(std::fs::read(&path).unwrap(), b"changed by another program");

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(is_read_only(&read_picture(&path).expect_err("read-only")));
        // Root may write everywhere, so it is not refused the rest.
        if !rustix::process::geteuid().is_root() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o464)).unwrap();
            let error = read_picture(&path).expect_err("not for this user");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(!is_read_only(&error), "others may write it");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let picture = read_picture(&path).expect("read");
            std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
            let error = replace_picture(&picture, b"new").expect_err("the folder takes no file");
            std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(!is_read_only(&error), "the folder's permission is missing");
        }
        assert_eq!(
            std::fs::read_dir(folder.path()).unwrap().count(),
            2,
            "nothing left"
        );
    }
}
