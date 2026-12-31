// SPDX-License-Identifier: AGPL-3.0-only
//! One dialog: its title, message, body, error line and buttons.
//!
//! Ports the box `showModal` in `v2.0.0:desktop/ui/app.js` fills (`#modal`, its
//! `h2`, `p`, body, `.modal-error` and `.modal-actions`), drawn as
//! `native/docs/ui-spec.md` §4.11 refines `.modal`. [`DialogFrame`] is a
//! widget subclass whose layout is the template
//! `resources/ui/dialog-frame.ui`; the code that opens a dialog fills its
//! body and adds its buttons.
//!
//! Every frame starts with a title bar as a Windows dialog's: a small
//! title and a close button, by which its window is dragged. The words
//! under it are plain; a heading shows only where the title bar says
//! something else ([`DialogFrame::set_caption`]). There is no dialog
//! without a title bar.
//!
//! Every dialog of the app is drawn by a frame. A frame of its own is
//! shown by a [`DialogLayer`](super::DialogLayer); it emits `closed`
//! once, when it is dismissed for good (its Close button, Escape, or its
//! tab closing), so its owner can cancel the work it started. A modal
//! dialog window ([`crate::window::Dialog`]) holds a frame as its content
//! and answers through its own buttons.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::window::ButtonStyle;

/// Emitted once when the dialog is dismissed for good.
const CLOSED: &str = "closed";

/// The edge of a message box's icon, as Windows draws it.
const MESSAGE_ICON: i32 = 32;

/// The edge of the picture in "Delete File" and its kind, whose ink is as
/// large as Windows' there (32 by 36 pixels).
const DELETE_ICON: i32 = 38;

/// The close glyph of a dialog's title bar: its cross is 10 pixels of it,
/// as Windows'.
const CLOSE_GLYPH: i32 = 16;

/// The characters a message box's line holds before it wraps: Windows'
/// Rename question keeps "If you change a file name extension, the file
/// might become unusable." on one line, and a longer line, such as a long
/// file name, wraps.
const MESSAGE_BOX_LINE: i32 = 62;

/// The heading of a dialog whose title bar says something else, as
/// Windows draws a main instruction (dialogs.css).
const MAIN_INSTRUCTION: &str = "main-instruction";

/// How wide a dialog is, as the width classes of `style.css` set it
/// (ui-spec.md §4.11: 510 by default, the archive browser 720).
/// Properties are windows of their own ([`crate::properties::PropertiesWindow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogWidth {
    /// A question or a short form.
    Standard,
    /// The archive browser.
    Archive,
    /// The Bulk rename dialog, its controls beside its preview (OPS-053).
    BulkRename,
    /// A Windows message box ([`DialogFrame::make_message_box`]): as wide
    /// as its words, its caption and its buttons need, never wider than
    /// its message wraps at.
    MessageBox,
}

impl DialogWidth {
    /// The width in pixels, before the window's own width limits it;
    /// `None` for a message box, which is as wide as its content.
    pub(crate) const fn pixels(self) -> Option<i32> {
        match self {
            DialogWidth::Standard => Some(510),
            DialogWidth::Archive => Some(720),
            DialogWidth::BulkRename => Some(740),
            DialogWidth::MessageBox => None,
        }
    }
}

mod imp {
    use std::cell::{Cell, RefCell};
    use std::sync::OnceLock;

    use gtk::glib;
    use gtk::glib::subclass::Signal;
    use gtk::subclass::prelude::*;

    use super::{DialogWidth, CLOSED};

    /// Private state of [`super::DialogFrame`].
    #[derive(Debug, gtk::CompositeTemplate)]
    #[template(file = "../../resources/ui/dialog-frame.ui")]
    pub(crate) struct DialogFrame {
        /// The frame's one child. Bound so that `dispose_template`
        /// unparents it with the frame.
        #[template_child]
        pub(super) column: TemplateChild<gtk::Box>,
        /// The heading.
        #[template_child]
        pub(super) title_label: TemplateChild<gtk::Label>,
        /// The sentence under the heading, when there is one.
        #[template_child]
        pub(super) message_label: TemplateChild<gtk::Label>,
        /// The icon left of the message, shown only in a message box.
        #[template_child]
        pub(super) message_icon: TemplateChild<gtk::Image>,
        /// Scrolls the body when the dialog would be taller than its room.
        #[template_child]
        pub(super) scroller: TemplateChild<gtk::ScrolledWindow>,
        /// What the dialog shows: fields, notes and lists.
        #[template_child]
        pub(super) body: TemplateChild<gtk::Box>,
        /// Why the last try failed (`.modal-error`).
        #[template_child]
        pub(super) error_label: TemplateChild<gtk::Label>,
        /// The footer; buttons go after its spacer.
        #[template_child]
        pub(super) actions: TemplateChild<gtk::Box>,
        /// How wide the dialog is.
        pub(super) width: Cell<DialogWidth>,
        /// Set once `closed` was emitted, so it is emitted only once.
        pub(super) is_closed: Cell<bool>,
        /// The title in the title bar.
        pub(super) caption: RefCell<Option<gtk::Label>>,
        /// The close button of the title bar.
        pub(super) close_button: glib::WeakRef<gtk::Button>,
        /// The button that stays the last of the footer.
        pub(super) last_button: glib::WeakRef<gtk::Button>,
        /// The layer that shows the frame, while one does.
        pub(super) layer: glib::WeakRef<crate::dialog::DialogLayer>,
        /// A message box's Alt+letter keys, one for each button.
        pub(super) mnemonics: RefCell<Option<gtk::ShortcutController>>,
    }

    impl Default for DialogFrame {
        fn default() -> Self {
            Self {
                column: TemplateChild::default(),
                title_label: TemplateChild::default(),
                message_label: TemplateChild::default(),
                message_icon: TemplateChild::default(),
                scroller: TemplateChild::default(),
                body: TemplateChild::default(),
                error_label: TemplateChild::default(),
                actions: TemplateChild::default(),
                width: Cell::new(DialogWidth::Standard),
                is_closed: Cell::new(false),
                caption: RefCell::default(),
                close_button: glib::WeakRef::new(),
                last_button: glib::WeakRef::new(),
                layer: glib::WeakRef::new(),
                mnemonics: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DialogFrame {
        const NAME: &'static str = "OxDialogFrame";
        type Type = super::DialogFrame;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("ox-dialog-frame");
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.bind_template();
        }

        fn instance_init(frame: &glib::subclass::InitializingObject<Self>) {
            frame.init_template();
        }
    }

    impl ObjectImpl for DialogFrame {
        fn constructed(&self) {
            self.parent_constructed();
            crate::i18n::translate_template(&*self.obj(), "dialog-frame.ui");
            self.obj().add_title_bar();
        }

        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder(CLOSED).build()])
        }

        fn dispose(&self) {
            self.dispose_template();
        }
    }

    impl WidgetImpl for DialogFrame {}
}

/// A dialog's title bar, its label and its close button: `title`, small, and a close button
/// the height of the bar, which runs `close`, as a Windows dialog's. The
/// close button is not a keyboard stop, as in Windows. The bar's window is
/// dragged by it where a `GtkWindowHandle` holds it.
fn title_bar(title: &str, close: impl Fn() + 'static) -> (gtk::Box, gtk::Label, gtk::Button) {
    let bar = gtk::Box::builder()
        .css_classes(["ox-titlebar", "dialog-titlebar"])
        .build();
    // As wide as its words, so a message box is never narrower than its
    // title; one longer than a line of words is cut short.
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(MESSAGE_BOX_LINE)
        .css_classes(["dialog-window-title"])
        .build();
    bar.append(&label);
    let close_text = ox_core::i18n::gettext("Close");
    let button = gtk::Button::builder()
        .child(&crate::icons::image(crate::icons::Icon::Dismiss, CLOSE_GLYPH))
        .css_classes(["caption", "close"])
        .focus_on_click(false)
        .focusable(false)
        .tooltip_text(close_text.as_str())
        .build();
    button.update_property(&[gtk::accessible::Property::Label(&close_text)]);
    button.connect_clicked(move |_| close());
    bar.append(&button);
    (bar, label, button)
}

/// Underlines the first letter of `button`'s label, `character`, the key
/// that presses it with Alt, as Windows draws it; OK and Cancel, which
/// Escape and Enter press, have no underline there.
fn underline_key(button: &gtk::Button, character: char) {
    let plain = ["OK", "Cancel"].map(ox_core::i18n::gettext);
    let text = button.label().unwrap_or_default();
    let label = button.child().and_downcast::<gtk::Label>();
    let Some(label) = label.filter(|_| !plain.iter().any(|plain| plain == text.as_str())) else {
        return;
    };
    let mut line = gtk::pango::AttrInt::new_underline(gtk::pango::Underline::Single);
    line.set_start_index(0);
    line.set_end_index(u32::try_from(character.len_utf8()).unwrap_or(1));
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(line);
    label.set_attributes(Some(&attributes));
}

/// Gives `window`, a dialog with a template of its own, the title bar of
/// every other dialog over `content`: the window's title and a close
/// button, which closes the window as Escape does.
pub(crate) fn add_title_bar_to(window: &impl IsA<gtk::Window>, content: &gtk::Box) {
    let window = window.upcast_ref::<gtk::Window>();
    let (bar, _, _) = title_bar(
        &window.title().unwrap_or_default(),
        glib::clone!(
            #[weak]
            window,
            move || window.close()
        ),
    );
    content.prepend(&bar);
}

/// The key that types `character` in lower case, for any script: GDK's
/// keyval for its Unicode code point, read through a `GValue` as GDK keeps
/// keyvals, so no unchecked conversion is needed.
pub(crate) fn alt_key(character: char) -> Option<gtk::gdk::Key> {
    let lower = character.to_lowercase().next()?;
    let keyval = gtk::gdk::unicode_to_keyval(u32::from(lower));
    keyval.to_value().get::<gtk::gdk::Key>().ok()
}

glib::wrapper! {
    /// One in-window dialog.
    pub(crate) struct DialogFrame(ObjectSubclass<imp::DialogFrame>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DialogFrame {
    /// An empty dialog titled `title`, `width` wide.
    pub(crate) fn new(title: &str, width: DialogWidth) -> Self {
        let frame: Self = glib::Object::new();
        frame.set_title(title);
        frame.update_property(&[gtk::accessible::Property::Label(title)]);
        frame.set_width(width);
        frame
    }

    /// Shows `title` in the title bar; it names the dialog for screen
    /// readers too.
    pub(crate) fn set_title(&self, title: &str) {
        self.imp().title_label.set_text(title);
        self.set_caption(title);
    }

    /// Shows `caption` in the title bar. A title that says more shows as
    /// a heading over the message, Windows' main instruction, so nothing
    /// it says is lost.
    pub(crate) fn set_caption(&self, caption: &str) {
        let imp = self.imp();
        if let Some(label) = imp.caption.borrow().as_ref() {
            label.set_text(caption);
        }
        let differs = imp.title_label.text() != caption;
        imp.title_label.set_visible(differs);
        if differs {
            self.add_css_class(MAIN_INSTRUCTION);
        } else {
            self.remove_css_class(MAIN_INSTRUCTION);
        }
    }

    /// The title in the title bar.
    pub(crate) fn caption(&self) -> glib::GString {
        let caption = self.imp().caption.borrow();
        caption.as_ref().map(gtk::Label::text).unwrap_or_default()
    }

    /// Shows `role`'s picture from the Windows icon files the user chose
    /// beside the message box's text, while they give it (LOOK-030), else
    /// `fallback`.
    pub(crate) fn show_message_role(
        &self,
        role: ox_core::windows_icons::IconRole,
        fallback: crate::icons::Icon,
    ) {
        crate::icons::user_icons::show_icon(&self.imp().message_icon, Some(role), fallback, self.icon_size());
    }

    /// Shows a folder with a red cross beside the message, as Windows 11
    /// asks before it deletes a folder: the app's own folder with its own
    /// cross, or `role`'s picture while the user's Windows icon files
    /// give it.
    pub(crate) fn show_folder_being_deleted(&self, role: ox_core::windows_icons::IconRole) {
        let cross = crate::icons::image(crate::icons::Icon::DismissCircleFilled, self.icon_size() / 2);
        cross.add_css_class("delete-cross");
        cross.set_halign(gtk::Align::End);
        cross.set_valign(gtk::Align::End);
        let picture = gtk::Overlay::builder()
            .child(&crate::icons::ArtImage::new(
                crate::icons::Art::Folder,
                self.icon_size(),
            ))
            .build();
        picture.add_overlay(&cross);
        self.show_unless_given(role, &picture);
    }

    /// Shows a full Recycle Bin beside the message, for items that go
    /// there: `role`'s picture while the user's Windows icon files give
    /// it, else the app's own. Which picture Windows shows is not yet seen.
    pub(crate) fn show_recycle_bin(&self, role: ox_core::windows_icons::IconRole) {
        let bin = crate::icons::Art::TintedGlyph(crate::icons::Icon::Delete, crate::icons::Tint::Home);
        self.show_unless_given(role, &crate::icons::ArtImage::new(bin, self.icon_size()));
    }

    /// Shows `picture` in place of the icon beside the message, unless the
    /// user's Windows icon files give `role`'s.
    fn show_unless_given(&self, role: ox_core::windows_icons::IconRole, picture: &impl IsA<gtk::Widget>) {
        let icon = self.imp().message_icon.get();
        if crate::icons::user_icons::texture_of(role, self.icon_size(), self.scale_factor()).is_some() {
            return;
        }
        let Some(row) = icon.parent().and_downcast::<gtk::Overlay>() else {
            return;
        };
        picture.set_halign(icon.halign());
        picture.set_valign(icon.valign());
        picture.add_css_class("message-picture");
        row.add_overlay(picture);
        icon.set_visible(false);
    }

    /// Lays the dialog out as a Windows message box, as Windows 11 asks
    /// "Rename" before an extension changes and "Confirm Save As" before
    /// a file is replaced: `icon` left of the message, no heading or body,
    /// and the buttons on the footer; the box is as wide as that needs,
    /// so a long message wraps rather than widening it, and no empty room
    /// is left. Alt with a button's first letter presses it (Alt+Y for
    /// Yes, Alt+N for No). Its close button, like Escape, dismisses it.
    /// Call it before adding the buttons.
    pub(crate) fn make_message_box(&self, icon: crate::icons::Icon) {
        let imp = self.imp();
        if self.width() == DialogWidth::MessageBox && imp.mnemonics.borrow().is_some() {
            return;
        }
        self.fit_to_content();
        imp.scroller.set_visible(false);
        crate::icons::set_icon(&imp.message_icon, icon, MESSAGE_ICON);
        imp.message_icon.set_visible(true);
        imp.message_label.set_max_width_chars(MESSAGE_BOX_LINE);
        let mnemonics = gtk::ShortcutController::new();
        self.add_controller(mnemonics.clone());
        imp.mnemonics.replace(Some(mnemonics));
    }

    /// Makes the dialog as wide as its words need, with a message box's
    /// spacing, while it keeps its heading and its body: Windows' larger
    /// questions, such as the one about a name an archive holds already
    /// (ARC-032).
    pub(crate) fn fit_to_content(&self) {
        self.add_css_class("message-box");
        self.set_width(DialogWidth::MessageBox);
    }

    /// Lays a message box out as Windows' "Delete File": a larger picture,
    /// one colour under the title bar and no footer strip (dialogs.css).
    /// Call it before its picture is shown.
    pub(crate) fn make_delete_question(&self) {
        self.add_css_class("delete-question");
    }

    /// The edge of the picture beside the message.
    fn icon_size(&self) -> i32 {
        if self.has_css_class("delete-question") {
            DELETE_ICON
        } else {
            MESSAGE_ICON
        }
    }

    /// Puts the title bar over the content.
    fn add_title_bar(&self) {
        let (bar, label, close) = title_bar(
            "",
            glib::clone!(
                #[weak(rename_to = frame)]
                self,
                move || frame.dismiss()
            ),
        );
        self.imp().column.prepend(&bar);
        self.imp().caption.replace(Some(label));
        self.imp().close_button.set(Some(&close));
    }

    /// Leaves the close button out of the title bar, as Windows' plain
    /// Yes or No box has none (seen on build 26200, 2026-12-31).
    pub(crate) fn hide_close_button(&self) {
        if let Some(close) = self.imp().close_button.upgrade() {
            close.set_visible(false);
        }
    }

    /// Dismisses the dialog as Escape does: a dialog window closes, which
    /// answers "cancelled", and a dialog on a layer closes.
    fn dismiss(&self) {
        let in_layer = self.imp().layer.upgrade().is_some();
        match self.root().and_downcast::<gtk::Window>() {
            Some(window) if !in_layer => window.close(),
            _ => self.close(),
        }
    }

    /// Says which `layer` shows the frame, so closing the frame takes it
    /// off that layer.
    pub(super) fn set_layer(&self, layer: Option<&super::DialogLayer>) {
        self.imp().layer.set(layer);
    }

    /// Lets Alt with the first character of `button`'s label press it, in
    /// a message box: Alt+Y for Yes, and in a translation whose label does
    /// not start with a Latin letter, such as `zh_CN`'s 是, Alt with that
    /// character ([`Self::also_press_with`] adds Windows' Latin key there).
    fn add_mnemonic(&self, button: &gtk::Button) {
        let first = button.label().and_then(|label| label.chars().next());
        if let Some(character) = first.filter(|character| character.is_alphanumeric()) {
            self.add_mnemonic_key(button, character);
            if self.imp().mnemonics.borrow().is_some() {
                underline_key(button, character);
            }
        }
    }

    /// Lets Alt with `letter` press `button` too, in a message box, as
    /// Windows' translated message boxes keep "是(Y)" and "否(N)": the
    /// English mnemonic of the button's message id.
    pub(crate) fn also_press_with(&self, button: &gtk::Button, letter: char) {
        self.add_mnemonic_key(button, letter);
    }

    /// Lets Alt with `character` press `button`, once.
    fn add_mnemonic_key(&self, button: &gtk::Button, character: char) {
        let Some(mnemonics) = self.imp().mnemonics.borrow().clone() else {
            return;
        };
        let Some(key) = alt_key(character) else {
            return;
        };
        let trigger = gtk::KeyvalTrigger::new(key, gtk::gdk::ModifierType::ALT_MASK);
        let taken = (0..mnemonics.n_items())
            .filter_map(|position| mnemonics.item(position).and_downcast::<gtk::Shortcut>())
            .filter_map(|shortcut| shortcut.trigger())
            .any(|existing| existing.equal(&trigger));
        if taken {
            return;
        }
        let action = gtk::CallbackAction::new(glib::clone!(
            #[weak]
            button,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                if !button.is_sensitive() || !button.is_visible() {
                    return glib::Propagation::Proceed;
                }
                button.emit_clicked();
                glib::Propagation::Stop
            }
        ));
        mnemonics.add_shortcut(gtk::Shortcut::new(Some(trigger), Some(action)));
    }

    /// Adds, for each Alt key that presses a button of the message box,
    /// the same letter without Alt, as a Windows message box takes Y and N
    /// for Yes and No.
    pub(crate) fn press_with_letters_alone(&self) {
        let Some(mnemonics) = self.imp().mnemonics.borrow().clone() else {
            return;
        };
        let alt_keys: Vec<gtk::Shortcut> = (0..mnemonics.n_items())
            .filter_map(|position| mnemonics.item(position).and_downcast::<gtk::Shortcut>())
            .collect();
        for shortcut in alt_keys {
            let Some(trigger) = shortcut.trigger().and_downcast::<gtk::KeyvalTrigger>() else {
                continue;
            };
            if trigger.modifiers() != gtk::gdk::ModifierType::ALT_MASK {
                continue;
            }
            let alone = gtk::KeyvalTrigger::new(trigger.keyval(), gtk::gdk::ModifierType::empty());
            mnemonics.add_shortcut(gtk::Shortcut::new(Some(alone), shortcut.action()));
        }
    }

    /// The width the dialog wants: its width class, or for a message box
    /// the natural width of its content.
    pub(crate) fn wanted_width(&self) -> i32 {
        self.width()
            .pixels()
            .unwrap_or_else(|| self.measure(gtk::Orientation::Horizontal, -1).1)
    }

    /// The heading, which names the window of a dialog window.
    pub(crate) fn title_label(&self) -> gtk::Label {
        self.imp().title_label.get()
    }

    /// The scrolling part: the body.
    pub(crate) fn scroller(&self) -> gtk::ScrolledWindow {
        self.imp().scroller.get()
    }

    /// Changes how wide the dialog is, as Properties does on its Previous
    /// versions tab (`versions-modal`).
    pub(crate) fn set_width(&self, width: DialogWidth) {
        self.imp().width.set(width);
        self.queue_resize();
    }

    /// How wide the dialog wants to be.
    pub(crate) fn width(&self) -> DialogWidth {
        self.imp().width.get()
    }

    /// The title or heading, for tests.
    #[cfg(test)]
    pub(crate) fn title(&self) -> glib::GString {
        self.imp().title_label.text()
    }

    /// The message under the heading, for tests.
    #[cfg(test)]
    pub(crate) fn message(&self) -> glib::GString {
        self.imp().message_label.text()
    }

    /// The label of the message under the heading.
    pub(crate) fn message_label(&self) -> gtk::Label {
        self.imp().message_label.get()
    }

    /// Shows `message` under the heading.
    pub(crate) fn set_message(&self, message: &str) {
        let label = &self.imp().message_label;
        label.set_text(message);
        label.set_visible(!message.is_empty());
    }

    /// The box the dialog's fields, notes and lists go in.
    pub(crate) fn body(&self) -> gtk::Box {
        self.imp().body.get()
    }

    /// Adds a button labelled `label` at the right of the footer, before
    /// the one [`Self::keep_last`] keeps there.
    pub(crate) fn add_button(&self, label: &str, style: ButtonStyle) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        button.add_css_class(style.css_class());
        // One size in every dialog (dialogs.css).
        button.add_css_class("footer-button");
        let last = self.imp().last_button.upgrade();
        button.insert_before(&self.imp().actions.get(), last.as_ref());
        self.add_mnemonic(&button);
        button
    }

    /// Keeps `button` the last of the footer whatever is added after it:
    /// Windows ends every dialog's buttons with Cancel.
    pub(crate) fn keep_last(&self, button: &gtk::Button) {
        self.imp().last_button.set(Some(button));
    }

    /// Puts `widget` at the left of the footer, before the buttons, such
    /// as the Extract dialog's information button.
    pub(crate) fn add_footer_start(&self, widget: &impl IsA<gtk::Widget>) {
        self.imp().actions.prepend(widget);
    }

    /// Adds a button labelled `label` that closes the dialog, then runs
    /// `then` (Close, Cancel, OK, or a button that hands over to another
    /// dialog or application).
    pub(crate) fn add_closing_button(
        &self,
        label: &str,
        style: ButtonStyle,
        then: impl Fn() + 'static,
    ) -> gtk::Button {
        let button = self.add_button(label, style);
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = frame)]
            self,
            move |_| {
                frame.close();
                then();
            }
        ));
        button
    }

    /// Shows why the last try failed; the dialog stays open for another.
    pub(crate) fn show_error(&self, message: &str) {
        let label = &self.imp().error_label;
        label.set_text(message);
        label.set_visible(!message.is_empty());
    }

    /// The error shown, empty without one, for tests.
    #[cfg(test)]
    pub(crate) fn error_text(&self) -> glib::GString {
        self.imp().error_label.text()
    }

    /// Dismisses the dialog for good: its layer lets go of it and it
    /// emits `closed`. Closing it again does nothing.
    pub(crate) fn close(&self) {
        if let Some(layer) = self.imp().layer.upgrade() {
            layer.withdraw();
        }
        if self.imp().is_closed.replace(true) {
            return;
        }
        self.emit_by_name::<()>(CLOSED, &[]);
    }

    /// Calls `callback` when the dialog is dismissed for good.
    pub(crate) fn connect_closed(&self, callback: impl Fn(&Self) + 'static) -> glib::SignalHandlerId {
        self.connect_local(CLOSED, false, move |values| {
            let frame = values[0]
                .get::<Self>()
                .expect("the closed signal's first value is the frame");
            callback(&frame);
            None
        })
    }

    /// The labels of the footer's shown buttons, for tests.
    #[cfg(test)]
    pub(crate) fn button_labels(&self) -> Vec<String> {
        crate::window::children(&self.imp().actions.get())
            .filter(gtk::Widget::is_visible)
            .filter_map(|child| child.downcast::<gtk::Button>().ok())
            .filter_map(|button| button.label())
            .map(String::from)
            .collect()
    }
}
