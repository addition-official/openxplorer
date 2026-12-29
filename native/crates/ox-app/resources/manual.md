<!-- SPDX-License-Identifier: AGPL-3.0-only -->
<!--
  The OpenXplorer user manual that F1 and Settings > About > Help open
  (CMD-033). It is compiled into the program, so it is installed with
  every package and works offline.

  Four marks, each at the start of a line, and nothing else is markup
  (src/manual.rs, and tools/i18n.py for the translators):
    "## "   starts a topic; its English title is also its name in the code
    "### "  starts a section of a topic
    "- "    is a bullet, and a number, a dot and a space ("1. ") is a step
    any other line is a paragraph
  Each title, heading, paragraph, bullet and step is one message for the
  translators, so keep each on one line and change only what must change.

  Write for someone who wants to do something: a short heading, then one
  to three short sentences or steps with the exact names of the buttons.
  Describe what works with Pure Windows mode on and off, lead through
  menus with " > ", and say nothing about how other systems behave.
-->

## Getting started

OpenXplorer shows your folders, drives and network shares in one window with tabs.

### Find your way around

- The navigation pane at the left lists Home, your pinned folders, This PC and Network. Click one to open it.
- The address bar at the top shows where you are. Click a part of the path to go there.
- Back, Forward and Up are left of the address bar. Alt+Left, Alt+Right and Alt+Up do the same.
- Press F5 to refresh the folder.

### Go to a folder by typing

1. Click the empty part of the address bar, or press Ctrl+L.
2. Type a path such as /home, or a share such as \\server\share.
3. Press Enter.

### Work with tabs

- Ctrl+T opens a tab. Ctrl+W closes it.
- Ctrl+Tab shows the next tab.
- To open a folder in a tab of its own, right-click it and choose Open in new tab.
- Ctrl+N opens a new window.

### Keep a folder in the navigation pane

1. Right-click the folder.
2. Choose Pin to Quick access.

To take it out again, right-click it in the navigation pane and choose Unpin from Quick access.

### See all keyboard shortcuts

Open Settings > About and click Show keyboard shortcuts.

## Files and folders

### Make a new folder or file

1. Click New in the command bar.
2. Choose Folder, or a kind of file.
3. Type a name and press Enter.

Ctrl+Shift+N also makes a new folder.

### Copy or move items

1. Select the items.
2. Press Ctrl+C to copy them, or Ctrl+X to move them.
3. Open the folder they should go to and press Ctrl+V.

### Rename an item

1. Select it and press F2.
2. Type the new name and press Enter.

### Delete items

- Press Delete to move the selected items to the Recycle Bin.
- Press Shift+Delete to delete them for good. OpenXplorer asks first.
- Where there is no Recycle Bin, as on many network shares, Delete also asks and then deletes for good.

### When a name is already taken

OpenXplorer asks before it replaces a file. Nothing is replaced without your answer.

### Undo a mistake

Press Ctrl+Z to undo the last copy, move, rename, new item or delete to the Recycle Bin. Ctrl+Y does it again.

### Pack or unpack a ZIP file

- To pack, select the items, right-click them and choose Compress to… > ZIP File.
- To unpack, select the ZIP file and click Extract all in the command bar.

## Views and sorting

### Change how items look

Click View in the command bar and choose a view, from Extra large icons to Details, Tiles and Content.

### Sort items

- Click Sort in the command bar and choose Name, Date modified or Type. More lists further choices.
- In Details view, click a column heading to sort by that column. Click it again to turn the order round.
- Sort > Group by puts the items in groups.

### Show hidden files

Click View > Show > Hidden items. Click it again to hide them.

### Show file name extensions

Click View > Show > File name extensions. Until then a file such as Notes.txt shows as Notes.

### Show details or a preview of a file

- View > Details pane shows facts about the selected item. Alt+Shift+P does the same.
- View > Preview pane shows what is in it. Alt+P does the same.

### Choose the columns of Details view

Right-click a column heading and tick the columns you want. More... has every column.

### Show or hide the navigation pane

Click View > Show > Navigation pane.

### Use the whole screen

Press F11. Press it again to get the window back.

## Search

### Search a folder

1. Open the folder.
2. Click the search box at the top right, or press Ctrl+F.
3. Type part of a name.

The results come from that folder and its subfolders.

### Narrow the results

Click Search options in the command bar. Choose Current folder, or a Date modified, Kind or Size. File contents looks inside files too.

### Open the folder of a result

Right-click the result and choose Open file location.

### Leave the search

Click Close search in the command bar. The Back button left of the address bar returns to the folder too.

### Make searches instant

OpenXplorer can keep a list of the file names in folders you choose. It holds names and paths only, never what is in the files, and stays on this computer.

To choose the folders, open Settings > Search and click Manage… beside Indexed folders.

## Network locations

### Browse the network

1. Click Network in the navigation pane.
2. Open a computer to see its shared folders.

### Connect to a shared folder

1. Click the empty part of the address bar.
2. Type the address of the share, such as \\server\share.
3. Press Enter.

If the server asks, type your user name and password.

### Give a share a drive letter

1. Right-click This PC in the navigation pane.
2. Choose Map network drive…
3. Choose a Drive, type the Folder, such as \\server\share, and click Finish.

The share then shows under This PC.

### Disconnect a share

Right-click This PC in the navigation pane and choose Disconnect network drive.

### A computer is missing from Network

Network lists only computers that announce themselves. You can always type the address of a share instead. The topic Turning on network discovery says what Network needs.

## Turning on network discovery

OpenXplorer finds computers through the discovery services of your desktop. It never turns them on or changes them itself.

### What must be installed and running

- GVfs lists the network. Install gvfs-backends on Ubuntu, Debian and Zorin OS, gvfs-smb on Fedora and Arch Linux, or gvfs-backends and gvfs-backend-samba on openSUSE.
- Avahi finds Linux computers, NAS devices and Macs. Install avahi-daemon and start it with: sudo systemctl enable --now avahi-daemon
- wsdd finds Windows PCs. Install the wsdd package.

### Check the firewall

The firewall must let discovery through: mDNS on UDP port 5353 and WS-Discovery on UDP port 3702.

### Look again

Open Network again, or press F5 there.

## Drives and phones

### Open a drive

Click This PC in the navigation pane. It lists your drives, and USB sticks and phones you connect. Double-click one to open it.

### Unplug a drive safely

1. Right-click the drive.
2. Choose Eject.
3. Unplug it once it is gone from This PC.

## Recycle Bin

### Get a deleted file back

1. Click the empty part of the address bar, type Recycle Bin and press Enter.
2. Right-click the file and choose Restore.

The file goes back to the folder it was deleted from. Right after deleting, Ctrl+Z brings it back too.

### Get everything back

In the Recycle Bin, click Restore all items in the command bar.

### Empty the Recycle Bin

In the Recycle Bin, click Empty Recycle Bin in the command bar. OpenXplorer asks first, then deletes everything in it for good.

## Properties

### See the details of an item

Right-click it and choose Properties, or select it and press Alt+Enter.

### Change its name or attributes

Change them on the General tab and click OK or Apply. Cancel leaves the item as it was.

## Previous versions

### Look at an earlier version

1. Right-click the item and choose Properties.
2. Open the Previous Versions tab.
3. Select a version and click Open.

Versions are listed only where your file system or server keeps snapshots.

## Administrator access

### Change a folder that needs administrator rights

1. Right-click the folder and choose Open as administrator…
2. Confirm. Your desktop may ask for your password.

The folder then opens with administrator permissions. Changes there can affect every user of the computer.

### The command is missing

Open as administrator… is one of OpenXplorer's own commands. Turn on Settings > Menus & shortcuts > Show OpenXplorer's own commands in menus.

## Service menus and scripts

### Add your own commands to the right-click menu

1. Open Settings > Menus & shortcuts.
2. Click Configure… beside Service actions.
3. Tick the programs and scripts you trust.

### Where the commands come from

OpenXplorer offers the KDE service menus and Nautilus scripts that are already on this computer. It installs and downloads none itself.

## Settings

### Open Settings

Press Ctrl and the comma key together.

### Find a setting

With Settings open, type in the search box at the top right.

### Choose light or dark

Open Settings > Appearance and choose System, Light or Dark under Theme.

### Change many settings at once

Settings > General > Pure Windows mode sets many settings together. Each of them can still be changed on its own.

### Open Folder Options

Click … in the command bar and choose Options.

### Make OpenXplorer your file manager

Open Settings > Default apps and click Make OpenXplorer default.

## Privacy

### What goes online

- Once a day, when it starts, OpenXplorer asks GitHub whether a newer release exists. Check for updates in Settings > About asks at once.
- It contacts the computers and shares you open, and looks for computers when you open Network.
- Links such as Report an issue open in your browser, and only when you click them.

OpenXplorer sends nothing else. It collects no usage data.

### Turn off the daily update check

Open Settings > About and turn off Check for updates automatically.

### Saved passwords

A password for a share is kept only while Remember my credentials is ticked when you sign in. It is kept in the keyring of your desktop.

### Clear your history

1. Click … in the command bar and choose Options.
2. Under Privacy, click Clear.

This forgets recent files, recent locations and the addresses you typed.

## Getting help

### Report a problem

Click Report an issue below. It opens the issue page of the project in your browser. Say what you did, what you expected and what happened, and leave out private file names.

### Find your version

Open Settings > About. The version is at the top. About this build has more.
