// SPDX-License-Identifier: AGPL-3.0-only
//! "Smooth scrolling with the mouse wheel" (VIEW-078) in everything that
//! scrolls by pixels: Settings, the navigation pane, Gallery, the details
//! and preview panes, Help, dialogs, long menus and lists that drop down.
//! The folder lists and the landing pages scroll by rows and glide in
//! `folder_view/row_wheel.rs`, at the same pace.
//!
//! No place has to ask for it. Every window of the app is followed from the
//! moment it exists, and every popover from the moment the keyboard moves
//! into it, as GTK keeps the wheel over one that holds the pointer from its
//! window ([`follow`]). When the wheel turns over them with the setting on,
//! the scrolled areas under the pointer get a wheel controller of their own
//! before the event reaches them. It sits where GTK's own does, so whatever
//! is inside, as a number box, a slider or another scrolled area, still
//! takes the wheel first, and an area with nothing to scroll leaves it to
//! the one around it. With the setting off no area is touched.
//!
//! A notch goes as far as GTK's jump, but never past the end. A touchpad, a
//! wheel that reports parts of a notch, Ctrl and Shift are left to GTK.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::app_context::AppContext;
use crate::folder_view::row_wheel::{turn_of, Pace, Turn, ROW_WHEEL};

/// The names of the controllers this module adds: to a window or popover,
/// and to a scrolled area.
const WATCH: &str = "ox-wheel-watch";
const GLIDE: &str = "ox-wheel-glide";

/// How far off a place may be and still count as the same, in pixels.
const SLACK: f64 = 0.5;

thread_local! {
    /// Where the setting is read.
    static CONTEXT: glib::WeakRef<AppContext> = glib::WeakRef::new();
    /// Whether the windows are followed already.
    static FOLLOWS_WINDOWS: Cell<bool> = const { Cell::new(false) };
}

/// Has the wheel glide in every window of the app, now and later, while
/// the settings of `context` ask for it.
pub(crate) fn follow(context: &AppContext) {
    CONTEXT.with(|current| current.set(Some(context)));
    if !FOLLOWS_WINDOWS.replace(true) {
        crate::tooltip_guard::follow_items::<gtk::Window>(&gtk::Window::toplevels(), follow_window);
    }
}

/// Whether the wheel glides in `area`: the Settings choice "Smooth
/// scrolling with the mouse wheel" (off by default and in Pure Windows
/// mode, as Windows 11 File Explorer jumps), and the desktop's animations
/// setting, which turns it off whatever Settings says.
pub(crate) fn glides_in(area: &impl IsA<gtk::Widget>) -> bool {
    area.as_ref().settings().is_gtk_enable_animations()
        && CONTEXT
            .with(glib::WeakRef::upgrade)
            .is_some_and(|context| context.settings_data().preferences.smooth_wheel_scrolling)
}

/// Whether `widget` has a controller of this name.
fn has_controller(widget: &gtk::Widget, name: &str) -> bool {
    widget
        .observe_controllers()
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|controller| controller.downcast::<gtk::EventController>().ok())
        .any(|controller| controller.name().as_deref() == Some(name))
}

fn follow_window(window: &gtk::Window) {
    if has_controller(window.upcast_ref(), WATCH) {
        return;
    }
    watch(window.upcast_ref());
    window.connect_focus_widget_notify(|window| {
        let focus = GtkWindowExt::focus(window);
        let popover = focus.and_then(|focus| focus.ancestor(gtk::Popover::static_type()));
        if let Some(popover) = popover.filter(|popover| !has_controller(popover, WATCH)) {
            watch(&popover);
        }
    });
}

/// Readies the scrolled areas of `native`, a window or a popover, under the
/// pointer when the wheel turns, before it reaches them.
fn watch(native: &gtk::Widget) {
    let watch = gtk::EventControllerLegacy::new();
    watch.set_name(Some(WATCH));
    watch.set_propagation_phase(gtk::PropagationPhase::Capture);
    watch.connect_event(|watch, event| {
        if event.event_type() == gdk::EventType::Scroll && watch.widget().is_some_and(|at| glides_in(&at)) {
            let mut widget = widget_under(event);
            while let Some(current) = widget {
                if let Some(scroller) = current.downcast_ref::<gtk::ScrolledWindow>() {
                    glider_of(scroller);
                }
                widget = current.parent();
            }
        }
        glib::Propagation::Proceed
    });
    native.add_controller(watch);
}

/// What is under the pointer of `event`.
fn widget_under(event: &gdk::Event) -> Option<gtk::Widget> {
    let surface = event.surface()?;
    let native = gtk::Native::for_surface(&surface)?;
    // GDK knows no place for a wheel event. X11 answers only for the seat's
    // pointer: asked for the mouse the event names, it ends the app.
    let (x, y, _) = surface.device_position(&event.seat()?.pointer()?)?;
    let (left, top) = native.surface_transform();
    native.pick(x - left, y - top, gtk::PickFlags::DEFAULT)
}

/// Moves `scroller` on by `notches` for a wheel event that GTK sent
/// elsewhere, as [`Glider::turned`] does; whether it did.
pub(crate) fn turn(scroller: &gtk::ScrolledWindow, event: &gdk::ScrollEvent) -> bool {
    let delta = match event.direction() {
        gdk::ScrollDirection::Up => -1.0,
        gdk::ScrollDirection::Down => 1.0,
        _ => return false,
    };
    glides_in(scroller)
        && glider_of(scroller)
            .is_some_and(|glider| glider.turned(event.direction(), delta, event.time()).is_stop())
}

thread_local! {
    /// The gliders there are, by their area.
    static GLIDERS: RefCell<Vec<(glib::WeakRef<gtk::ScrolledWindow>, Rc<Glider>)>> =
        const { RefCell::new(Vec::new()) };
}

/// What glides `scroller`, made when it is first asked for; `None` for a
/// list that scrolls by rows.
fn glider_of(scroller: &gtk::ScrolledWindow) -> Option<Rc<Glider>> {
    if has_controller(scroller.upcast_ref(), ROW_WHEEL) {
        return None;
    }
    let known = GLIDERS.with_borrow_mut(|gliders| {
        gliders.retain(|(area, _)| area.upgrade().is_some());
        let mut known = gliders.iter();
        known
            .find(|(area, _)| area.upgrade().as_ref() == Some(scroller))
            .map(|(_, glider)| Rc::clone(glider))
    });
    Some(known.unwrap_or_else(|| {
        let glider = Glider::add_to(scroller);
        GLIDERS.with_borrow_mut(|gliders| gliders.push((scroller.downgrade(), Rc::clone(&glider))));
        glider
    }))
}

/// A scrolled area on its way.
#[derive(Debug)]
struct Glide {
    adjustment: gtk::Adjustment,
    /// The place it goes to, and the one it is at.
    goal: f64,
    at: f64,
    /// `None` until the first frame after a notch.
    pace: Option<Pace>,
    /// Tell of others moving the area, and of a frame having been drawn.
    handlers: Vec<(glib::Object, glib::SignalHandlerId)>,
}

/// Glides one scrolled area.
#[derive(Debug)]
struct Glider {
    scroller: glib::WeakRef<gtk::ScrolledWindow>,
    glide: RefCell<Option<Glide>>,
    /// When the wheel last turned by a part of a notch.
    last_fine: Cell<Option<u32>>,
    /// Whether a frame callback runs.
    runs: Cell<bool>,
    /// Whether this moves the area right now, and whether GTK is yet to lay
    /// it out after that.
    moves: Cell<bool>,
    lays_out: Cell<bool>,
}

/// The place of `adjustment` nearest to `place`.
fn within(adjustment: &gtk::Adjustment, place: f64) -> f64 {
    let last = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
    place.clamp(adjustment.lower(), last)
}

/// Where a turn of `way` pixels goes from `at`, on the way to `goal`: on
/// from the goal, or, when that would still lie the other way, from here.
fn next_goal(at: f64, goal: f64, way: f64) -> f64 {
    let next = goal + way;
    if (next - at) * way > 0.0 {
        next
    } else {
        at + way
    }
}

/// Whether what `scroller` scrolls is a list that GTK keeps at whole pixels
/// (`gtk_list_base_get_adjustment_values`): it drops the fraction after
/// each jump, so the goal does after each notch and both end at the same
/// place.
fn keeps_whole_pixels(scroller: &gtk::ScrolledWindow) -> bool {
    scroller
        .child()
        .is_some_and(|child| child.is::<gtk::ListBase>() || child.is::<gtk::ColumnView>())
}

/// The place `part` of the way from `at` to `goal`: a whole pixel, which
/// keeps text sharp, but never past the goal nor back.
fn part_of_the_way(at: f64, goal: f64, part: f64) -> f64 {
    let place = at + (goal - at) * part;
    if goal > at {
        place.floor().max(at)
    } else {
        place.ceil().min(at)
    }
}

impl Glider {
    fn add_to(scroller: &gtk::ScrolledWindow) -> Rc<Self> {
        let glider = Rc::new(Self {
            scroller: scroller.downgrade(),
            glide: RefCell::new(None),
            last_fine: Cell::new(None),
            runs: Cell::new(false),
            moves: Cell::new(false),
            lays_out: Cell::new(false),
        });
        // What is pressed is what is under the pointer, and nothing moves
        // the area afterwards.
        let used = gtk::EventControllerLegacy::new();
        used.set_propagation_phase(gtk::PropagationPhase::Capture);
        used.connect_event(glib::clone!(
            #[weak]
            glider,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, event| {
                if matches!(
                    event.event_type(),
                    gdk::EventType::ButtonPress | gdk::EventType::KeyPress | gdk::EventType::TouchBegin
                ) {
                    glider.stop();
                }
                glib::Propagation::Proceed
            }
        ));
        scroller.add_controller(used);
        // Added after GTK's own, it hears of the wheel first, and what it
        // leaves alone goes on to GTK's.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_name(Some(GLIDE));
        wheel.connect_scroll(glib::clone!(
            #[weak]
            glider,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |wheel, _, delta| {
                let keys = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
                let event = wheel
                    .current_event()
                    .and_then(|event| event.downcast::<gdk::ScrollEvent>().ok());
                match event {
                    Some(event) if !wheel.current_event_state().intersects(keys) => {
                        glider.turned(event.direction(), delta, event.time())
                    }
                    _ => {
                        glider.stop();
                        glib::Propagation::Proceed
                    }
                }
            }
        ));
        scroller.add_controller(wheel);
        glider
    }

    /// The wheel turned by `delta` notches at `time`.
    fn turned(self: &Rc<Self>, direction: gdk::ScrollDirection, delta: f64, time: u32) -> glib::Propagation {
        let Some(scroller) = self.scroller.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let adjustment = scroller.vadjustment();
        let scrolls = scroller.vscrollbar_policy() != gtk::PolicyType::Never
            && adjustment.upper() - adjustment.lower() > adjustment.page_size();
        if delta == 0.0 || !scrolls {
            return glib::Propagation::Proceed;
        }
        let since_fine = self.last_fine.get().map(|last| time.wrapping_sub(last));
        let turn = turn_of(direction, delta, since_fine);
        if let Turn::Fine(_) = turn {
            self.last_fine.set(Some(time));
        }
        let Turn::Notches(notches) = turn else {
            self.stop();
            return glib::Propagation::Proceed;
        };
        self.last_fine.set(None);
        if !glides_in(&scroller) {
            self.stop();
            return glib::Propagation::Proceed;
        }
        // GTK's own distance for a notch (`get_wheel_detent_scroll_step`).
        let way = notches * adjustment.page_size().powf(2.0 / 3.0);
        self.go_on(&scroller, adjustment, way);
        glib::Propagation::Stop
    }

    /// Goes `way` pixels further than it does already.
    fn go_on(self: &Rc<Self>, scroller: &gtk::ScrolledWindow, adjustment: gtk::Adjustment, way: f64) {
        let same = self
            .glide
            .borrow()
            .as_ref()
            .map(|glide| glide.adjustment == adjustment);
        if same == Some(false) {
            self.stop();
        }
        let whole = keeps_whole_pixels(scroller);
        let place = |place: f64| within(&adjustment, if whole { place.floor() } else { place });
        if let Some(glide) = self.glide.borrow_mut().as_mut() {
            glide.goal = place(next_goal(glide.at, glide.goal, way));
            glide.pace = None;
            return;
        }
        let at = adjustment.value();
        let goal = place(at + way);
        if (goal - at).abs() < f64::EPSILON {
            return;
        }
        let handlers = self.watch_others(scroller, &adjustment);
        self.glide.replace(Some(Glide {
            adjustment,
            goal,
            at,
            pace: None,
            handlers,
        }));
        if !self.runs.replace(true) {
            let glider = Rc::clone(self);
            scroller.add_tick_callback(move |scroller, clock| {
                let goes_on = glider.step(scroller, clock);
                glider.runs.set(goes_on);
                if goes_on {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }
    }

    /// The next part of the way, before GTK lays the frame out; whether
    /// another is to follow.
    fn step(&self, scroller: &gtk::ScrolledWindow, clock: &gdk::FrameClock) -> bool {
        let next = self.glide.borrow_mut().as_mut().and_then(|glide| {
            if !scroller.is_mapped() || scroller.vadjustment() != glide.adjustment {
                return None;
            }
            let pace = glide.pace.get_or_insert_with(|| Pace::from_now(clock));
            let now = clock.frame_time();
            let goal = within(&glide.adjustment, glide.goal);
            let part = pace.step(now);
            let arrives = pace.is_over(now) || (goal - glide.at).abs() <= SLACK || !glides_in(scroller);
            let place = if arrives {
                goal
            } else {
                part_of_the_way(glide.at, goal, part)
            };
            glide.at = place;
            Some((glide.adjustment.clone(), place, arrives))
        });
        let Some((adjustment, place, arrives)) = next else {
            self.stop();
            return false;
        };
        self.moves.set(true);
        self.lays_out.set(true);
        adjustment.set_value(place);
        self.moves.set(false);
        if arrives {
            self.stop();
        }
        !arrives && self.glide.borrow().is_some()
    }

    /// Ends a glide where the area is.
    fn stop(&self) {
        let glide = self.glide.borrow_mut().take();
        for (object, handler) in glide.into_iter().flat_map(|glide| glide.handlers) {
            object.disconnect(handler);
        }
    }

    /// Ends the glide when something else moves the area, as the scroll bar
    /// or another page does. A list that finds, as it lays out, that rows
    /// above are longer than it took them for moves its place too: the goal
    /// moves along.
    fn watch_others(
        self: &Rc<Self>,
        scroller: &gtk::ScrolledWindow,
        adjustment: &gtk::Adjustment,
    ) -> Vec<(glib::Object, glib::SignalHandlerId)> {
        self.lays_out.set(false);
        let moved = adjustment.connect_value_changed(glib::clone!(
            #[weak(rename_to = glider)]
            self,
            move |adjustment| {
                if glider.moves.get() {
                    return;
                }
                if !glider.lays_out.get() {
                    glider.stop();
                } else if let Some(glide) = glider.glide.borrow_mut().as_mut() {
                    glide.goal += adjustment.value() - glide.at;
                    glide.at = adjustment.value();
                }
            }
        ));
        let mut handlers = vec![(adjustment.clone().upcast(), moved)];
        if let Some(clock) = scroller.frame_clock() {
            let drawn = clock.connect_after_paint(glib::clone!(
                #[weak(rename_to = glider)]
                self,
                move |_| glider.lays_out.set(false)
            ));
            handlers.push((clock.upcast(), drawn));
        }
        handlers
    }
}

#[cfg(test)]
mod tests {
    use super::{next_goal, part_of_the_way};

    /// Notches on the way add up; one back goes to where the jump would be
    /// if that lies behind, else it turns round from here.
    ///
    /// parity: VIEW-078
    #[test]
    fn notches_add_up_and_one_back_turns_round_at_once() {
        let near = |place: f64, want: f64| assert!((place - want).abs() < 1e-9, "{place}");
        near(next_goal(20.0, 60.0, 60.0), 120.0);
        near(next_goal(20.0, 60.0, -60.0), 0.0);
        near(next_goal(20.0, 300.0, -60.0), -40.0);
    }

    /// A part of the way ends on a whole pixel, never past the goal or
    /// behind where the area is.
    #[test]
    fn a_part_of_the_way_stays_on_the_way() {
        let near = |place: f64, want: f64| assert!((place - want).abs() < 1e-9, "{place}");
        near(part_of_the_way(0.0, 64.66, 0.5), 32.0);
        near(part_of_the_way(64.0, 64.66, 0.9), 64.0);
        near(part_of_the_way(10.5, 64.66, 0.0), 10.5);
        near(part_of_the_way(70.0, 5.34, 0.99), 6.0);
    }
}
