// SPDX-License-Identifier: AGPL-3.0-only
//! Help: the offline user manual that F1 and Settings > About > Help open,
//! at the topic of what the window shows, and "Report an issue"
//! (CMD-033).
//!
//! The manual is compiled into the program ([`crate::manual`]), so every
//! package installs it and it opens without a network. The window lists
//! the topics at the left and shows the chosen one beside the list: its
//! title, then short sections, each a bold heading over text, bullets or
//! numbered steps, in the app's normal text, which can be selected. Over
//! a window too narrow for both, the list is a drop-down above the topic.
//! Nothing goes online until the user presses "Report an issue", which
//! opens the project's issue tracker in the default browser (SAFE-002).

use gtk::glib;
use gtk::prelude::*;
use ox_core::location::is_smb_location;
use ox_core::update::REPOSITORY;

use super::BrowserWindow;
use super::ButtonStyle;
use crate::dialog::{Dialog, DialogButton};
use crate::locations::Page;
use crate::manual::{Block, Topic};

/// The label of the button that opens the issue tracker.
pub(super) const REPORT_ISSUE: &str = crate::i18n::message_id("Report an issue");

/// The topic that says how to turn network discovery on.
const DISCOVERY_TOPIC: &str = crate::i18n::message_id("Turning on network discovery");

/// The topic the manual opens at when nothing more specific applies.
const FIRST_TOPIC: &str = crate::i18n::message_id("Getting started");

/// How wide the Help window is with the list of topics beside the topic.
const WIDE_WIDTH: i32 = 800;
/// The narrowest browsing window over which the list still fits beside
/// the topic; over a narrower one the topics are a drop-down.
const NARROWEST_FOR_LIST: i32 = 760;
/// How tall the topic's text is at most, and at least, before it scrolls.
const PAGE_HEIGHT: (i32, i32) = (460, 160);
/// What the rest of the Help window and the margins around it take of the
/// browsing window's height.
const AROUND_THE_PAGE: i32 = 230;
/// What the drop-down of a narrow Help window takes above the topic.
const DROP_DOWN_ROOM: i32 = 60;

/// The project's issue tracker.
pub(super) fn issue_tracker() -> String {
    format!("{REPOSITORY}/issues")
}

/// A line of a topic that wraps and can be selected with the pointer,
/// with the class `class`. No stop for the keyboard: GTK offers Tab to a
/// selectable label, which claims it without taking the keyboard.
fn text_line(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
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
        .build()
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

    /// Opens the manual at `topic`.
    fn show_help_at(&self, topic: &str) {
        let (dialog, report_button) = self.help_dialog(topic);
        match help_chooser(&dialog) {
            Some(chooser) => dialog.open_focusing(&chooser),
            None => dialog.open(),
        }
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let report = dialog.next_response().await == Some(report_button);
                dialog.finish();
                if report {
                    window.open_issue_tracker();
                }
            }
        ));
    }

    /// Opens the manual at how to turn network discovery on, from
    /// Network's info bar.
    pub(super) fn show_network_discovery_help(&self) {
        self.show_help_at(DISCOVERY_TOPIC);
    }

    /// The Help dialog, showing `topic`, and its "Report an issue"
    /// button.
    pub(super) fn help_dialog(&self, topic: &str) -> (Dialog, DialogButton) {
        let topics = crate::manual::topics();
        let dialog = Dialog::new(self, &ox_core::i18n::gettext("OpenXplorer Help"), "");
        let position = topics
            .iter()
            .position(|shown| shown.id == topic)
            .unwrap_or_default();
        // The topic's text scrolls in a box no taller than the browsing
        // window leaves room for, so the Help window itself never does.
        // A window that has no size yet, as before it is shown, is taken
        // for a wide one.
        let is_narrow = (1..NARROWEST_FOR_LIST).contains(&self.width());
        let around = if is_narrow {
            AROUND_THE_PAGE + DROP_DOWN_ROOM
        } else {
            AROUND_THE_PAGE
        };
        let (tallest, shortest) = PAGE_HEIGHT;
        let height = (self.height() - around).clamp(shortest, tallest);
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["help-page"])
            .build();
        let page_scroller = gtk::ScrolledWindow::builder()
            .child(&page)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(height)
            .max_content_height(height)
            .hexpand(true)
            // A stop for the keyboard, so the arrow keys, Page Up and Page
            // Down scroll the topic.
            .focusable(true)
            .css_classes(["help-page-scroller"])
            .build();
        page_scroller.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Help topic",
        ))]);
        let titles: Vec<String> = topics.iter().map(|topic| topic.title.clone()).collect();
        let show = {
            let page_scroller = page_scroller.clone();
            move |index: usize| {
                if let Some(topic) = topics.get(index) {
                    show_topic(&page, topic);
                    page_scroller.vadjustment().set_value(0.0);
                }
            }
        };
        let mut list = None;
        if is_narrow {
            let chooser = topic_drop_down(&titles, position, show);
            dialog.add_labelled(ox_core::i18n::gettext_static("Topic"), &chooser);
            page_scroller.add_css_class("below-chooser");
            dialog.add_field(&page_scroller);
        } else {
            dialog.set_default_size(WIDE_WIDTH, -1);
            let (topics, scroller) = topic_list(&titles, position, height, show);
            let layout = gtk::Box::builder().css_classes(["help-layout"]).build();
            layout.append(&scroller);
            layout.append(&page_scroller);
            dialog.add_field(&layout);
            list = Some(topics);
        }
        let report_button =
            dialog.add_button(ox_core::i18n::gettext_static(REPORT_ISSUE), ButtonStyle::Bordered);
        let close_button = dialog.add_button(&ox_core::i18n::gettext("Close"), ButtonStyle::Accent);
        if let (Some(list), Some(close)) = (list, dialog.button(close_button)) {
            leave_the_list_with_tab(&list, &page_scroller, &close);
        }
        (dialog, report_button)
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

/// The class of the control that chooses the topic: the list, or the
/// drop-down of a narrow Help window.
const CHOOSER_CLASS: &str = "help-chooser";

/// The list of topics `titles` beside the topic, `height` tall, with the
/// one at `position` chosen; `show` shows the topic chosen from then on.
/// The arrow keys choose, as in the navigation pane.
fn topic_list(
    titles: &[String],
    position: usize,
    height: i32,
    show: impl Fn(usize) + 'static,
) -> (gtk::ListBox, gtk::ScrolledWindow) {
    // The list's width is the style's (16 em), so it grows with the text.
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Browse)
        .css_classes(["help-topics", CHOOSER_CLASS])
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
    list.connect_row_selected(move |_, row| {
        if let Some(index) = row.and_then(|row| usize::try_from(row.index()).ok()) {
            show(index);
        }
    });
    let chosen = i32::try_from(position)
        .ok()
        .and_then(|index| list.row_at_index(index));
    list.select_row(chosen.as_ref());
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(height)
        .max_content_height(height)
        .css_classes(["help-topics-scroller"])
        .build();
    (list, scroller)
}

/// Makes the list of topics one Tab stop: GTK's list box takes Tab as
/// Down, which would choose the next topic. Tab goes on to the topic's
/// text, `page`, and Shift+Tab back to `before`, the last button; the
/// arrow keys choose the topic.
fn leave_the_list_with_tab(list: &gtk::ListBox, page: &gtk::ScrolledWindow, before: &gtk::Button) {
    use gtk::gdk;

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

/// The topics `titles` as a drop-down above the topic, for a narrow Help
/// window, with the one at `position` chosen; `show` shows the topic
/// chosen from then on.
fn topic_drop_down(titles: &[String], position: usize, show: impl Fn(usize) + 'static) -> gtk::Widget {
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let chooser = gtk::DropDown::from_strings(&titles);
    chooser.add_css_class(CHOOSER_CLASS);
    chooser.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Help topics",
    ))]);
    chooser.set_selected(u32::try_from(position).unwrap_or_default());
    show(position);
    chooser.connect_selected_notify(move |chooser| {
        show(usize::try_from(chooser.selected()).unwrap_or_default());
    });
    chooser.upcast()
}

/// What takes the keyboard as Help opens: the topic chosen in the list,
/// or the drop-down.
fn help_chooser(dialog: &Dialog) -> Option<gtk::Widget> {
    let chooser = find_with_class(dialog.upcast_ref(), CHOOSER_CLASS)?;
    let chosen = chooser
        .downcast_ref::<gtk::ListBox>()
        .and_then(gtk::ListBox::selected_row);
    Some(chosen.map_or(chooser, Cast::upcast))
}

/// The first widget in `widget` or below it with the class `class`.
fn find_with_class(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    if widget.has_css_class(class) {
        return Some(widget.clone());
    }
    crate::window::children(widget).find_map(|child| find_with_class(&child, class))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{descendants, wait_until, Fixture, TestWindow};

    /// The texts of the widgets with the class `class` in `dialog`.
    fn texts_of(dialog: &Dialog, class: &str) -> Vec<String> {
        descendants::<gtk::Label>(dialog)
            .into_iter()
            .filter(|label| label.has_css_class(class))
            .map(|label| label.text().to_string())
            .collect()
    }

    /// The title of the topic `dialog` shows.
    fn shown_title(dialog: &Dialog) -> String {
        texts_of(dialog, "help-title").join(" | ")
    }

    /// The list of topics of `dialog`.
    fn topic_rows(dialog: &Dialog) -> gtk::ListBox {
        let lists = descendants::<gtk::ListBox>(dialog);
        let topics = lists.into_iter().find(|list| list.has_css_class("help-topics"));
        topics.expect("Help lists its topics")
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

        let (dialog, _) = test.window.help_dialog(test.window.help_topic());

        assert_eq!(dialog.title_text(), "OpenXplorer Help");
        assert_eq!(shown_title(&dialog), "Getting started");
        assert!(dialog
            .texts()
            .iter()
            .any(|text| text.contains("window with tabs")));
        assert_eq!(dialog.button_labels(), [REPORT_ISSUE, "Close"]);
        assert!(
            test.context.recorded_launches().is_empty(),
            "nothing opens by itself"
        );
        dialog.finish();
        test.window.open_issue_tracker();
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
        let (dialog, _) = test.window.help_dialog(FIRST_TOPIC);
        let list = topic_rows(&dialog);
        let listed: Vec<String> = descendants::<gtk::ListBoxRow>(&list)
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
            assert_eq!(shown_title(&dialog), topic.title);
            let headings = texts_of(&dialog, "help-heading");
            assert!(!headings.is_empty(), "{}: its sections have headings", topic.id);
            let text = texts_of(&dialog, "help-text");
            assert!(!text.is_empty(), "{}: it has text", topic.id);
            let marks = texts_of(&dialog, "help-mark");
            for mark in &marks {
                let is_number = mark
                    .strip_suffix('.')
                    .is_some_and(|number| number.parse::<u32>().is_ok());
                assert!(mark == "\u{2022}" || is_number, "{}: {mark:?}", topic.id);
            }
            for shown in headings.iter().chain(&text).chain([&shown_title(&dialog)]) {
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
            let page = descendants::<gtk::Label>(&dialog);
            let unselectable = page.iter().filter(|label| {
                (label.has_css_class("help-text") || label.has_css_class("help-heading"))
                    && !label.is_selectable()
            });
            assert_eq!(unselectable.count(), 0, "{}: its text can be selected", topic.id);
        }
        dialog.finish();
    }

    /// F1 opens the topic that fits what the window shows, and each of
    /// those topics is in the manual; the banner of Network opens the
    /// topic on network discovery.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn f1_picks_the_topic_of_what_the_window_shows() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let ids: Vec<&str> = crate::manual::topics().iter().map(|topic| topic.id).collect();
        let opens = |expected: &str| {
            let topic = test.window.help_topic();
            assert_eq!(topic, expected);
            assert!(ids.contains(&topic), "{topic} is a topic of the manual");
            let (dialog, _) = test.window.help_dialog(topic);
            assert_eq!(shown_title(&dialog), expected);
            dialog.finish();
        };
        opens("Getting started");

        test.window.navigate("pc:").expect("This PC");
        opens("Drives and phones");
        test.window.navigate("network:///").expect("Network");
        opens("Network locations");
        test.window.navigate("trash:///").expect("the Recycle Bin");
        wait_until("the Recycle Bin", || {
            test.window.command_facts().folder.is_recycle_bin
        });
        opens("Recycle Bin");
        test.window.navigate("ox:settings").expect("Settings");
        opens("Settings");
        test.window.navigate(&fixture.uri()).expect("the folder");
        test.wait_for_listing("the folder");
        test.window.search_box().entry().set_text("notes");
        wait_until("a search", || test.window.is_searching());
        opens("Search");

        assert!(ids.contains(&DISCOVERY_TOPIC));
        let (dialog, _) = test.window.help_dialog(DISCOVERY_TOPIC);
        assert_eq!(shown_title(&dialog), DISCOVERY_TOPIC);
        dialog.finish();
    }

    /// A topic that is not in the manual opens the first one, and over a
    /// narrow window the topics are a drop-down above the topic, which
    /// shows the one chosen.
    ///
    /// parity: CMD-033
    #[gtk::test]
    fn a_narrow_window_chooses_the_topic_from_a_drop_down() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let (dialog, _) = test.window.help_dialog("No such topic");
        assert_eq!(shown_title(&dialog), FIRST_TOPIC);
        assert!(help_chooser(&dialog).is_some_and(|chooser| chooser.is::<gtk::ListBoxRow>()));
        dialog.finish();

        test.window.set_default_size(NARROWEST_FOR_LIST - 60, 620);
        wait_until("the narrow window", || {
            (1..NARROWEST_FOR_LIST).contains(&test.window.width())
        });
        let (dialog, _) = test.window.help_dialog("Search");
        let chooser = help_chooser(&dialog).and_downcast::<gtk::DropDown>();
        let chooser = chooser.expect("a drop-down over a narrow window");
        assert_eq!(shown_title(&dialog), "Search");
        let (_, height, _, _) = chooser.measure(gtk::Orientation::Vertical, -1);
        assert!(
            height >= 30,
            "the drop-down has no room around its text: {height}"
        );
        chooser.set_selected(0);
        assert_eq!(shown_title(&dialog), FIRST_TOPIC);
        dialog.finish();
    }
}
