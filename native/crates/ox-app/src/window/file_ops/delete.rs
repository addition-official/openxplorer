// SPDX-License-Identifier: AGPL-3.0-only
//! Delete and Shift+Delete, with their confirmations (OPS-015, OPS-016,
//! OPS-017, OPS-018).
//!
//! Ports `trash` in `v2.0.0:desktop/ui/app.js`, behaving as Windows 11's File
//! Explorer does. Delete decides each item by its own folder: where the
//! folder has a Trash the item goes to the Recycle Bin, elsewhere it is
//! deleted permanently (a folder GIO cannot be asked about counts as
//! having a Trash, so a failed check never becomes a permanent delete). As
//! in Windows, Delete moves items to the Recycle Bin without asking unless
//! the settings say to ask (SET-010), and a permanent delete asks first.
//! The Recycle Bin items run first, then the others, each as an operation
//! of its own. Shift+Delete, which the Python app did not have, deletes
//! the selection permanently after its own confirmation.
//!
//! The confirmations are Windows Explorer's: "Delete File", "Delete
//! Folder" or "Delete Multiple Items", "Are you sure you want to
//! permanently delete this file?" (or to move it to the Recycle Bin), with
//! one item's picture, name, Type, Size and Date modified (a folder's Date
//! created) under the question, and Yes, which has focus, and No.
//! The question leaves the folder window usable, as in Windows
//! ([`super::delete_question`]), so Yes is for the items as the question
//! showed them: one that changed meanwhile is left alone and asked about
//! again as it is by then. Right before an item goes it is compared once more.
//! Several questions can be open beside each other, each with its own items.
//! Afterwards the item that followed the removed ones is selected, as in
//! Dolphin, so Delete can be pressed again (SEL-017). In the Recycle Bin,
//! both delete the selected items for good ([`super::recycle_bin`]). Items
//! dropped on the Recycle Bin go the way of Delete (OPS-045).

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use gtk::gio::prelude::*;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{entry_from_info, Entry, EntryKind, ATTRIBUTES};
use ox_core::i18n::format_message;
use ox_core::ops::{
    items_still_there, note_chosen_items, note_items_in_question, permanent_delete_confirmation, plan_delete,
    DeleteConfirmation, DeleteItem, DeletePlan, DeleteSubject, TransferRequest,
};
use ox_core::transfer::{
    AskedItem, Cancellation, ChosenItems, ConflictPolicy, Opened, ShownItems, TransferMode,
};

use super::delete_question::{AskedItems, Asker, DeleteQuestion};
use super::FileCommand;
use crate::app_context::Uses;
use crate::icons::{Art, ArtImage};
use crate::volumes::{VolumeKind, VolumeState};
use crate::window::BrowserWindow;

/// How long a confirmation waits for its one item's details before it
/// asks without them, so a slow share never holds the question back.
const DETAILS_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a question about items on this computer waits until they are
/// read; those of a large folder are read to the end while it is open.
const READING_DELAY: Duration = Duration::from_millis(300);

/// How Delete deletes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// Each item goes to its folder's Recycle Bin, where there is one.
    RecycleBin,
    /// Every item goes for good.
    ForGood,
}

/// What must be free for the answer Yes to be carried out.
pub(super) enum Needs {
    /// A job beside others that deletes these items.
    Job(Vec<String>),
    /// An operation that runs alone, on these places.
    Alone(Vec<String>),
    /// Nothing: the operation that asks runs already.
    Nothing,
}

/// The size of the item's picture beside its details.
const DETAILS_ART_SIZE: i32 = 60;

#[cfg(test)]
thread_local! {
    /// Items tests report as having no Recycle Bin, as a share's: GIO's
    /// own answer for a local folder depends on who runs the tests (root
    /// may write even into a read-only folder).
    static WITHOUT_RECYCLE_BIN: std::cell::RefCell<Vec<gio::File>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Makes the item at `uri` have no Recycle Bin, as on a share, for this
/// test's thread.
#[cfg(test)]
pub(crate) fn report_no_recycle_bin(uri: &str) {
    WITHOUT_RECYCLE_BIN.with(|items| items.borrow_mut().push(gio::File::for_uri(uri)));
}

#[cfg(test)]
fn has_no_recycle_bin(uri: &str) -> bool {
    let file = gio::File::for_uri(uri);
    WITHOUT_RECYCLE_BIN.with(|items| items.borrow().iter().any(|item| item.equal(&file)))
}

/// `uris` with the names their confirmations show.
pub(super) fn named_items(uris: Vec<String>) -> Vec<DeleteItem> {
    uris.into_iter()
        .map(|uri| {
            let name = gio::File::for_uri(&uri)
                .basename()
                .map_or_else(|| uri.clone(), |name| name.to_string_lossy().into_owned());
            #[cfg(test)]
            let can_trash = has_no_recycle_bin(&uri).then_some(false);
            #[cfg(not(test))]
            let can_trash = None;
            DeleteItem { uri, name, can_trash }
        })
        .collect()
}

/// `items`' one item as GIO reports it now, for the details its
/// confirmation shows; `None` for several items, and when the item cannot
/// be read in [`DETAILS_TIMEOUT`]. A link is read as itself, as Delete
/// removes the link.
async fn single_entry(items: &[DeleteItem]) -> Option<Entry> {
    let [item] = items else {
        return None;
    };
    let file = gio::File::for_uri(&item.uri);
    let query = file.query_info_future(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        glib::Priority::DEFAULT,
    );
    let info = glib::future_with_timeout(DETAILS_TIMEOUT, query)
        .await
        .ok()?
        .ok()?;
    Some(entry_from_info(&file, &info))
}

/// Whether `entry` is a folder, which Windows asks about as "this folder".
fn is_folder(entry: &Entry) -> bool {
    entry.kind == EntryKind::Directory
}

/// The lines Windows' Delete File dialog shows under an item's name: a
/// file's Type, Size and Date modified, or a folder's Date created when
/// the backend reports it.
fn detail_lines(entry: &Entry) -> Vec<String> {
    if is_folder(entry) {
        return entry
            .meta
            .created
            .map(|created| {
                format_message(
                    "Date created: {date}",
                    &[("date", &ox_core::format::date_short_time_text(Some(created)))],
                )
            })
            .into_iter()
            .collect();
    }
    vec![
        format_message("Type: {type}", &[("type", &entry.type_label)]),
        format_message(
            "Size: {size}",
            &[("size", &ox_core::format::size_text(entry.size))],
        ),
        format_message(
            "Date modified: {date}",
            &[("date", &ox_core::format::date_short_time_text(entry.modified))],
        ),
    ]
}

/// The longest name a confirmation shows on one line, unwrapped.
const SHORT_NAME_CHARS: usize = 40;

/// The one item a confirmation asks about, under its question: its picture
/// and name, then [`detail_lines`], as Windows shows them; only the name
/// when the item could not be read.
fn item_details(item: &DeleteItem, entry: Option<&Entry>) -> gtk::Box {
    let row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["delete-item"])
        .build();
    if let Some(entry) = entry {
        let art = ArtImage::new(Art::for_entry(entry), DETAILS_ART_SIZE);
        art.set_valign(gtk::Align::Start);
        row.append(&art);
    }
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let details = entry.map(detail_lines).unwrap_or_default();
    for text in std::iter::once(&item.name).chain(&details) {
        // A short line, such as a name, keeps its own line, also with no detail beside it
        // to widen the dialog (a new folder on a share), so it never
        // breaks inside a word; a long one wraps.
        let is_short = text.chars().count() <= SHORT_NAME_CHARS;
        let line = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .wrap(!is_short)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(50)
            .build();
        lines.append(&line);
    }
    row.append(&lines);
    row
}

/// [`item_details`] of an item as it is listed.
pub(in crate::window) fn listed_item_details(entry: &Entry) -> gtk::Box {
    let item = DeleteItem {
        uri: entry.uri.clone(),
        name: entry.name.clone(),
        can_trash: entry.can_trash,
    };
    item_details(&item, Some(entry))
}

/// What `items` are now, to delete only these.
async fn noted(items: &[DeleteItem]) -> ChosenItems {
    note_chosen_items(items.iter().map(|item| item.uri.clone()).collect()).await
}

/// A Trash or delete request for `uris`.
fn removal(mode: TransferMode, uris: Vec<String>) -> TransferRequest {
    TransferRequest {
        mode,
        uris,
        destination_folder: None,
        policy: ConflictPolicy::Skip,
    }
}

impl BrowserWindow {
    /// The selected items, as the confirmations name them.
    pub(super) fn items_to_delete(&self) -> Vec<DeleteItem> {
        let items = self.folder_pane().model().selected_items();
        items
            .iter()
            .map(|item| DeleteItem {
                uri: item.entry().uri.clone(),
                name: item.entry().name.clone(),
                can_trash: item.entry().can_trash,
            })
            .collect()
    }

    /// The selected items on shares and devices as they are listed, by
    /// address: what they are compared with before they go, as asking the
    /// server about each would hold the question back.
    fn listed_items(&self) -> HashMap<String, Entry> {
        let items = self.folder_pane().model().selected_items();
        let on_share = items.iter().filter(|item| !item.entry().uri.starts_with("file:"));
        on_share
            .map(|item| (item.entry().uri.clone(), item.entry().clone()))
            .collect()
    }

    /// Whether Shift is held now. A button or a menu item runs its action
    /// with no key event to read, so this asks the keyboard, as Windows
    /// Explorer does when Delete is clicked with Shift held.
    pub(super) fn shift_is_held(&self) -> bool {
        #[cfg(test)]
        if self.imp().test_shift_held.get() {
            return true;
        }
        let keyboard = WidgetExt::display(self)
            .default_seat()
            .and_then(|seat| seat.keyboard());
        keyboard.is_some_and(|keyboard| {
            keyboard
                .modifier_state()
                .contains(gtk::gdk::ModifierType::SHIFT_MASK)
        })
    }

    /// Holds Shift, or lets go of it, for the commands run next, for
    /// tests.
    #[cfg(test)]
    pub(crate) fn hold_shift_for_tests(&self, held: bool) {
        self.imp().test_shift_held.set(held);
    }

    /// Delete: asks, then moves each selected item to its folder's Trash,
    /// or deletes it where the folder has none.
    pub(crate) async fn delete_selection(&self) {
        if !self.allows(FileCommand::Delete) {
            return;
        }
        // Inside an archive the items are removed from it (ARC-030).
        if let Some(inside) = self.shown_editable_archive() {
            self.delete_archive_members(inside).await;
            return;
        }
        // A row selected on Home stands for its file (HOME-036).
        if let Some(uri) = self.selected_home_file() {
            self.trash_dropped(vec![uri]).await;
            return;
        }
        if self.shows_recycle_bin() {
            self.delete_from_recycle_bin().await;
            return;
        }
        let next = self.uri_after_selection();
        self.delete_asking(self.items_to_delete(), self.listed_items(), Way::RecycleBin, next)
            .await;
    }

    /// Items dropped on the Recycle Bin, or a folder of the folder tree:
    /// moved to the Trash with Delete's confirmation (OPS-045, SIDE-028).
    pub(crate) async fn trash_dropped(&self, uris: Vec<String>) {
        self.delete_asking(named_items(uris), HashMap::new(), Way::RecycleBin, None)
            .await;
    }

    /// Yes in "Problem with Shortcut": the broken shortcut at `uri`, a link
    /// to nothing or a `.desktop` link, is deleted permanently, as Windows
    /// 11 deletes it, without asking again: the question was the
    /// confirmation (OPEN-028). Only the shortcut itself goes; the
    /// operation never follows a link, and checks the folder's write
    /// protection, as any deletion does.
    pub(crate) async fn delete_shortcut(&self, uri: String) {
        let start = self.operation_start();
        let chosen = note_chosen_items(vec![uri.clone()]).await;
        self.run_deletion(&removal(TransferMode::Delete, vec![uri]), chosen, None, &start)
            .await;
    }

    /// Deletes the folder tree's folder at `uri` permanently, after
    /// Shift+Delete's confirmation (SIDE-028).
    pub(crate) async fn delete_permanently_at(&self, uri: &str) {
        let items = named_items(vec![uri.to_owned()]);
        self.delete_asking(items, HashMap::new(), Way::ForGood, None)
            .await;
    }

    /// Asks, then deletes `items` in the given way; `next` is selected
    /// afterwards. An item on a share is compared with how `listed` has it.
    ///
    /// The folder window stays usable meanwhile, so nothing here depends on
    /// what it shows or has selected by the time of the answer. An item that
    /// is not as the question showed it is left alone, and asked about again
    /// once the others went.
    async fn delete_asking(
        &self,
        mut items: Vec<DeleteItem>,
        mut listed: HashMap<String, Entry>,
        way: Way,
        next: Option<String>,
    ) {
        let start = self.operation_start();
        let mut is_again = false;
        while !items.is_empty() {
            let asked = AskedItems::listening();
            // Before anything is asked: what is deleted is what the user sees.
            let chosen = noted(&items).await;
            let Some(plan) = self.deletion_plan(&items, way).await else {
                return;
            };
            let preferences = self.context().settings_data().preferences;
            let asks = (!plan.to_trash.is_empty() && preferences.confirm_trash)
                || (!plan.to_delete.is_empty() && preferences.confirm_delete);
            if asks {
                let words = |subject| match way {
                    Way::RecycleBin => plan.confirmation(subject),
                    Way::ForGood => permanent_delete_confirmation(subject),
                };
                let is_unexpected = is_again || self.has_moved_on(&start);
                let shown = self.agreed_items(&items, &mut listed, words, is_unexpected).await;
                let Some(shown) = shown else {
                    return;
                };
                chosen.agree(shown);
            }
            let mut left = Vec::new();
            for (mode, uris) in [
                (TransferMode::Trash, plan.to_trash),
                (TransferMode::Delete, plan.to_delete),
            ] {
                // Another operation may have begun since Yes, as that of
                // another question, which may also have taken some of these.
                let uris = if asks && !uris.is_empty() {
                    match self.left_for(&asked, uris).await {
                        Some(uris) => uris,
                        None => return,
                    }
                } else {
                    uris
                };
                if !uris.is_empty() {
                    let request = removal(mode, uris);
                    left.extend(
                        self.run_deletion(&request, chosen.clone(), next.as_deref(), &start)
                            .await,
                    );
                }
            }
            let left = items_still_there(left).await;
            items.retain(|item| left.contains(&item.uri));
            listed.clear();
            is_again = true;
        }
    }

    /// Those of `uris`, agreed to in the question of `asked`, that are left to
    /// delete once it may begin, which the caller does at once; `None` when it
    /// may not.
    async fn left_for(&self, asked: &AskedItems, mut uris: Vec<String>) -> Option<Vec<String>> {
        loop {
            let known = asked.count();
            let gone = asked.gone(&uris).await;
            uris.retain(|uri| !gone.contains(uri));
            if uris.is_empty() {
                return Some(uris);
            }
            let uses = Uses::items(&uris);
            if !self.has_its_turn(|| self.transfer_refusal(&uses)).await {
                return None;
            }
            if asked.count() == known {
                return Some(uris);
            }
        }
    }

    /// Which of `items` go to a Recycle Bin and which for good.
    async fn deletion_plan(&self, items: &[DeleteItem], way: Way) -> Option<DeletePlan> {
        if way == Way::ForGood {
            return Some(DeletePlan {
                to_trash: Vec::new(),
                to_delete: items.iter().map(|item| item.uri.clone()).collect(),
            });
        }
        // Only a cancellation fails the plan, and nothing cancels it here.
        let plan = plan_delete(items, &Cancellation::new()).await.ok()?;
        // OPS-018: on a removable drive, the drive's own Trash unless the
        // settings say to delete there permanently, as Windows does.
        let is_permanent = self
            .context()
            .settings_data()
            .preferences
            .delete_removable_permanently;
        Some(if is_permanent {
            plan.deleting_permanently_inside(&self.removable_drive_roots())
        } else {
            plan
        })
    }

    /// Asks about `items` in `words`; for Yes, the items as the question
    /// showed them. They are read before it opens, or a large folder while it
    /// is open: what changes after it opened is told by its date.
    async fn agreed_items(
        &self,
        items: &[DeleteItem],
        listed: &mut HashMap<String, Entry>,
        words: impl FnOnce(DeleteSubject) -> DeleteConfirmation,
        is_unexpected: bool,
    ) -> Option<ShownItems> {
        let is_on_share = |item: &DeleteItem| !item.uri.starts_with("file:");
        let mut entry = None;
        // One item on a share is compared with what the question shows of it.
        if let [item] = items {
            if is_on_share(item) {
                entry = single_entry(items).await;
                if let Some(entry) = &entry {
                    listed.insert(item.uri.clone(), entry.clone());
                }
            }
        }
        let asked = items.iter().map(|item| AskedItem {
            uri: item.uri.clone(),
            listed: listed.get(&item.uri).cloned(),
        });
        let opened = Opened::default();
        let reading = note_items_in_question(asked.collect(), Opened::clone(&opened));
        let (done, read) = async_channel::bounded(1);
        glib::spawn_future_local(async move {
            let _ = done.send(reading.await).await;
        });
        let delay = if items.iter().any(is_on_share) {
            DETAILS_TIMEOUT
        } else {
            READING_DELAY
        };
        let shown = glib::future_with_timeout(delay, read.recv()).await;
        let _ = opened.set(SystemTime::now());
        if entry.is_none() {
            entry = single_entry(items).await;
        }
        let uris = items.iter().map(|item| item.uri.clone()).collect();
        let is_yes = self
            .ask_about(
                items,
                entry.as_ref(),
                words,
                is_unexpected,
                (Asker::Delete, &Needs::Job(uris)),
            )
            .await;
        if !is_yes {
            return None;
        }
        match shown {
            Ok(shown) => shown.ok(),
            Err(_) => read.recv().await.ok(),
        }
    }

    /// The roots of the mounted removable drives (a USB stick, an SD
    /// card), as Send to and Format tell them: a drive that can be ejected
    /// or powered off.
    fn removable_drive_roots(&self) -> Vec<String> {
        self.imp()
            .volumes
            .borrow()
            .iter()
            .filter_map(|row| match &row.state {
                VolumeState::Mounted { uri, controls }
                    if row.kind == VolumeKind::Drive && (controls.can_eject || controls.can_stop) =>
                {
                    Some(uri.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Shift+Delete: asks, then deletes the selection permanently, even
    /// where a Trash exists (OPS-016).
    pub(crate) async fn delete_selection_permanently(&self) {
        if !self.allows(FileCommand::DeletePermanently) {
            return;
        }
        if let Some(inside) = self.shown_editable_archive() {
            self.delete_archive_members(inside).await;
            return;
        }
        if let Some(uri) = self.selected_home_file() {
            self.delete_permanently_at(&uri).await;
            return;
        }
        if self.shows_recycle_bin() {
            self.delete_from_recycle_bin().await;
            return;
        }
        let next = self.uri_after_selection();
        self.delete_asking(self.items_to_delete(), self.listed_items(), Way::ForGood, next)
            .await;
    }

    /// Whether everything at `uris` can go to a Recycle Bin.
    pub(in crate::window) async fn all_can_be_recycled(&self, uris: &[String]) -> bool {
        let plan = plan_delete(&named_items(uris.to_vec()), &Cancellation::new()).await;
        plan.is_ok_and(|plan| plan.to_delete.is_empty())
    }

    /// Asks before `items` are deleted permanently, unless the settings
    /// say not to ask (SET-010); true when they may be deleted.
    pub(super) async fn confirms_permanent_delete(
        &self,
        items: &[DeleteItem],
        is_unexpected: bool,
        asker: Asker,
        needs: &Needs,
    ) -> bool {
        !self.context().settings_data().preferences.confirm_delete
            || self
                .confirm_deletion(items, permanent_delete_confirmation, is_unexpected, asker, needs)
                .await
    }

    /// Asks about `items` as Windows Explorer does: the question
    /// `confirmation` words for what they are, one item's details under
    /// it, and Yes, which has focus and Enter presses, and No, which
    /// Escape also answers. True for Yes, which counts once what it `needs`
    /// is free. A question that `is_unexpected` opens on No
    /// ([`super::delete_question`]).
    pub(super) async fn confirm_deletion(
        &self,
        items: &[DeleteItem],
        confirmation: impl FnOnce(DeleteSubject) -> DeleteConfirmation,
        is_unexpected: bool,
        asker: Asker,
        needs: &Needs,
    ) -> bool {
        let entry = single_entry(items).await;
        self.ask_about(items, entry.as_ref(), confirmation, is_unexpected, (asker, needs))
            .await
    }

    /// [`Self::confirm_deletion`] with `entry`, the one item as it was read.
    async fn ask_about(
        &self,
        items: &[DeleteItem],
        entry: Option<&Entry>,
        confirmation: impl FnOnce(DeleteSubject) -> DeleteConfirmation,
        is_unexpected: bool,
        (asker, needs): (Asker, &Needs),
    ) -> bool {
        let is_one_folder = items.len() == 1 && entry.is_some_and(is_folder);
        let details = match items {
            [item] => Some(item_details(item, entry)),
            _ => None,
        };
        let refusal = || match needs {
            Needs::Job(uris) => self.transfer_refusal(&Uses::items(uris)),
            Needs::Alone(places) => self.operation_refusal(&Uses::items(places)),
            Needs::Nothing => None,
        };
        self.ask_to_delete(DeleteQuestion {
            asker,
            uris: items.iter().map(|item| item.uri.clone()).collect(),
            confirmation: confirmation(DeleteSubject::of(items.len(), is_one_folder)),
            shows_a_folder: is_one_folder,
            details,
            is_unexpected,
            refusal: &refusal,
            keeps: None,
        })
        .await
    }

    /// True while the tab shows the Recycle Bin itself.
    pub(crate) fn shows_recycle_bin(&self) -> bool {
        self.command_facts().folder.is_recycle_bin
    }
}
