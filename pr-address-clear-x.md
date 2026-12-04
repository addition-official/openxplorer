# Address bar: a gray clear X, Windows' search box width, a trailing chevron and 14 px text

Model: Claude (Claude Code)
CLA: I agree

## What changes

Compared with Windows 11 File Explorer side by side (both windows about 1125 px wide, 1x, dark):

- **Clear X while editing.** It was drawn with Windows Explorer's Close command picture (`windows.close.svg`) when the user had chosen a Windows Explorer icons folder. That picture is the accent-blue command icon, not the text-box clear glyph Windows shows there (ref-28-address-edit). The X is now a monochrome glyph in the secondary text color: the symbol font's Cancel glyph (E711) when that font is chosen, else the bundled dismiss glyph. It gets a subtle gray background on hover.
- **Search box width.** It was a fixed 499 px, so at 1125 px it took about 469 px where Windows takes about 260. Until the user drags the divider, its width now grows with the window, about a quarter of it. The line runs through the two measured points: 259 px in a 1125 px window and 490 px in a maximized 1920 px one. A dragged width still wins, the 180 px minimum stays, and the address bar keeps its priority in narrow windows. The two points are constants in `search_divider.rs`.
- **Trailing chevron.** The crumbs now end with a chevron after the last one ("Downloads ›"), which lists the folder's subfolders, as the other chevrons do. It is 16 px wide (its glyph), narrower than the dividers between crumbs, so a click on blank space just past it still edits the address. It is shown for every folder; whether Windows hides it for a folder without subfolders is not checked. Search results get none.
- **Address text size.** The crumbs and the edited address use 14 px text, as Windows' address bar does at 1x (ours was the app's default, about 12 px).

## Tests

- New: `address_bar::the_search_box_is_about_a_quarter_of_the_window` (1125 px window) and `address_bar::a_chevron_follows_the_last_crumb`, plus a unit test of the width line in `search_divider.rs`.
- Changed: the address bar and chrome tests that expected a fixed 499 px now expect the window's default width. The X test also checks that the X is a plain glyph.
- `command_bar_switch::a_click_elsewhere_closes_the_menu_and_still_acts_there`, unchanged, passes again: the trailing chevron had taken the blank space it clicks to edit the address.
- Run: `command_bar_switch` (19), `address_bar` (23), the `search_divider` unit tests (2), `chrome` (14) and clippy with `-D warnings` pass. No other tests were run. The new tests were written with the fix, not run against the old code.
