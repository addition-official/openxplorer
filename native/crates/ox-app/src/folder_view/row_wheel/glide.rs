// SPDX-License-Identifier: AGPL-3.0-only
//! "Smooth scrolling with the mouse wheel" (VIEW-078): a notch goes to the
//! same line as the jump, but the view glides there.
//!
//! The glide knows the line it goes to, not a distance: at every frame it
//! looks where that line is by now and goes a part of the way that is left,
//! so rows GTK measures only on the way change nothing about where it ends.
//! A notch meanwhile moves that line on and starts the time again from
//! where the view is, so quick notches add up without the view falling
//! behind by more than one glide.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

use super::{extent, long_line_way, margin_of, target, Meets, RowWheel, Seen, Target, WheelView, SLACK};

/// How long a glide takes after the last notch, in microseconds.
const DURATION: i64 = 150_000;

/// A frame of a screen whose rate is not known, in microseconds.
const USUAL_FRAME: i64 = 16_667;

/// How long after a glide GTK may still take a press for an item that has
/// gone by, in microseconds.
const JUST_NOW: i64 = 100_000;

/// Where a glide goes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Goal {
    /// The view's line of this number starts at the edge; 0 and less is the
    /// very top.
    Line(i64),
    /// So many pixels on: the view shows less than one line.
    By(f64),
    /// The line that starts about so many pixels on: items came or went on
    /// the way, so its number is another one now.
    Near(f64),
}

/// How much of a glide's way is gone by when.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pace {
    /// When it started, by the frame clock.
    started: i64,
    /// How much of the way was gone at the last frame, from 0 to 1.
    gone: f64,
}

impl Pace {
    fn new(started: i64) -> Self {
        Self { started, gone: 0.0 }
    }

    /// A glide that sets off in the frame `clock` is at: as if from the
    /// frame before, so the view moves in this one already.
    pub(crate) fn from_now(clock: &gdk::FrameClock) -> Self {
        let now = clock.frame_time();
        let (frame, _) = clock.refresh_info(now);
        Self::new(now - if frame > 0 { frame } else { USUAL_FRAME })
    }

    /// Whether its time is over at `now`.
    pub(crate) fn is_over(&self, now: i64) -> bool {
        now - self.started >= DURATION
    }

    /// The part of the way still left to go in the frame at `now`: fast at
    /// first, then slower.
    pub(crate) fn step(&mut self, now: i64) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "a glide is a fraction of a second")]
        let time = ((now - self.started) as f64 / DURATION as f64).clamp(0.0, 1.0);
        let gone = 1.0 - (1.0 - time).powi(3);
        let left = 1.0 - self.gone;
        let part = if left <= f64::EPSILON {
            1.0
        } else {
            ((gone - self.gone) / left).clamp(0.0, 1.0)
        };
        self.gone = self.gone.max(gone);
        part
    }
}

/// A view on its way.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Glide {
    goal: Goal,
    /// The lines a notch moves here.
    per_notch: i64,
    pace: Pace,
    /// How many pixels were left at the last frame.
    left: f64,
}

impl Glide {
    fn new(goal: Goal, per_notch: i64, pace: Pace) -> Self {
        Self {
            goal,
            per_notch,
            pace,
            left: 0.0,
        }
    }

    /// The goal after `notches` more, on or back: `way_to` says how far a
    /// goal is, positive further down. `None` when that would still lie the
    /// other way than the wheel turns: the view then turns round where it
    /// is.
    fn moved_on(&self, notches: f64, way_to: impl Fn(Goal) -> f64) -> Option<Goal> {
        let Goal::Line(line) = self.goal else {
            return None;
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a wheel turns a few notches at a time"
        )]
        let lines = notches as i64 * self.per_notch;
        let goal = Goal::Line((line + lines).max(0));
        (way_to(goal) * notches > 0.0).then_some(goal)
    }
}

/// The handlers that tell of others moving the view during a glide, or of
/// the frame being drawn.
#[derive(Debug)]
pub(super) struct GlideWatch(Vec<(glib::Object, glib::SignalHandlerId)>);

/// How far a view must go for its item from `start` to `end` to be at the
/// pointer's place `along`, positive further down.
fn off_the_item(along: f64, start: f64, end: f64) -> f64 {
    const INSIDE: f64 = 2.0;
    if along < start + INSIDE {
        start + INSIDE - along
    } else if along > end - INSIDE {
        end - INSIDE - along
    } else {
        0.0
    }
}

/// Ends a glide of `row_wheel` where it is as soon as a button, a key or a
/// finger is used in the view: what is pressed is what is under the
/// pointer, and nothing moves the view afterwards.
pub(super) fn stop_when_used<V: WheelView>(scroller: &gtk::ScrolledWindow, row_wheel: &Rc<RowWheel<V>>) {
    let any = gtk::EventControllerLegacy::new();
    any.set_propagation_phase(gtk::PropagationPhase::Capture);
    any.connect_event(glib::clone!(
        #[weak]
        row_wheel,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, event| {
            let uses = matches!(
                event.event_type(),
                gdk::EventType::ButtonPress | gdk::EventType::KeyPress | gdk::EventType::TouchBegin
            );
            if uses {
                row_wheel.stop();
                let press = event.downcast_ref::<gdk::ButtonEvent>();
                if press.is_some_and(|press| press.button() == gdk::BUTTON_PRIMARY) {
                    row_wheel.show_what_is_pressed(event);
                }
            }
            glib::Propagation::Proceed
        }
    ));
    scroller.add_controller(any);
}

impl Seen {
    /// How far the view's line `line` is from the edge, positive further
    /// down, where `before` lines come before those seen. One out of sight
    /// is taken for as long as most on screen.
    fn way_to(&self, line: i64, before: i64) -> f64 {
        let (Some(first), Some(last)) = (self.lines.first(), self.lines.last()) else {
            return 0.0;
        };
        if line <= 0 {
            return -self.offset;
        }
        let index = line - before;
        if let Some(there) = usize::try_from(index)
            .ok()
            .and_then(|index| self.lines.get(index))
        {
            return there.start;
        }
        let mut lengths: Vec<f64> = self.lines.iter().map(|line| line.end - line.start).collect();
        lengths.sort_by(f64::total_cmp);
        let usual = lengths[lengths.len() / 2];
        #[expect(clippy::cast_precision_loss, reason = "a wheel goes a few hundred lines on")]
        let lines = |lines: i64| lines as f64 * usual;
        if index < 0 {
            first.start + lines(index)
        } else {
            let known = i64::try_from(self.lines.len()).unwrap_or(i64::MAX);
            last.end + lines(index - known)
        }
    }
}

impl<V: WheelView> RowWheel<V> {
    /// Whether the view is on its way.
    pub(super) fn is_gliding(&self) -> bool {
        self.glide.borrow().is_some()
    }

    /// Ends a glide where the view is, and forgets notches not carried out.
    pub(super) fn stop(&self) {
        self.notches.set(0.0);
        self.end_glide();
    }

    /// Puts the item GTK takes a press for under the pointer. GTK sends a
    /// press to what it last found there, which it looks up a frame after it
    /// laid the view out: in a view that moves that is an item which has
    /// just gone by, some pixels off. The view goes back by those, so the
    /// item taken is the one the pointer is on.
    fn show_what_is_pressed(&self, event: &gdk::Event) {
        let now = glib::monotonic_time();
        if now - self.glided_at.get() > JUST_NOW {
            return;
        }
        let place = || {
            let area = self.view.area()?;
            let native = area.native()?;
            let (x, y) = event.position()?;
            let (left, top) = native.surface_transform();
            #[expect(clippy::cast_possible_truncation, reason = "a place in a window")]
            let point = graphene::Point::new((x - left) as f32, (y - top) as f32);
            let point = native.compute_point(&area, &point)?;
            let seen = self.look(&area)?;
            let items = self.view.items().into_iter();
            // GTK marks what it sends the press to, and all around it.
            let mut taken = items.filter(|item| {
                item.is_child_visible() && item.state_flags().contains(gtk::StateFlags::ACTIVE)
            });
            let item = taken.next()?;
            let sideways = self.view.is_sideways();
            let bounds = item.compute_bounds(&area)?;
            let (start, end) = extent(&bounds, margin_of(&item), sideways, seen.flipped, seen.page);
            let along = f64::from(if sideways { point.x() } else { point.y() });
            let along = if seen.flipped { seen.page - along } else { along };
            Some((seen, off_the_item(along, start, end)))
        };
        if let Some((seen, off)) = place().filter(|(_, off)| *off != 0.0) {
            seen.go_to((seen.offset + off).round());
        }
    }

    fn end_glide(&self) {
        if self.glide.take().is_some() {
            self.meets.take();
        }
        if let Some(GlideWatch(handlers)) = self.watch.take() {
            for (object, handler) in handlers {
                object.disconnect(handler);
            }
        }
    }

    /// Ends a glide when something else moves the view along `adjustment`,
    /// as the scroll bar does.
    fn watch_others(self: &Rc<Self>, area: &gtk::Widget, adjustment: &gtk::Adjustment) {
        if self.watch.borrow().is_some() {
            return;
        }
        let moved = adjustment.connect_value_changed(glib::clone!(
            #[weak(rename_to = row_wheel)]
            self,
            move |_| {
                if !row_wheel.moves.get() && !row_wheel.lays_out.get() {
                    row_wheel.stop();
                }
            }
        ));
        let mut handlers = vec![(adjustment.clone().upcast(), moved)];
        if let Some(clock) = area.frame_clock() {
            let drawn = clock.connect_after_paint(glib::clone!(
                #[weak(rename_to = row_wheel)]
                self,
                move |_| row_wheel.lays_out.set(false)
            ));
            handlers.push((clock.upcast(), drawn));
        }
        self.watch.replace(Some(GlideWatch(handlers)));
    }

    /// Goes on with the glide in the frame `clock` is at, with the notches
    /// turned since the last one; whether another frame is to follow.
    pub(super) fn glide_on(self: &Rc<Self>, area: &gtk::Widget, clock: &gdk::FrameClock) -> bool {
        let notches = self.notches.take();
        self.meets.take();
        let (shows, count) = (self.view.shows(), self.view.count());
        let (showed, counted) = self.glided_in.get();
        let glide = self.glide.take().filter(|_| shows == showed);
        let Some(seen) = self.look(area).filter(|seen| !seen.lines.is_empty()) else {
            self.end_glide();
            return false;
        };
        let before = self.view.lines_before(&seen.lines).map(i64::from);
        let glide = glide.map(|mut glide| {
            if matches!(glide.goal, Goal::Line(_)) && (before.is_none() || count != counted) {
                glide.goal = Goal::Near(glide.left);
            }
            glide
        });
        let way_to = |goal: Goal| match goal {
            Goal::Line(line) => seen.way_to(line, before.unwrap_or(0)),
            Goal::By(way) | Goal::Near(way) => way,
        };
        let now = clock.frame_time();
        let glide = if notches == 0.0 {
            glide
        } else {
            let on = glide.and_then(|glide| Some((glide.moved_on(notches, way_to)?, glide.per_notch)));
            let (goal, per_notch) = on.unwrap_or_else(|| self.goal_from_here(&seen, before, notches));
            Some(Glide::new(goal, per_notch, Pace::from_now(clock)))
        };
        let Some(mut glide) = glide else {
            self.end_glide();
            return false;
        };
        let way = way_to(glide.goal).clamp(-seen.offset, (seen.furthest - seen.offset).max(0.0));
        self.moves.set(true);
        self.lays_out.set(true);
        self.glided_at.set(glib::monotonic_time());
        let goes_on = if glide.pace.is_over(now) || way.abs() <= SLACK || !self.view.glides() {
            self.arrive(area, &seen, glide.goal, before);
            false
        } else {
            let go = (way * glide.pace.step(now)).round();
            self.go_a_part(area, &seen, go);
            glide.left = way - go;
            if let Goal::By(way) | Goal::Near(way) = &mut glide.goal {
                *way = glide.left;
            }
            true
        };
        self.moves.set(false);
        if goes_on {
            self.glide.replace(Some(glide));
            self.glided_in.set((self.view.shows(), count));
            self.watch_others(area, &seen.adjustment);
        } else {
            let meets = self.meets.take();
            self.end_glide();
            self.meets.replace(meets);
        }
        goes_on
    }

    /// Where `notches` from the view's place go, as the jump does, and how
    /// many lines each moves.
    fn goal_from_here(&self, seen: &Seen, before: Option<i64>, notches: f64) -> (Goal, i64) {
        let places = seen.places();
        let most = self.view.lines_per_notch();
        let to = |notches: f64| target(&places, seen.page, notches, most);
        match (to(notches), to(notches + notches.signum())) {
            (Target::Line(line), Target::Line(next)) => {
                let goal = match before {
                    Some(before) => Goal::Line((before + line).max(0)),
                    // Only headings on screen, all alike.
                    None => Goal::Near(seen.way_to(line + 1_000_000, 1_000_000)),
                };
                (goal, (next - line).abs())
            }
            _ => (Goal::By(long_line_way(notches, seen.page)), 1),
        }
    }

    /// Moves the view `go` pixels on, still on its way.
    fn go_a_part(self: &Rc<Self>, area: &gtk::Widget, seen: &Seen, go: f64) {
        if go == 0.0 {
            return;
        }
        // A line that stays in sight says whether GTK moved the view as far,
        // or by another height of rows it only now measured.
        let stays = |line: &&super::Line| {
            let start = line.start - go;
            start > -SLACK && start < seen.page / 2.0
        };
        seen.go_to((seen.offset + go).round());
        let (offset, _) = super::offset_of(&seen.adjustment, seen.flipped);
        let went = offset - seen.offset;
        if let Some(line) = seen.lines.iter().find(stays) {
            self.meet_the_edge_once_laid_out(area, Meets::At(line.first.clone(), line.start - went));
        }
    }

    /// Ends at `goal`, as the jump does.
    fn arrive(self: &Rc<Self>, area: &gtk::Widget, seen: &Seen, goal: Goal, before: Option<i64>) {
        match goal {
            Goal::Line(line) => self.go_to_line(area, seen, line - before.unwrap_or(0)),
            Goal::By(way) => seen.go_to(seen.offset + way),
            Goal::Near(way) => {
                let nearest = seen
                    .lines
                    .iter()
                    .min_by(|one, other| (one.start - way).abs().total_cmp(&(other.start - way).abs()));
                if let Some(line) = nearest.filter(|line| (line.start - way).abs() <= line.end - line.start) {
                    seen.go_to(seen.offset + line.start);
                    self.meet_the_edge_once_laid_out(area, Meets::Start(line.first.clone()));
                } else {
                    seen.go_to(seen.offset + way);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frames of a screen that draws 60 a second.
    const FRAME: i64 = 16_667;

    /// Glides `way` pixels and returns where the view is after each frame.
    fn frames(way: f64) -> Vec<f64> {
        let mut glide = Pace::new(0);
        let mut at = 0.0;
        (1..=9)
            .map(|frame| {
                at += (way - at) * glide.step(frame * FRAME);
                at
            })
            .collect()
    }

    /// A glide ends where it goes in its time, never turns back on the way
    /// and slows down.
    ///
    /// parity: VIEW-078
    #[test]
    fn a_glide_slows_down_and_ends_in_time() {
        let places = frames(96.0);
        assert!((places[8] - 96.0).abs() < 0.1, "{places:?}");
        let mut steps = vec![places[0]];
        steps.extend(places.windows(2).map(|pair| pair[1] - pair[0]));
        assert!(steps.windows(2).all(|pair| pair[1] <= pair[0]), "{steps:?}");
        assert!(steps[0] > 20.0, "it sets off at once: {steps:?}");
        assert!(steps.iter().all(|step| *step >= 0.0));
    }

    /// A press takes the item GTK sent it to: the view goes back, or on, by
    /// what the pointer is off it.
    #[test]
    fn the_item_pressed_comes_under_the_pointer() {
        let near = |off: f64, want: f64| assert!((off - want).abs() < 1e-9, "{off}");
        near(off_the_item(300.0, 290.0, 322.0), 0.0);
        near(off_the_item(300.0, 260.0, 292.0), -10.0);
        near(off_the_item(300.0, 310.0, 342.0), 12.0);
    }

    /// Notches as fast as frames leave the view a few notches behind, not
    /// more the longer it goes on.
    ///
    /// parity: VIEW-078
    #[test]
    fn quick_notches_never_leave_the_view_far_behind() {
        let (mut at, mut goal) = (0.0, 0.0);
        let mut furthest: f64 = 0.0;
        for frame in 0..200 {
            goal += 96.0;
            let mut glide = Pace::new(frame * FRAME);
            at += (goal - at) * glide.step((frame + 1) * FRAME);
            furthest = furthest.max(goal - at);
        }
        assert!(furthest < 3.0 * 96.0, "{furthest}");
    }

    /// A notch on moves the goal on, one back turns the view round at once:
    /// to where the jump would be if that lies behind, else from here.
    ///
    /// parity: VIEW-078
    #[test]
    fn a_notch_back_turns_the_view_round_at_once() {
        let glide = Glide::new(Goal::Line(9), 3, Pace::new(0));
        // The view is at line 4.
        let left = |goal: Goal| match goal {
            #[expect(clippy::cast_precision_loss, reason = "a few lines")]
            Goal::Line(line) => (line - 4) as f64 * 32.0,
            Goal::By(way) | Goal::Near(way) => way,
        };
        assert_eq!(glide.moved_on(1.0, left), Some(Goal::Line(12)));
        assert_eq!(glide.moved_on(-2.0, left), Some(Goal::Line(3)));
        assert_eq!(glide.moved_on(-1.0, left), None, "line 6 is still ahead");
    }
}
