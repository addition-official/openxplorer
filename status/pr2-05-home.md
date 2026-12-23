# Title

feat(home): Add Filter to Home and lay out Quick access and "…" as Windows 11 does

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/04-menus)

## What changes for the user

- Home's command bar has Filter with a chevron between View and "…" (only on Home with "Open Quick access on Home" on, and not during a search). Its menu is a radio list: All File Types (chosen at first), Documents, Spreadsheets, Presentations, Images, Videos and PDF. The choice filters Recent and Favorites at once and holds for the window. Documents lists .doc, .docx, .odt and .rtf; Spreadsheets .xls, .xlsx, .ods and .csv; Presentations .ppt, .pptx and .odp; Images and Videos by their likely type; PDF .pdf. A kind with no file says so. Filter draws Windows' funnel (`Icon::Filter`) before its label, and in "…" when the button moves there.
- "…" leaves out Pin to Quick access where the place cannot be pinned (Home, Settings, inside a ZIP opened like a folder) instead of graying it; a search still offers it. On Home, "…" lists Select all, Select none, Invert selection, Select items matching…, then Properties (grayed with nothing selected, for the selected Recent or Favorites row otherwise) and Options.
- New Settings > Appearance row "Show Select items matching… in the … menu", on by default; turning it off leaves "…" as Windows 11's. "Behave like Windows Explorer" turns it off too.
- Sort is grayed on Home, as in Windows 11, and usable elsewhere.
- Quick access tiles stand as Windows 11's do beside the Details pane: five a row, 284 pixels apart across and 60 down, a 264 by 58 pixel box with 5-pixel corners and a 2-pixel edge, the name 57 pixels right of the folder and the pin 15 pixels under the location. In the dark theme a tile under the pointer fills #272727 with a #343434 edge, and a selected tile has a #4cc2ff edge; the light theme keeps the item colors. A tile dropped between two tiles goes after the left one.
- Quick access's heading lights a small pill (about 132 by 34 pixels) around its chevron and title on hover, not the whole row.
- Compact menus in the dark theme have Windows' light 1-pixel edge, #3b3b3b around the #2c2c2c fill; it was darker than the fill.
- Home's Recent and Favorites menus draw the same Copy as path and Properties (wrench) glyphs as the file menu. This adds the icon variants `Icon::CopyAsPath` and `Icon::Filter` with their names and Windows symbol font glyphs (CopyTo U+E62F, Filter U+E71C), taken from the icons work in PR 10 of this series.
- The search box's width is saved only after the user drags its divider. Saving the default width at every window's first layout redrew Home, which closed a Quick access tile's menu onto a new tile and seemed to lose the keyboard focus.
- A skin drawn off any display (as tests do) no longer changes the app's icon scale.

## Why

Brings Home closer to Windows 11's Home, measured on Windows 11 references at 1x, and adds the Filter command Windows 11's Home has. Windows names its file kinds for Microsoft's applications; these are named for what they are.

## CHANGED OWNER DECISIONS

- CMD-007 (More options menu), `native_note`:
  - Before: "Pin to Quick access stays disabled on pages, saying why (CMD-031)."
  - After: "Pin to Quick access stayed disabled on pages, saying why (CMD-031), until 2026-11-25 (below)." The new seventh pass records that Pin to Quick access is left out rather than grayed where the place cannot be pinned, and that Select items matching… is the owner's addition, kept by default with a Settings row to turn it off.
- CMD-031 (Clearer menus: app icons and disabled reasons), `native_note`:
  - Before: "…the folder-size commands, Pin current folder and the cache toggle on pages, the one-item commands…"
  - After: "…the folder-size commands, Pin current folder where it is offered and the cache toggle on pages, the one-item commands…"
- New entry HOME-038 (Home: Filter in the command bar chooses the kind of file Recent and Favorites list) records the owner's decision of 2026-11-25 to name the kinds for what they are rather than for Microsoft's applications.

## New and changed visible text

- "Filter"
- "All File Types"
- "Spreadsheets"
- "Presentations"
- "PDF"
- "No files of this kind. Choose All File Types in Filter to list every file."
- "Show Select items matching… in the … menu"
- "Adds Select items matching…, which selects the items whose names match a pattern, to the command bar's … menu. Off, the … menu looks like Windows 11's."
- Search keywords: "select items matching pattern wildcard more options menu command bar windows"

## Known limitations

- `Icon::Filter` names the icon `ox-filter-20-symbolic`, whose bundled file is not part of this PR, so it needs that file added separately (or it shows only where the user's Windows symbol font or files draw it).
- The test that Recent rows' menus draw the chosen symbol font's glyphs (`a_recent_rows_menu_draws_the_chosen_fonts_glyphs`) moves to PR 10 of this series (pr2/10-icons), with the rest of the icons work.

## Tests

Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
