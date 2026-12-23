# Title

fix(startup): Make the volume monitor on a worker so the first window and Open dialog never wait for it

# Body

Model: claude-opus-5-5

CLA: I agree

Builds on: upstream main (247c67c4, 2.0.28); merges on its own too

## What changes for the user

- The first window after login, and the first Open or Save dialog another application asks for through the desktop portal, now show at once instead of waiting for GIO's volume monitor to start. After a boot, a GVfs remote monitor (gphoto2 probing a camera and a tablet) took about 24 seconds to start, and the window, the dialog and the application waiting on the portal all waited that long.
- Windows list their folder right away and add the drives and devices to the navigation pane and This PC once the monitor is ready, then follow its signals as before.
- Drive commands (format, rename a drive, open in Disks) and a dialog's look for a share mounted with a user name read the mounts without the monitor while it is still starting. A file dialog waits at most 250 ms for the monitor before it opens without the shares it would know of.
- In test builds with a gphoto2 monitor that takes 15 s to start on a private bus, a window lists its folder after 0.4-0.5 s instead of 16 s, and the portal's Open dialog is painted 0.3 s after the call instead of 15.4 s.

## Why

GIO makes its volume monitor the first time anything asks for it and then starts every remote monitor GVfs installs, one after another, over D-Bus. The app asked for it on the main thread while it built a window, so one slow remote monitor blocked the first window and the first portal dialog. The monitor is now made on a thread of its own at startup (`native/crates/ox-app/src/volume_monitor.rs`) and handed to the main loop when ready.

## CHANGED OWNER DECISIONS

None.

## New and changed visible text

None.

## Tests

Run on this branch: `cargo check --workspace --all-targets` (no errors or warnings), `cargo fmt --all -- --check` and `python3 native/parity/check.py`, all passing. No test suites were run.

🤖 Generated with [Claude Code](https://claude.com/claude-code)
