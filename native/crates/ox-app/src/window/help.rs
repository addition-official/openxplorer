// SPDX-License-Identifier: AGPL-3.0-only
//! Help: the offline user manual that F1 and Settings > About > Help open,
//! at the topic of what the window shows, and "Report an issue"
//! (CMD-033).
//!
//! The manual is compiled into the program ([`crate::manual`]), so every
//! package installs it and it opens without a network. It shows in a
//! window of its own, which blocks nothing: it stays open beside the
//! browsing windows while its steps are followed, can be moved, resized,
//! maximized and minimized, and opens again at the size it was left at.
//! The app has one Help window. F1 in a browsing window brings it to the
//! front at the topic for what that window shows; Escape and its close
//! button close it, and it closes with the last browsing window, as it
//! belongs to no application and so never keeps the app running.
//!
//! The window lists the topics at the left and shows the chosen one
//! beside the list: its title, then short sections, each a bold heading
//! over text, bullets or numbered steps, in the app's normal text, which
//! can be selected. Narrower than [`NARROWEST_FOR_LIST`], the list is a
//! drop-down above the topic. Nothing goes online until the user presses
//! "Report an issue", which opens the project's issue tracker in the
//! default browser (SAFE-002).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ox_core::location::is_smb_location;
use ox_core::settings::{PreferencesUpdate, WindowSize};
use ox_core::update::REPOSITORY;

use super::caption_buttons::{CaptionButtons, CaptionSide};
use super::BrowserWindow;
use crate::locations::Page;
use crate::manual::{Block, Topic};

/// The label of the button that opens the issue tracker.
pub(super) const REPORT_ISSUE: &str = crate::i18n::message_id("Report an issue");

/// The topic that says how to turn network discovery on.
const DISCOVERY_TOPIC: &str = crate::i18n::message_id("Turning on network discovery");

/// The topic that says which Windows files hold the icons.
const WINDOWS_ICONS_TOPIC: &str = crate::i18n::message_id("Icons from Windows");

/// The topic the manual opens at when nothing more specific applies.
const FIRST_TOPIC: &str = crate::i18n::message_id("Getting started");

/// The size the Help window opens at until it was resized.
const DEFAULT_SIZE: (i32, i32) = (860, 640);
/// The smallest the Help window can be made.
const LEAST_SIZE: (i32, i32) = (360, 300);
/// The narrowest Help window in which the list still fits beside the
/// topic; in a narrower one the topics are a drop-down.
const NARROWEST_FOR_LIST: i32 = 620;
/// The class of the Help window.
const WINDOW_CLASS: &str = "ox-help";

thread_local! {
    /// The app's Help window, while it is open.
    static OPEN: RefCell<Option<Rc<HelpWindow>>> = const { RefCell::new(None) };
}

/// The project's issue tracker.
pub(super) fn issue_tracker() -> String {
    format!("{REPOSITORY}/issues")
}

/// A line of a topic that wraps and can be selected with the pointer,
/// with the class `class`. No stop for the keyboard: GTK offers Tab to a
/// selectable label, which claims it without taking the keyboard.
fn text_line(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .yalign(0.0)
        .hexpand(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .focusable(false)
        .can_focus(false)
        .css_classes([class])
        .build();
    // A long Windows path breaks without a hyphen, which would read as
    // part of it.
    let no_hyphens = gtk::pango::AttrList::new();
    no_hyphens.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    label.set_attributes(Some(&no_hyphens));
    label
}

/// A heading of `level` reading `text`, which a screen reader announces
/// as one.
fn heading_line(text: &str, class: &str, level: i32) -> gtk::Label {
    let heading = text_line(text, class);
    heading.set_accessible_role(gtk::AccessibleRole::Heading);
    heading.update_property(&[gtk::accessible::Property::Level(level)]);
    heading
}

/// The points or steps `items` as a list: each a mark, a bullet or the
/// step's number, beside its text.
fn item_list(items: &[String], numbered: bool) -> gtk::Box {
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::List)
        .css_classes(["help-list"])
        .build();
    for (index, item) in items.iter().enumerate() {
        let mark = if numbered {
            format!("{}.", index + 1)
        } else {
            "\u{2022}".to_owned()
        };
        let mark = gtk::Label::builder()
            .label(&mark)
            .xalign(1.0)
            .yalign(0.0)
            .css_classes(["help-mark"])
            .build();
        let row = gtk::Box::builder()
            .accessible_role(gtk::AccessibleRole::ListItem)
            .css_classes(["help-item"])
            .build();
        row.append(&mark);
        row.append(&text_line(item, "help-text"));
        list.append(&row);
    }
    list
}

/// Fills `page` with `topic`: its title, then its sections.
fn show_topic(page: &gtk::Box, topic: &Topic) {
    while let Some(child) = page.first_child() {
        page.remove(&child);
    }
    page.append(&heading_line(&topic.title, "help-title", 1));
    for block in &topic.blocks {
        match block {
            Block::Heading(text) => page.append(&heading_line(text, "help-heading", 2)),
            Block::Paragraph(text) => page.append(&text_line(text, "help-text")),
            Block::Bullets(items) => page.append(&item_list(items, false)),
            Block::Steps(items) => page.append(&item_list(items, true)),
        }
    }
}

/// The app's Help window and what chooses its topic.
#[derive(Debug)]
pub(super) struct HelpWindow {
    /// The window.
    pub(super) window: gtk::Window,
    /// The English titles of the topics, in order.
    ids: Vec<&'static str>,
    /// The list of topics beside the topic.
    list: gtk::ListBox,
    /// The topics as a drop-down, for a narrow window.
    drop_down: gtk::DropDown,
    /// The topic shown, by its place in the manual.
    shown: Cell<usize>,
    /// The browsing window Help was last asked from, which opens the
    /// issue tracker and takes the text size keys.
    opener: glib::WeakRef<BrowserWindow>,
}

impl HelpWindow {
    /// Shows `topic`; a topic the manual does not have changes nothing.
    fn show(&self, topic: &str) {
        if let Some(index) = self.ids.iter().position(|id| *id == topic) {
            self.choose(index);
        }
    }

    /// Chooses the topic at `index` in the list and in the drop-down,
    /// which shows it.
    fn choose(&self, index: usize) {
        let row = i32::try_from(index)
            .ok()
            .and_then(|index| self.list.row_at_index(index));
        self.list.select_row(row.as_ref());
        self.drop_down
            .set_selected(u32::try_from(index).unwrap_or_default());
    }

    /// What takes the keyboard as Help comes to the front: the topic
    /// chosen in the list, or the drop-down of a narrow window.
    fn focus_chooser(&self) {
        let chosen = self.list.selected_row().filter(WidgetExt::is_mapped);
        match chosen {
            Some(row) => row.grab_focus(),
            None => self.drop_down.grab_focus(),
        };
    }

    /// The topic shown, by its English title.
    #[cfg(test)]
    pub(super) fn shown_topic(&self) -> &'static str {
        self.ids[self.shown.get()]
    }
}

/// The browsing window the Help window `window` was last asked from, for
/// the keys that change the text size ([`super::actions`]).
pub(super) fn opener_of(window: &gtk::Window) -> Option<gtk::Window> {
    let help = OPEN.with_borrow(Clone::clone)?;
    let opener = help.opener.upgrade().filter(|_| help.window == *window)?;
    Some(opener.upcast())
}

/// The size to save for a Help window `width` by `height`: never less
/// than a saved window size may be.
fn saved_size(width: i32, height: i32, maximized: bool) -> Option<WindowSize> {
    let least = |range: &std::ops::RangeInclusive<u32>, size: i32| {
        u32::try_from(size).ok().map(|size| size.max(*range.start()))
    };
    Some(WindowSize {
        width: least(&ox_core::settings::WINDOW_WIDTHS, width)?,
        height: least(&ox_core::settings::WINDOW_HEIGHTS, height)?,
        maximized,
    })
}

impl BrowserWindow {
    /// The manual's topic for what the window shows now.
    fn help_topic(&self) -> &'static str {
        let uri = self.current_uri().unwrap_or_default();
        if self.shows_settings() {
            "Settings"
        } else if self.is_searching() {
            "Search"
        } else if self.command_facts().folder.is_recycle_bin {
            "Recycle Bin"
        } else if Page::from_uri(&uri) == Some(Page::Network) || is_smb_location(&uri) {
            "Network locations"
        } else if Page::from_uri(&uri) == Some(Page::ThisPc) {
            "Drives and phones"
        } else {
            FIRST_TOPIC
        }
    }

    /// Opens the manual at the topic of what the window shows.
    pub(super) fn show_help(&self) {
        self.show_help_at(self.help_topic());
    }

    /// Brings the Help window to the front at `topic`, opening it when
    /// the app has none.
    fn show_help_at(&self, topic: &str) {
        let was_open = OPEN.with_borrow(Option::is_some);
        let help = self.help_window(topic);
        help.window.present();
        help.focus_chooser();
        if was_open {
            come_to_the_front(&help);
        }
    }

    /// Opens the manual at how to turn network discovery on, from
    /// Network's info bar.
    pub(super) fn show_network_discovery_help(&self) {
        self.show_help_at(DISCOVERY_TOPIC);
    }

    /// Opens the manual at which Windows files hold the icons and where,
    /// from Settings.
    pub(super) fn show_windows_icons_help(&self) {
        self.show_help_at(WINDOWS_ICONS_TOPIC);
    }

    /// The app's Help window showing `topic`, asked from this window:
    /// the one that is open, or a new one, not yet presented.
    pub(super) fn help_window(&self, topic: &str) -> Rc<HelpWindow> {
        let help = OPEN.with_borrow(Clone::clone).unwrap_or_else(|| {
            let help = Rc::new(self.build_help_window());
            OPEN.set(Some(Rc::clone(&help)));
            help
        });
        help.opener.set(Some(self));
        help.show(topic);
        help
    }

    /// Builds the Help window, at the size it was last left at.
    fn build_help_window(&self) -> HelpWindow {
        let topics = crate::manual::topics();
        let saved = self.context().settings_data().preferences.help_window_size;
        let size =
            saved.and_then(|size| Some((i32::try_from(size.width).ok()?, i32::try_from(size.height).ok()?)));
        let (width, height) = size.unwrap_or(DEFAULT_SIZE);
        let title = ox_core::i18n::gettext("OpenXplorer Help");
        // The window joins no application: it cannot keep the app
        // running, and the browsing windows' keys never reach it.
        let window = gtk::Window::builder()
            .title(&title)
            .default_width(width)
            .default_height(height)
            .width_request(LEAST_SIZE.0)
            .height_request(LEAST_SIZE.1)
            .css_classes(["ox", WINDOW_CLASS])
            .build();
        if saved.is_some_and(|size| size.maximized) {
            window.maximize();
        }
        window.set_titlebar(Some(&title_bar(&title)));
        // The close caption runs the window's own close action, as in a
        // browsing window, where it asks first.
        let actions = gtk::gio::SimpleActionGroup::new();
        let close = gtk::gio::SimpleAction::new(super::window_action::WindowAction::CloseWindow.name(), None);
        close.connect_activate(glib::clone!(
            #[weak]
            window,
            move |_, _| window.close()
        ));
        actions.add_action(&close);
        window.insert_action_group("win", Some(&actions));
        window.add_controller(crate::modal::escape_closes());
        window.add_controller(copy_keys());
        super::follow_text_size_keys(&window);

        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["help-page"])
            .build();
        one_selection_at_a_time(&page);
        let page_scroller = gtk::ScrolledWindow::builder()
            .child(&page)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            // A stop for the keyboard, so the arrow keys, Page Up and Page
            // Down scroll the topic.
            .focusable(true)
            .css_classes(["help-page-scroller"])
            .build();
        page_scroller.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Help topic",
        ))]);
        let titles: Vec<String> = topics.iter().map(|topic| topic.title.clone()).collect();
        let ids: Vec<&'static str> = topics.iter().map(|topic| topic.id).collect();
        let (list, list_scroller) = topic_list(&titles);
        let (drop_down, drop_down_row) = topic_drop_down(&titles);
        let report = gtk::Button::builder()
            .label(ox_core::i18n::gettext(REPORT_ISSUE))
            .css_classes(["help-button", super::ButtonStyle::Bordered.css_class()])
            .build();
        leave_the_list_with_tab(&list, &page_scroller, &report);

        let beside = gtk::Box::builder()
            .vexpand(true)
            .css_classes(["help-layout"])
            .build();
        beside.append(&list_scroller);
        beside.append(&page_scroller);
        let footer = gtk::Box::builder()
            .halign(gtk::Align::Fill)
            .css_classes(["help-footer"])
            .build();
        report.set_hexpand(true);
        report.set_halign(gtk::Align::End);
        footer.append(&report);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["help-content"])
            .build();
        content.append(&drop_down_row);
        content.append(&beside);
        content.append(&footer);
        window.set_child(Some(&content));

        let help = HelpWindow {
            window,
            ids,
            list,
            drop_down,
            shown: Cell::new(usize::MAX),
            opener: glib::WeakRef::new(),
        };
        self.connect_help_window(&help, topics, &page, &page_scroller, &report);
        fit_to_width(&help.window, &list_scroller, &drop_down_row);
        help
    }

    /// Makes the Help window `help` show the topic chosen, open the issue
    /// tracker from "Report an issue", remember its size and close with
    /// the last browsing window.
    fn connect_help_window(
        &self,
        help: &HelpWindow,
        topics: Vec<Topic>,
        page: &gtk::Box,
        page_scroller: &gtk::ScrolledWindow,
        report: &gtk::Button,
    ) {
        // The list and the drop-down choose the same topic: whichever is
        // used shows it and moves the other along.
        let show = Rc::new(glib::clone!(
            #[weak]
            page,
            #[weak]
            page_scroller,
            #[weak(rename_to = list)]
            help.list,
            #[weak(rename_to = drop_down)]
            help.drop_down,
            move |index: usize| {
                let Some(help) = OPEN.with_borrow(Clone::clone) else {
                    return;
                };
                if help.shown.replace(index) == index {
                    return;
                }
                if let Some(topic) = topics.get(index) {
                    show_topic(&page, topic);
                    page_scroller.vadjustment().set_value(0.0);
                }
                let row = i32::try_from(index)
                    .ok()
                    .and_then(|index| list.row_at_index(index));
                list.select_row(row.as_ref());
                drop_down.set_selected(u32::try_from(index).unwrap_or_default());
            }
        ));
        help.list.connect_row_selected(glib::clone!(
            #[strong]
            show,
            move |_, row| {
                if let Some(index) = row.and_then(|row| usize::try_from(row.index()).ok()) {
                    show(index);
                }
            }
        ));
        help.drop_down.connect_selected_notify(move |drop_down| {
            show(usize::try_from(drop_down.selected()).unwrap_or_default());
        });
        report.connect_clicked(|_| {
            let opener = OPEN
                .with_borrow(Clone::clone)
                .and_then(|help| help.opener.upgrade());
            if let Some(opener) = opener.or_else(any_browser_window) {
                opener.open_issue_tracker();
            }
        });
        let context = self.context().clone();
        help.window.connect_close_request(move |window| {
            let (width, height) = (window.default_width(), window.default_height());
            if let Some(size) = saved_size(width, height, window.is_maximized()) {
                let update = PreferencesUpdate {
                    help_window_size: Some(size),
                    ..PreferencesUpdate::default()
                };
                context.update_preferences(update, |_| {});
            }
            OPEN.take();
            glib::Propagation::Proceed
        });
        // Help closes with the last browsing window: alone it would be a
        // window of an app that seems closed.
        if let Some(application) = self.application() {
            let closes = application.connect_window_removed(glib::clone!(
                #[weak(rename_to = window)]
                help.window,
                move |application, _| {
                    let browsing = application.windows().iter().any(ObjectExt::is::<BrowserWindow>);
                    if !browsing {
                        window.close();
                    }
                }
            ));
            let closes = RefCell::new(Some(closes));
            help.window.connect_destroy(glib::clone!(
                #[weak]
                application,
                move |_| {
                    if let Some(closes) = closes.take() {
                        application.disconnect(closes);
                    }
                }
            ));
        }
    }

    /// Opens the project's issue tracker in the default browser.
    pub(super) fn open_issue_tracker(&self) {
        self.open_web_page(&issue_tracker());
    }

    /// Opens `url` in the default browser, saying so when it cannot.
    pub(super) fn open_web_page(&self, url: &str) {
        let window = self.downgrade();
        self.context().open_uri(url, self.upcast_ref(), move |error| {
            if let Some(window) = window.upgrade() {
                window.show_message(&ox_core::system_error::message_of(&error));
            }
        });
    }
}

/// How long a Wayland compositor gets to bring the Help window to the
/// front before the window is shown afresh.
const TIME_TO_COME_TO_THE_FRONT: std::time::Duration = std::time::Duration::from_millis(250);

/// Makes sure the open Help window `help`, just presented, is in front.
/// On X11 presenting a window raises it. A Wayland compositor decides
/// that itself and some leave the window where it is, behind the browsing
/// window; a window shown afresh they all put in front, so Help is then
/// hidden and shown again.
fn come_to_the_front(help: &Rc<HelpWindow>) {
    if !gtk::prelude::WidgetExt::display(&help.window)
        .type_()
        .name()
        .contains("Wayland")
    {
        return;
    }
    let help = Rc::downgrade(help);
    glib::timeout_add_local_once(TIME_TO_COME_TO_THE_FRONT, move || {
        let Some(help) = help.upgrade() else {
            return;
        };
        if help.window.is_visible() && !help.window.is_active() {
            help.window.set_visible(false);
            help.window.present();
            help.focus_chooser();
        }
    });
}

/// The text selected in the Help window `window`: the selected part of
/// each of its texts, in their order, one to a line.
fn selected_text(window: &gtk::Window) -> Option<String> {
    let selected: Vec<String> = super::widget_tree::descendants::<gtk::Label>(window)
        .iter()
        .filter_map(|label| {
            let (start, end) = label.selection_bounds()?;
            let text: String = label.text().chars().skip(usize::try_from(start).ok()?).collect();
            let length = usize::try_from(end - start).ok()?;
            Some(text.chars().take(length).collect())
        })
        .collect();
    (!selected.is_empty()).then(|| selected.join("\n"))
}

/// Ctrl+C and Ctrl+Insert copy the text selected in the Help window. The
/// texts are no stops for the keyboard, which stays on the list of topics
/// or the page, so the keys would otherwise never reach the selection.
fn copy_keys() -> gtk::ShortcutController {
    let keys = gtk::ShortcutController::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    for key in ["<Control>c", "<Control>Insert"] {
        let copy = gtk::CallbackAction::new(|window, _| {
            let Some(window) = window.downcast_ref::<gtk::Window>() else {
                return glib::Propagation::Proceed;
            };
            match selected_text(window) {
                Some(text) => {
                    window.clipboard().set_text(&text);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(key),
            Some(copy),
        ));
    }
    keys
}

/// Ends the selection in the texts of `page` when the pointer starts a
/// new one, so only one text is selected at a time, as in a document.
fn one_selection_at_a_time(page: &gtk::Box) {
    let press = gtk::GestureClick::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    press.connect_pressed(glib::clone!(
        #[weak]
        page,
        move |_, _, _, _| {
            for label in super::widget_tree::descendants::<gtk::Label>(&page) {
                if label.selection_bounds().is_some() {
                    label.select_region(0, 0);
                }
            }
        }
    ));
    page.add_controller(press);
}

/// A browsing window of the app, if one is open.
fn any_browser_window() -> Option<BrowserWindow> {
    let application = gtk::gio::Application::default().and_downcast::<gtk::Application>()?;
    let windows = application.windows();
    windows.into_iter().find_map(|window| window.downcast().ok())
}

/// The Help window's title bar: its title, and the caption buttons the
/// desktop puts at the end of a title bar. The bar moves the window.
fn title_bar(title: &str) -> gtk::WindowHandle {
    let bar = gtk::Box::builder()
        .css_classes(["ox-titlebar", "help-titlebar"])
        .build();
    let name = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["help-window-title"])
        .build();
    bar.append(&name);
    let captions: CaptionButtons = glib::Object::builder().property("side", CaptionSide::End).build();
    bar.append(&captions);
    gtk::WindowHandle::builder().child(&bar).build()
}

/// Shows the list of topics beside the topic while `window` is wide
/// enough for both, and the drop-down above the topic while it is not,
/// now and as the window is resized.
fn fit_to_width(window: &gtk::Window, list: &gtk::ScrolledWindow, drop_down: &gtk::Box) {
    let fit = glib::clone!(
        #[weak]
        list,
        #[weak]
        drop_down,
        move |window: &gtk::Window| {
            // The size the window was given or resized to, which GTK
            // keeps as its default size; maximized, the size it has.
            let width = if window.is_maximized() {
                window.width()
            } else {
                window.default_width()
            };
            let is_narrow = (1..NARROWEST_FOR_LIST).contains(&width);
            list.set_visible(!is_narrow);
            drop_down.set_visible(is_narrow);
        }
    );
    fit(window);
    window.connect_default_width_notify(fit.clone());
    window.connect_maximized_notify(fit);
}

/// The list of topics `titles` beside the topic. The arrow keys choose,
/// as in the navigation pane.
fn topic_list(titles: &[String]) -> (gtk::ListBox, gtk::ScrolledWindow) {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Browse)
        .css_classes(["help-topics"])
        .build();
    list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Help topics",
    ))]);
    for title in titles {
        let name = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        list.append(&gtk::ListBoxRow::builder().child(&name).build());
    }
    // The list's width is the style's (18 em), so it grows with the text.
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .css_classes(["help-topics-scroller"])
        .build();
    (list, scroller)
}

/// The topics `titles` as a drop-down under the label "Topic", in a row
/// above the topic, for a narrow Help window.
fn topic_drop_down(titles: &[String]) -> (gtk::DropDown, gtk::Box) {
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let chooser = gtk::DropDown::from_strings(&titles);
    chooser.set_hexpand(true);
    let label = gtk::Label::builder()
        .label(ox_core::i18n::gettext("Topic"))
        .mnemonic_widget(&chooser)
        .build();
    chooser.update_relation(&[gtk::accessible::Relation::LabelledBy(&[label.upcast_ref()])]);
    let row = gtk::Box::builder().css_classes(["help-chooser-row"]).build();
    row.append(&label);
    row.append(&chooser);
    (chooser, row)
}

/// Makes the list of topics one Tab stop: GTK's list box takes Tab as
/// Down, which would choose the next topic. Tab goes on to the topic's
/// text, `page`, and Shift+Tab back to `before`, the last button; the
/// arrow keys choose the topic.
fn leave_the_list_with_tab(list: &gtk::ListBox, page: &gtk::ScrolledWindow, before: &gtk::Button) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        page,
        #[weak]
        before,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            let shift = gdk::ModifierType::SHIFT_MASK;
            let others = (modifiers & gtk::accelerator_get_default_mod_mask()) - shift;
            if !others.is_empty() {
                return glib::Propagation::Proceed;
            }
            let backward = match key {
                gdk::Key::ISO_Left_Tab => true,
                gdk::Key::Tab | gdk::Key::KP_Tab => modifiers.contains(shift),
                _ => return glib::Propagation::Proceed,
            };
            if backward {
                before.grab_focus();
            } else {
                page.grab_focus();
            }
            glib::Propagation::Stop
        }
    ));
    list.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{descendants, settle, wait_until, Fixture, TestWindow};

    /// Closes the Help window when a test ends, also when it fails, so
    /// the next test opens its own.
    struct Closed(Rc<HelpWindow>);

    impl Drop for Closed {
        fn drop(&mut self) {
            self.0.window.close();
            OPEN.take();
        }
    }

    /// The Help window of `test` at `topic`, closed when the test ends.
    fn help_at(test: &TestWindow, topic: &str) -> Closed {
        Closed(test.window.help_window(topic))
    }

    /// The texts of the widgets with the class `class` in the Help window.
    fn texts_of(help: &HelpWindow, class: &str) -> Vec<String> {
        descendants::<gtk::Label>(&help.window)
            .into_iter()
            .filter(|label| label.has_css_class(class))
            .map(|label| label.text().to_string())
            .collect()
    }

    /// The title of the topic the Help window shows.
    fn shown_title(help: &HelpWindow) -> String {
        texts_of(help, "help-title").join(" | ")
    }

    /// F1 opens the compiled-in manual at the topic of what the window
    /// shows, and "Report an issue" opens the tracker only when pressed.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn f1_opens_the_offline_manual_and_report_an_issue_opens_the_tracker() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.context.record_launches();
        assert!(crate::manual::topics().len() >= 10, "the manual has its topics");

        let help = help_at(&test, test.window.help_topic());

        assert_eq!(help.0.window.title().as_deref(), Some("OpenXplorer Help"));
        assert_eq!(shown_title(&help.0), "Getting started");
        let texts = texts_of(&help.0, "help-text");
        assert!(texts.iter().any(|text| text.contains("window with tabs")));
        let buttons: Vec<String> = descendants::<gtk::Button>(&help.0.window)
            .iter()
            .filter(|button| button.has_css_class("help-button"))
            .filter_map(|button| button.label().map(|label| label.to_string()))
            .collect();
        assert_eq!(buttons, [REPORT_ISSUE]);
        assert!(
            test.context.recorded_launches().is_empty(),
            "nothing opens by itself"
        );
        let report = descendants::<gtk::Button>(&help.0.window)
            .into_iter()
            .find(|button| button.has_css_class("help-button"))
            .expect("Report an issue");
        report.emit_clicked();
        assert_eq!(test.context.recorded_launches(), [issue_tracker()]);
        let app = test.window.application().expect("the window has its application");
        assert_eq!(app.accels_for_action("win.help"), ["F1"]);
    }

    /// Every topic opens from the list at the left, with its title, bold
    /// section headings and text. No mark of the manual's file reaches
    /// the screen: bullets and step numbers are widgets of their own, and
    /// every text can be selected.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn every_topic_opens_formatted_and_no_markup_reaches_the_screen() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let topics = crate::manual::topics();
        let help = help_at(&test, FIRST_TOPIC);
        let (help, list) = (&help.0, &help.0.list);
        let listed: Vec<String> = descendants::<gtk::ListBoxRow>(list)
            .iter()
            .flat_map(descendants::<gtk::Label>)
            .map(|label| label.text().to_string())
            .collect();
        let titles: Vec<String> = topics.iter().map(|topic| topic.title.clone()).collect();
        assert_eq!(listed, titles, "the list names every topic, in order");

        for (index, topic) in topics.iter().enumerate() {
            let row = list
                .row_at_index(i32::try_from(index).expect("a few topics"))
                .expect("a row per topic");
            list.select_row(Some(&row));
            assert_eq!(shown_title(help), topic.title);
            assert_eq!(help.shown_topic(), topic.id);
            assert_eq!(
                help.drop_down.selected(),
                u32::try_from(index).expect("a few topics"),
                "the drop-down follows the list"
            );
            let headings = texts_of(help, "help-heading");
            assert!(!headings.is_empty(), "{}: its sections have headings", topic.id);
            let text = texts_of(help, "help-text");
            assert!(!text.is_empty(), "{}: it has text", topic.id);
            let marks = texts_of(help, "help-mark");
            for mark in &marks {
                let is_number = mark
                    .strip_suffix('.')
                    .is_some_and(|number| number.parse::<u32>().is_ok());
                assert!(mark == "\u{2022}" || is_number, "{}: {mark:?}", topic.id);
            }
            for shown in headings.iter().chain(&text).chain([&shown_title(help)]) {
                let marked = ["#", "- ", "* ", "**", "<!--"]
                    .iter()
                    .any(|mark| shown.starts_with(mark));
                let numbered = shown
                    .split_once(". ")
                    .is_some_and(|(number, _)| number.parse::<u32>().is_ok());
                assert!(!marked && !numbered, "{}: raw markup in {shown:?}", topic.id);
                assert!(
                    !shown.contains('\n'),
                    "{}: one piece per line: {shown:?}",
                    topic.id
                );
            }
            let page = descendants::<gtk::Label>(&help.window);
            let unselectable = page.iter().filter(|label| {
                (label.has_css_class("help-text") || label.has_css_class("help-heading"))
                    && !label.is_selectable()
            });
            assert_eq!(unselectable.count(), 0, "{}: its text can be selected", topic.id);
        }
    }

    /// F1 opens the topic that fits what the window shows, and each of
    /// those topics is in the manual; the banner of Network opens the
    /// topic on network discovery. It is one Help window all along: F1
    /// from another place, or another window, shows the topic in it.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn f1_picks_the_topic_of_what_the_window_shows_in_the_one_help_window() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let ids: Vec<&str> = crate::manual::topics().iter().map(|topic| topic.id).collect();
        let help = help_at(&test, test.window.help_topic());
        let opens = |window: &BrowserWindow, expected: &str| {
            let topic = window.help_topic();
            assert_eq!(topic, expected);
            assert!(ids.contains(&topic), "{topic} is a topic of the manual");
            let again = window.help_window(topic);
            assert!(Rc::ptr_eq(&again, &help.0), "the Help window that is open");
            assert_eq!(shown_title(&again), expected);
            assert_eq!(opener_of(&again.window), Some(window.clone().upcast()));
        };
        opens(&test.window, "Getting started");

        test.window.navigate("pc:").expect("This PC");
        opens(&test.window, "Drives and phones");
        test.window.navigate("network:///").expect("Network");
        opens(&test.window, "Network locations");
        test.window.navigate("trash:///").expect("the Recycle Bin");
        wait_until("the Recycle Bin", || {
            test.window.command_facts().folder.is_recycle_bin
        });
        opens(&test.window, "Recycle Bin");
        test.window.navigate("ox:settings").expect("Settings");
        opens(&test.window, "Settings");
        let other = test.open_beside(&fixture.uri());
        other.wait_for_listing("the other window");
        other.window.search_box().entry().set_text("notes");
        wait_until("a search", || other.window.is_searching());
        opens(&other.window, "Search");

        assert!(ids.contains(&DISCOVERY_TOPIC));
        test.window.help_window(DISCOVERY_TOPIC);
        assert_eq!(shown_title(&help.0), DISCOVERY_TOPIC);
        // A topic the manual does not have leaves the one shown.
        test.window.help_window("No such topic");
        assert_eq!(shown_title(&help.0), DISCOVERY_TOPIC);
    }

    /// Help is a window of its own: it blocks no browsing window, belongs
    /// to no application, can be resized, and Escape or its close button
    /// closes it. Wide, it lists the topics beside the topic; narrow, the
    /// list gives way to the drop-down, which chooses the same topics.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn help_is_a_window_of_its_own_that_fits_its_width() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let help = help_at(&test, "Search");
        let window = &help.0.window;
        assert!(!window.is_modal() && window.transient_for().is_none());
        assert!(window.application().is_none(), "it cannot keep the app running");
        assert!(window.is_resizable());
        window.present();
        wait_until("the Help window", || window.is_mapped());
        let list = help
            .0
            .list
            .parent()
            .and_then(|view| view.parent())
            .expect("the list scrolls");
        let chooser = help.0.drop_down.parent().expect("the drop-down's row");
        assert!(list.is_visible() && !chooser.is_visible(), "wide: the list");
        assert!(test.window.is_sensitive(), "the browsing window stays usable");

        window.set_default_size(NARROWEST_FOR_LIST - 80, 520);
        wait_until("the narrow Help window", || chooser.is_visible());
        assert!(!list.is_visible(), "narrow: the drop-down");
        let (_, height, _, _) = help.0.drop_down.measure(gtk::Orientation::Vertical, -1);
        assert!(
            height >= 30,
            "the drop-down has no room around its text: {height}"
        );
        assert_eq!(shown_title(&help.0), "Search");
        help.0.drop_down.set_selected(0);
        assert_eq!(shown_title(&help.0), FIRST_TOPIC);
        assert_eq!(help.0.list.selected_row().map(|row| row.index()), Some(0));
        settle();
    }

    /// Ctrl+C copies the text selected in a topic, though the keyboard is
    /// on the list of topics; without a selection the key is left alone.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn ctrl_c_copies_the_selected_text_of_a_topic() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let help = help_at(&test, "Turning on network discovery");
        let window = &help.0.window;
        assert_eq!(selected_text(window), None);
        let command = descendants::<gtk::Label>(window)
            .into_iter()
            .find(|label| label.text().starts_with("Start Avahi with: "))
            .expect("the command to start Avahi");
        let start = i32::try_from("Start Avahi with: ".chars().count()).expect("a short text");
        command.select_region(start, -1);
        assert_eq!(
            selected_text(window).as_deref(),
            Some("sudo systemctl enable --now avahi-daemon")
        );
        assert!(
            !command.is_focusable(),
            "the keyboard stays on the list while a text is selected"
        );
    }

    /// The Help window opens again at the size it was left at, closes
    /// with the last browsing window, and a new one opens after that.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn help_remembers_its_size_and_closes_with_the_last_browsing_window() {
        assert_eq!(
            saved_size(900, 700, false),
            Some(WindowSize {
                width: 900,
                height: 700,
                maximized: false
            })
        );
        let least = saved_size(400, 300, true).expect("a size");
        assert_eq!(
            (least.width, least.height, least.maximized),
            (
                *ox_core::settings::WINDOW_WIDTHS.start(),
                *ox_core::settings::WINDOW_HEIGHTS.start(),
                true
            ),
            "a small window is saved at the least size a window may open at"
        );

        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let first = test.window.help_window(FIRST_TOPIC);
        first.window.present();
        wait_until("the Help window", || first.window.is_mapped());
        first.window.set_default_size(940, 700);
        first.window.close();
        assert!(OPEN.with_borrow(Option::is_none), "closing forgets the window");
        wait_until("the size to be saved", || {
            let saved = test.context.settings_data().preferences.help_window_size;
            saved.is_some_and(|size| (size.width, size.height) == (940, 700))
        });

        let again = help_at(&test, "Privacy");
        assert!(!Rc::ptr_eq(&again.0, &first), "a new Help window");
        assert_eq!(
            (again.0.window.default_width(), again.0.window.default_height()),
            (940, 700)
        );
        assert_eq!(shown_title(&again.0), "Privacy");
        again.0.window.present();
        wait_until("the Help window", || again.0.window.is_mapped());
        test.window.close();
        wait_until("Help to close with the last browsing window", || {
            OPEN.with_borrow(Option::is_none)
        });
    }
}
