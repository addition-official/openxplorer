## Complete the map from commands to Windows Explorer's own pictures

With "Windows Explorer icons folder" set, menu rows now look up Windows Explorer's picture by the window action they run before falling back to their icon. Rows that share an icon now get the picture Windows uses for that command: the group headings' and the navigation pane's Expand and Collapse, Open on a folder, Open file location, File name extensions, Mount disk image, Format, Open as administrator, Send to, Restore all items, Choose another app, Open in new window and Sort by.

Following the command-to-file table in Windows' FileExplorerExtensions, Open file location draws windows.openwith. The Details pane toggle draws windows.previewpane and the Preview pane toggle windows.readingpane, matching Windows' own toggles.

Without the folder, nothing changes. No Windows file is added to the repository; tests use a synthetic folder of made-up pictures.

Tests run: explorer_icons (6, new: a_rows_action_picks_its_own_picture), icons:: (57), menu_popover (21), windows_icon_files (4), group_headings (4).

Model: Claude (Anthropic)

CLA: I agree
