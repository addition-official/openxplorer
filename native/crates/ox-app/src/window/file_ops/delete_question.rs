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
//! - Asked for the same items again, their question comes forward. Asked for
//!   others, a second one opens beside it, a little aside, with its own items
//!   and its own answer. With "Keep every delete question open" off, the open
//!   ones go instead, as with No. Which of the two Windows does was not looked
//!   at yet.
//! - Items that went with the answer to one question are gone for the others
//!   ([`AskedItems`]), which delete the rest. Another item that has the name
//!   of one by then is asked about.
//! - One that comes by itself, as for an item that changed meanwhile, or
//!   after the user went on in the folder window, opens on No, and a key or a
//!   click on its way answers nothing ([`super::question_shield`]).
//! - Yes counts once the operation can start; until then the question says
//!   what it waits for, and No takes the Yes back.
//! - A key held down asks once, and answers one question.
//!
//! As the window's child it stays in front of it, which Windows' does not,
//! so it cannot get lost, and closing the window answers No to each
//! ([`BrowserWindow::cancel_open_questions`]).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::i18n::gettext;
use ox_core::ops::{items_still_there, DeleteConfirmation};
use ox_core::windows_icons::IconRole;

use super::jobs::{Refusal, TURN_POLL};
use super::question_shield::Shield;
use crate::app_context::{BusyPlaces, Uses};
use crate::dialog::{Dialog, DialogButton};
use crate::window::{BrowserWindow, ButtonStyle};

/// The longest a held key takes to send itself again: the usual delay before
/// the first time is half a second.
pub(super) const KEY_REPEAT: Duration = Duration::from_secs(1);

thread_local! {
    /// The items of every open question, and of those answered with Yes until
    /// their items went, in any window.
    static ASKED: RefCell<Vec<Weak<RefCell<HashSet<String>>>>> = const { RefCell::new(Vec::new()) };
}

/// The items one question is about: what other answers deleted of them.
#[derive(Debug)]
pub(super) struct AskedItems {
    went: Rc<RefCell<HashSet<String>>>,
}

impl AskedItems {
    /// Begins to listen for what other answers delete.
    pub(super) fn listening() -> Self {
        let went = Rc::default();
        ASKED.with_borrow_mut(|asked| {
            asked.retain(|other| other.strong_count() > 0);
            asked.push(Rc::downgrade(&went));
        });
        Self { went }
    }

    /// Notes for every open question that an answer deleted the items at
    /// `uris`.
    pub(super) fn note_gone(uris: &[String]) {
        ASKED.with_borrow(|asked| {
            for went in asked.iter().filter_map(Weak::upgrade) {
                went.borrow_mut().extend(uris.iter().cloned());
            }
        });
    }

    /// How many items went with other answers so far.
    pub(super) fn count(&self) -> usize {
        self.went.borrow().len()
    }

    /// Those of `uris` that went with another answer, by themselves or with a
    /// folder around them, and that nothing took the place of.
    pub(super) async fn gone(&self, uris: &[String]) -> HashSet<String> {
        let mut gone: HashSet<String> = {
            let went: Vec<gio::File> = self
                .went
                .borrow()
                .iter()
                .map(|uri| gio::File::for_uri(uri))
                .collect();
            let is_gone = |uri: &&String| {
                let item = gio::File::for_uri(uri);
                went.iter().any(|went| item.equal(went) || item.has_prefix(went))
            };
            uris.iter().filter(is_gone).cloned().collect()
        };
        if !gone.is_empty() {
            for there in items_still_there(gone.iter().cloned().collect()).await {
                gone.remove(&there);
            }
        }
        gone
    }
}

/// Who asks a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum Asker {
    /// Delete, Shift+Delete or Empty Recycle Bin.
    Delete,
    /// Undo or Redo.
    Undo,
}

/// How far each question is aside from the one before it, and how many places
/// there are, so that none lies exactly on another.
const STEP: i32 = 26;
const STEPS: u8 = 6;

/// What one question is about.
#[derive(Debug, PartialEq, Eq)]
struct About {
    /// The items, sorted.
    uris: Vec<String>,
    /// Its words, which say whether the items go for good.
    words: String,
}

/// What no other operation may use while questions about it are open. Those
/// about one archive share it.
#[derive(Debug)]
struct Kept {
    uses: Uses,
    /// `None` while the operation of one that was answered uses it.
    places: RefCell<Option<BusyPlaces>>,
}

/// A question that is open over a window.
#[derive(Debug)]
struct OpenQuestion {
    dialog: Dialog,
    about: About,
    asker: Asker,
    shield: Rc<Shield>,
    /// How many steps it is aside from the first one's place.
    step: u8,
    kept: Option<Rc<Kept>>,
}

/// The state of a window's questions.
#[derive(Debug, Default)]
pub(in crate::window) struct DeleteQuestions {
    /// In the order they opened.
    open: RefCell<Vec<OpenQuestion>>,
    /// The key that is held down and when it was last heard of.
    held: Cell<Option<(gdk::Key, Instant)>>,
    /// Whether a question opened or closed since that key was pressed.
    changed_since: Cell<bool>,
}

impl DeleteQuestions {
    /// The step for a question that opens: the first one none has.
    fn free_step(&self) -> u8 {
        let open = self.open.borrow();
        (0..STEPS)
            .find(|step| open.iter().all(|question| question.step != *step))
            .unwrap_or_else(|| u8::try_from(open.len() % usize::from(STEPS)).unwrap_or(0))
    }

    /// Takes the questions out that one `about` something else, which `asker`
    /// asks, takes the place of: every one unless several are kept, and else
    /// one of the same items in other words, as Shift+Delete asks after
    /// Delete.
    fn take_replaced(
        &self,
        about: &About,
        asker: Asker,
        is_unexpected: bool,
        keeps_all: bool,
    ) -> Vec<Dialog> {
        let is_replaced = |open: &mut OpenQuestion| {
            let is_same_choice =
                open.about.uris == about.uris && [open.asker, asker] == [Asker::Delete; 2] && !is_unexpected;
            !keeps_all || is_same_choice || !open.dialog.is_visible()
        };
        let mut open = self.open.borrow_mut();
        open.extract_if(.., is_replaced).map(|open| open.dialog).collect()
    }
}

/// What became of a Yes that had to wait.
enum Waited {
    /// The operation may start now.
    Free,
    /// The user answered No.
    TakenBack,
    /// It may not start, and the question says why.
    Refused,
}

/// A question about to be asked.
pub(in crate::window) struct DeleteQuestion<'a> {
    pub(in crate::window) asker: Asker,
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
    pub(in crate::window) refusal: &'a dyn Fn() -> Option<Refusal>,
    /// What no other operation may use while it is open.
    pub(in crate::window) keeps: Option<Uses>,
}

impl BrowserWindow {
    /// Asks `question`; true for Yes, once the operation may start, which the
    /// caller does at once. False also when the same question is
    /// open already, which comes forward then, and once the window is closed,
    /// as while the items before the one that changed went.
    pub(in crate::window) async fn ask_to_delete(&self, question: DeleteQuestion<'_>) -> bool {
        if !self.is_visible() {
            return false;
        }
        let questions = &self.imp().delete_questions;
        let confirmation = &question.confirmation;
        let mut uris = question.uris;
        uris.sort_unstable();
        let about = About {
            uris,
            words: format!("{}\n{}", confirmation.title, confirmation.body),
        };
        let same = {
            let open = questions.open.borrow();
            let same = open
                .iter()
                .find(|open| open.about == about && open.dialog.is_visible());
            same.map(|open| (open.dialog.clone(), Rc::clone(&open.shield)))
        };
        if let Some((dialog, shield)) = same {
            if !question.is_unexpected {
                shield.call(&dialog);
            }
            dialog.present();
            return false;
        }
        let keeps_all = self.context().settings_data().preferences.keep_delete_questions;
        for replaced in questions.take_replaced(&about, question.asker, question.is_unexpected, keeps_all) {
            replaced.close();
        }
        let kept = match question.keeps {
            Some(uses) => {
                let Some(kept) = self.kept_for_question(uses) else {
                    self.show_message(ox_core::i18n::gettext_static(super::IN_USE));
                    return false;
                };
                Some(kept)
            }
            None => None,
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
        dialog.press_with_letters_alone();
        self.watch_held_key(&dialog);
        questions.changed_since.set(true);
        let step = questions.free_step();
        dialog.set_step_aside(i32::from(step) * STEP);
        questions.open.borrow_mut().push(OpenQuestion {
            dialog: dialog.clone(),
            about,
            asker: question.asker,
            shield: Shield::over(&dialog, question.is_unexpected),
            step,
            kept,
        });
        if let Some(no) = dialog.button(no).filter(|_| question.is_unexpected) {
            dialog.open_focusing(&no);
        } else {
            dialog.open();
        }
        let is_yes = loop {
            if dialog.next_response().await != Some(yes) {
                break false;
            }
            match self.waits_in(&dialog, yes, question.refusal).await {
                Waited::Free => break true,
                Waited::TakenBack => break false,
                Waited::Refused => {}
            }
        };
        self.end_question(&dialog, is_yes);
        is_yes
    }

    /// Waits in `dialog`, answered with `yes`, until `refusal` has nothing
    /// against it, and says meanwhile what for.
    async fn waits_in(
        &self,
        dialog: &Dialog,
        yes: DialogButton,
        refusal: &dyn Fn() -> Option<Refusal>,
    ) -> Waited {
        while let Some(refusal) = refusal() {
            dialog.show_error(&refusal.text);
            if !refusal.passes {
                return Waited::Refused;
            }
            let answer = glib::future_with_timeout(TURN_POLL, dialog.next_response()).await;
            if answer.is_ok_and(|answer| answer != Some(yes)) {
                return Waited::TakenBack;
            }
        }
        // Closing the window closes it too.
        if dialog.is_visible() {
            Waited::Free
        } else {
            Waited::TakenBack
        }
    }

    /// Closes the answered question `dialog`. After Yes, what it kept from
    /// others is free for its own operation, until
    /// [`Self::keep_for_questions_again`]. For a moment the questions beside
    /// it take no key or click that was meant for it.
    fn end_question(&self, dialog: &Dialog, is_yes: bool) {
        let questions = &self.imp().delete_questions;
        questions.changed_since.set(true);
        let ended = {
            let mut open = questions.open.borrow_mut();
            let position = open.iter().position(|open| open.dialog == *dialog);
            let ended = position.map(|position| open.remove(position));
            for beside in open.iter() {
                beside.shield.ignore_a_moment();
            }
            ended
        };
        // One that another question replaced is not there any more.
        if let Some(ended) = ended.and_then(|ended| ended.kept).filter(|_| is_yes) {
            ended.places.take();
            let open = questions.open.borrow();
            for kept in open.iter().filter_map(|open| open.kept.as_ref()) {
                if kept.uses == ended.uses {
                    kept.places.take();
                }
            }
        }
        dialog.finish();
    }

    /// Keeps `uses` from other operations for a question that opens, together
    /// with the questions of this window that do; `None` when an operation
    /// uses it.
    fn kept_for_question(&self, uses: Uses) -> Option<Rc<Kept>> {
        let open = self.imp().delete_questions.open.borrow();
        let shared = open
            .iter()
            .filter_map(|open| open.kept.as_ref())
            .find(|kept| kept.uses == uses && kept.places.borrow().is_some());
        if let Some(shared) = shared {
            return Some(Rc::clone(shared));
        }
        let places = self.context().use_places(&uses)?;
        Some(Rc::new(Kept {
            uses,
            places: RefCell::new(Some(places)),
        }))
    }

    /// Has the open questions keep what they are about from other operations
    /// again, after the operation of one that was answered.
    pub(in crate::window) fn keep_for_questions_again(&self) {
        let open = self.imp().delete_questions.open.borrow();
        for kept in open.iter().filter_map(|open| open.kept.as_ref()) {
            if kept.places.borrow().is_none() {
                kept.places.replace(self.context().use_places(&kept.uses));
            }
        }
    }

    /// The question or message of Undo that is open over the window, before
    /// its operation runs.
    pub(super) fn undo_question(&self) -> Option<Dialog> {
        let questions = self.imp().delete_questions.open.borrow();
        let asks = questions.iter().find(|open| open.asker == Asker::Undo);
        if let Some(open) = asks.filter(|open| open.dialog.is_visible()) {
            return Some(open.dialog.clone());
        }
        // A message box, which blocks the window.
        let dialogs = gtk::Window::list_toplevels().into_iter();
        dialogs
            .filter_map(|window| window.downcast::<Dialog>().ok())
            .filter(|dialog| questions.iter().all(|open| open.dialog != *dialog))
            .find(|dialog| dialog.is_visible() && dialog.transient_for().as_ref() == Some(self.upcast_ref()))
    }

    /// Has a key that is held down in `window`, this one or a question over
    /// it, ask once and answer once: X11 goes on sending it to whichever
    /// window has the keyboard, so it would ask about the next item as soon
    /// as one question is answered, or answer the one beside it. On Wayland a held key ends with the window it was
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
                    questions.changed_since.set(false);
                } else if questions.changed_since.get() {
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
