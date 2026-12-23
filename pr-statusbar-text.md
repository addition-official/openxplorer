# Title

fix(status-bar): Write the status bar's text and dividers in the text color

# Body

Model: claude-opus-5-5
CLA: I agree

## Summary

The status bar's item count and selection ("328 items") were drawn in the dimmed secondary color, and the "|" dividers after them in the border color, which left them nearly invisible. Windows 11 draws both in the normal text color: measured in the dark theme, the text at (222, 222, 222) and the divider at (247, 247, 247), against (167, 167, 167) and (55, 55, 55) here.

The status bar's text and its dividers now use the theme's text color (`@ox_text`), so the light theme draws them dark and the high-contrast palette draws them in its own text color. The view buttons' glyphs are unchanged.

## Tests

- `theme::stylesheets::tests::the_status_bar_text_and_dividers_use_the_text_color`, which failed before the change.
- The status bar and stylesheet tests (30) pass, run in check.py's isolation as an unprivileged user.

Branch: `statusbar-text-color`, one commit on upstream main 197cbfd2.
