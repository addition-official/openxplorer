// SPDX-License-Identifier: AGPL-3.0-only
//! The question for an item copied into an archive that holds its name
//! already (ARC-032), as Windows 11 asks it for a "Compressed (zipped)
//! Folder" (checked on build 26200): "There is already a file with the same
//! name in this location.", then two large choices, each with the file it
//! keeps: "Copy and Replace" and "Don't copy", and Cancel.
//!
//! It is laid out as Windows' window, measured at 100 % (ui-spec.md §4.11):
//! the title bar of the app's message boxes, a heading, and two links without
//! boxes, each lit up and clicked as a whole. Its colours are the app's
//! theme's, as Windows leaves this window white in dark mode too.
//!
//! With more than one such item a check box answers for the rest too, as the
//! app's question for a folder does for several files, in the words Windows
//! Vista and 7 had in this window; Windows 11 showed no such box. A folder
//! goes into the one of its name without a question, and its files are asked
//! about. A file and a folder of one name cannot take each other's place: the
//! dialog says so and offers "Don't copy" alone.
//!
//! Every question is asked before the archive is written, so Cancel leaves
//! it as it was. No Undo brings replaced items back, as with every change
//! inside an archive ([`ox_core::archive::NameAnswers`]).

use gtk::prelude::*;
use ox_core::archive::{NameAnswers, NamedItem, TakenName};
use ox_core::format::{date_short_time_text, short_size};
use ox_core::i18n::{format_message, gettext, gettext_static, ngettext};

use super::BrowserWindow;
use super::ButtonStyle;
use crate::dialog::{Dialog, DialogButton};
use crate::i18n::message_id;
use crate::icons::{Art, ArtImage, Icon};

/// The dialog's name for the desktop.
const TITLE: &str = message_id("Copy File");
const FILE_IS_THERE: &str = message_id("There is already a file with the same name in this location.");
const FOLDER_IS_THERE: &str = message_id("There is already a folder with the same name in this location.");
const CLICK_ONE: &str = message_id("Click the file you want to keep");
const REPLACE: &str = message_id("Copy and Replace");
const REPLACE_ABOUT: &str =
    message_id("Replace the file in the destination folder with the file you are copying:");
const LEAVE: &str = message_id("Don't copy");
const LEAVE_ABOUT: &str = message_id("No files will be changed. Leave this file in the destination folder:");
const LEAVE_FOLDER_ABOUT: &str =
    message_id("No files will be changed. Leave this folder in the destination folder:");
/// Said in the question when it is answered while the window writes files.
const ANOTHER_RUNS: &str =
    message_id("Another file operation is running. Choose again when it has finished.");

/// The edge of the picture beside a file's facts: a file's page is then as
/// large as in Windows, 42 by 54.
const PICTURE: i32 = 54;
/// The edge of the picture of the arrow before a choice's name: the arrow
/// in it is then 18 wide with a line of 2, as in Windows.
const ARROW: i32 = 24;
/// The characters a sentence holds before it wraps. Windows' stand on one
/// line each; the window grows to that.
const LINE: i32 = 90;
/// Whether the folder window waits for the answer. In Windows it does not:
/// it can be used, and go elsewhere, while the question is open beside it.
/// What keeps that safe is in `BrowserWindow::add_asking_about_names`. As the
/// window's child the question stays in front of it, and closing the window
/// cancels it (`BrowserWindow::cancel_open_questions`).
const BLOCKS_THE_FOLDER_WINDOW: bool = false;

/// The open question about one item.
struct Question {
    dialog: Dialog,
    replace: Option<DialogButton>,
    leave: DialogButton,
    /// "Do this for the next …", with more to ask about.
    for_the_rest: Option<gtk::CheckButton>,
}

/// What `item` says of itself, `other` being the one it is compared with:
/// its size and date, and whether it is the larger and the newer one.
fn facts(item: &NamedItem, other: &NamedItem) -> Vec<String> {
    let mut lines = Vec::new();
    if !item.is_folder {
        let size = short_size(item.size);
        let is_larger = !other.is_folder && item.size > other.size;
        lines.push(if is_larger {
            format_message("Size: {size} (larger)", &[("size", &size)])
        } else {
            format_message("Size: {size}", &[("size", &size)])
        });
    }
    if let Some(modified) = item.modified {
        let date = date_short_time_text(Some(modified));
        lines.push(if item.is_newer {
            format_message("Date modified: {date} (newer)", &[("date", &date)])
        } else {
            format_message("Date modified: {date}", &[("date", &date)])
        });
    }
    lines
}

/// The folder the item at `uri` is copied from, to show; `None` for one out
/// of another archive, which was only put in the app's cache on its way.
fn place_of(uri: &str) -> Option<String> {
    let folder = gtk::gio::File::for_uri(uri).parent()?;
    (!super::zip_copies::is_zip_copy(uri)).then(|| folder.parse_name().to_string())
}

/// `folder`, the whole path of the folder an item is copied from, as Windows
/// shows it: its name, then where it is, in brackets.
fn named_place(folder: &str) -> String {
    match folder.trim_end_matches('/').rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => format!("{name} ({folder})"),
        _ => folder.to_owned(),
    }
}

/// A line that ends in "…" where it does not fit, with all of it in a
/// tooltip then, so that a long name does not widen the window.
fn cut_line(text: &str, class: &str) -> gtk::Label {
    let line = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .single_line_mode(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(1)
        .has_tooltip(true)
        .css_classes([class])
        .build();
    line.connect_query_tooltip(|line, _, _, _, tooltip| {
        let is_cut = line.layout().is_ellipsized();
        tooltip.set_text(is_cut.then(|| line.text()).as_deref());
        is_cut
    });
    line
}

/// What a choice does, and the item it keeps.
struct Choice<'a> {
    name: &'a str,
    about: &'a str,
    item: &'a NamedItem,
    /// The folder the item is copied from ([`place_of`]).
    place: Option<String>,
    /// The item's size and date ([`facts`]).
    facts: Vec<String>,
    /// Whether the item's picture is beside its facts.
    has_picture: bool,
}

impl Choice<'_> {
    /// The choice as a link: an arrow and the name over what it does, then
    /// the item, and no box around them. All of it is one button.
    fn button(&self) -> gtk::Button {
        let sentence = |text: &str, class: &str| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .max_width_chars(LINE)
                .css_classes([class])
                .build()
        };
        let lines = gtk::Box::new(gtk::Orientation::Vertical, 0);
        lines.append(&cut_line(&self.item.name, "archive-question-file"));
        if let Some(place) = &self.place {
            lines.append(&cut_line(&named_place(place), "archive-question-place"));
        }
        for fact in &self.facts {
            lines.append(&sentence(fact, "archive-question-fact"));
        }
        let shown = gtk::Box::builder().css_classes(["archive-question-item"]).build();
        if self.has_picture {
            let picture = ArtImage::new(Art::for_file_name(&self.item.name), PICTURE);
            picture.set_valign(gtk::Align::Start);
            shown.add_css_class("with-picture");
            shown.append(&picture);
        }
        shown.append(&lines);
        let words = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        words.append(&sentence(self.name, "archive-question-name"));
        words.append(&sentence(self.about, "archive-question-about"));
        words.append(&shown);
        let arrow = crate::icons::image(Icon::ArrowRightFilled, ARROW);
        arrow.set_valign(gtk::Align::Start);
        arrow.add_css_class("archive-question-arrow");
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&arrow);
        content.append(&words);
        let button = gtk::Button::builder()
            .child(&content)
            .css_classes(["archive-question-choice"])
            .build();
        let described = [self.about.to_owned(), self.item.name.clone()]
            .into_iter()
            .chain(self.place.clone())
            .chain(self.facts.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        button.update_property(&[
            gtk::accessible::Property::Label(self.name),
            gtk::accessible::Property::Description(&described),
        ]);
        button
    }
}

impl BrowserWindow {
    /// The question about `taken`, with `rest` more after it.
    fn taken_name_question(&self, taken: &TakenName, rest: usize) -> Question {
        let heading = if taken.present.is_folder {
            FOLDER_IS_THERE
        } else {
            FILE_IS_THERE
        };
        let message = if taken.is_replaceable() {
            gettext(CLICK_ONE)
        } else {
            let name = [("name", taken.added.name.as_str())];
            if taken.added.is_folder {
                format_message(
                    "A folder cannot take the place of a file, so {name} cannot be copied here.",
                    &name,
                )
            } else {
                format_message(
                    "A file cannot take the place of a folder, so {name} cannot be copied here.",
                    &name,
                )
            }
        };
        let dialog = Dialog::captioned(self, gettext_static(TITLE), gettext_static(heading), &message);
        dialog.add_css_class("archive-question");
        dialog.wrap_heading_at(LINE);
        dialog.set_modal(BLOCKS_THE_FOLDER_WINDOW);
        let choices = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["archive-question-choices"])
            .build();
        let replace = taken.is_replaceable().then(|| {
            let choice = Choice {
                name: gettext_static(REPLACE),
                about: gettext_static(REPLACE_ABOUT),
                item: &taken.added,
                place: place_of(&taken.source_uri),
                facts: facts(&taken.added, &taken.present),
                has_picture: true,
            };
            choice.button()
        });
        if let Some(replace) = &replace {
            choices.append(replace);
        }
        let about = if taken.present.is_folder {
            LEAVE_FOLDER_ABOUT
        } else {
            LEAVE_ABOUT
        };
        let leave = Choice {
            name: gettext_static(LEAVE),
            about: gettext_static(about),
            item: &taken.present,
            place: None,
            facts: facts(&taken.present, &taken.added),
            has_picture: false,
        };
        let leave = leave.button();
        choices.append(&leave);
        dialog.add_field(&choices);
        let replace = replace.map(|replace| dialog.add_answer(&replace));
        let kept = leave.clone();
        let leave = dialog.add_answer(&leave);
        let for_the_rest = (rest > 0).then(|| {
            let count = u64::try_from(rest).unwrap_or(u64::MAX);
            let label = ngettext(
                "Do this for the next conflict",
                "Do this for the next {count} conflicts",
                count,
            );
            let shown = ox_core::format::group_digits(count);
            let check = gtk::CheckButton::with_label(&label.replace("{count}", &shown));
            check.set_hexpand(true);
            check.set_halign(gtk::Align::Start);
            dialog.add_footer_start(&check);
            check
        });
        dialog.add_button(gettext_static("Cancel"), ButtonStyle::Bordered);
        // The choice that changes nothing has the keyboard. Its ring shows at
        // once where the user came by the keyboard, and else with the first
        // key, as the links have no boxes.
        dialog.set_focus_visible(self.gets_focus_visible());
        dialog.open_focusing(&kept);
        Question {
            dialog,
            replace,
            leave,
            for_the_rest,
        }
    }

    /// The choice made in `question`; `None` for Cancel. While another
    /// operation the user started meanwhile writes, the question says so and
    /// stays open, so that no answer is lost.
    async fn taken_name_answer(&self, question: &Question) -> Option<DialogButton> {
        loop {
            let answer = question.dialog.next_response().await?;
            let refusal = if self.is_writing_files() {
                Some(gettext(ANOTHER_RUNS))
            } else {
                self.write_refusal()
            };
            match refusal {
                Some(refusal) => question.dialog.show_error(&refusal),
                None => return Some(answer),
            }
        }
    }

    /// Asks about each of `taken` and adds what the user decides to
    /// `answers`; false when they cancelled.
    pub(super) async fn ask_about_taken_names(&self, taken: &[TakenName], answers: &mut NameAnswers) -> bool {
        // What the check box decided for the rest.
        let mut replaces_rest = false;
        let mut leaves_rest = false;
        for (index, name) in taken.iter().enumerate() {
            if leaves_rest {
                answers.leave_out(&name.path);
                continue;
            }
            if replaces_rest && name.is_replaceable() {
                answers.replace(name);
                continue;
            }
            let question = self.taken_name_question(name, taken.len() - index - 1);
            let answer = self.taken_name_answer(&question).await;
            question.dialog.finish();
            let for_the_rest = question.for_the_rest.is_some_and(|check| check.is_active());
            if answer.is_some() && answer == question.replace {
                answers.replace(name);
                replaces_rest = for_the_rest;
            } else if answer == Some(question.leave) {
                answers.leave_out(&name.path);
                leaves_rest = for_the_rest;
            } else {
                return false;
            }
        }
        true
    }
}
