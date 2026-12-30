// SPDX-License-Identifier: AGPL-3.0-only
//! The keyboard stays where the user is typing when the progress window
//! opens by itself, and a key typed as a question comes up never answers
//! it.
//!
//! GTK 4 has no way to open a window without the keyboard: the desktop
//! decides. `KWin` hands it to every new window unless its focus stealing
//! prevention is above its default, on Wayland whatever the application
//! says. So the window gives it back at once to the window that had it,
//! and passes on the keys that arrive in between: until then that window
//! keeps what is being typed in it, such as an address.
//!
//! A question does come to the front with the keyboard. What is typed
//! while it opens was meant for the window before it, so for a moment, and
//! for as long as the typing goes on, keys answer nothing: they go on into
//! the text field they were typed in, if there is one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;

use crate::dialog::Dialog;

/// How long after the window opened the desktop may still hand it the
/// keyboard. A window that has it later was chosen by the user.
const HAND_OVER: Duration = Duration::from_secs(2);

/// How long the window then passes keys on when the desktop refuses to give
/// the keyboard back, as `KWin` does after a key typed in another
/// application: until the next key, which it accepts, or a click.
const UNTIL_USED: Duration = Duration::from_hours(24);

/// How long the keyboard has to rest before it answers a new question.
/// Nobody reads a question faster, and typing is quicker.
const QUIET: Duration = Duration::from_millis(500);

/// Whose keyboard a window took, and until when what is typed is not
/// for that window.
#[derive(Debug, Default)]
struct Hold {
    /// The window that had the keyboard.
    owner: glib::WeakRef<gtk::Window>,
    /// Whether the owner gets the keyboard back, as progress came up, or
    /// not, as a question did.
    gives_back: Cell<bool>,
    /// Until when keys are not for the window.
    until: Cell<Option<Instant>>,
}

thread_local! {
    /// The holds of the windows that opened by themselves lately.
    static HOLDS: RefCell<Vec<Rc<Hold>>> = const { RefCell::new(Vec::new()) };
}

impl Hold {
    fn holds(&self) -> bool {
        self.until.get().is_some_and(|until| Instant::now() < until)
            && (!self.gives_back.get() || self.owner.upgrade().is_some_and(|owner| owner.is_visible()))
    }
}

/// Whether `window` lost the keyboard only to a window that opened by
/// itself, so what is being typed in it is not finished.
pub(crate) fn is_typing_interrupted(window: &gtk::Window) -> bool {
    HOLDS.with_borrow(|holds| {
        holds
            .iter()
            .any(|hold| hold.holds() && hold.owner.upgrade().as_ref() == Some(window))
    })
}

/// Keeps the keyboard with the user while a window opens by itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyboardKeeper {
    hold: Rc<Hold>,
}

impl KeyboardKeeper {
    /// Watches `window`, which opens by itself.
    pub(crate) fn watch(window: &gtk::Window) -> Self {
        let keeper = Self::default();
        HOLDS.with_borrow_mut(|holds| {
            holds.retain(|hold| Rc::strong_count(hold) > 1);
            holds.push(Rc::clone(&keeper.hold));
        });
        let hold = Rc::downgrade(&keeper.hold);
        window.connect_is_active_notify(move |window| {
            let Some(hold) = hold.upgrade() else { return };
            if window.is_active() {
                if hold.gives_back.get() && hold.holds() {
                    hold.until.set(Some(Instant::now() + UNTIL_USED));
                    give_back(&hold);
                }
            } else if hold.gives_back.get() {
                // It is where it was.
                hold.until.set(None);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let hold = Rc::downgrade(&keeper.hold);
        keys.connect_key_pressed(move |keys, _, _, _| {
            let Some(hold) = hold.upgrade().filter(|hold| hold.holds()) else {
                return glib::Propagation::Proceed;
            };
            if hold.gives_back.get() {
                pass_on(keys, &hold);
                // The desktop may have refused for this very key.
                give_back(&hold);
            } else {
                hold.until.set(Some(Instant::now() + QUIET));
                if is_in_text(&hold) {
                    pass_on(keys, &hold);
                }
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        // A click is always for the window.
        let click = gtk::GestureClick::builder()
            .button(0)
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let hold = Rc::downgrade(&keeper.hold);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(hold) = hold.upgrade() {
                hold.until.set(None);
            }
        });
        window.add_controller(click);
        keeper
    }

    /// Call right before `window` shows progress: the window with the
    /// keyboard, returned, keeps it.
    pub(crate) fn progress_opens(&self, window: &gtk::Window) -> Option<gtk::Window> {
        self.start(window, true, HAND_OVER);
        self.hold.owner.upgrade()
    }

    /// Call right before `window` comes up with a question: it takes the
    /// keyboard, but nothing typed meanwhile answers it.
    pub(crate) fn question_opens(&self, window: &gtk::Window) {
        self.start(window, false, QUIET);
    }

    fn start(&self, window: &gtk::Window, gives_back: bool, how_long: Duration) {
        let hold = &self.hold;
        // While progress still gives the keyboard back, that window is
        // the one the user types in.
        if !(hold.gives_back.get() && hold.holds()) {
            let active = active_window().filter(|active| active != window);
            hold.owner.set(active.as_ref());
        }
        hold.gives_back.set(gives_back);
        let holds = !gives_back || hold.owner.upgrade().is_some();
        hold.until.set(holds.then(|| Instant::now() + how_long));
    }
}

/// Opens `dialog`, which an operation asks something in: what is typed as
/// it comes up does not press its button.
pub(crate) fn open_question(dialog: &Dialog) {
    let keeper = KeyboardKeeper::watch(dialog.upcast_ref());
    keeper.question_opens(dialog.upcast_ref());
    // It lasts as long as the dialog.
    dialog.connect_destroy(move |_| {
        let _ = &keeper;
    });
    dialog.open();
}

/// Whether `window` may open with progress now. Not over an open menu,
/// which a window that gets the keyboard would close, nor while the user
/// works in another application, which no window can give the keyboard
/// back to; without any other window of this one there is nothing to wait
/// for.
pub(crate) fn may_open(window: &gtk::Window) -> bool {
    let Some(active) = active_window() else {
        return !gtk::Window::list_toplevels()
            .iter()
            .any(|other| other.is_visible() && other != window);
    };
    let focus = GtkWindowExt::focus(&active);
    let menu = focus.and_then(|focus| focus.ancestor(gtk::Popover::static_type()));
    !menu.is_some_and(|menu| menu.is_mapped())
}

/// The window of this application with the keyboard.
fn active_window() -> Option<gtk::Window> {
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<gtk::Window>().ok())
        .find(GtkWindowExt::is_active)
}

/// Asks the desktop to give the keyboard back to its owner.
fn give_back(hold: &Hold) {
    if !hold.gives_back.get() || !hold.holds() {
        return;
    }
    if let Some(owner) = hold.owner.upgrade().filter(WidgetExt::is_visible) {
        owner.present();
    }
}

/// Whether the owner's keyboard is in a text field.
fn is_in_text(hold: &Hold) -> bool {
    hold.owner
        .upgrade()
        .and_then(|owner| GtkWindowExt::focus(&owner))
        .is_some_and(|focus| focus.is::<gtk::Text>() || focus.is::<gtk::TextView>())
}

/// Hands the key `keys` is at to the owner's focus, then to each widget
/// around it until one takes it, as if it had been typed there.
fn pass_on(keys: &gtk::EventControllerKey, hold: &Hold) {
    let Some(owner) = hold.owner.upgrade() else { return };
    let focus = GtkWindowExt::focus(&owner).unwrap_or_else(|| owner.clone().upcast());
    let mut target = Some(focus);
    while let Some(widget) = target {
        if keys.forward(&widget) {
            return;
        }
        target = widget.parent();
    }
}
