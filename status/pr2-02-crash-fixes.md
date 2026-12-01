# Title

fix(tooltips): Stop GTK criticals from closed popovers and redrawn This PC tiles

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: the previous PR in this series (pr2/01-portal-first-open)

## What changes for the user

- Closing a menu or other popover and then closing its window no longer leaves GTK's tooltip pointing at the dead popover. Every popover the app builds (menus, choice lists, info bubbles, the address bar's suggestions and protocols, root places, rename balloons, the archive extraction dialog's) now, as it closes in a window that stays shown, asks GTK to look at the pointer again and moves keyboard focus still inside it to the nearest widget around it that takes focus. A submenu leaves the keyboard to its menu. The popover is then freed with its window. Before, a popover could outlive its window (for example the Places menu after turning the navigation pane back on), and GTK's 500 ms tooltip timer then logged `Gdk-CRITICAL gdk_surface_get_device_position`, which stopped the process under `G_DEBUG=fatal-criticals`.
- A right-click menu asked for on a This PC tile that This PC had just drawn again (the places report changes for a while after a window opens) no longer opens outside any window. It used to fail in `gtk_native_get_surface` ("GTK_IS_NATIVE (self)"), a SIGTRAP with fatal criticals. A place menu now opens only for an owner inside a window.

## Why

Both were GTK criticals that ended the test process in long runs and could do the same in debug builds. GTK 4.14 points its tooltip at the surface the pointer last entered, a popover's included, and leaves the window's keyboard focus on a row of a closed menu, so a popover could outlive its window.

## CHANGED OWNER DECISIONS

None.

## New and changed visible text

None.

## Known limitations

- The tooltip test for this fix belongs in `window/tests/tooltips.rs`, which PR 06 of this series (pr2/06-nav-pane) rewrites, so that test ships in PR 06 rather than here. This PR carries the place menu test (no menu for a tile in no window, in `window/place_menus/tests.rs`) and the updated drive tile test in `window/tests/landing_pages.rs`, which now presses the Menu key and Alt+Return on the tiles This PC currently shows.

## Tests

Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
