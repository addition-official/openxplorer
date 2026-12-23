# Title

fix(settings): Apply Pure Windows mode to settings added later

# Body

Model: claude-opus-5-6
CLA: I agree

## Problem and resulting behavior

Pure Windows mode set only the settings that existed when it was turned on. A setting registered by a later release kept its own default. For example, with the mode turned on before "Show OpenXplorer's own commands in menus" was added, "Open as administrator…" still showed in menus.

Now, when the settings load or a settings file is imported with the mode on:

- A setting without a remembered value takes its Windows value, and its earlier value is remembered, so turning the mode off restores it.
- If the user already changed such a setting from its default, it stays as it is and the mode reads Custom.
- A setting with a remembered value is never set again, so a later change by hand survives restarts.
- With the mode off, nothing changes.

The app saves the result once, at startup. An unreadable settings file is left as it is. A remembered value that cannot be used does not change its setting.

This replaces the special case that did the same only for "Ask to make OpenXplorer the default file explorer". The build now fails if the list of Windows settings outgrows the number of values that can be remembered.

A default is not stored in `settings.json`. If a user turned the mode on, and later turned a newly added setting off and back on by hand in an earlier version, the file does not show that choice, so the setting takes its Windows value once. Changing it again keeps it.

## Validation

- `ox-core` settings tests, including 6 new ones for late settings: 174 passed.
- `ox-app` Pure Windows mode and default prompt tests, on Xvfb with a private D-Bus session and a temporary home: 10 passed.
- `cargo check --locked --workspace`, `cargo fmt --all -- --check`, `native/parity/check.py` and `tools/audit-public-data.py`: passed.
- Clippy (Rust 1.97, library code): nothing in the changed files. It reports 8 errors in files this change does not touch.
- Not run: the full test suite and the website build.

## Compatibility and release impact

No new keys in `settings.json`: `behaveLikeWindows` gains the settings it lacked. The interface guide is updated in `docs.json` and its generated Markdown. No translatable text changed.
