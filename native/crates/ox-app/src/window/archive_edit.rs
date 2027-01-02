// SPDX-License-Identifier: AGPL-3.0-only
//! Changing an archive opened like a folder (ARC-030), as Windows 11 File
//! Explorer changes a "Compressed (zipped) Folder": New ▸ Folder, Paste
//! and dropped items copy in, Rename (F2) renames in place, and Delete
//! removes members after asking, always, since what leaves an archive
//! goes to no Recycle Bin and no Undo brings it back. Undo takes back the
//! others, and a move out of the archive into a folder; after a delete it
//! says why it cannot, and never reverses an older operation instead
//! ([`ox_core::archive::ArchiveStep`]). An added item whose name the
//! archive holds is asked about before anything is written (ARC-032,
//! [`super::archive_question`]).
//!
//! Windows does this for ZIP files; the app does it for TAR (plain,
//! gzip, bzip2, XZ) and 7z archives as well, the owner's decision (rule
//! 2 of `native/docs/ui-spec.md` §1.2). RAR and ISO archives, `.tar.zst`
//! and archives on shares and devices stay read-only. Each change writes
//! the archive again in the background through
//! [`ox_core::archive::ArchiveEditor`], with the progress window and its
//! Cancel, then lists the folder again.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::subclass::prelude::*;

use ox_core::archive::{
    can_edit_archive, ArchiveEdit, ArchiveEditor, ArchiveError, ArchiveState, ArchiveStep, EditedArchive,
    NameAnswers, OutsideItem,
};
use ox_core::entry::EntryKind;
use ox_core::location::{parent_location, same_location, ArchiveLocation};
use ox_core::ops::{permanent_delete_confirmation, DeleteSubject, FinalChange, Operation, UndoRecord};
use ox_core::transfer::Cancellation;

use super::file_ops::{listed_item_details, mark_unfinished};
use super::file_ops::{Asker, DeleteQuestion, OperationStart};
use super::transfer_panel::TransferKind;
use super::BrowserWindow;
use crate::app_context::Uses;

/// The title of the message that says an edit failed.
pub(super) const NOT_CHANGED: &str = crate::i18n::message_id("The archive was not changed");

/// Said when a drive is pasted or dropped into an archive.
const DRIVE_REFUSED: &str = crate::i18n::message_id(
    "A whole drive cannot be added to an archive. Open the drive and choose its items.",
);

/// The name a new folder starts with, as in any folder.
const NEW_FOLDER_NAME: &str = crate::i18n::message_id("New folder");

/// Whether `uri` is a folder inside an archive the app can change.
pub(crate) fn is_editable_archive_folder(uri: &str) -> bool {
    ArchiveLocation::from_uri(uri)
        .is_some_and(|inside| inside.is_folder() && can_edit_archive(&inside.archive_uri))
}

/// The first of `base`, `base (2)`, `base (3)`… that `taken` does not
/// hold, ignoring case, as Windows numbers a new folder.
fn free_name(base: &str, taken: &[String]) -> String {
    let is_taken = |name: &str| {
        taken
            .iter()
            .any(|other| other.to_lowercase() == name.to_lowercase())
    };
    if !is_taken(base) {
        return base.to_owned();
    }
    (2..=u32::MAX)
        .map(|number| format!("{base} ({number})"))
        .find(|name| !is_taken(name))
        .unwrap_or_else(|| base.to_owned())
}

/// What becomes of an edit in the undo journal.
pub(super) enum Remember {
    /// Undo takes it back, or says why it cannot.
    Step,
    /// The deleted items were cut and are now in a folder as these copies,
    /// in the order of the edit's members; none when Undo could not send the
    /// copies to a Recycle Bin.
    CutOut(Vec<OutsideItem>),
    /// It belongs to a step that is in the journal already.
    PartOfAnother,
}

thread_local! {
    /// The members the open questions are about.
    static ASKED: RefCell<Vec<Weak<AskedMembers>>> = const { RefCell::new(Vec::new()) };
}

/// The members of an archive one question before a delete is about.
struct AskedMembers {
    archive_uri: String,
    /// The archive as the question is about it; `None` when nobody could say.
    state: Cell<Option<ArchiveState>>,
    members: RefCell<Vec<String>>,
}

impl AskedMembers {
    fn new(archive_uri: &str, state: Option<ArchiveState>, members: Vec<String>) -> Rc<Self> {
        let asked = Rc::new(Self {
            archive_uri: archive_uri.to_owned(),
            state: Cell::new(state),
            members: RefCell::new(members),
        });
        ASKED.with_borrow_mut(|all| {
            all.retain(|other| other.strong_count() > 0);
            all.push(Rc::downgrade(&asked));
        });
        asked
    }

    /// Has every open question go on from `edited`, in which the answer to
    /// one of them deleted `removed`: these members are gone for the others.
    /// One about another state of the archive stays as it is, so that its Yes
    /// changes nothing.
    fn follow(edited: &EditedArchive, removed: &[String]) {
        let went = |member: &str| {
            removed
                .iter()
                .any(|removed| member == removed || removed.ends_with('/') && member.starts_with(removed))
        };
        ASKED.with_borrow(|all| {
            for asked in all.iter().filter_map(Weak::upgrade) {
                let is_about_it = same_location(&asked.archive_uri, &edited.uri);
                if is_about_it && asked.state.get() == Some(edited.before) {
                    asked.state.set(Some(edited.after));
                    asked.members.borrow_mut().retain(|member| !went(member));
                }
            }
        });
    }
}

impl BrowserWindow {
    /// The folder inside an archive the tab shows, when the app can change
    /// that archive.
    pub(super) fn shown_editable_archive(&self) -> Option<ArchiveLocation> {
        let shown = self.current_uri()?;
        is_editable_archive_folder(&shown)
            .then(|| ArchiveLocation::from_uri(&shown))
            .flatten()
    }

    /// New ▸ Folder inside an archive: adds "New folder" (or the next
    /// free numbered name), then selects it and renames it in place, as
    /// in any folder.
    pub(super) async fn create_archive_folder(&self, inside: ArchiveLocation) {
        let model = self.folder_pane().model();
        let taken: Vec<String> = (0..model.n_items())
            .filter_map(|position| model.item(position))
            .map(|item| item.entry().name.clone())
            .collect();
        let name = free_name(ox_core::i18n::gettext_static(NEW_FOLDER_NAME), &taken);
        let edit = ArchiveEdit::CreateFolder {
            folder: inside.listing_prefix(),
            name,
        };
        let start = self.operation_start();
        if let Some(edited) = self.run_archive_edit(&inside, edit, Remember::Step, None).await {
            if !self.is_in_use_since(&start) {
                if let Some(tab) = self.imp().session.borrow_mut().active_mut() {
                    tab.renames_selection = true;
                }
            }
            self.show_archive_changes(&inside, &edited, &start);
        }
    }

    /// Paste or a drop into the folder `folder` inside an archive: copies
    /// the items at `uris` into it. A cut is copied too, and its items
    /// stay where they are, so nothing is lost if the archive cannot take
    /// them.
    pub(super) async fn add_to_archive(&self, uris: Vec<String>, folder: &str) {
        self.added_to_archive(uris, folder).await;
    }

    /// [`Self::add_to_archive`]; the folder inside the archive once any of
    /// the items went in, with the step that takes them out again; `None`
    /// when nothing was changed.
    pub(super) async fn added_to_archive(
        &self,
        uris: Vec<String>,
        folder: &str,
    ) -> Option<(ArchiveLocation, ArchiveStep)> {
        let inside = ArchiveLocation::from_uri(folder).filter(|_| is_editable_archive_folder(folder))?;
        if uris.is_empty() {
            return None;
        }
        // Safety rule "a drive is never copied whole": a drive root is
        // refused before anything is written, as no shortcut can stand
        // for it inside an archive.
        if !self.split_drives(&uris).drives.is_empty() {
            self.show_message(ox_core::i18n::gettext_static(DRIVE_REFUSED));
            return None;
        }
        let start = self.start_of(&uris);
        let edit = ArchiveEdit::AddItems {
            uris,
            folder: inside.listing_prefix(),
        };
        let edited = self.add_asking_about_names(&inside, &edit).await?;
        self.show_archive_changes(&inside, &edited, &start);
        if !edited.left_out.is_empty() {
            let created = ox_core::archive::CreatedArchive {
                uri: edited.uri.clone(),
                name: String::new(),
                item_count: 0,
                left_out: edited.left_out.clone(),
            };
            if let Some(text) = crate::archive_view::left_out_text(&created) {
                self.show_failure(
                    &ox_core::i18n::gettext(crate::archive_view::ITEMS_LEFT_OUT),
                    &text,
                );
            }
        }
        Some(inside).zip(ArchiveStep::taking_back(&edit, &edited))
    }

    /// Adds the items of `edit`, asking about each name the archive holds
    /// already, as Windows does ([`super::archive_question`]). Every question
    /// comes before anything is written, so its Cancel leaves the archive as
    /// it was.
    ///
    /// The folder window stays usable meanwhile, so the answers hold only for
    /// what was asked about, wherever the window is by then: `inside` and
    /// `edit` were settled when the items were dropped, the archive counts as
    /// in use, which refuses any other operation of the app that would
    /// change, move or delete it, and one that another program changed or
    /// moved is left alone with a message. An added file that changed is
    /// asked about again.
    async fn add_asking_about_names(
        &self,
        inside: &ArchiveLocation,
        edit: &ArchiveEdit,
    ) -> Option<EditedArchive> {
        let mut answers = NameAnswers::default();
        let mut expected = None;
        loop {
            let editor = ArchiveEditor::new().answering(answers.clone());
            let result = self
                .edit_archive_with(editor, inside, edit.clone(), Remember::Step, expected)
                .await?;
            let Err(ArchiveError::NamesTaken { taken, state }) = result else {
                return self.told_of(inside, result);
            };
            let archive = Uses::items(std::slice::from_ref(&inside.archive_uri));
            let Some(asked_about) = self.context().use_places(&archive) else {
                self.show_message(ox_core::i18n::gettext_static(super::file_ops::IN_USE));
                return None;
            };
            let is_answered = self.ask_about_taken_names(&taken, &mut answers).await;
            // The edit takes the archive over at once, before anything else
            // can.
            drop(asked_about);
            if !is_answered {
                return None;
            }
            expected = Some(state);
        }
    }

    /// Moves `members` of the archive that `folder` is in into `folder`, by
    /// writing the archive once; whether they are there now. Nothing is
    /// moved unless the archive's file is still `state`, that of the cut.
    /// The move was asked for at `start`.
    pub(super) async fn move_cut_members(
        &self,
        folder: &ArchiveLocation,
        members: Vec<String>,
        state: ArchiveState,
        start: &OperationStart,
    ) -> bool {
        let edit = ArchiveEdit::MoveMembers {
            members,
            folder: folder.listing_prefix(),
        };
        let Some(edited) = self
            .run_archive_edit(folder, edit, Remember::Step, Some(state))
            .await
        else {
            return false;
        };
        let is_changed = !edited.changed.is_empty();
        if is_changed {
            self.show_archive_changes(folder, &edited, start);
        }
        is_changed
    }

    /// Delete and Shift+Delete inside an archive: asks, always, then
    /// removes the selected members.
    pub(super) async fn delete_archive_members(&self, inside: ArchiveLocation) {
        let selected: Vec<(String, bool)> = self
            .folder_pane()
            .model()
            .selected_items()
            .iter()
            .filter_map(|item| {
                let entry = item.entry();
                let member = ArchiveLocation::from_uri(&entry.uri)?;
                let is_inside = member.archive_uri == inside.archive_uri && !member.member.is_empty();
                is_inside.then(|| (member.member, entry.kind == EntryKind::Directory))
            })
            .collect();
        let Some((_, first_is_folder)) = selected.first() else {
            return;
        };
        let subject = DeleteSubject::of(selected.len(), *first_is_folder);
        // One item by its name, as anywhere else: questions about two items
        // can be open beside each other.
        let details = match &self.folder_pane().model().selected_items()[..] {
            [item] if selected.len() == 1 => Some(listed_item_details(item.entry())),
            _ => None,
        };
        let start = self.operation_start();
        // What the members are is what the archive is now: another state of
        // it is not what the question was about.
        let archive_uri = inside.archive_uri.clone();
        let state = gtk::gio::spawn_blocking(move || ArchiveState::of(&archive_uri))
            .await
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        let members: Vec<String> = selected.into_iter().map(|(member, _)| member).collect();
        let asked = AskedMembers::new(&inside.archive_uri, state, members.clone());
        if !self
            .confirms_archive_delete(&inside, &members, (subject, details), &start)
            .await
        {
            return;
        }
        // Without those that went with the answer to another question.
        let members = asked.members.take();
        let edited = match asked.state.get() {
            _ if members.is_empty() => None,
            None => self.told_of(&inside, Err(ArchiveError::ArchiveChangedSince)),
            Some(state) => {
                let edit = ArchiveEdit::DeleteMembers {
                    members: members.clone(),
                };
                self.run_archive_edit(&inside, edit, Remember::Step, Some(state))
                    .await
            }
        };
        if let Some(edited) = &edited {
            AskedMembers::follow(edited, &members);
        }
        self.keep_for_questions_again();
        if let Some(edited) = edited {
            self.show_archive_changes(&inside, &edited, &start);
        }
    }

    /// Deletes `members`, cut and pasted elsewhere, from the archive at
    /// `archive_uri`, without a question; whether it was done.
    pub(super) async fn delete_cut_members(
        &self,
        archive_uri: &str,
        members: Vec<String>,
        remember: Remember,
        state: ArchiveState,
    ) -> bool {
        let shown = self.current_uri().as_deref().and_then(ArchiveLocation::from_uri);
        let inside = shown
            .filter(|shown| shown.archive_uri == archive_uri)
            .unwrap_or_else(|| ArchiveLocation::root(archive_uri));
        let edit = ArchiveEdit::DeleteMembers { members };
        let start = self.operation_start();
        match self.run_archive_edit(&inside, edit, remember, Some(state)).await {
            Some(edited) => {
                self.show_archive_changes(&inside, &edited, &start);
                true
            }
            None => false,
        }
    }

    /// Asks before `members` of the archive `inside` is in are deleted, which
    /// is for good: the app's question before a permanent delete, with its
    /// caption ([`permanent_delete_confirmation`]). Yes has focus, No and
    /// Escape keep the items, of which one alone is shown with its `details`.
    /// The folder window stays usable, but the archive
    /// counts as in use, as with [`Self::add_asking_about_names`].
    async fn confirms_archive_delete(
        &self,
        inside: &ArchiveLocation,
        members: &[String],
        (subject, details): (DeleteSubject, Option<gtk::Box>),
        start: &OperationStart,
    ) -> bool {
        let root = ArchiveLocation::root(&inside.archive_uri);
        // The question itself keeps the archive from others.
        let refusal = || self.refusal_unless_free(self.is_writing_files(), &Uses::default());
        self.ask_to_delete(DeleteQuestion {
            asker: Asker::Delete,
            uris: members.iter().map(|member| root.member(member).uri()).collect(),
            confirmation: permanent_delete_confirmation(subject),
            shows_a_folder: false,
            details,
            is_unexpected: self.has_moved_on(start),
            refusal: &refusal,
            keeps: Some(Uses::items(std::slice::from_ref(&inside.archive_uri))),
        })
        .await
    }

    /// Renames the member at `uri` inside an archive to `name`; the
    /// member's location under its new name, or the message to show.
    pub(super) async fn rename_archive_member(&self, uri: &str, name: &str) -> Result<String, String> {
        let item = ArchiveLocation::from_uri(uri).ok_or_else(Self::not_renamed_message)?;
        let Some(inside) = item.parent() else {
            return Err(Self::not_renamed_message());
        };
        let edit = ArchiveEdit::RenameMember {
            member: item.member.clone(),
            new_name: name.to_owned(),
        };
        match self
            .archive_edit_result(&inside, edit, Remember::Step, None)
            .await
        {
            Some(Ok(edited)) => {
                let renamed = edited.changed.first().cloned().unwrap_or(item.member);
                self.reload_tabs_showing_archive(&inside.archive_uri);
                Ok(inside.member(&renamed).uri())
            }
            Some(Err(ArchiveError::Cancelled)) | None => Err(Self::not_renamed_message()),
            Some(Err(error)) => Err(error.to_string()),
        }
    }

    /// Runs `edit` on the archive `inside` is in, with the progress window;
    /// the finished edit, or `None` after a failure the user was told
    /// about, a cancellation or a refusal to start.
    async fn run_archive_edit(
        &self,
        inside: &ArchiveLocation,
        edit: ArchiveEdit,
        remember: Remember,
        expected: Option<ArchiveState>,
    ) -> Option<EditedArchive> {
        let result = self.archive_edit_result(inside, edit, remember, expected).await?;
        self.told_of(inside, result)
    }

    /// The edit of the archive `inside` is in that `result` finished; after a
    /// failure the user is told about it.
    fn told_of(
        &self,
        inside: &ArchiveLocation,
        result: Result<EditedArchive, ArchiveError>,
    ) -> Option<EditedArchive> {
        match result {
            Ok(edited) => Some(edited),
            // Windows Explorer says nothing after Cancel.
            Err(ArchiveError::Cancelled) => {
                self.reload_tabs_showing_archive(&inside.archive_uri);
                None
            }
            Err(error) => {
                self.reload_tabs_showing_archive(&inside.archive_uri);
                self.show_failure(ox_core::i18n::gettext_static(NOT_CHANGED), &error.to_string());
                None
            }
        }
    }

    /// Runs `edit` in the background, or `None` when another operation
    /// runs or writes are refused, which the user is told.
    /// Refused unless the archive's file is still `expected`, when given.
    async fn archive_edit_result(
        &self,
        inside: &ArchiveLocation,
        edit: ArchiveEdit,
        remember: Remember,
        expected: Option<ArchiveState>,
    ) -> Option<Result<EditedArchive, ArchiveError>> {
        self.edit_archive_with(ArchiveEditor::new(), inside, edit, remember, expected)
            .await
    }

    /// [`Self::archive_edit_result`] with `editor`.
    async fn edit_archive_with(
        &self,
        editor: ArchiveEditor,
        inside: &ArchiveLocation,
        edit: ArchiveEdit,
        remember: Remember,
        expected: Option<ArchiveState>,
    ) -> Option<Result<EditedArchive, ArchiveError>> {
        if !self.may_start_archive_operation() {
            return None;
        }
        let cancel = Cancellation::new();
        let label = ox_core::i18n::gettext("Updating the archive…");
        let mut places = vec![inside.archive_uri.clone()];
        if let ArchiveEdit::AddItems { uris, .. } = &edit {
            places.extend(uris.iter().cloned());
        }
        if !self.claim_transfer_panel(TransferKind::Archive, &label, &cancel, &Uses::items(&places)) {
            return None;
        }
        self.update_archive_actions();
        let mut editor = editor
            .with_write_guard(self.context().write_guard())
            .with_progress(self.progress_reporter(&cancel));
        if let Some(state) = expected {
            editor = editor.expecting(state);
        }
        let folder = parent_location(&inside.archive_uri);
        let mark = mark_unfinished(folder.as_deref());
        #[cfg(test)]
        crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
        let result = editor
            .edit_in_background(inside.archive_uri.clone(), edit.clone(), cancel)
            .await;
        drop(mark);
        self.finish_archive_operation();
        self.update_file_commands();
        if let Some(edited) = result.as_ref().ok().filter(|edited| edited.is_changed) {
            super::zip_copies::keep_cut_after(&edit, edited);
            self.remember_archive_edit(&edit, edited, remember);
        }
        Some(result)
    }

    /// Has Undo take `edit` back, which made `edited`, or say why it cannot
    /// rather than take an older step for it.
    fn remember_archive_edit(&self, edit: &ArchiveEdit, edited: &EditedArchive, remember: Remember) {
        let archive_uri = edited.uri.clone();
        let (operation, step, otherwise) = match (edit, remember) {
            (ArchiveEdit::DeleteMembers { members }, Remember::CutOut(copies)) => (
                Operation::Move,
                ArchiveStep::putting_back(members, copies, edited),
                Some(FinalChange::MovedOutOfArchive { archive_uri }),
            ),
            (ArchiveEdit::DeleteMembers { .. }, Remember::Step) => (
                Operation::Move,
                None,
                Some(FinalChange::DeletedInArchive { archive_uri }),
            ),
            (_, Remember::PartOfAnother) => (Operation::Move, None, None),
            (edit, _) => {
                let operation = match edit {
                    ArchiveEdit::AddItems { .. } => Operation::Copy,
                    ArchiveEdit::CreateFolder { .. } => Operation::New,
                    ArchiveEdit::RenameMember { .. } => Operation::Rename,
                    ArchiveEdit::MoveMembers { .. } | ArchiveEdit::DeleteMembers { .. } => Operation::Move,
                };
                let otherwise = FinalChange::MovedOutOfArchive { archive_uri };
                (operation, ArchiveStep::taking_back(edit, edited), Some(otherwise))
            }
        };
        if let Some(step) = step {
            self.context()
                .record_operation(UndoRecord::InArchive { operation, step });
            return;
        }
        // Older steps about the archive go on from what the app left.
        self.context().archive_rewritten(edited.before, edited.after);
        if let Some(change) = otherwise {
            self.context().record_final(change);
        }
    }

    /// Lists the archive's folders again, selecting what the edit added or
    /// renamed in the tab that shows `inside`, unless the user moved on since
    /// `start`, when the edit was asked for ([`Self::show_result`]). An item
    /// deleted here is gone for good, so this matters more than in a folder.
    fn show_archive_changes(&self, inside: &ArchiveLocation, edited: &EditedArchive, start: &OperationStart) {
        if let Some(previous) = &edited.previous_left_at {
            let text = ox_core::i18n::format_message(
                "The archive was changed, but its previous copy could not be removed from {location}.",
                &[("location", previous)],
            );
            self.show_message(&text);
        }
        let shown = self.current_uri();
        let selected: Vec<String> = edited
            .changed
            .iter()
            .map(|member| inside.member(member).uri())
            .collect();
        if shown.is_some_and(|shown| ox_core::location::same_location(&shown, &inside.uri())) {
            self.show_archive_result(selected, start);
        }
        self.reload_tabs_showing_archive(&inside.archive_uri);
    }

    /// Lists the active tab's folder inside an archive again once a change of
    /// `start` ended, selecting `uris`, what it left there, as
    /// [`Self::show_result`] does. A change that left nothing, such as a
    /// delete, changes nothing about what is selected. No search cache covers
    /// what is inside an archive, so none is told.
    pub(in crate::window) fn show_archive_result(&self, uris: Vec<String>, start: &OperationStart) {
        if uris.is_empty() {
            self.list_again_as_it_is(start);
        } else {
            self.list_again_selecting(uris, start);
        }
    }

    /// Lists again every tab that shows a folder of the archive at
    /// `archive_uri`, in every window, but this window's active one, which
    /// reloads with its selection. Nothing watches the inside of an
    /// archive, so no other window would hear of the change.
    pub(in crate::window) fn reload_tabs_showing_archive(&self, archive_uri: &str) {
        for window in self.browser_windows() {
            let is_this = window == *self;
            let tabs: Vec<_> = {
                let session = window.imp().session.borrow();
                let active = session.active_id().filter(|_| is_this);
                session
                    .panes()
                    .filter(|tab| {
                        ArchiveLocation::from_uri(tab.uri())
                            .is_some_and(|shown| shown.archive_uri == archive_uri)
                    })
                    .map(|tab| tab.id)
                    .filter(|id| Some(*id) != active)
                    .collect()
            };
            for id in tabs {
                if is_this {
                    window.load_tab(id, super::loading::LoadMode::Reload);
                } else {
                    window.folder_changed(id);
                }
            }
        }
    }
}
