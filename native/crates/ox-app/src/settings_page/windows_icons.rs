// SPDX-License-Identifier: AGPL-3.0-only
//! "Get icons from Windows…", the first row of the Icons group: a dialog
//! that gets the user's own Windows icons without a path to type or a file
//! to pick (LOOK-030, LOOK-034).
//!
//! It asks one thing: whether Windows is on this computer or on another
//! one. For this computer it then lists the drives with Windows and those
//! not connected yet that may have it; for another one it says how to put
//! the files on a USB stick and asks for the stick. The app finds the
//! files, copies them into a folder of its own
//! ([`ox_core::windows_icons::collect`]), sets the two settings to the
//! copies and turns the icons on.
//!
//! The question of the first start offers it too, after "Pure Windows"
//! (`window/first_start.rs`), over a window without Settings.
//!
//! No drive is read or connected before the user clicks. Everything read or
//! copied is off the main thread: a drive that stops answering is given up
//! after [`PATIENCE`], and Cancel ends it at any time.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::integration::{drive_facts, UDISKS_NAME};
use ox_core::network::{mount_volume, NetworkError};
use ox_core::settings::PreferencesUpdate;
use ox_core::transfer::Cancellation;
use ox_core::windows_icons::collect::{
    collect, copies_folder, has_windows, remove_unused_copies, CollectError, Collected, Progress, Source,
};

use super::parts;
use super::row::{ControlName, SettingRow};
use super::search::RowText;
use super::SettingsPage;
use crate::app_context::AppContext;
use crate::i18n::message_id;
use crate::volumes::{self, VolumeFacts, VolumeKind};
use crate::window::{choice_button, BrowserWindow, ButtonStyle, Dialog};

const GET_ICONS: RowText = RowText {
    title: "Icons from your own Windows",
    description: "Finds the icons in your own copy of Windows 11, on this computer or on a USB stick, \
                  copies them for OpenXplorer and turns them on. The Windows drive is only read. The \
                  icons belong to Microsoft, and OpenXplorer includes none of them.",
    keywords: "windows icons get import find copy usb stick drive easy imageres shell32 original look",
};

const TITLE: &str = message_id("Get icons from Windows");
const WHERE: &str = message_id("Where is your Windows 11?");
const THIS_COMPUTER: &str = message_id("On this computer");
const THIS_COMPUTER_ABOUT: &str =
    message_id("Windows is installed beside Linux, or on a drive connected to this computer.");
const OTHER_COMPUTER: &str = message_id("On another computer");
const OTHER_COMPUTER_ABOUT: &str = message_id("You bring the icons here on a USB stick.");
const OWNED: &str =
    message_id("Use only your own copy of Windows. The icons belong to Microsoft, and OpenXplorer includes none of them.");

const LOOKING: &str = message_id("Looking for Windows on your drives…");
const CLICK_DRIVE: &str = message_id("Click the drive with Windows. OpenXplorer only reads it.");
const HAS_WINDOWS: &str = message_id("Windows is on this drive.");
const NOT_CONNECTED: &str = message_id("Not connected yet. Click to connect it.");
const IS_LOCKED: &str = message_id("Locked by BitLocker. You need its password or recovery key.");
const NO_DRIVE: &str = message_id(
    "No drive with Windows was found. If Windows is on another computer, click Back and choose that.",
);

/// How to get the files onto a stick: two whole folders, so there is no
/// file to look for.
const STICK_STEPS: [&str; 5] = [
    message_id("1. Plug a USB stick into the Windows computer."),
    message_id("2. There, hold the Windows key and press R. Type C:\\Windows and press Enter."),
    message_id("3. Click the folder SystemResources and press Ctrl+C. Open the USB stick and press Ctrl+V."),
    message_id("4. Go back to the Windows folder and do the same with the folder SystemApps. If Windows cannot copy a file, choose Skip."),
    message_id("5. Plug the USB stick into this computer and click the button below."),
];
const CHOOSE_STICK: &str = message_id("Choose the USB stick…");

const CONNECTING: &str = message_id("Connecting the drive…");
const FINDING: &str = message_id("Finding the icons…");
const COPYING: &str = message_id("Copying the icons…");
const DONE: &str = message_id("Done. OpenXplorer now shows the icons of your Windows.");
const DONE_WITHOUT_PICTURES: &str = message_id(
    "Done, but the small pictures of the command bar and the menus were not there. Everything else shows the icons of your Windows.",
);

const NOT_ON_DRIVE: &str =
    message_id("This drive has no Windows 11 icons. Click Back and choose another drive.");
const NOT_ON_STICK: &str = message_id(
    "The Windows icons were not found there. Copy the folder SystemResources onto the USB stick, then choose the stick again.",
);
const WRONG_FILES: &str = message_id(
    "These files have no icons in them. Copy the folder SystemResources onto the USB stick, not files from System32.",
);
const DAMAGED: &str =
    message_id("A Windows icon file is damaged or was not copied to its end. Copy it again.");
const LOCKED: &str =
    message_id("This drive is locked by BitLocker. Choose it again and type its password or recovery key.");
const NOT_SHUT_DOWN: &str = message_id(
    "The drive did not open, probably because Windows was not fully shut down. Start Windows, choose Restart instead of Shut down, start Linux and try again.",
);
const NO_ANSWER: &str = message_id(
    "The drive does not answer. Unplug it and plug it in again, or restart the computer, then try again.",
);

/// How long a drive may go without giving a name or a byte: longer than a
/// sleeping one takes to wake.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long the drives are asked whether Windows is on them, all at once,
/// and UDisks what a drive holds.
const DRIVE_PATIENCE: Duration = Duration::from_secs(12);
const FACTS_PATIENCE: Duration = Duration::from_secs(4);
/// How often the progress is shown.
const TICK: Duration = Duration::from_millis(150);

/// The row with the button that opens the dialog.
pub(super) fn row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(GET_ICONS);
    let button = parts::button(
        &ox_core::i18n::gettext("Get icons from Windows…"),
        ButtonStyle::Bordered,
    );
    button.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| {
            if let Some(window) = page.root().and_downcast::<gtk::Window>() {
                open(&window, page.context());
            }
        }
    ));
    row.add_control(&button, ControlName::OwnLabel);
    row
}

/// Opens the dialog over the browser window `window`, with Settings open or
/// not.
pub(crate) fn get_icons_from_windows(window: &BrowserWindow, context: &AppContext) {
    open(window.upcast_ref(), context);
}

/// A drive Windows is on or may be on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Drive {
    /// Connected, with Windows in the folder.
    Connected { name: String, folder: PathBuf },
    /// Not connected yet: its volume, and what UDisks says it holds, empty
    /// when it does not say.
    Unconnected {
        name: String,
        volume: String,
        holds: String,
    },
}

/// The step the dialog shows, for Back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Choices,
    Drives,
    Stick,
}

/// The open dialog.
pub(super) struct GetIcons {
    pub(super) dialog: Dialog,
    context: AppContext,
    body: gtk::Box,
    back: gtk::Button,
    close: gtk::Button,
    /// Where Back leads from what is shown.
    back_to: Cell<Step>,
    /// The work under way, which Back and Cancel end.
    work: RefCell<Option<glib::JoinHandle<()>>>,
    copying: RefCell<Option<Cancellation>>,
}

/// Opens the dialog over `window`, whose settings and icons are those of
/// `context`.
pub(super) fn open(window: &gtk::Window, context: &AppContext) -> Option<Rc<GetIcons>> {
    let gettext = ox_core::i18n::gettext_static;
    let dialog = Dialog::new(window, gettext(TITLE), "");
    dialog.set_default_size(520, -1);
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    dialog.add_field(&body);
    let back = gtk::Button::builder()
        .label(gettext("Back"))
        .css_classes([ButtonStyle::Bordered.css_class(), "dialog-button"])
        .build();
    dialog.add_footer_start(&back);
    let close = dialog.add_button(gettext("Cancel"), ButtonStyle::Bordered);
    let close = dialog.button(close)?;
    let steps = Rc::new(GetIcons {
        dialog: dialog.clone(),
        context: context.clone(),
        body,
        back: back.clone(),
        close,
        back_to: Cell::new(Step::Choices),
        work: RefCell::default(),
        copying: RefCell::default(),
    });
    let weak = Rc::downgrade(&steps);
    back.connect_clicked(move |_| {
        if let Some(steps) = weak.upgrade() {
            steps.stop();
            steps.show(steps.back_to.get());
        }
    });
    steps.show(Step::Choices);
    let open = steps.clone();
    glib::spawn_future_local(async move {
        // Cancel, Close, Escape and closing the window all end it.
        let _ = open.dialog.next_response().await;
        open.stop();
        open.dialog.finish();
    });
    dialog.open();
    steps.focus_first();
    Some(steps)
}

impl GetIcons {
    /// Ends the work under way.
    fn stop(&self) {
        if let Some(copying) = self.copying.take() {
            copying.cancel();
        }
        if let Some(work) = self.work.take() {
            work.abort();
        }
    }

    /// Runs `work` as the work under way.
    fn start(&self, work: impl std::future::Future<Output = ()> + 'static) {
        self.work.replace(Some(glib::spawn_future_local(work)));
    }

    fn show(self: &Rc<Self>, step: Step) {
        match step {
            Step::Choices => self.show_choices(),
            Step::Drives => self.show_drives(),
            Step::Stick => self.show_stick(),
        }
    }

    /// Empties the body for `text` and what follows it; Back then leads to
    /// `back_to`, or is hidden.
    fn clear(&self, text: &str, back_to: Option<Step>) {
        while let Some(child) = self.body.first_child() {
            self.body.remove(&child);
        }
        let label = parts::wrapped_label(text, "dialog-message");
        label.set_max_width_chars(60);
        self.body.append(&label);
        // Screen readers hear what the dialog now says.
        crate::announcement::announce(&self.dialog, text, gtk::AccessibleAnnouncementPriority::Medium);
        self.back.set_visible(back_to.is_some());
        if let Some(step) = back_to {
            self.back_to.set(step);
        }
    }

    /// Puts the keyboard on the first choice shown, else on the last
    /// button of the footer.
    fn focus_first(&self) {
        let first =
            crate::window::children(&self.body).find_map(|child| child.downcast::<gtk::Button>().ok());
        first.unwrap_or_else(|| self.close.clone()).grab_focus();
    }

    /// A choice as wide as the dialog that runs `chosen`.
    fn add_choice(self: &Rc<Self>, name: &str, about: &str, chosen: impl Fn(&Rc<Self>) + 'static) {
        let button = choice_button(name, about);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |_| {
            if let Some(steps) = weak.upgrade() {
                chosen(&steps);
            }
        });
        self.body.append(&button);
    }

    fn show_choices(self: &Rc<Self>) {
        let gettext = ox_core::i18n::gettext_static;
        self.clear(gettext(WHERE), None);
        self.add_choice(gettext(THIS_COMPUTER), gettext(THIS_COMPUTER_ABOUT), |steps| {
            steps.show(Step::Drives);
        });
        self.add_choice(gettext(OTHER_COMPUTER), gettext(OTHER_COMPUTER_ABOUT), |steps| {
            steps.show(Step::Stick);
        });
        let owned = parts::wrapped_label(gettext(OWNED), "dialog-hint");
        owned.set_max_width_chars(60);
        self.body.append(&owned);
        self.focus_first();
    }

    /// Looks for the drives, then lists them.
    fn show_drives(self: &Rc<Self>) {
        self.show_progress(LOOKING, Step::Choices);
        let steps = self.clone();
        self.start(async move {
            let drives = drives_with_windows().await;
            steps.list_drives(&drives);
        });
    }

    /// Lists `drives`, or says that there is none.
    pub(super) fn list_drives(self: &Rc<Self>, drives: &[Drive]) {
        let gettext = ox_core::i18n::gettext_static;
        if drives.is_empty() {
            self.show_failure(gettext(NO_DRIVE), Step::Choices);
            return;
        }
        self.clear(gettext(CLICK_DRIVE), Some(Step::Choices));
        for drive in drives {
            match drive.clone() {
                Drive::Connected { name, folder } => {
                    self.add_choice(&name, gettext(HAS_WINDOWS), move |steps| {
                        steps.get_from(folder.clone(), Source::WindowsDrive);
                    });
                }
                Drive::Unconnected { name, volume, holds } => {
                    let about = if holds == BITLOCKER {
                        IS_LOCKED
                    } else {
                        NOT_CONNECTED
                    };
                    self.add_choice(&name, gettext(about), move |steps| {
                        steps.connect(volume.clone(), holds.clone());
                    });
                }
            }
        }
        self.focus_first();
    }

    /// Says how to fill the stick, and asks for it.
    fn show_stick(self: &Rc<Self>) {
        let gettext = ox_core::i18n::gettext_static;
        self.clear(gettext(STICK_STEPS[0]), Some(Step::Choices));
        for step in &STICK_STEPS[1..] {
            let line = parts::wrapped_label(gettext(step), "dialog-message");
            line.set_max_width_chars(60);
            self.body.append(&line);
        }
        let choose = gtk::Button::builder()
            .label(gettext(CHOOSE_STICK))
            .halign(gtk::Align::Start)
            .css_classes([ButtonStyle::Accent.css_class(), "dialog-button"])
            .build();
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            let Some(steps) = weak.upgrade() else {
                return;
            };
            let picker = gtk::FileDialog::builder()
                .title(ox_core::i18n::gettext("Choose the USB stick or a folder"))
                .modal(true)
                .build();
            let dialog = steps.dialog.clone();
            picker.select_folder(Some(&dialog), gio::Cancellable::NONE, move |chosen| {
                if let Some(folder) = chosen.ok().and_then(|folder| folder.path()) {
                    steps.get_from(folder, Source::CopiedFolder);
                }
            });
        });
        self.body.append(&choose);
        self.focus_first();
    }

    /// Shows `text` over a moving bar, which it returns.
    fn show_progress(&self, text: &'static str, back_to: Step) -> gtk::ProgressBar {
        self.clear(ox_core::i18n::gettext_static(text), Some(back_to));
        let bar = gtk::ProgressBar::new();
        bar.set_pulse_step(0.1);
        bar.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
            text,
        ))]);
        self.body.append(&bar);
        // While it waits; the copy then shows how far it is.
        glib::timeout_add_local(
            TICK,
            glib::clone!(
                #[weak]
                bar,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    if bar.fraction() > 0.0 || bar.root().is_none() {
                        return glib::ControlFlow::Break;
                    }
                    bar.pulse();
                    glib::ControlFlow::Continue
                }
            ),
        );
        self.close.grab_focus();
        bar
    }

    /// Says in one line why it did not work; Back leads to `back_to`.
    fn show_failure(&self, text: &str, back_to: Step) {
        self.clear(text, Some(back_to));
        self.back.grab_focus();
    }

    /// Says in one line that it worked.
    fn show_done(&self, text: &'static str) {
        self.clear(ox_core::i18n::gettext_static(text), None);
        self.close.set_label(ox_core::i18n::gettext_static("Close"));
        self.close.grab_focus();
    }

    /// Connects `volume` as This PC does, which holds what `holds` says,
    /// and gets the icons from it.
    fn connect(self: &Rc<Self>, volume: String, holds: String) {
        self.show_progress(CONNECTING, Step::Drives);
        let steps = self.clone();
        self.start(async move {
            let volumes = crate::volume_monitor::volumes();
            // The desktop asks for a locked drive's key.
            let operation = gtk::MountOperation::new(Some(&steps.dialog));
            let mounted = mount_volume(&volumes, &volume, Some(operation.upcast_ref())).await;
            match mounted.map(|root| gio::File::for_uri(&root).path()) {
                Ok(Some(folder)) => steps.get_from(folder, Source::WindowsDrive),
                Ok(None) => {
                    steps.show_failure(ox_core::i18n::gettext_static(NOT_ON_DRIVE), Step::Drives);
                }
                Err(error) => match connection_failure(&error, &holds) {
                    Some(text) => steps.show_failure(&text, Step::Drives),
                    None => steps.show(Step::Drives),
                },
            }
        });
    }

    /// Finds the icons at `folder`, copies them and turns them on.
    pub(super) fn get_from(self: &Rc<Self>, folder: PathBuf, source: Source) {
        let back_to = match source {
            Source::WindowsDrive => Step::Drives,
            Source::CopiedFolder => Step::Stick,
        };
        let bar = self.show_progress(FINDING, back_to);
        let cancel = Cancellation::new();
        self.copying.replace(Some(cancel.clone()));
        let steps = self.clone();
        self.start(async move {
            let progress = Progress::default();
            let label = bar.prev_sibling().and_downcast::<gtk::Label>();
            let work = {
                let (cancel, progress) = (cancel.clone(), progress.clone());
                gio::spawn_blocking(move || collect(&folder, source, &copies_folder(), &cancel, &progress))
            };
            let show = |fraction: f64| {
                if let Some(label) = label.as_ref().filter(|_| bar.fraction() <= 0.0) {
                    label.set_label(ox_core::i18n::gettext_static(COPYING));
                }
                bar.set_fraction(fraction);
            };
            let got = answer_in_time(work, &progress, &cancel, PATIENCE, show).await;
            steps.copying.take();
            match got {
                Some(Ok(set)) => steps.use_set(&set),
                Some(Err(CollectError::Cancelled)) => {}
                Some(Err(error)) => steps.show_failure(&failure_text(&error, source), back_to),
                None => steps.show_failure(ox_core::i18n::gettext_static(NO_ANSWER), back_to),
            }
        });
    }

    /// Sets the settings to the copies in `set` and turns the icons on; the
    /// set they named before is removed once they are saved.
    fn use_set(self: &Rc<Self>, set: &Collected) {
        let text = |path: &Path| path.to_str().map(str::to_owned);
        let before = self.context.settings_data().preferences.clone();
        let pictures = set.pictures.as_deref().and_then(text);
        let mut in_use = set.files.clone();
        in_use.extend(
            pictures
                .clone()
                .or_else(|| before.explorer_icons.clone())
                .map(PathBuf::from),
        );
        let replaced: Vec<PathBuf> = before
            .icon_files
            .iter()
            .chain(&before.explorer_icons)
            .map(PathBuf::from)
            .collect();
        let update = PreferencesUpdate {
            icon_files: Some(set.files.iter().filter_map(|path| text(path)).collect()),
            explorer_icons: pictures.clone(),
            use_icon_files: Some(true),
            // The desktop's icons would be drawn in place of these.
            use_system_icons: Some(false),
            ..PreferencesUpdate::default()
        };
        let steps = self.clone();
        self.context.update_preferences(update, move |saved| match saved {
            Ok(()) => {
                gio::spawn_blocking(move || remove_unused_copies(&copies_folder(), &in_use, &replaced));
                steps.show_done(if pictures.is_some() {
                    DONE
                } else {
                    DONE_WITHOUT_PICTURES
                });
            }
            Err(error) => steps.show_failure(&error.to_string(), Step::Choices),
        });
    }
}

#[cfg(test)]
mod tests;

/// What UDisks calls a drive `BitLocker` locks, and Windows' file system.
const BITLOCKER: &str = "BitLocker";
const NTFS: &str = "ntfs";

/// The answer of `work`, showing how far it is with `show`; `None` when it
/// makes no step for `patience`, and it is then told to stop.
async fn answer_in_time<T: Send + 'static>(
    work: gio::JoinHandle<T>,
    progress: &Progress,
    cancel: &Cancellation,
    patience: Duration,
    show: impl Fn(f64),
) -> Option<T> {
    let mut work = std::pin::pin!(work);
    let mut steps = progress.steps();
    let mut last_step = Instant::now();
    loop {
        if let Ok(answer) = glib::future_with_timeout(TICK, work.as_mut()).await {
            return answer.ok();
        }
        if let Some(fraction) = progress.fraction() {
            show(fraction);
        }
        if progress.steps() != steps {
            steps = progress.steps();
            last_step = Instant::now();
        } else if last_step.elapsed() > patience {
            cancel.cancel();
            return None;
        }
    }
}

/// Why getting the icons from `source` failed, as one sentence or two that
/// say what to do.
fn failure_text(error: &CollectError, source: Source) -> String {
    let gettext = ox_core::i18n::gettext;
    match error {
        CollectError::NotFound | CollectError::WrongFiles if source == Source::WindowsDrive => {
            gettext(NOT_ON_DRIVE)
        }
        CollectError::NotFound | CollectError::Cancelled => gettext(NOT_ON_STICK),
        CollectError::WrongFiles => gettext(WRONG_FILES),
        CollectError::Damaged => gettext(DAMAGED),
        CollectError::NoRoom { needed } => ox_core::i18n::format_message(
            "Your home folder is too full. Free at least {size}, then try again.",
            &[("size", &ox_core::format::short_size(*needed))],
        ),
        CollectError::Unreadable(error) => ox_core::i18n::format_message(
            "The icons could not be read: {reason}",
            &[("reason", &error.to_string())],
        ),
        CollectError::Unwritable(error) => ox_core::i18n::format_message(
            "The icons could not be saved: {reason}",
            &[("reason", &error.to_string())],
        ),
    }
}

/// Why connecting a drive that holds `holds` failed; `None` when the user
/// called it off.
fn connection_failure(error: &NetworkError, holds: &str) -> Option<String> {
    if holds == BITLOCKER {
        return Some(ox_core::i18n::gettext(LOCKED));
    }
    if error.is_cancelled() {
        return None;
    }
    if holds == NTFS {
        return Some(ox_core::i18n::gettext(NOT_SHUT_DOWN));
    }
    Some(ox_core::i18n::format_message(
        "The drive did not open: {reason}",
        &[("reason", &error.to_string())],
    ))
}

/// The connected drives with Windows, then those not connected yet that may
/// have it. Reads the connected ones; connects none.
async fn drives_with_windows() -> Vec<Drive> {
    let monitor = crate::volume_monitor::within(DRIVE_PATIENCE).await;
    let rows = monitor.as_ref().map(volumes::from_monitor).unwrap_or_default();
    let mut connected: Vec<(String, PathBuf)> = rows
        .iter()
        .filter(|row| row.kind == VolumeKind::Drive && !row.is_network())
        .filter_map(|row| Some((row.label.clone(), gio::File::for_uri(row.uri()?).path()?)))
        .collect();
    // Drives the system connects at its start, which GIO does not list.
    let others = gio::spawn_blocking(ox_core::search::other_disks).await;
    for uri in others.ok().and_then(Result::ok).unwrap_or_default() {
        let Some(folder) = gio::File::for_uri(&uri).path() else {
            continue;
        };
        if connected.iter().all(|(_, known)| *known != folder) {
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            connected.push((name.into_owned(), folder));
        }
    }
    connected.retain(|(_, folder)| folder.parent().is_some());
    // All at once, so one that sleeps does not hold up the others.
    let checks: Vec<_> = connected
        .into_iter()
        .map(|(name, folder)| {
            let looked_in = folder.clone();
            let check = gio::spawn_blocking(move || has_windows(&looked_in));
            (name, folder, check)
        })
        .collect();
    let started = Instant::now();
    let mut drives = Vec::new();
    for (name, folder, check) in checks {
        let left = DRIVE_PATIENCE.saturating_sub(started.elapsed()).max(TICK);
        if matches!(glib::future_with_timeout(left, check).await, Ok(Ok(true))) {
            drives.push(Drive::Connected { name, folder });
        }
    }
    let volumes = monitor.map(|monitor| monitor.volumes()).unwrap_or_default();
    drives.extend(unconnected(&volumes.iter().map(VolumeFacts::from_volume).collect::<Vec<_>>()).await);
    drives
}

/// The volumes not connected yet that may have Windows: not one that UDisks
/// says holds something else.
async fn unconnected(volumes: &[VolumeFacts]) -> Vec<Drive> {
    let bus = glib::future_with_timeout(FACTS_PATIENCE, gio::bus_get_future(gio::BusType::System)).await;
    let bus = bus.ok().and_then(Result::ok);
    let mut drives = Vec::new();
    for volume in volumes {
        if volume.mounted || !volume.can_mount || volume.activation_uri.is_some() {
            continue;
        }
        let mut holds = String::new();
        if let (Some(bus), Some(device)) = (&bus, &volume.unix_device) {
            let facts = drive_facts(bus, UDISKS_NAME, device);
            if let Ok(Ok(facts)) = glib::future_with_timeout(FACTS_PATIENCE, facts).await {
                holds = facts.id_type;
            }
        }
        if may_have_windows(&holds) {
            drives.push(Drive::Unconnected {
                name: volume.name.clone(),
                volume: volume.id().to_owned(),
                holds,
            });
        }
    }
    drives
}

/// Whether a drive that `holds` this may have Windows on it: Windows' file
/// system, one `BitLocker` locks, or one UDisks does not say.
fn may_have_windows(holds: &str) -> bool {
    matches!(holds, "" | NTFS | BITLOCKER)
}
