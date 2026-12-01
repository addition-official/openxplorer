# Title

feat(sidebar): Expand drives, shares and folders as a tree and show tooltips only where Windows 11 does

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/05-home)

## What changes for the user
- In the navigation pane, This PC's drives, Local Disk and the network shares under Network now have a chevron that lists their folders under them, and every folder that holds folders has one too, each level 16 pixels further in. The chevron, Right and Left, and a double-click open and close them; Right on an expanded row moves to its first folder, Left on a folder moves to the row it is in.
- Folders are read off the main loop when expanded (a share is mounted first when it needs it). Whether a local folder holds folders, which decides its chevron, is checked on a worker thread; on a network share the chevron shows until the folder is read, as in Windows.
- At most 1,000 folders are listed under one folder; a "More folders in {name}…" row after them opens the folder to show the rest.
- With "Expand to current folder" on, the trees open down to the folder the tab shows. The row with the keyboard keeps it when the rows are drawn again.
- A navigation pane row (Gallery included) and a folder tree row show a tooltip only while the name is cut short with an ellipsis, and then the full name, as Windows does. The path stays the row's description for screen readers.
- Tooltips Windows does not have are gone: the chevrons' Expand and Collapse, the network glyph's, the capacity bar's, the pane's resize handle, the search box's explanation of the search cache and the Settings page's Back button. Their texts stay as accessible names and descriptions where they named something.
- Tooltips now use Windows 11's wording: the command bar's Details button says "Show or hide the details pane.", Paste says "Paste (Ctrl+V)", and the caption buttons say "Restore Down" and "Close".
- With "Hide expand arrows" on, the hidden chevrons now show from a pointer-tracking controller on the pane (the `.pointer-over` class) instead of GTK's `:hover`, which did not reach the pane on GTK 4.22 under KDE Plasma 6.6, so the chevrons never appeared there.
- Tests: `window/tests/nav_tree.rs` covers the tree (real clicks on a chevron, Right and Left, double-click, the 1,000-folder cap, expanding to the current folder, hidden chevrons under a real pointer). `window/tests/tooltips.rs` is rewritten for the tooltip audit and now also carries PR 02's tooltip crash tests (`closing_a_window_with_the_pointer_over_the_pane_logs_no_critical` and `a_window_destroyed_right_after_a_menu_closed_under_the_pointer_logs_no_critical`), which ship in this PR because this PR rewrites that file. The tooltip-hiding test (`no_tooltip_stays_over_a_menu_the_rename_box_or_the_next_folder`), which the rewrite of `tooltips.rs` would have dropped, is kept unchanged in its own file, `window/tests/tooltip_hiding.rs`.

## Why
Compared side by side with Windows 11 File Explorer: its navigation pane expands drives, shares and folders as a tree, and it shows tooltips far more sparingly than the app did. The hidden-chevron fix makes "Hide expand arrows" work regardless of how a GTK 4 version spreads `:hover`.

## CHANGED OWNER DECISIONS
None.

## New and changed visible text
- New: "More folders in {name}…"
- New: "Show or hide the details pane."
- New: "Restore Down" (the Maximize caption button's tooltip while maximized, which said "Restore")
- Changed: "Paste files (Ctrl+V)" → "Paste (Ctrl+V)"
- Removed: "Close window" (the Close caption button now uses the existing "Close")
- Removed: "Close Settings and return to your folders"
- Removed: "Drag to resize sidebar · double-click to reset"
- Removed: "Search names in this folder and its subfolders. Folders cached in Settings → Search are searched faster."

## Known limitations
- The code names the icon `ox-filter-20` (Home's Filter, from PR 05), whose bundled SVG file is not part of this PR, so it needs that file added separately (or it shows only where the user's Windows symbol font or files draw it).

## Tests
Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
