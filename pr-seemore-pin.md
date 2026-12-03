# Title

fix(command-bar): Always offer Pin to Quick access in See more

# Body

Model: claude-opus-5-5
CLA: I agree

## Summary

Windows 11's See more (…) menu offers "Pin to Quick access" for the folder shown whether or not that folder is pinned. It never offers "Unpin from Quick access" there. This was checked in a Windows 11 VM in Downloads and Documents, which are pinned by default, and in C:\Windows, which is not pinned. Windows offers Unpin in the navigation pane's menu instead.

OpenXplorer's See more menu switched to "Unpin from Quick access" in a pinned folder. With this change:

- See more always lists "Pin to Quick access" in a folder.
- Choosing it in a folder that is already pinned leaves the pin as it is: no second pin and no message.
- "Unpin from Quick access" stays in the navigation pane's and Home's menus, unchanged.
- Pin is still left out where a place cannot be pinned (Home, Settings, inside a ZIP), and search results still save the search.

The interface guide says the same now (docs.json and the generated guides). The message template only lost a source reference; no `.po` file changed.

## Tests

Run under a private Xvfb as an unprivileged user with a throwaway home, using `native/tools/check.py`'s isolation:

- `page_menus` and `command_bar` (with the See more unit tests): 65 passed.
- `command_bar::the_more_menu_always_offers_pin_to_quick_access` (replaces `the_more_menu_pins_or_unpins_the_folder_shown`): Pin is listed before and after pinning, a second Pin keeps one pin and shows no message, and Unpin from the navigation pane still works.
- `search_layout::pin_to_quick_access_on_results_saves_the_search`, updated to expect Pin in the pinned folder: passed.
- rustfmt, Clippy (`-D warnings`, with the three toolchain lints that fail on unchanged main allowed), the parity check, the i18n check and `tools/sync-docs.py --check` pass.

The new and updated tests were changed together with the code, so they were not run against the old behavior first.

🤖 Generated with [Claude Code](https://claude.com/claude-code)

https://claude.ai/code/session_01CQbN3MQ3xMP753ZFg2Y2qq
