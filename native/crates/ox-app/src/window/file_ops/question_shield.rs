// SPDX-License-Identifier: AGPL-3.0-only
//! Keeps a key or a click that was on its way as a delete question came up,
//! or got the keyboard from another one, from answering it (OPS-015,
//! OPS-016).
//!
//! It lasts [`MOMENT`], or [`NOTICING`] for one that came by itself. Y and N then press the buttons of every question, so
//! one that came by itself needs this: the user may be typing in the folder
//! window. There each such key starts the moment again, so a name typed
//! without looking up answers nothing. A key that was ignored and is held
//! down stays ignored until it is let go.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::delete_question::KEY_REPEAT;
use crate::dialog::Dialog;

/// How long keys and clicks are ignored.
const MOMENT: Duration = Duration::from_millis(500);

/// How long they are in a question nobody asked for, until it is noticed.
const NOTICING: Duration = Duration::from_millis(750);

/// What one question ignores now.
#[derive(Debug, Default)]
pub(super) struct Shield {
    no_keys_until: Cell<Option<Instant>>,
    no_clicks_until: Cell<Option<Instant>>,
    /// The key ignored last and when, until it is let go.
    ignored: Cell<Option<(gdk::Key, Instant)>>,
    /// Whether the question came by itself.
    is_unexpected: bool,
    /// Whether the user asks for the keyboard to go to it.
    is_called: Cell<bool>,
    /// Whether it never had the keyboard.
    is_new: Cell<bool>,
}

fn is_ahead(until: &Cell<Option<Instant>>) -> bool {
    until.get().is_some_and(|until| Instant::now() < until)
}

impl Shield {
    /// Watches `question`, which opens next: right after the user asked for
    /// it, or by itself.
    pub(super) fn over(question: &Dialog, is_unexpected: bool) -> Rc<Self> {
        let shield = Rc::new(Self {
            is_unexpected,
            is_called: Cell::new(!is_unexpected),
            is_new: Cell::new(true),
            ..Self::default()
        });
        if is_unexpected {
            shield.ignore_for(NOTICING);
        }
        let events = gtk::EventControllerLegacy::new();
        events.set_propagation_phase(gtk::PropagationPhase::Capture);
        let watched = Rc::clone(&shield);
        events.connect_event(move |_, event| {
            if watched.stops(event) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        question.add_controller(events);
        let watched = Rc::clone(&shield);
        question.connect_is_active_notify(move |question| {
            // The window manager gives it the keyboard when another one
            // closes, not only when the user turns to it.
            if question.is_active() && !watched.is_called.take() {
                // The first time a question nobody asked for has it, it still
                // is to be noticed.
                let first = watched.is_new.take() && watched.is_unexpected;
                let moment = if first { NOTICING } else { MOMENT };
                watched.no_keys_until.set(Some(Instant::now() + moment));
            }
        });
        shield
    }

    /// Ignores keys and clicks for a moment, as another question was just
    /// answered, perhaps in the same place.
    pub(super) fn ignore_a_moment(&self) {
        self.ignore_for(MOMENT);
    }

    fn ignore_for(&self, moment: Duration) {
        let until = Some(Instant::now() + moment);
        self.no_keys_until.set(until);
        self.no_clicks_until.set(until);
    }

    /// Notes that the user asked for the question again, which comes forward
    /// now: its keys count at once.
    pub(super) fn call(&self, question: &Dialog) {
        self.is_called.set(!question.is_active());
    }

    /// Whether `event` is ignored.
    fn stops(&self, event: &gdk::Event) -> bool {
        match event.event_type() {
            gdk::EventType::KeyPress => event
                .downcast_ref::<gdk::KeyEvent>()
                .is_some_and(|key| !key.is_modifier() && self.stops_key(key.keyval())),
            gdk::EventType::KeyRelease => {
                self.ignored.set(None);
                false
            }
            gdk::EventType::ButtonPress | gdk::EventType::TouchBegin => {
                let is_ignored = is_ahead(&self.no_clicks_until);
                if !is_ignored {
                    // The user turned to it.
                    self.no_keys_until.set(None);
                }
                is_ignored
            }
            _ => false,
        }
    }

    fn stops_key(&self, key: gdk::Key) -> bool {
        let now = Instant::now();
        let is_held = self
            .ignored
            .get()
            .is_some_and(|(ignored, at)| ignored == key && now.duration_since(at) < KEY_REPEAT);
        let is_early = is_ahead(&self.no_keys_until);
        if is_held || is_early {
            self.ignored.set(Some((key, now)));
        }
        if is_early && self.is_unexpected {
            self.no_keys_until.set(Some(now + MOMENT));
        }
        is_held || is_early
    }
}
