# Title

fix(menus): Close submenus on leave and match Windows 11's menus of a Recent file

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/03-window-chrome)

## What changes for the user

- A submenu the pointer opened (such as Send to) now closes once the pointer has stayed off every menu for the 400 ms hover delay, in the compact menu, the classic menu and the command bar's menus alike, and for each submenu up the chain. The menu it opened from stays open until a click outside it or Escape. Moving onto the submenu, or back onto a menu within the delay, keeps it open; the safe triangle and the switch to another row after the delay are unchanged.
- Home > Recent: a file's compact menu now matches Windows 11's: Open (Enter, with the default application's icon) and the Open with submenu, or Open with (Enter) alone for a file without an extension; then Share with, Open file location, Remove from list, Add to Favorites, Compress to, Copy as path, Properties, the text editor's Edit in, and Show more options.
- Home > Recent: the classic menu now reads Open (bold), Edit in, Add to Favorites, Remove from list, Open with…; Copy as path, Share, Restore previous versions; Send to; Copy; Create shortcut; Open file location; Properties. Windows' own Edit, Print, Give access to and Defender scan are left out.
- Send to, Share with, Create shortcut and Compressed (zipped) folder are now enabled for a selected Recent row and act on its file; Share with was grayed.
- The compact menu's top strip packs its buttons from the left at one fixed width, 65 pixels per button including the 1-pixel divider, with the rest of the strip empty, as measured on Windows 11 at 1x. Before, the buttons shared the menu's whole width, so a Recent row's Copy and Share each took half the menu.

## Why

Checked against Windows 11 in a VM: Windows closes an open submenu shortly after the pointer leaves every menu, and the earlier note recorded the opposite. The Recent file menus and the strip's spacing were compared with Windows 11 references at 1x.

## CHANGED OWNER DECISIONS

- CMD-010 (File and folder context menu, Windows 11 compact), `behaviour`:
  - Before: "A submenu the pointer opened stays open after the pointer leaves every menu, in both styles, as Windows 11 keeps it (test leaving_every_menu_keeps_the_open_submenu)."
  - After: "A submenu the pointer opened closes once the pointer has stayed off every menu for the 400 ms hover delay, in the compact menu, the classic menu and the command bar's menus alike, and the menu itself stays open until a click outside it or Escape, as Windows 11 does (checked in its VM on 2026-11-24; test moving_away_from_an_open_submenu_closes_it_after_the_delay)."

## New and changed visible text

None.

## Tests

Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
