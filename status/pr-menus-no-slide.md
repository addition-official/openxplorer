## Menus appear at once, and smaller compact-menu fixes

Compared with Windows 11 File Explorer in a VM.

### Default change: menus no longer slide in
- Menus and submenus (right-click menus, command bar menus, submenus) now appear at once, with no slide or fade, as in Windows 11.
- New setting: Settings > Appearance > Layout > "Animate menus when they open" (`animateMenus`). It is off by default. Turning it on brings back the slide and fade. Pure Windows mode keeps it off.
- When the desktop turns animations off, menus never animate, whatever this setting says.

### Other visible changes
- "Open in Terminal" shows the icon of the terminal app it starts (Konsole, GNOME Terminal and so on), read from that app's desktop entry. If none is found it shows the theme's `utilities-terminal` icon.
- The blank-space compact menu shows no button strip while there is nothing to paste, instead of a grayed Paste.
- Compact menu for several selected items: "Open with…" is left out instead of grayed. When the selection includes a folder, the strip has no Share and the menu has no "Share with".
- The "Compress to" submenu row now reads "Compress to…", its rows (ZIP File, 7z File, TAR File, Additional options) have no icons, and compact submenus are only as wide as their rows.
- "Open as administrator…" was already behind "Show OpenXplorer's own commands in menus" (#478), which Pure Windows mode turns off. No change here.

### Not in this PR
- For several selected items, Windows also lists Open in new window, Extract All…, Add to Favorites and Edit in Notepad. These need commands that act on several items at once; today they act on one.
- Windows' "Additional options" compress dialog does not block the window behind it. Ours is drawn inside the browser window, so making it non-blocking means turning it into a separate window.

### Checks
- Menu tests, the Pure Windows mode tests (ox-core `windows_mode`, ox-app `settings_page::tests::windows_mode`) and the touched settings and sidebar menu tests: 188 passed, 1 failed. The failure is from the test environment: tests run as root, which can write into the read-only folder that test depends on.
- Two existing tests were updated: the View menu slide test now turns the setting on first, and the own-commands test treats the compact "Compress to…" submenu as Windows' own.
- rustfmt, Clippy on the changed code and `native/parity/check.py` pass.

Model: claude-opus-5-5
CLA: I agree
