// SPDX-License-Identifier: AGPL-3.0-only
//! Shows the browser window's one dialog that is a [`DialogFrame`] by
//! itself: Extract, Create archive, Bulk rename, Restore a copy, result
//! messages.
//!
//! Ports `#modal-layer`, `showModal` and `closeModal` of
//! `v2.0.0:desktop/ui/app.js`. As Windows' dialogs, the frame is in a
//! window of its own, which its title bar moves anywhere and which blocks
//! only the window it belongs to ([`DialogLayer::present`]).
//!
//! An Open or Save dialog's own question stays inside that window
//! ([`DialogLayer::present_inside`]): a separate modal window that opened
//! behind it, or on another screen, left the dialog with nothing to press.
//! It is centred on the layer, at most the window's width less 30 pixels
//! (`calc(100vw - 30px)`); nothing is dimmed, and the content under it
//! takes neither clicks nor keyboard focus.
//!
//! Escape dismisses the dialog in both (ACC-004). Properties is not shown
//! here: it is a window of its own ([`crate::properties::PropertiesWindow`]).

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::DialogFrame;

/// The space the layer keeps around a dialog on each side
/// (`.modal-layer{padding:25px}`, and `calc(100vw - 30px)` for the width).
const LAYER_MARGIN: i32 = 15;

mod imp {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{DialogFrame, LAYER_MARGIN};

    /// Private state of [`super::DialogLayer`].
    #[derive(Debug, Default)]
    pub(crate) struct DialogLayer {
        /// The content under the layer, which must not take focus while a
        /// dialog is shown.
        pub(super) content: glib::WeakRef<gtk::Widget>,
        /// The dialog shown, if any.
        pub(super) shown: RefCell<Option<DialogFrame>>,
        /// The window that holds the dialog shown, unless it is on the
        /// layer.
        pub(super) host: RefCell<Option<gtk::Window>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DialogLayer {
        const NAME: &'static str = "OxDialogLayer";
        type Type = super::DialogLayer;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("ox-dialog-layer");
        }
    }

    impl ObjectImpl for DialogLayer {
        fn constructed(&self) {
            self.parent_constructed();
            let layer = self.obj();
            layer.set_visible(false);
            layer.add_controller(super::escape_dismisses());
        }

        fn dispose(&self) {
            let frame = self.shown.take();
            if let Some(host) = self.host.take() {
                host.destroy();
            } else if let Some(frame) = frame {
                frame.unparent();
            }
        }
    }

    impl WidgetImpl for DialogLayer {
        /// The layer never asks for room: it lies over the window's
        /// content and takes the size of it.
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        /// Centres the dialog, at most its preferred width and the room
        /// the layer has, and at most as tall as that room.
        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(frame) = self
                .shown
                .borrow()
                .clone()
                .filter(|_| self.host.borrow().is_none())
            else {
                return;
            };
            let room_width = (width - 2 * LAYER_MARGIN).max(1);
            let room_height = (height - 2 * LAYER_MARGIN).max(1);
            let minimum_width = frame.measure(gtk::Orientation::Horizontal, -1).0;
            let frame_width = frame.wanted_width().min(room_width).max(minimum_width);
            let natural_height = frame.measure(gtk::Orientation::Vertical, frame_width).1;
            let frame_height = natural_height.min(room_height);
            let x = (width - frame_width) / 2;
            let y = (height - frame_height) / 2;
            let area = gtk::Allocation::new(x, y, frame_width, frame_height);
            frame.size_allocate(&area, -1);
        }
    }
}

glib::wrapper! {
    /// Shows one dialog of its window at a time.
    pub(crate) struct DialogLayer(ObjectSubclass<imp::DialogLayer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DialogLayer {
    /// Puts a new layer over the content of `window`, under its title bar.
    ///
    /// The window's child moves into an overlay whose overlay child is the
    /// layer, so the layer covers exactly the window's content.
    pub(crate) fn install_over(window: &impl IsA<gtk::Window>) -> Self {
        let layer: Self = glib::Object::new();
        let overlay = gtk::Overlay::new();
        if let Some(content) = window.child() {
            window.set_child(None::<&gtk::Widget>);
            overlay.set_child(Some(&content));
            layer.imp().content.set(Some(&content));
        }
        overlay.add_overlay(&layer);
        window.set_child(Some(&overlay));
        layer
    }

    /// Shows `frame` in a window of its own over `parent`, in place of the
    /// dialog shown now, which is withdrawn without closing, and moves
    /// keyboard focus into it.
    pub(crate) fn present(&self, frame: &DialogFrame, parent: &impl IsA<gtk::Window>) {
        self.withdraw();
        let host = host_window(frame, parent);
        frame.set_layer(Some(self));
        self.imp().shown.replace(Some(frame.clone()));
        self.imp().host.replace(Some(host.clone()));
        host.present();
        // Its first field has the keyboard, with the text selected, as in
        // [`super::Dialog::open`]; a message's button without one.
        let field = crate::window::widget_tree::descendants::<gtk::Entry>(frame)
            .into_iter()
            .find(|field| WidgetExt::is_visible(field) && field.is_sensitive());
        match field {
            Some(field) => {
                field.grab_focus();
            }
            None => {
                frame.child_focus(gtk::DirectionType::TabForward);
            }
        }
    }

    /// Shows `frame` inside the window, in place of the dialog shown now,
    /// which is withdrawn without closing, and moves keyboard focus into
    /// it.
    pub(crate) fn present_inside(&self, frame: &DialogFrame) {
        self.withdraw();
        frame.set_layer(Some(self));
        frame.set_parent(self);
        self.imp().shown.replace(Some(frame.clone()));
        self.set_content_available(false);
        self.set_visible(true);
        frame.child_focus(gtk::DirectionType::TabForward);
    }

    /// Takes the dialog shown off the layer without closing it, so it can
    /// be shown again, and hides the layer. `None` when none is shown.
    pub(crate) fn withdraw(&self) -> Option<DialogFrame> {
        let frame = self.imp().shown.take()?;
        frame.set_layer(None);
        if let Some(host) = self.imp().host.take() {
            if let Some(handle) = host.child().and_downcast::<gtk::WindowHandle>() {
                handle.set_child(None::<&gtk::Widget>);
            }
            host.destroy();
            return Some(frame);
        }
        frame.unparent();
        self.set_visible(false);
        self.set_content_available(true);
        Some(frame)
    }

    /// The dialog shown, if any.
    pub(crate) fn shown(&self) -> Option<DialogFrame> {
        self.imp().shown.borrow().clone()
    }

    /// Lets the content under the layer take focus again, or not.
    fn set_content_available(&self, available: bool) {
        if let Some(content) = self.imp().content.upgrade() {
            content.set_can_focus(available);
            content.set_can_target(available);
        }
    }
}

/// A window for `frame` over `parent`, as [`super::Dialog`] is one: modal
/// to `parent`'s window group alone, moved by the title bar, never taller
/// than `parent`. Escape and closing it dismiss the frame.
fn host_window(frame: &DialogFrame, parent: &impl IsA<gtk::Window>) -> gtk::Window {
    frame.set_accessible_role(gtk::AccessibleRole::Group);
    let host = gtk::Window::builder()
        .title(frame.caption())
        .transient_for(parent)
        .modal(true)
        .resizable(false)
        .destroy_with_parent(true)
        .titlebar(&gtk::Box::builder().visible(false).build())
        .accessible_role(gtk::AccessibleRole::Dialog)
        .default_width(frame.width().pixels().unwrap_or(-1))
        .child(&gtk::WindowHandle::builder().child(frame).build())
        .build();
    // Added, not set: GTK marks the window's own frame with classes too.
    host.add_css_class("ox");
    host.add_css_class("ox-dialog");
    host.add_css_class("ox-popup");
    host.update_relation(&[gtk::accessible::Relation::LabelledBy(&[frame
        .title_label()
        .upcast_ref()])]);
    crate::window::follow_text_size_keys(&host);
    host.add_controller(crate::modal::escape_closes());
    host.add_controller(crate::modal::f4_shows_a_list());
    crate::modal::tab_goes_round(&host);
    host.connect_realize(glib::clone!(
        #[weak]
        frame,
        move |host| crate::modal::fit_to_parent(host, &frame.scroller())
    ));
    host.connect_close_request(glib::clone!(
        #[weak]
        frame,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_| {
            // Closing the frame takes this window away.
            frame.close();
            glib::Propagation::Stop
        }
    ));
    host
}

/// Escape dismisses the dialog shown (`Escape` in `showModal`'s keydown).
fn escape_dismisses() -> gtk::ShortcutController {
    crate::modal::on_escape(|widget| {
        let layer = widget
            .downcast_ref::<DialogLayer>()
            .expect("the Escape shortcut belongs to a dialog layer");
        let Some(frame) = layer.shown() else {
            return glib::Propagation::Proceed;
        };
        frame.close();
        glib::Propagation::Stop
    })
}
