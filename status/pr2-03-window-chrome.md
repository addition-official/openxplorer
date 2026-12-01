# Title

feat(appearance): Apply the system title bar to open windows and title windows with Windows' hyphen

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/02-crash-fixes)

## What changes for the user

- **The default window title separator changes from the em dash (U+2014) to Windows' hyphen.** Every window is now titled with a hyphen and spaces, as Windows writes "Documents - File Explorer": browsing windows read "Documents - OpenXplorer", Settings reads "Settings - OpenXplorer" and an archive's window reads "Photos.zip - Compressed folder". This is the default for everyone and has no setting; it shows in the title bar, the taskbar and Alt+Tab. Properties titles and other dialogs have no dash and are unchanged.
- Settings > Appearance > Layout > "Use system window decorations" now applies to every open browsing window at once, not only to windows opened after the change. Each window is hidden, given a new surface in the new layout and shown again, maximized or full screen as it was, with keyboard focus back where it was; its tabs, listings and file operations go on. A window whose tabs are being dragged switches once they land. A file dialog keeps the frame it opened with.
- A right-click on the empty part of the title bar (or of the tab row under the desktop's frame), or Alt+Space, opens Windows' window menu: Restore, Move, Size, Minimize, Maximize, Close (Alt+F4), then the check item "Use system title bar and borders", which toggles the same setting. It is drawn as Windows' Win32 system menu: small glyphs beside Restore, Minimize, Maximize and Close only, Close in bold as the default item, Windows' access keys underlined when Alt+Space opens it, and the first item highlighted even when grayed. Restore is enabled only on a maximized window; Move, Size and Maximize only on one that is not. Move and Size use the window manager's keyboard move on X11; on Wayland the next press in the window starts them (Escape gives up). A right-click on a tab keeps the tab's menu.
- A checked item in a classic (Win32 look) menu now draws Windows' small Win32 check in the row's text color, with no accent and no box; a chosen item's round bullet uses the row's text color too.
- Showing a folder that holds a file whose name is not valid UTF-8 no longer panics in the document preview check; the name is decoded with U+FFFD for the bad bytes. Shortcuts to such an SMB share and an administrator deletion of such a path now keep the name's bytes.
- `docs/interface.md` (with its website JSON and Markdown copies) and `native/README.md` describe the new behavior.

## Why

On KDE Plasma, turning on system decorations left the open windows with the app's own title bar until they were closed, because GTK asks the desktop for a frame only when it makes a window's surface. Window titles used the em dash, which KDE's title bar, the taskbar and Alt+Tab show, while Windows uses " - ".

## CHANGED OWNER DECISIONS

- TAB-045 (Window title follows the active tab), `native_note`:
  - Before: render_location sets the window title to '<active tab title> [em dash (U+2014)] OpenXplorer' on every tab switch and navigation.
  - After: render_location sets the window title to '<active tab title> - OpenXplorer' (Windows' hyphen, LOOK-033, where 2.0.0 had an em dash) on every tab switch and navigation.
- New entry LOOK-033 (Window titles with Windows' hyphen) records that the hyphen replaces the em dash used since 2.0.0, for everyone, with no setting. Its sources note that the hyphen as the default is a decision for the owner to accept or refuse in review.
- New entry LOOK-035 (System title bar and borders, from Settings and the title bar's menu) records the change from upstream's "applied to new windows only" to applying the choice to open windows at once, on the owner's request.

## New and changed visible text

- New: "Use system title bar and borders"
- Changed (description of "Use system window decorations"): "Use your desktop's title bar and window buttons, with the tabs below them. Applies to windows opened after the change. Where the desktop draws no title bars, GTK draws a standard one." → "Use your desktop's title bar and window buttons, with the tabs below them. Open windows change at once. Where the desktop draws no title bars, GTK draws a standard one."
- Changed (search keywords): "appearance layout frame border titlebar title bar desktop native system decorations KDE KWin GNOME Wayland X11 CSD SSD minimize maximize close" → "appearance layout frame border borders titlebar title bar desktop native system decorations KDE KWin GNOME Wayland X11 CSD SSD minimize maximize close"
- Changed: "{name} [em dash (U+2014)] Compressed folder" → "{name} - Compressed folder"
- Changed: "{place} [em dash (U+2014)] OpenXplorer" → "{place} - OpenXplorer"

## Tests

Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
