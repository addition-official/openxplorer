// SPDX-License-Identifier: AGPL-3.0-only
//! The question for an item copied into an archive that holds its name
//! already (ARC-032), as Windows 11 asks it for a "Compressed (zipped)
//! Folder" (checked on build 26200): "There is already a file with the same
//! name in this location.", then two large choices, each with the file it
//! keeps: "Copy and Replace" and "Don't copy", and Cancel.
//!
//! It is drawn as the app's other dialogs, not in Windows' old white look.
//! With more than one such item a check box answers for the rest too, as the
//! app's question for a folder does for several files. A folder goes into
//! the one of its name without a question, and its files are asked about. A
//! file and a folder of one name cannot take each other's place: the dialog
//! says so and offers "Don't copy" alone.
//!
//! Every question is asked before the archive is written, so Cancel leaves
//! it as it was, and Undo brings replaced items back
//! ([`ox_core::archive::NameAnswers`]).

use gtk::prelude::*;
use ox_core::archive::{NameAnswers, NamedItem, TakenName};
use ox_core::format::{date_short_time_text, short_size};
use ox_core::i18n::{format_message, gettext, gettext_static, ngettext};

use super::BrowserWindow;
use super::ButtonStyle;
use crate::dialog::{Dialog, DialogButton};
use crate::i18n::message_id;
use crate::icons::{Art, ArtImage};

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

/// The edge of the picture beside a file's facts.
const PICTURE: i32 = 32;
/// The width the dialog opens at.
const WIDTH: i32 = 560;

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
        let is_newer = other.modified.is_some_and(|other| modified > other);
        lines.push(if is_newer {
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

/// A choice: `name` in bold over `about`, then the item it keeps with its
/// picture, name and `facts`.
fn choice(name: &str, about: &str, item: &NamedItem, facts: &[String]) -> gtk::Button {
    let label = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes([class])
            .build()
    };
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 2);
    lines.append(&label(&item.name, "archive-question-name"));
    for fact in facts {
        lines.append(&label(fact, "first-start-description"));
    }
    let art = if item.is_folder {
        Art::Folder
    } else {
        Art::for_file_name(&item.name)
    };
    let picture = ArtImage::new(art, PICTURE);
    picture.set_valign(gtk::Align::Start);
    let shown = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    shown.set_margin_top(8);
    shown.append(&picture);
    shown.append(&lines);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&label(name, "first-start-name"));
    content.append(&label(about, "first-start-description"));
    content.append(&shown);
    let button = gtk::Button::builder()
        .child(&content)
        .hexpand(true)
        .css_classes(["first-start-choice"])
        .build();
    let described = [about.to_owned(), item.name.clone()]
        .into_iter()
        .chain(facts.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    button.update_property(&[
        gtk::accessible::Property::Label(name),
        gtk::accessible::Property::Description(&described),
    ]);
    button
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
        let dialog = Dialog::new(self, gettext_static(heading), &message);
        dialog.set_title(Some(gettext_static(TITLE)));
        dialog.set_default_size(WIDTH, -1);
        let choices = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["first-start-choices"])
            .build();
        let replace = taken.is_replaceable().then(|| {
            let mut lines: Vec<String> = place_of(&taken.source_uri).into_iter().collect();
            lines.extend(facts(&taken.added, &taken.present));
            choice(
                gettext_static(REPLACE),
                gettext_static(REPLACE_ABOUT),
                &taken.added,
                &lines,
            )
        });
        if let Some(replace) = &replace {
            choices.append(replace);
        }
        let about = if taken.present.is_folder {
            LEAVE_FOLDER_ABOUT
        } else {
            LEAVE_ABOUT
        };
        let lines = facts(&taken.present, &taken.added);
        let leave = choice(
            gettext_static(LEAVE),
            gettext_static(about),
            &taken.present,
            &lines,
        );
        choices.append(&leave);
        dialog.add_field(&choices);
        let replace = replace.map(|replace| dialog.add_answer(&replace));
        let kept = leave.clone();
        let leave = dialog.add_answer(&leave);
        let for_the_rest = (rest > 0).then(|| {
            let count = u64::try_from(rest).unwrap_or(u64::MAX);
            let label = ngettext(
                "Do this for the next {count} item too",
                "Do this for the next {count} items too",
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
        // The choice that changes nothing has the keyboard.
        dialog.open_focusing(&kept);
        Question {
            dialog,
            replace,
            leave,
            for_the_rest,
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
                answers.replace(&name.path);
                continue;
            }
            let question = self.taken_name_question(name, taken.len() - index - 1);
            let answer = question.dialog.next_response().await;
            question.dialog.finish();
            let for_the_rest = question.for_the_rest.is_some_and(|check| check.is_active());
            if answer.is_some() && answer == question.replace {
                answers.replace(&name.path);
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
