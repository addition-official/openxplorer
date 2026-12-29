// SPDX-License-Identifier: AGPL-3.0-only
//! The parts of the window that take dropped files (DND-011, DND-014,
//! DND-016, DND-025, DND-028, TAB-018): each zone's drop target, which
//! asks [`spot`] where a drop at a point goes, [`highlight`] to show it,
//! [`label`] to say on the drag icon what a release would do, and
//! [`autoscroll`] to scroll a zone the drag hovers near the edge of. As in
//! Windows Explorer, a folder a drag stays over never opens (DND-021).
//!
//! Ports `publishFileDragLayout` and `showFileDropHint` of
//! `v2.0.0:desktop/ui/app.js`. The web app published rectangles for the native
//! side to hit-test; here each part answers for a point itself, in its
//! own coordinates at its real size, so scaling and clipping need no
//! arithmetic.

mod autoscroll;
mod highlight;
mod label;
mod spot;
#[cfg(test)]
mod tests;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

pub(in crate::window) use autoscroll::{scroll_step, DragScroll, TICK as SCROLL_TICK};
pub(super) use label::dragged_from_recycle_bin;
pub(in crate::window) use label::DropLabels;

use spot::DropSpot;

use ox_core::location::is_archive_location;

use super::action::OfferedDrop;
use crate::window::file_drag::DraggedItems;
use crate::window::BrowserWindow;

/// Why an archive that may not be changed takes no drop, opened like a
/// folder or in the file list, in the words of its disabled Paste.
const ARCHIVE_IS_READ_ONLY: &str =
    crate::i18n::message_id("An archive is read-only. Extract it to add items.");

/// A part of the window that takes dropped files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropZone {
    /// A folder view.
    FolderView,
    /// The sidebar.
    Sidebar,
    /// The breadcrumbs.
    Breadcrumbs,
    /// The tabs.
    Tabs,
    /// A crumb's subfolder menu a drag opened (NAV-021).
    CrumbMenu,
    /// The navigation pane's folder tree (SIDE-028).
    FolderTree,
}

/// The formats a file drop target takes: this process's own dragged
/// items, and every format GTK reads a file list from.
fn file_drop_formats() -> gdk::ContentFormats {
    gdk::ContentFormatsBuilder::new()
        .add_type(DraggedItems::static_type())
        .add_type(gdk::FileList::static_type())
        .build()
        .union_deserialize_mime_types()
}

/// Every action a drop may run.
fn every_action() -> gdk::DragAction {
    gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK | gdk::DragAction::ASK
}

impl BrowserWindow {
    /// Lets `widget`, the window's `zone`, take dropped files.
    pub(in crate::window) fn attach_file_drop_zone(&self, widget: &impl IsA<gtk::Widget>, zone: DropZone) {
        let target = gtk::DropTargetAsync::new(Some(file_drop_formats()), every_action());
        let hover = glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |target: &gtk::DropTargetAsync, drop: &gdk::Drop, x: f64, y: f64| {
                window.hover_drop(zone, target, drop, x, y)
            }
        );
        target.connect_drag_enter(hover.clone());
        target.connect_drag_motion(hover);
        target.connect_drag_leave(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _| window.leave_drop_zone(zone)
        ));
        target.connect_drop(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            false,
            move |target, drop, x, y| window.take_drop(zone, target, drop, x, y)
        ));
        widget.add_controller(target);
    }

    /// A drag moves over `zone`: highlights where a drop would go and
    /// returns the action it would run, or none.
    fn hover_drop(
        &self,
        zone: DropZone,
        target: &gtk::DropTargetAsync,
        drop: &impl OfferedDrop,
        x: f64,
        y: f64,
    ) -> gdk::DragAction {
        if zone == DropZone::FolderView {
            // A drag over the other pane of a split tab makes it active,
            // so the drop goes where any drop on a folder view goes.
            let side = target.widget().and_then(|widget| self.side_holding(&widget));
            if let Some(side) = side {
                self.activate_pane(side);
            }
        }
        let spot = target
            .widget()
            .and_then(|widget| self.hover_drop_at(zone, &widget, x, y));
        match zone {
            DropZone::Breadcrumbs => {
                self.keep_drag_crumb_menu();
                self.open_subfolders_after_hover(x, y);
            }
            DropZone::CrumbMenu => self.keep_drag_crumb_menu(),
            DropZone::Sidebar => {
                self.close_drag_crumb_menu();
                self.hover_sidebar_during_drag(Some(y));
            }
            DropZone::FolderTree => {
                self.close_drag_crumb_menu();
                let position = self.folder_tree().folder_at(y).map(|(position, _)| position);
                self.folder_tree().expand_after_drag_hover(position);
            }
            DropZone::FolderView | DropZone::Tabs => self.close_drag_crumb_menu(),
        }
        // Asked at every motion, even where nothing takes the drop, so the
        // first offer is remembered as the drag reaches the window.
        if spot.is_none() && zone == DropZone::FolderView {
            let over_archive = target
                .widget()
                .is_some_and(|widget| self.is_over_read_only_archive(&widget, x, y));
            self.explain_refused_drop(drop, over_archive);
        }
        // Asked even where nothing takes the drop: see above.
        let anywhere = self.drop_run(drop);
        let run = spot
            .as_ref()
            .map_or(anywhere, |spot| self.drop_run_into(drop, &spot.destination()));
        // No highlight means no drop, so a refused one shows none.
        let spot = spot.filter(|_| run.is_some());
        if spot.is_none() {
            self.show_drop_spot(zone, None);
        }
        self.show_drop_label(drop, spot.as_ref(), run);
        spot.and(run)
            .map_or_else(gdk::DragAction::empty, |run| run.protocol_action(drop.offered()))
    }

    /// A drag is at (`x`, `y`) of `widget`, the window's `zone`: scrolls
    /// the zone near its edge, and highlights where a drop would go.
    fn hover_drop_at(&self, zone: DropZone, widget: &gtk::Widget, x: f64, y: f64) -> Option<DropSpot> {
        if matches!(
            zone,
            DropZone::FolderView | DropZone::Sidebar | DropZone::FolderTree
        ) {
            self.scroll_drag_near_edge(widget, y);
        }
        let spot = self.drop_spot(zone, widget, x, y);
        self.show_drop_spot(zone, spot.as_ref());
        spot
    }

    /// The drag left `zone`, or dropped there: its highlight and any
    /// scrolling stop, and what was learnt about programs under it is
    /// forgotten, as they may change before the next drag.
    fn leave_drop_zone(&self, zone: DropZone) {
        self.show_drop_spot(zone, None);
        self.hide_drop_label();
        self.stop_drag_scroll();
        match zone {
            DropZone::FolderView => self.forget_program_checks(),
            DropZone::Breadcrumbs => self.leave_crumbs_during_drag(),
            DropZone::CrumbMenu => self.close_drag_crumb_menu(),
            DropZone::Sidebar => self.hover_sidebar_during_drag(None),
            DropZone::FolderTree => self.folder_tree().expand_after_drag_hover(None),
            // GTK can leave its own drop outline on the strip after a drop,
            // a thin line behind every tab but the one in front. The tab
            // under the drag has the strip's own highlight instead.
            DropZone::Tabs => self.tab_strip().unset_state_flags(gtk::StateFlags::DROP_ACTIVE),
        }
    }

    /// Takes `drop` at (`x`, `y`) of `zone`: finds where it goes, then
    /// reads its items and sends them there once the handler returned.
    fn take_drop(
        &self,
        zone: DropZone,
        target: &gtk::DropTargetAsync,
        drop: &gdk::Drop,
        x: f64,
        y: f64,
    ) -> bool {
        let Some(widget) = target.widget() else {
            return false;
        };
        let spot = self.drop_spot(zone, &widget, x, y);
        self.leave_drop_zone(zone);
        self.close_drag_crumb_menu();
        let Some(spot) = spot else {
            return false;
        };
        let Some(run) = self.drop_run_into(drop, &spot.destination()) else {
            return false;
        };
        if let Err(refusal) = self.check_ready() {
            self.show_message(&refusal.to_string());
            return false;
        }
        self.remember_drop_point(&widget, x, y);
        let destination = spot.destination();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[strong]
            drop,
            async move {
                window.receive_drop(drop, destination, run).await;
            }
        ));
        true
    }

    /// Whether the item at (`x`, `y`) of the folder view `widget` is an
    /// archive that may not be changed, which takes no drop.
    fn is_over_read_only_archive(&self, widget: &gtk::Widget, x: f64, y: f64) -> bool {
        self.folder_pane()
            .owners()
            .position_at(widget, x, y)
            .is_some_and(|position| self.is_read_only_archive(position))
    }

    /// Says once per drag why an archive that may not be changed takes no
    /// drop (ARC-026): the one the folder view shows, or, when
    /// `over_archive`, one in the list under the pointer. Windows adds
    /// dropped items to a zipped folder, so nothing happening would look
    /// like a fault, and GTK delivers no drop to a place that takes none,
    /// so the window says it while the drag hovers. A drag of the shown
    /// archive's own items, which starts over it, says nothing.
    fn explain_refused_drop(&self, drop: &impl OfferedDrop, over_archive: bool) {
        let shows_zip = self.current_uri().is_some_and(|uri| {
            is_archive_location(&uri) && !crate::window::archive_edit::is_editable_archive_folder(&uri)
        });
        let refuses = over_archive || (shows_zip && !drop.carries_archive_items());
        if !refuses {
            return;
        }
        let identity = drop.identity();
        let said = self
            .imp()
            .explained_drop
            .replace(Some(identity.downgrade()))
            .and_then(|said| said.upgrade());
        if said.as_ref() != Some(&identity) {
            self.show_message(ox_core::i18n::gettext_static(ARCHIVE_IS_READ_ONLY));
        }
    }

    /// A drag is at `y` of the sidebar's list, or left it with `None`: a
    /// collapsed section held under it expands.
    pub(in crate::window) fn hover_sidebar_during_drag(&self, y: Option<f64>) {
        self.sidebar().expand_after_drag_hover(y);
    }

    /// Keeps where a drop happened, in the folder pane's coordinates, for
    /// the drop menu.
    fn remember_drop_point(&self, widget: &gtk::Widget, x: f64, y: f64) {
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let point = graphene::Point::new(x as f32, y as f32);
        let in_pane = widget.compute_point(self.folder_pane(), &point).unwrap_or(point);
        self.imp()
            .drop_point
            .set((f64::from(in_pane.x()), f64::from(in_pane.y())));
    }
}
