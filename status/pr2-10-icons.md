# Title

feat(icons): Draw commands from the user's own Windows Explorer icons folder and Windows 11's two-tone glyphs

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/09-gallery)

## What changes for the user
- Settings > Appearance > File icons gains "Windows Explorer icons folder", with "Choose folder…" and "Clear". The user points it at their own copy of Windows 11 File Explorer's command pictures (the `Assets\images` folder of FileExplorerExtensions on their Windows drive, or a copy of it). While "Icons from Windows icon files" is on, the command bar, the View menu and button, menu rows, pane buttons and the address bar's root draw Windows' own pictures from it, in the look drawn (theme-dark, theme-light, contrast-black or contrast-white), in their own colors, and are redrawn when the theme or contrast changes. Only the path is stored (as `explorerIcons`); nothing is copied. Commands without a picture keep their icon, and the row says how many pictures the folder draws.
- The address field's clear X (added in PR 07 with the bundled dismiss glyph) now shows Windows Explorer's own close picture when the user chose that folder.
- With the user's Windows symbol font chosen: the command bar's and menus' glyphs are drawn two-tone as in Windows 11 (New's plus, Cut's rings, Copy's front sheet, Rename's text, Share's arrow, Sort's arrow; and in menus Open with's arrow, Add to Favorites' star, Compress to's zipper, Copy as path's path, Show more options' arrow) in the accent color; menu rows take Windows' glyphs where they differed (Properties, Copy as path, Open with, Open in new window, Unpin from Quick access, Show more options); pinned folders show Windows' filled pin in the navigation pane and on Home's Quick access tiles; the View button and View menu's Large icons draw Windows' monitor.
- The View button shows the glyph of the view on screen, as Windows 11's does, from the first view a window opens in.
- Home's Filter button shows its funnel glyph before its label (the symbol font's funnel, Windows Explorer's own picture from the chosen folder, else the bundled filter lines). The Details button with the pane open draws only the divider and the pane in the accent color, as Windows does, instead of tinting the whole glyph.
- Without the symbol font, several commands use closer Fluent UI icons: Details the text description lines, Large and Extra large icons a desktop monitor, Open in new tab the new window glyph, Unpin the crossed pin, Show more options the expand arrow.
- A symbol font that cannot be read (not TrueType, damaged, too large, missing) now says why in the Settings row and the log, and is not cached, so a fixed file is read again.
- Windows icon files: more of Explorer's resource files are recognized (DDORes, wpdshext, networkexplorer, netshell, ntshrui, zipfldr, mydocs, mycomput, ExplorerFrame and dmdskres, beside imageres and shell32), each role looked up in an ordered list of sources; a phone in This PC gets its own role. With those files on, the status bar's Details and Large icons toggles and the delete confirmation's message box draw Windows' matched pictures.
- All of this reads the user's own Windows files (the symbol font, icon files and the Explorer assets folder) where the user points; nothing from Microsoft is bundled or copied. Tests use synthetic fonts, files and folders.
- The image registry that redraws pictures when the symbol font or the chosen folder changes is kept; icons do not grow with the text size (that work is not in this series).
- The test that Recent rows' menus draw their glyphs from the symbol font (`window/tests/home_recent.rs`), held back from PR 05, ships here.

## Why
Windows 11 File Explorer draws its commands from its own Assets pictures and two-tone Segoe Fluent glyphs. Reading the user's own copies where they point lets the app match it without bundling anything from Microsoft.

## CHANGED OWNER DECISIONS
None. (LOOK-034, "Command pictures from the Windows Explorer icons folder the user chooses", is a new entry.)

## New and changed visible text
- New: "Windows Explorer icons folder"
- New: "Choose Windows Explorer's icons folder"
- New: "Choose folder…"
- New: "No folder chosen"
- New: "{found} of {wanted} pictures"
- New: "The folder of Windows 11 File Explorer's own command pictures (the Assets\images folder beside File Explorer in Windows, or a copy of it), which then draw the command bar, the View menu, menu rows, pane buttons and the address bar, in their own colors, light, dark or high contrast as the app is. Only where the folder is is saved; nothing is copied. Commands it has no picture for keep their icon."
- New: "it has no contrast-standard, contrast-black or contrast-white folder, so OpenXplorer's own icons are shown"
- New: "OpenXplorer cannot read it ({reason}), so its own glyphs are shown"
- New: "windows explorer icons folder assets images svg command bar menu view details pane address bar pictures" (search keywords for the Settings row)

## Known limitations
- The code names ten icons whose bundled SVG files are not part of this PR (nor their entries in `icons.gresource.xml` or `resources/icons/SOURCES.md`): `ox-caret-down-12-filled`, `ox-caret-up-12-filled`, `ox-expand-up-right-20`, `ox-filter-20`, `ox-panel-right-20-filled`, `ox-text-description-ltr-20`, `ox-pin-16-filled`, `ox-pin-off-20`, `ox-desktop-16` and `ox-globe-desktop-20`. They need those files added separately (or they show only where the user's Windows symbol font or files draw them).
- The group numbers of the newly recognized resource files are unverified.
- The two-tone parts are rectangles measured against Windows' own captures in the dark theme.

## Tests
Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
