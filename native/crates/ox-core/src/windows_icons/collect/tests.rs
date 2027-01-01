// SPDX-License-Identifier: AGPL-3.0-only
//! Tests of getting the Windows icon files, on made-up files in folders
//! laid out as Windows lays them out; no Windows file is used.

use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;
use crate::test_support::temporary_folder;
use crate::windows_icons::synthetic::SyntheticIconFile;

const EXPLORER: &str =
    "SystemApps/MicrosoftWindows.Client.FileExp_cw5n1h2txyewy/FileExplorerExtensions/Assets/images";

/// Writes a made-up icon file with `groups`.
fn icons(path: &Path, groups: &[u16]) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("made");
    fs::write(path, SyntheticIconFile::with_groups(groups).build()).expect("written");
}

/// Writes one made-up picture for each look below `images`.
fn pictures(images: &Path) {
    for look in LOOKS {
        let folder = images.join(look.iter().collect::<PathBuf>());
        fs::create_dir_all(&folder).expect("made");
        fs::write(folder.join("windows.cut.svg"), "<svg/>").expect("written");
        fs::write(folder.join("notes.txt"), "not a picture").expect("written");
    }
}

/// A made-up Windows folder at `windows`.
fn windows_folder(windows: &Path) {
    let resources = windows.join("SystemResources");
    icons(&resources.join("imageres.dll.mun"), &[3, 32]);
    icons(&resources.join("shell32.dll.mun"), &[51380]);
    icons(&resources.join("wpdshext.dll.mun"), &[701]);
    icons(&windows.join("System32/imageres.dll"), &[]);
    pictures(&windows.join(EXPLORER));
}

fn get(root: &Path, source: Source, store: &Path) -> Result<Collected, CollectError> {
    collect(root, source, store, &Cancellation::new(), &Progress::default())
}

/// Every path below `folder`, to see that nothing changed there.
fn listing(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        found.push(entry.path());
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            found.extend(listing(&entry.path()));
        }
    }
    found.sort();
    found
}

/// parity: LOOK-030, LOOK-034
#[test]
fn a_windows_drive_gives_the_files_and_the_pictures() {
    let place = temporary_folder();
    let drive = place.path().join("drive");
    windows_folder(&drive.join("WINDOWS"));
    let before = listing(&drive);
    let store = place.path().join("data/winspace/windows-icons");
    assert!(has_windows(&drive));
    assert!(!has_windows(place.path()));

    let progress = Progress::default();
    let got = collect(
        &drive,
        Source::WindowsDrive,
        &store,
        &Cancellation::new(),
        &progress,
    )
    .expect("the icons");

    let names: Vec<_> = got.files.iter().map(|path| path.file_name().unwrap()).collect();
    assert_eq!(names, ["imageres.dll.mun", "shell32.dll.mun", "wpdshext.dll.mun"]);
    let images = got.pictures.expect("the pictures");
    let copied = listing(&images);
    assert_eq!(
        copied.iter().filter(|path| path.is_file()).count(),
        4,
        "{copied:?}"
    );
    assert!(images
        .join("contrast-standard/theme-dark/windows.cut.svg")
        .is_file());
    assert!(got.files[0].starts_with(&store));
    let mode = fs::metadata(&got.files[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(progress.fraction(), Some(1.0));
    assert_eq!(listing(&drive), before, "the drive is only read");
    assert_eq!(fs::read_dir(&store).unwrap().count(), 1, "nothing is left over");
}

/// The folders copied as they are, the files loose in any letter case, and
/// the `images` folder anywhere: all are found.
///
/// parity: LOOK-030, LOOK-034
#[test]
fn copied_files_are_found_wherever_they_lie() {
    let place = temporary_folder();
    let store = place.path().join("store");
    let whole = place.path().join("whole");
    windows_folder(&whole);
    let got = get(&whole, Source::CopiedFolder, &store).expect("the folders of Windows");
    assert!(got.pictures.is_some());

    let loose = place.path().join("loose");
    icons(&loose.join("My stick/IMAGERES.DLL.MUN"), &[3]);
    icons(&loose.join("My stick/Shell32.dll.mun"), &[51380]);
    pictures(&loose.join("other/deeper/images"));
    let got = get(&loose, Source::CopiedFolder, &store).expect("the loose files");
    assert_eq!(got.files.len(), 2, "the phone's file may be missing");
    assert!(got.pictures.is_some());

    fs::remove_dir_all(loose.join("other")).unwrap();
    let got = get(&loose, Source::CopiedFolder, &store).expect("without the pictures");
    assert_eq!(got.pictures, None);
    assert!(
        matches!(
            get(&loose, Source::WindowsDrive, &store),
            Err(CollectError::NotFound)
        ),
        "a drive is not searched"
    );
}

/// A link is never followed, so nothing outside the chosen place is read.
///
/// parity: LOOK-030
#[test]
fn links_are_not_followed() {
    let place = temporary_folder();
    let elsewhere = place.path().join("elsewhere");
    windows_folder(&elsewhere);
    let store = place.path().join("store");
    let linked = place.path().join("linked");
    fs::create_dir_all(&linked).unwrap();
    symlink(&elsewhere, linked.join("Windows")).unwrap();
    assert!(!has_windows(&linked));
    for source in [Source::WindowsDrive, Source::CopiedFolder] {
        assert!(matches!(
            get(&linked, source, &store),
            Err(CollectError::NotFound)
        ));
    }
    let resources = elsewhere.join("SystemResources");
    for name in ["imageres.dll.mun", "shell32.dll.mun"] {
        symlink(resources.join(name), linked.join(name)).unwrap();
    }
    assert!(matches!(
        get(&linked, Source::CopiedFolder, &store),
        Err(CollectError::NotFound)
    ));
}

/// Each failure says what it is, leaves nothing of the copy and an earlier
/// set as it was.
///
/// parity: LOOK-030
#[test]
fn a_copy_that_fails_leaves_the_earlier_set() {
    let place = temporary_folder();
    let store = place.path().join("store");
    let drive = place.path().join("drive");
    windows_folder(&drive.join("Windows"));
    let earlier = get(&drive, Source::WindowsDrive, &store).expect("the first set");
    let before = listing(&store);

    let wrong = place.path().join("wrong");
    icons(&wrong.join("imageres.dll"), &[]);
    icons(&wrong.join("shell32.dll"), &[]);
    assert!(matches!(
        get(&wrong, Source::CopiedFolder, &store),
        Err(CollectError::WrongFiles)
    ));

    let half = drive.join("Windows/SystemResources/shell32.dll.mun");
    let whole = fs::read(&half).unwrap();
    fs::write(&half, &whole[..whole.len() / 2]).unwrap();
    assert!(matches!(
        get(&drive, Source::WindowsDrive, &store),
        Err(CollectError::Damaged)
    ));
    fs::remove_file(&half).unwrap();
    assert!(matches!(
        get(&drive, Source::WindowsDrive, &store),
        Err(CollectError::NotFound)
    ));
    fs::write(&half, whole).unwrap();
    let cancel = Cancellation::new();
    cancel.cancel();
    let cancelled = collect(
        &drive,
        Source::WindowsDrive,
        &store,
        &cancel,
        &Progress::default(),
    );
    assert!(matches!(cancelled, Err(CollectError::Cancelled)));

    assert_eq!(listing(&store), before);
    assert!(earlier.files.iter().all(|path| path.is_file()));
}

/// The replaced set goes once nothing names it; one still named, a new one
/// and a folder that is not a set stay.
///
/// parity: LOOK-030
#[test]
fn a_replaced_set_is_removed_and_one_in_use_stays() {
    let place = temporary_folder();
    let store = place.path().join("store");
    let drive = place.path().join("drive");
    windows_folder(&drive.join("Windows"));
    let sets = [(); 3].map(|()| get(&drive, Source::WindowsDrive, &store).expect("a set"));
    let notes = store.join("notes");
    fs::create_dir(&notes).unwrap();
    let is_there = |set: &Collected| set.files[0].is_file();

    // The third set's files with the second's pictures.
    let mut in_use = sets[2].files.clone();
    in_use.extend(sets[1].pictures.clone());
    let mut replaced = sets[0].files.clone();
    replaced.extend(sets[1].files.clone());
    remove_unused_copies(&store, &in_use, &replaced);

    assert!(!is_there(&sets[0]));
    assert!(is_there(&sets[1]) && is_there(&sets[2]));
    assert!(notes.is_dir());
    remove_unused_copies(&store, &sets[2].files, &[]);
    assert!(is_there(&sets[1]), "it may be another window's");
}

/// parity: LOOK-030
#[test]
fn a_copy_that_does_not_fit_is_refused() {
    let place = temporary_folder();
    assert!(require_room(place.path(), 1).is_ok());
    let refused = require_room(place.path(), u64::MAX / 2);
    assert!(matches!(refused, Err(CollectError::NoRoom { needed }) if needed > u64::MAX / 2));
}
