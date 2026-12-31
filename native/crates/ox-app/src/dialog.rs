// SPDX-License-Identifier: AGPL-3.0-only
//! The app's dialog: one [`DialogFrame`] (title, message, body, error line
//! and buttons, built from the same fields), shown in one of two hosts.
//!
//! Ports `showModal`, `closeModal`, `showMessage` and `textField` of
//! `v2.0.0:desktop/ui/app.js`, drawn as Windows draws a dialog
//! (`native/docs/ui-spec.md` §4.11): a title bar with a small title and a
//! close button, plain text, and the buttons on a footer strip.
//!
//! - [`Dialog`] puts the frame in a window of its own over the browser
//!   window, for every question and form: it can be moved anywhere and
//!   blocks its window alone. [`Dialog::new`] is a form;
//!   [`Dialog::message_box`] and [`Dialog::error_box`] put an icon beside
//!   the words, for a question or a message.
//! - [`DialogLayer`] shows a frame that a caller fills by itself, in the
//!   same kind of window: Restore a copy, the archive dialogs and result
//!   messages; an Open or Save dialog's own question stays inside that
//!   dialog. Properties is a window of its own
//!   ([`crate::properties::PropertiesWindow`]).
//!
//! Both hosts follow the same rules: Escape dismisses the dialog, the
//! content behind it takes no focus or clicks, the dialog is never taller
//! than its window less a margin (its body scrolls instead) and its first
//! frame is drawn at the size it keeps.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `frame` | [`DialogFrame`]: one dialog's title, body, error and buttons |
//! | `fields` | The fields, notes and rows dialog bodies are built from |
//! | `window` | [`Dialog`]: the frame in a modal window, and its answers |
//! | `layer` | [`DialogLayer`]: a frame by itself, in a window or inside one |

mod fields;
mod frame;
mod layer;
mod window;

pub(crate) use fields::{check_row, labelled_entry, note, quiet_text, PropertyGrid};
#[cfg(test)]
pub(crate) use frame::alt_key;
pub(crate) use frame::{add_title_bar_to, DialogFrame, DialogWidth};
pub(crate) use layer::DialogLayer;
pub(crate) use window::{show_error, show_failure, show_message, DefaultAnswer, Dialog, DialogButton};
