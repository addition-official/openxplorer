# Title

fix(gallery): Open Gallery without flashing, show its photos sooner and draw the scrubber's mark as Windows 11 does

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/08-views)

## What changes for the user
- Gallery no longer flashes as it opens. It used to lay out the first folder's photos, then lay everything out again as each later folder came in, moving every tile and drawing its thumbnail again, and the heading's row appeared only with the first photo, pushing the photos down. Now the heading's row is there from the start, and the photos read so far are laid out newest first once they fill the screen (from 100 ms after opening, and within about 300 ms).
- As Gallery reads on, the rows on screen stay still: older photos go below them; newer ones, once the view left the top, go above them with the view following them down; photos dated among those on screen, or newer ones while the view shows the top, wait and join in one change at the end. Each folder's subfolders are read newest first, by date modified, so the top rows are usually final at once. Listing Gallery again keeps the photos shown and changes them once at the end.
- Gallery's first screen draws sooner: tiles on screen get their pictures first, a JPEG tile's picture is cut from the shared cache's thumbnail when that covers the tile instead of decoding the photo again, a thumbnail and the tile's picture are read or made once for both, and a tile about to be drawn sharp no longer draws the thumbnail scaled first. Reading a JPEG's date reads its first 68 KiB, and further only when its size comes later.
- The date scrubber's place mark is Windows' blue bar: three pixels tall, as wide as a year's digits and a pixel beyond each side, its foot over the digits of the year at the view's place, moving down the track with the scroll. With the pointer on the track, a short gray bar marks it beside the month's tooltip. The scrubber's arrows are solid carets.
- New tests in `window/tests/gallery_view.rs` (Gallery lays its photos out once as it opens, with its reading held before and after the first folder so the test fails every time without the fix), in `thumbnails.rs` and in `folder_view/gallery.rs`.
- Parity: VIEW-073's note now points to its test in `window/tests/tooltip_hiding.rs`, where PR 06 keeps it.

## Why
Opening Gallery moved and redrew its tiles several times; simply holding the layout until every folder was read would leave the page empty for up to 900 ms with 5,000 photos in 50 folders on a cold cache, so the photos read so far show early and the rows on screen stay still instead. A test build was also reported slow to load Gallery's pictures. The scrubber's mark now matches Windows 11 build 26200.

## CHANGED OWNER DECISIONS
- HOME-028 (Gallery's date scrubber), `behaviour`:
  - Before: "At Gallery's right edge, in place of the scroll bar, a date scrubber: an up arrow, a track marking where each year starts ('2025'), and a down arrow. Hovering the track shows the month there in a tooltip ('November 2026'); a click or a drag on it scrolls Gallery there; the arrows scroll a row up or down. The track maps its height to the whole scroll, and a thin bar marks the view's place. It takes no keyboard focus, as a scroll bar does; the keys scroll the photos. Checked in Windows 11 build 26200."
  - After: "At Gallery's right edge, in place of the scroll bar, a date scrubber: a solid up arrow (▲), a track marking where each year starts ('2025'), and a solid down arrow (▼). Hovering the track shows the month there in a tooltip ('November 2026'); a click or a drag on it scrolls Gallery there; the arrows scroll a row up or down. The track maps its height to the whole scroll, and a blue bar marks the view's place: three pixels tall, as wide as a year's digits and a pixel beyond each side, its foot right over the digits of the year that starts at the view's place, and moving down the track with the scroll. While the pointer is on the track a short gray bar of the same width marks it beside the month's tooltip. It takes no keyboard focus, as a scroll bar does; the keys scroll the photos. Checked in Windows 11 build 26200."
- New entries (not changes): HOME-039 "Gallery opens without flashing" and HOME-040 "Gallery's photos show quickly".

## New and changed visible text
None.

## Known limitations
- The code names the icons `ox-caret-up-12-filled` and `ox-caret-down-12-filled` (the scrubber's solid arrows), whose bundled SVG files are not part of this PR, so they need those files added separately (or they show only where the user's Windows symbol font or files draw them).
- The code also names `ox-filter-20` (from PR 05) and `ox-globe-desktop-20` (from PR 07), whose bundled SVG files are not part of this PR either, with the same consequence.

## Tests
Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
