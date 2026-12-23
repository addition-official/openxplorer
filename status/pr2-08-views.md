# Title

feat(this-pc): Offer every view, sort and grouping in This PC and draw it as Windows 11 does

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/07-address-bar)

## What changes for the user
- This PC now follows View, Sort and Group by. It draws its drives and network locations in every view: Extra large, Large, Medium and Small icons, List, Details, Tiles and Content, with Tiles grouped by type as its default. Details shows Windows' This PC columns, Name, Type, Total Size and Free Space, under titles that sort by a click.
- Sort offers Name, Type and Total Size, then More with Free Space, File System, Percent Full and Network Location, either way; This PC starts sorted by type, drives before network locations. Name keeps This PC's own order, as Windows sorts drives by their letter. The command bar and the right-click menu offer the same.
- Group by offers Name, Type, Total Size, Free Space, File System, Percent Full and (None). Total Size uses Windows' capacity bands ("0 GB - 16 GB" up to ">1 TB"); Free Space and Percent Full use tenths ("{low}% - {high}% free", "{low}% - {high}% full"). A drive without the value (not yet measured, a share not connected) is under "Unspecified" and moves to its group once measured.
- This PC keeps a view style of its own, as Network does, whether or not each folder keeps one, and a folder never takes This PC's view.
- This PC's group headers read just the title, such as "Devices and drives", with no count and no line beside it, in regular weight at Windows' size. The capacity bar and the tiles are drawn to Windows 11's measurements (a light track with a 1-pixel border and a blue used part, 189 by 13 pixels in Tiles), and the bar's colors are theme tokens (`ox_capacity_track`, `_border`, `_used`, `_full`) in light, dark and high contrast.
- In Details, a selected or hovered row's highlight and focus ring are drawn whole at the right end, rounded as at the left, instead of being cut off square. Rows round 1 pixel instead of 4, as Windows' nearly square corners, and the last column's text ends 3 pixels before the ring, as in Windows. Icons, names, titles and values stay where they were.

## Why
Compared with Windows 11's This PC: it offers every view, sort and grouping, with its own sort and group keys and size bands, and draws its headers, capacity bars and tiles differently from what the app showed. The Details row fix removes a clipped highlight at the end of the last column.

## CHANGED OWNER DECISIONS
None.

## New and changed visible text
- New: "File System"
- New: "Free Space"
- New: "Network Location"
- New: "Percent Full"
- New: "Total Size"
- New: "Portable Device"
- New: "Unspecified"
- New: "0 GB - 16 GB"
- New: "16 GB - 80 GB"
- New: "80 GB - 250 GB"
- New: "250 GB - 500 GB"
- New: "500 GB - 1 TB"
- New: ">1 TB"
- New: "{low}% - {high}% free"
- New: "{low}% - {high}% full"
- Removed: "{title} ({count})" (This PC's group headers no longer show a count)

## Known limitations
- The code names the icons `ox-filter-20` (Home's Filter, from PR 05) and `ox-globe-desktop-20` (Network's root in the address bar, from PR 07), whose bundled SVG files are not part of this PR, so they need those files added separately (or they show only where the user's Windows symbol font or files draw them).
- The capacity bar's nearly-full red has not been measured on a Windows capture, and light theme takes the dark theme's measured colors (no light capture yet).
- Of the capacity band titles only "16 GB - 80 GB" was seen in Windows 11; the Percent Full titles are unverified. Windows' Sort > More also has Comments, which the app has no data for and does not offer.

## Tests
Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
