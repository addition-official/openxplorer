# Title

fix(address-bar): Draw the address bar, its root list and the search box as Windows 11 does

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/06-nav-pane)

## What changes for the user
- The address bar's first icon is the root of the location's chain, as in Windows 11: This PC's monitor before Downloads and every folder on this computer, This PC and the Recycle Bin; Home's house where the crumbs start at Home; a globe with a monitor on Network and its servers; Gallery's and Settings' own icons. It stays a monochrome glyph with Windows icon files on (the symbol font's glyph when the user chose one, else the app's outline glyph), never the color picture the navigation pane uses.
- The chevron after that icon lists Windows' places as plain text without icons, 214 pixels wide with 32-pixel rows, ten rows before it scrolls: Home, Gallery, Desktop, Documents, Downloads, Music, Pictures, Videos, the user's own folder by its name, This PC, the mounted removable and optical drives, Network, the Recycle Bin, then the Desktop's own folders. Libraries and Control Panel, which the app has no page for, are left out.
- The address bar has no tooltip. While an address is typed, the list offers the typed addresses that start with it, before the folder's names.
- Settings > General > Address bar gains "Show the address bar's history button" (stored as `addressHistoryButton`, only when off). It is on by default, as in the 2.0.0 release; "Behave like Windows Explorer" turns it off, as Windows 11's address bar has nothing at its right end. F4 and Alt+Down still list the typed addresses.
- While the address is edited, the root icon is hidden (the text starts 11 pixels in) and an X 19 pixels from the right end empties the address and keeps the keyboard in it. Until PR 10, this X uses the bundled dismiss glyph; PR 10 switches it to Windows Explorer's own picture when the user chose that folder.
- The address bar keeps 40 pixels blank after the last crumb, so a click there edits the address instead of opening the folder's crumb; the first crumbs collapse into the « 40 pixels earlier, and the folder's crumb alone may still take the whole bar.
- The search box starts 499 pixels wide, 8 pixels after the address bar, behind a divider the user can drag. The width the user drags to is saved as `searchBoxWidth` and every window starts with it; a width the window squeezes is not saved. In a narrow window the search box keeps its width while the address bar has 400 pixels, then shrinks first, down to 180 pixels, before the address bar does.
- The search box's clear X sits 35.5 pixels left of the magnifier, where Windows 11 draws it.

## Why
Compared with reference shots of Windows 11 File Explorer (build 26200): its address bar draws the chain's root as the first icon, lists places as text, shows no tooltip and keeps blank space after the crumbs, and its search box is wider and sits behind a draggable divider. The history button stays available, on by default, because it is part of the 2.0.0 release.

## CHANGED OWNER DECISIONS
None.

## New and changed visible text
- New: "Show the address bar's history button"
- New: "A button at the right end of the address bar lists the addresses you typed. Off, the address bar has nothing there, as in Windows 11; F4 still lists them."
- New: "address bar history button typed addresses list drop-down f4 windows" (search keywords for the Settings row)
- Changed: "New windows show the address as text you can type in instead of breadcrumbs. Right-click the address bar to switch one window." → "New windows show the address as text you can type in instead of breadcrumbs. While you edit an address, right-click it to switch one window."
- Removed: "{address} · Click blank space or press Ctrl+L to edit"

## Known limitations
- The code names the icon `ox-globe-desktop-20` (the address bar's root icon on Network and its servers), whose bundled SVG file is not part of this PR, so it needs that file added separately (or it shows only where the user's Windows symbol font or files draw it).
- The code names the icon `ox-filter-20` (Home's Filter, from PR 05), whose bundled SVG file is not part of this PR either, with the same consequence.
- The narrow-window numbers (the address bar's 400 pixels and the search box's 180-pixel floor) are placeholders until Windows' narrow windows are measured.

## Tests
Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
