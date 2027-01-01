// SPDX-License-Identifier: AGPL-3.0-only
//! The window of Delete's question ("Delete File", "Delete Folder", "Delete
//! Multiple Items"), for Delete, Undo, the Recycle Bin and the inside of an
//! archive (OPS-015, OPS-016, OPS-030, OPS-043, ARC-030).
//!
//! As in Windows 11 the folder window behind it stays usable (checked on
//! build 26200), so what keeps a Yes from deleting anything else is here and
//! where the items are compared right before they go
//! ([`ox_core::transfer::ChosenItems`]):
//!
//! - A window has one such question at a time. Two could both say "these 3
//!   items", and nobody could tell which is which. Asked for the same items
//!   again, it comes forward; asked for others, the open one goes, as with
//!   No, so the one that is open is about what the user chose last.
//! - One that comes by itself, as for an item that changed meanwhile, or
//!   after the user went on in the folder window, opens on No and takes Y and
//!   N only with Alt: a key meant for something else deletes nothing.
//! - Yes counts only once the operation can start; until then the question
//!   says why and stays.
//! - A key held down asks once.
//!
//! As the window's child it stays in front of it, which Windows' does not,
//! so it cannot get lost, and closing the window answers No
//! ([`BrowserWindow::cancel_open_questions`]).

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use ox_core::i18n::gettext;
use ox_core::ops::DeleteConfirmation;
use ox_core::windows_icons::IconRole;

use crate::app_context::{BusyPlaces, Uses};
use crate::dialog::Dialog;
use crate::window::{BrowserWindow, ButtonStyle};

/// The longest a held key takes to send itself again: the usual delay before
/// the first time is half a second.
const KEY_REPEAT: Duration = Duration::from_secs(1);

/// What one question is about.
#[derive(Debug, PartialEq, Eq)]
struct About {
    uris: Vec<String>,
    /// Its words, which say whether the items go for good.
    words: String,
}

/// The question that is open over a window.
#[derive(Debug)]
pub(in crate::window) struct OpenQuestion {
    dialog: Dialog,
    about: About,
    /// What no other operation may use meanwhile.
    _places: Option<BusyPlaces>,
}

/// The state of a window's questions.
#[derive(Debug, Default)]
pub(in crate::window) struct DeleteQuestions {
    open: RefCell<Option<OpenQuestion>>,
    /// The key that is held down and when it was last heard of.
    held: Cell<Option<(gdk::Key, Instant)>>,
    /// Whether a question opened since that key was pressed.
    asked_since: Cell<bool>,
}

/// A question about to be asked.
pub(in crate::window) struct DeleteQuestion<'a> {
    /// The items it is about.
    pub(in crate::window) uris: Vec<String>,
    pub(in crate::window) confirmation: DeleteConfirmation,
    /// Whether it is about one folder, which its picture then shows.
    pub(in crate::window) shows_a_folder: bool,
    /// The one item's picture and facts.
    pub(in crate::window) details: Option<gtk::Box>,
    /// Whether it comes by itself, not right after the user asked for it.
    pub(in crate::window) is_unexpected: bool,
    /// Why Yes cannot be carried out now.
    pub(in crate::window) refusal: &'a dyn Fn() -> Option<String>,
    /// What no other operation may use while it is open.
    pub(in crate::window) keeps: Option<Uses>,
}

impl BrowserWindow {
    /// Asks `question`; true for Yes. False also when the same question is
    /// open already, which comes forward then, and once the window is closed,
    /// as while the items before the one that changed went.
    pub(in crate::window) async fn ask_to_delete(&self, question: DeleteQuestion<'_>) -> bool {
        if !self.is_visible() {
            return false;
        }
        let questions = &self.imp().delete_questions;
        let confirmation = &question.confirmation;
        let about = About {
            uris: question.uris,
            words: format!("{}\n{}", confirmation.title, confirmation.body),
        };
        if let Some(open) = questions.open.take() {
            if open.about == about && open.dialog.is_visible() {
                open.dialog.present();
                questions.open.replace(Some(open));
                return false;
            }
            open.dialog.close();
        }
        let places = match question.keeps.map(|uses| self.context().use_places(&uses)) {
            Some(None) => {
                self.show_message(ox_core::i18n::gettext_static(super::IN_USE));
                return false;
            }
            places => places.flatten(),
        };
        // A Windows message box, as Windows 11 asks it: the caption names
        // what is deleted, the icon stands beside the question, and Yes
        // is focused, so Enter answers it; No, Escape and the close
        // button keep the items. Alt+Y and Alt+N, and Y and N alone,
        // press the buttons, as in Windows' message box.
        let role = if confirmation.is_permanent {
            IconRole::DeleteConfirmation
        } else {
            IconRole::RecycleConfirmation
        };
        let dialog = Dialog::delete_question(self, confirmation.title, &confirmation.body, role);
        // An Open or Save dialog blocks the window it belongs to, and with
        // it any window over it that does not block in turn.
        dialog.set_modal(self.is_picking());
        // The red cross is for what is gone for good; the Recycle Bin gives
        // items back. One folder is asked about with a folder and a red
        // cross, as Windows 11 does (seen on build 26200).
        if !confirmation.is_permanent {
            dialog.show_recycle_bin(role);
        } else if question.shows_a_folder {
            dialog.show_folder_being_deleted(role);
        }
        if let Some(details) = &question.details {
            dialog.add_field(details);
        }
        let yes = dialog.add_button(&gettext("Yes"), ButtonStyle::Accent);
        let no = dialog.add_button(&gettext("No"), ButtonStyle::Bordered);
        dialog.also_press_with(yes, 'y');
        dialog.also_press_with(no, 'n');
        self.watch_held_key(&dialog);
        questions.asked_since.set(true);
        questions.open.replace(Some(OpenQuestion {
            dialog: dialog.clone(),
            about,
            _places: places,
        }));
        if let Some(no) = dialog.button(no).filter(|_| question.is_unexpected) {
            dialog.open_focusing(&no);
        } else {
            dialog.press_with_letters_alone();
            dialog.open();
        }
        let is_yes = loop {
            if dialog.next_response().await != Some(yes) {
                break false;
            }
            let Some(refusal) = (question.refusal)() else {
                break true;
            };
            dialog.show_error(&refusal);
        };
        dialog.finish();
        // Another question may have taken its place.
        let is_open = |open: &OpenQuestion| open.dialog == dialog;
        let mut open = questions.open.borrow_mut();
        if open.as_ref().is_some_and(is_open) {
            *open = None;
        }
        is_yes
    }

    /// Has a key that is held down in `window`, this one or a question over
    /// it, ask once: X11 goes on sending it to whichever window has the
    /// keyboard, so it would ask about the next item as soon as one question
    /// is answered. On Wayland a held key ends with the window it was
    /// pressed in.
    pub(in crate::window) fn watch_held_key(&self, window: &impl IsA<gtk::Window>) {
        if !WidgetExt::display(self).type_().name().contains("X11") {
            return;
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                let questions = &window.imp().delete_questions;
                let now = Instant::now();
                let is_held = questions
                    .held
                    .replace(Some((key, now)))
                    .is_some_and(|(held, at)| held == key && now.duration_since(at) < KEY_REPEAT);
                if !is_held {
                    questions.asked_since.set(false);
                } else if questions.asked_since.get() {
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        keys.connect_key_released(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _, _, _| window.imp().delete_questions.held.set(None)
        ));
        window.as_ref().add_controller(keys);
    }
}
