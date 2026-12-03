# Draw the address bar's clear X as a gray glyph

Model: Claude (Claude Code)
CLA: I agree

## What changes

While the address is edited, the X at the right end of the address bar was drawn with Windows Explorer's Close command picture (`windows.close.svg`) when the user had chosen a Windows Explorer icons folder. That picture is the accent-blue command icon, not the text-box clear glyph Windows 11 shows there (ref-28-address-edit), so the X appeared blue.

The X is now a monochrome glyph in the secondary text color: the symbol font's Cancel glyph (E711) when that font is chosen, else the bundled dismiss glyph. It never uses `windows.close.svg`. On hover it gets a subtle gray background, as in Windows.

## Tests

- `address_bar::editing_the_address_shows_an_x_that_clears_it` now also checks that the X is a plain glyph and not a Windows Explorer picture.
- The `address_bar` tests pass (21). No other tests were run for this change.
