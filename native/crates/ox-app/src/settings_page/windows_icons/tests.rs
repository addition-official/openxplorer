// SPDX-License-Identifier: AGPL-3.0-only
//! Tests of "Get icons from Windows…", on made-up icon files in folders
//! laid out as Windows lays them out. No drive is listed or connected: the
//! tests hand the dialog its drives, and the file dialog is GTK's own.

use ox_core::settings::{Preferences, Settings};
use ox_core::windows_icons::synthetic::SyntheticIconFile;

use super::*;
use crate::icons::{user_icons, Art, ArtImage, Icon};
use crate::test_support::harness::{descendants, wait_until, Fixture, TestWindow};

/// A window with Settings in front, and the open dialog.
fn open_dialog() -> (TestWindow, Fixture, Rc<GetIcons>) {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    let page = || descendants::<SettingsPage>(&test.window).into_iter().next();
    wait_until("the Settings page", || page().is_some());
    let page = page().expect("the Settings page");
    page.build_every_page();
    let steps = open(test.window.upcast_ref(), page.context()).expect("the dialog");
    (test, fixture, steps)
}

/// The texts the dialog shows, its buttons' names among them.
fn texts(steps: &GetIcons) -> Vec<String> {
    descendants::<gtk::Label>(&steps.dialog)
        .into_iter()
        .filter(WidgetExt::is_mapped)
        .map(|label| label.text().to_string())
        .collect()
}

fn says(steps: &GetIcons, text: &str) -> bool {
    texts(steps).iter().any(|shown| shown == text)
}

/// Presses the choice or button named `name`.
fn press(steps: &GetIcons, name: &str) {
    let named = |button: &gtk::Button| {
        descendants::<gtk::Label>(button)
            .first()
            .is_some_and(|label| label.text() == name)
    };
    descendants::<gtk::Button>(&steps.dialog)
        .into_iter()
        .find(|button| button.is_visible() && named(button))
        .unwrap_or_else(|| panic!("a button {name}: {:?}", texts(steps)))
        .emit_clicked();
}

fn write(path: &Path, groups: &[u16]) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
    std::fs::write(path, SyntheticIconFile::with_groups(groups).build()).expect("written");
}

/// A made-up Windows folder below `drive`.
fn windows_on(drive: &Path) {
    let windows = drive.join("Windows");
    write(&windows.join("SystemResources/imageres.dll.mun"), &[3, 32]);
    write(&windows.join("SystemResources/shell32.dll.mun"), &[51380]);
    let looks = windows.join(
        "SystemApps/MicrosoftWindows.Client.FileExp_cw5n1h2txyewy/FileExplorerExtensions/Assets/images/contrast-standard/theme-dark",
    );
    std::fs::create_dir_all(&looks).expect("made");
    std::fs::write(
        looks.join("windows.cut.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>",
    )
    .expect("written");
}

fn saved(test: &TestWindow) -> Preferences {
    Settings::open(test.settings_directory())
        .data()
        .preferences
        .clone()
}

/// From the first question to the icons in use: the drive with Windows is
/// clicked, the copies are in the app's own folder, both settings name
/// them, the icons are on, and the dialog says so in one line. Getting them
/// again removes the set it replaces.
///
/// parity: LOOK-030, LOOK-034
#[gtk::test]
fn clicking_the_windows_drive_turns_its_icons_on() {
    let place = tempfile::tempdir().expect("a temporary folder");
    windows_on(place.path());
    let (test, _fixture, steps) = open_dialog();
    test.change_preferences(&PreferencesUpdate {
        use_system_icons: Some(true),
        ..PreferencesUpdate::default()
    });
    assert!(says(&steps, WHERE));
    assert!(!steps.back.is_visible(), "nothing to go back to");
    let drives = [
        Drive::Connected {
            name: "Demo Windows".to_owned(),
            folder: place.path().to_owned(),
        },
        Drive::Unconnected {
            name: "Demo locked".to_owned(),
            volume: "demo".to_owned(),
            holds: BITLOCKER.to_owned(),
        },
    ];
    steps.list_drives(&drives);
    assert!(says(&steps, IS_LOCKED) && says(&steps, HAS_WINDOWS));
    assert!(!saved(&test).use_icon_files, "nothing before the click");

    press(&steps, "Demo Windows");
    wait_until("the icons", || says(&steps, DONE));

    let first = saved(&test);
    assert!(first.use_icon_files && !first.use_system_icons);
    assert_eq!(first.icon_files.len(), 2);
    let store = copies_folder();
    assert!(first
        .icon_files
        .iter()
        .all(|file| Path::new(file).starts_with(&store)));
    let pictures = PathBuf::from(first.explorer_icons.expect("the pictures"));
    assert!(pictures.starts_with(&store) && pictures.join("contrast-standard").is_dir());
    wait_until("the files to be read", || {
        user_icons::status() == user_icons::Status::Ready { found: 3 }
    });
    assert_eq!(steps.close.label().as_deref(), Some("Close"));

    steps.get_from(place.path().to_owned(), Source::WindowsDrive);
    wait_until("the icons again", || {
        says(&steps, DONE) && saved(&test).icon_files != first.icon_files
    });
    wait_until("the replaced copies to go", || {
        !Path::new(&first.icon_files[0]).exists()
    });
    steps.close.emit_clicked();
    wait_until("the dialog to close", || !steps.dialog.is_visible());
}

/// Without Settings open, as after the question of the first start, the
/// icons change in the open window at once.
///
/// parity: LOOK-030, SET-023
#[gtk::test]
fn the_open_window_takes_the_icons_without_settings() {
    let place = tempfile::tempdir().expect("a temporary folder");
    windows_on(place.path());
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    assert!(descendants::<SettingsPage>(&test.window)
        .iter()
        .all(|page| !page.is_mapped()));
    let drive_icon = descendants::<ArtImage>(&test.window)
        .into_iter()
        .find(|image| image.art() == Some(Art::Glyph(Icon::HardDrive)))
        .expect("the navigation pane shows Local Disk");
    assert!(!drive_icon.shows_user_icon());

    let steps = open(test.window.upcast_ref(), &test.context).expect("the dialog");
    steps.get_from(place.path().to_owned(), Source::WindowsDrive);
    wait_until("the icons", || says(&steps, DONE));
    wait_until("Local Disk to show its new icon", || drive_icon.shows_user_icon());
    steps.close.emit_clicked();
}

/// The USB stick way: short steps, then what is missing on the stick in
/// plain words, with the way back to them. Icons in use stay as they are.
///
/// parity: LOOK-030
#[gtk::test]
fn a_stick_without_the_files_says_what_to_copy() {
    let stick = tempfile::tempdir().expect("a temporary folder");
    let (test, _fixture, steps) = open_dialog();
    press(&steps, OTHER_COMPUTER);
    for step in STICK_STEPS {
        assert!(says(&steps, step), "{step}");
    }
    steps.get_from(stick.path().to_owned(), Source::CopiedFolder);
    wait_until("what is missing", || says(&steps, NOT_ON_STICK));
    write(&stick.path().join("imageres.dll"), &[]);
    steps.get_from(stick.path().to_owned(), Source::CopiedFolder);
    wait_until("the wrong files", || says(&steps, WRONG_FILES));
    press(&steps, "Back");
    assert!(says(&steps, STICK_STEPS[1]), "Back leads to the steps");
    assert_eq!(saved(&test).icon_files, Vec::<String>::new());
    assert!(!saved(&test).use_icon_files);

    // Without the pictures the rest is used, and the dialog says so.
    let resources = stick.path().join("SystemResources");
    write(&resources.join("imageres.dll.mun"), &[3]);
    write(&resources.join("shell32.dll.mun"), &[51380]);
    steps.get_from(stick.path().to_owned(), Source::CopiedFolder);
    wait_until("the icons", || says(&steps, DONE_WITHOUT_PICTURES));
    assert!(saved(&test).use_icon_files);
    assert_eq!(saved(&test).explorer_icons, None);
    steps.close.emit_clicked();
}

/// No drive, a locked one and one Windows was not shut down on each have
/// one plain answer, and calling the connection off is none.
///
/// parity: LOOK-030
#[gtk::test]
fn each_drive_that_does_not_open_says_what_to_do() {
    let (_test, _fixture, steps) = open_dialog();
    // This computer's own drives: none has Windows as a rule, but the test
    // does not depend on it.
    press(&steps, THIS_COMPUTER);
    assert!(says(&steps, LOOKING));
    wait_until("the drives to be looked at", || {
        says(&steps, NO_DRIVE) || says(&steps, CLICK_DRIVE)
    });
    steps.list_drives(&[]);
    assert!(says(&steps, NO_DRIVE));
    press(&steps, "Back");
    assert!(says(&steps, WHERE));
    steps.close.emit_clicked();

    let failed = NetworkError::NoMountReturned;
    assert_eq!(connection_failure(&failed, BITLOCKER).as_deref(), Some(LOCKED));
    assert_eq!(connection_failure(&failed, NTFS).as_deref(), Some(NOT_SHUT_DOWN));
    assert!(connection_failure(&failed, "").is_some_and(|text| text.starts_with("The drive did not open: ")));
    let called_off = NetworkError::Cancelled;
    assert_eq!(connection_failure(&called_off, NTFS), None);
    assert_eq!(
        connection_failure(&called_off, BITLOCKER).as_deref(),
        Some(LOCKED)
    );
    assert!(may_have_windows("ntfs") && may_have_windows("") && may_have_windows("BitLocker"));
    assert!(!may_have_windows("ext4") && !may_have_windows("vfat"));
}

/// A drive that gives nothing for a while is given up and told to stop,
/// while the window goes on.
///
/// parity: LOOK-030
#[gtk::test]
fn a_drive_that_does_not_answer_is_given_up() {
    let cancel = Cancellation::new();
    let answer = {
        let cancel = cancel.clone();
        glib::MainContext::default().block_on(async move {
            let work = gio::spawn_blocking(|| std::thread::sleep(Duration::from_secs(2)));
            let patience = Duration::from_millis(300);
            answer_in_time(work, &Progress::default(), &cancel, patience, |_| ()).await
        })
    };
    assert_eq!(answer, None);
    assert!(cancel.is_cancelled());
}
