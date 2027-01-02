// SPDX-License-Identifier: AGPL-3.0-only
//! Copy and drag items out of a ZIP opened like a folder (ARC-026), as
//! Windows Explorer lets them leave a "Compressed (zipped) Folder".
//!
//! Other folders and applications need real files, so the selected items
//! are extracted, with every rule of the extractor and the transfer panel,
//! into a new folder of copies (`ox_core::archive::copies_root`, in the
//! user's cache), and those files are what the clipboard or the drag hands
//! over:
//!
//! - Copy (Ctrl+C) extracts first, then puts the copies on the clipboard;
//!   Paste anywhere then copies them as any files.
//! - A drag offers `text/uri-list` lazily ([`ZipDragContent`]): nothing is
//!   extracted until a folder or an application accepts the drop and asks
//!   for the files. A window of this app takes the copies straight from
//!   the content, without the timeout other apps' drops have. The drag
//!   offers Copy and Move only: nothing may link to the copies.
//!
//! Cut (Ctrl+X) works in an archive the app can change (ARC-030). It puts
//! the copies on the clipboard too, and the archive is not touched before
//! the paste: a paste in this app copies them in, and only then deletes from
//! the archive the items that arrived whole and are written out to their
//! drive ([`remove_pasted_members`]), and only if the archive is still the
//! file it was. What is pasted is then the only copy, so Undo never just
//! takes it away: it puts the items back into the archive first, reads them
//! back, and only then moves the copies to the Recycle Bin. Where it cannot,
//! as between two archives, it says so. The copy of an item that stays in the
//! archive is undone as any copy. Pasted into another folder of the same archive, the items move in
//! one rewrite of it; pasted into another archive, they leave theirs once
//! that one is written and, read back, holds the same bytes
//! ([`BrowserWindow::paste_cut_into_archive`]). Everything else stays in the
//! archive: what another application pastes, what was skipped or failed,
//! and a selection with members the copies leave out.
//!
//! Copies older than a day are removed when the app starts and at the next
//! copy.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::archive::{
    archive_holds, copied_member, copies_root, copy_folder_name, prepare_copies_root, remove_old_copies,
    ArchiveEdit, ArchiveState, ArchiveStep, EditedArchive, ExtractionRequest, OutsideItem, COPY_LIFETIME,
};
use ox_core::clipboard::{ClipboardFiles, ClipboardMode};
use ox_core::gio_node::GioNode;
use ox_core::location::{file_uri, same_location, ArchiveLocation};

use super::archive_edit::Remember;
use super::BrowserWindow;

/// Shown when pasted items stay in the archive they were cut from.
const ITEMS_STAY: &str = crate::i18n::message_id(
    "The items were copied. Some also stay in the archive, because it changed since the cut or not everything was pasted.",
);

/// Shown when cut items were pasted but could not be taken out of the
/// archive they were cut from.
const ITEMS_NOT_REMOVED: &str =
    crate::i18n::message_id("The items were copied, but they also stay in the archive they were cut from.");

/// Cut inside an archive the app does not change.
pub(super) const NO_CUT: &str =
    crate::i18n::message_id("Items in an archive are read-only. Use Copy, then Paste where you want them.");

/// What a Cut in an archive put on the clipboard.
#[derive(Debug, Clone)]
struct CutFromArchive {
    /// The clipboard's own name for this cut ([`ClipboardFiles::token`]).
    token: String,
    archive_uri: String,
    /// The archive as it was when the items were read.
    state: ArchiveState,
    /// Each copy's address and the member it is of.
    members: Vec<(String, String)>,
}

thread_local! {
    /// The last Cut in an archive, in any window.
    static CUT: std::cell::RefCell<Option<CutFromArchive>> = const { std::cell::RefCell::new(None) };
}

/// Has the last Cut go on from `edited`, a change the app itself made by
/// `edit` since, such as a new folder to paste the items into: it is no
/// other program's. Only one that left the cut items alone counts. After any
/// other they stay in the archive, as the copies may not be what it holds.
pub(super) fn keep_cut_after(edit: &ArchiveEdit, edited: &EditedArchive) {
    let named: &[String] = match edit {
        ArchiveEdit::DeleteMembers { members } | ArchiveEdit::MoveMembers { members, .. } => members,
        ArchiveEdit::RenameMember { member, .. } => std::slice::from_ref(member),
        ArchiveEdit::AddItems { .. } | ArchiveEdit::CreateFolder { .. } => &[],
    };
    // An added item takes the place of one in any letter case.
    let path = |member: &String| format!("{}/", member.trim_end_matches('/').to_lowercase());
    let changed: HashSet<String> = named.iter().chain(&edited.changed).map(path).collect();
    CUT.with_borrow_mut(|cut| {
        let cut = cut
            .as_mut()
            .filter(|cut| same_location(&cut.archive_uri, &edited.uri));
        let Some(cut) = cut.filter(|cut| cut.state == edited.before) else {
            return;
        };
        let taken: HashSet<String> = cut.members.iter().map(|(_, member)| path(member)).collect();
        // Whether one of `paths` is one of `others` or is inside one.
        let any_within = |paths: &HashSet<String>, others: &HashSet<String>| {
            let mut above = paths
                .iter()
                .flat_map(|path| path.match_indices('/').map(|(slash, _)| &path[..=slash]));
            above.any(|path| others.contains(path))
        };
        if !any_within(&taken, &changed) && !any_within(&changed, &taken) {
            cut.state = edited.after;
        }
    });
}

/// Whether the copy at `source` is whole at `target`: a file of its size,
/// or a folder with every item of it, whole. Blocking.
fn arrived_whole(source: &gio::File, target: &gio::File) -> bool {
    let query = |file: &gio::File| {
        file.query_info(
            "standard::type,standard::size",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
    };
    let (Ok(from), Ok(to)) = (query(source), query(target)) else {
        return false;
    };
    if from.file_type() != to.file_type() {
        return false;
    }
    if from.file_type() != gio::FileType::Directory {
        return from.size() == to.size();
    }
    let Ok(children) = source.enumerate_children(
        "standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    ) else {
        return false;
    };
    children.into_iter().all(|child| {
        child.is_ok_and(|child| arrived_whole(&source.child(child.name()), &target.child(child.name())))
    })
}

/// The pasted items [`written_out`] was asked about.
#[cfg(test)]
pub(super) static WRITTEN_OUT: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Writes the pasted item at `uri` out to its drive, as a move by copying
/// does before it removes the original (XFER-013): a USB stick may be
/// pulled out as soon as the paste ends. Whether that worked. Blocking.
fn written_out(uri: &str) -> bool {
    #[cfg(test)]
    if let Ok(mut asked) = WRITTEN_OUT.lock() {
        asked.push(uri.to_owned());
    }
    GioNode::new(uri).write_out().is_ok()
}

thread_local! {
    /// The archive each folder of copies was taken from, by this process:
    /// what the user knows the copies by.
    static COPIED_FROM: std::cell::RefCell<std::collections::HashMap<PathBuf, String>> =
        std::cell::RefCell::default();
}

/// The archive the copies at or below `uri` were taken from, to name it
/// instead of the folder in the cache they are in; `None` for anything
/// else, and for copies another run of the app made.
pub(crate) fn copied_from_archive(uri: &str) -> Option<String> {
    let path = gio::File::for_uri(uri).path()?;
    COPIED_FROM.with_borrow(|known| path.ancestors().find_map(|folder| known.get(folder).cloned()))
}

/// Extracts the copies of a drag when the drop asks for them.
type Materialise = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<String>, CopiesFailure>>>>>;

/// Why the copies of a drag were not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CopiesFailure {
    /// The user cancelled the extraction: a drop in this app ends without
    /// a word, as in Windows Explorer.
    Cancelled,
    /// The message to show.
    Failed(String),
}

impl BrowserWindow {
    /// Extracts the items at `locations` (all inside one ZIP) into a new
    /// folder of copies and returns the copies' file URIs, in order, and
    /// what to tell the user about members left out of them: links,
    /// special files and unsafe names, which the archive browser hides
    /// (ARC-026).
    ///
    /// # Errors
    ///
    /// The message to show: another operation runs, the folder of copies
    /// cannot be made, or the extraction refused or failed. `None` when
    /// the user cancelled.
    pub(super) async fn copy_out_of_zip(
        &self,
        locations: Vec<ArchiveLocation>,
    ) -> Result<Option<(Vec<String>, Option<String>)>, String> {
        let first = locations
            .first()
            .ok_or_else(|| ox_core::i18n::gettext_static("Select the items to copy.").to_owned())?;
        if locations
            .iter()
            .any(|location| location.archive_uri != first.archive_uri)
        {
            return Err(ox_core::i18n::gettext_static("Copy items from one archive at a time.").to_owned());
        }
        if let Some(refusal) = self.archive_operation_refusal() {
            return Err(refusal);
        }
        // The copies' folder is prepared before the panel shows (DEV-012).
        let _writing = self.context().hold_write();
        let archive_uri = first.archive_uri.clone();
        let first_archive = archive_uri.clone();
        let root = copies_root();
        let prepared_root = root.clone();
        let folder_name = gio::spawn_blocking(move || {
            prepare_copies_root(&prepared_root)?;
            remove_old_copies(&prepared_root, COPY_LIFETIME);
            copy_folder_name()
        })
        .await
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .map_err(|error| {
            ox_core::i18n::format_message(
                "Could not prepare the copies: {error}",
                &[("error", &error.to_string())],
            )
        })?;
        let members: Vec<String> = locations.iter().map(|location| location.member.clone()).collect();
        let request = ExtractionRequest {
            archive_uri,
            destination_uri: file_uri(&root),
            folder_name: folder_name.clone(),
        };
        let extracted = match self
            .run_extraction(request, |extractor| extractor.with_selection(&members))
            .await?
        {
            Err(error) if error.is_cancelled() => return Ok(None),
            extracted => extracted.map_err(|error| crate::archive_view::extraction_failure_text(&error))?,
        };
        let folder: PathBuf = gio::File::for_uri(&extracted.uri)
            .path()
            .unwrap_or_else(|| root.join(folder_name));
        COPIED_FROM.with_borrow_mut(|known| known.insert(folder.clone(), first_archive));
        let copies = members
            .iter()
            .map(|member| file_uri(&copied_member(&folder, member)))
            .collect();
        Ok(Some((copies, left_out_note(extracted.summary.left_out))))
    }

    /// Copy or Cut inside a ZIP: extracts the selection, then puts the
    /// copies on the clipboard. Cut is refused in an archive the app does
    /// not change.
    pub(super) fn copy_zip_selection(&self, mode: ClipboardMode, locations: Vec<ArchiveLocation>) {
        let archive_uri = locations.first().map(|first| first.archive_uri.clone());
        let state = archive_uri
            .as_deref()
            .filter(|uri| mode == ClipboardMode::Cut && ox_core::archive::can_edit_archive(uri))
            .and_then(ArchiveState::of);
        if mode == ClipboardMode::Cut && state.is_none() {
            self.show_message(ox_core::i18n::gettext_static(NO_CUT));
            return;
        }
        let members: Vec<String> = locations.iter().map(|location| location.member.clone()).collect();
        let generation = self.clipboard_generation();
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let (copies, note) = match window.copy_out_of_zip(locations).await {
                    Ok(Some(copied)) => copied,
                    // Windows Explorer says nothing after Cancel.
                    Ok(None) => return,
                    Err(message) => {
                        window.show_message(&message);
                        return;
                    }
                };
                // Something else was copied meanwhile: it stays on the
                // clipboard.
                if window.clipboard_generation() != generation {
                    return;
                }
                let locations = window.imp().locations.borrow();
                // What the copies leave out would be lost with the items.
                let cut = state.zip(archive_uri).filter(|_| note.is_none());
                let mode = if cut.is_some() {
                    ClipboardMode::Cut
                } else {
                    ClipboardMode::Copy
                };
                let validated = ClipboardFiles::new(mode, &copies, &locations);
                match validated {
                    Ok(files) => {
                        CUT.replace(cut.map(|(state, archive_uri)| CutFromArchive {
                            token: files.token().to_owned(),
                            archive_uri,
                            state,
                            members: copies.iter().cloned().zip(members).collect(),
                        }));
                        window.put_files_on_clipboard_noting(files, note.as_deref());
                    }
                    Err(error) => window.show_message(&error.to_string()),
                }
            }
        ));
    }

    /// What dragging the selected items inside a ZIP offers: their copies,
    /// extracted only when the drop asks for them.
    pub(super) fn zip_drag_content(&self, locations: Vec<ArchiveLocation>) -> gdk::ContentProvider {
        let window = self.downgrade();
        let dragged = locations.clone();
        let materialise: Materialise = Rc::new(move || {
            let window = window.clone();
            let locations = locations.clone();
            Box::pin(async move {
                let Some(window) = window.upgrade() else {
                    return Err(CopiesFailure::Failed(
                        ox_core::i18n::gettext_static("The window closed.").to_owned(),
                    ));
                };
                let start = window.operation_start();
                let (copies, note) = window
                    .copy_out_of_zip(locations)
                    .await
                    .map_err(CopiesFailure::Failed)?
                    .ok_or(CopiesFailure::Cancelled)?;
                if let Some(note) = note {
                    window.show_message(&note);
                }
                window.await_items(&copies, start);
                Ok(copies)
            })
        });
        ZipDragContent::new(materialise, dragged).upcast()
    }
}

/// Whether `token` names the last Cut in an archive, whose paste copies.
pub(super) fn is_cut_from_archive(token: &str) -> bool {
    CUT.with_borrow(|cut| cut.as_ref().is_some_and(|cut| cut.token == token))
}

impl BrowserWindow {
    /// After the paste of the cut `token` copied `landed` (each copy's
    /// address and where it is now): deletes from the archive the items
    /// that arrived whole, if the archive did not change since the cut.
    pub(super) async fn remove_pasted_members(&self, token: &str, landed: Vec<(String, String)>) {
        let wanted = landed.len();
        let places: Vec<String> = landed.iter().map(|(_, target)| target.clone()).collect();
        let paste = self.context().step_copying_to(&places);
        // Undo puts them back into the archive only where the copies can go
        // to a Recycle Bin then.
        let can_go_back = self.all_can_be_recycled(&places).await;
        let (whole, copies) = gio::spawn_blocking(move || {
            let whole = landed.into_iter().filter(|(copy, target)| {
                arrived_whole(&gio::File::for_uri(copy), &gio::File::for_uri(target)) && written_out(target)
            });
            let whole: Vec<(String, String)> = whole.collect();
            let copies = whole
                .iter()
                .filter(|_| can_go_back)
                .map(|(_, target)| OutsideItem::now(target));
            let copies = copies.collect();
            (whole, copies)
        })
        .await
        .unwrap_or_default();
        self.remove_cut_members(token, whole, wanted, GoneTo::Folder(copies), || {
            // Undone while they were looked at: the archive keeps the items.
            self.context().step_copying_to(&places) == paste
        })
        .await;
    }

    /// Deletes from the archive the members of the cut `token` whose copies
    /// `whole` lists, each with where it is now, of `wanted` pasted ones, if
    /// the archive did not change since the cut and the paste still
    /// `stands`. Says so when any stays; whether any left the archive.
    async fn remove_cut_members(
        &self,
        token: &str,
        whole: Vec<(String, String)>,
        wanted: usize,
        gone_to: GoneTo,
        stands: impl Fn() -> bool,
    ) -> bool {
        let Some(cut) = cut_from_archive(token) else {
            return false;
        };
        // Only a cut item's own copy: one inside a folder that joined
        // another stays in the archive as well.
        let whole: HashMap<String, String> = whole.into_iter().rev().collect();
        // Each cut item that arrived, with where it is now.
        let arrived = cut.members.iter().filter_map(|(cut, member)| {
            let place = whole.get(cut)?;
            Some((member.clone(), place.clone()))
        });
        let (members, places): (Vec<String>, Vec<String>) = arrived.unzip();
        let is_unchanged = cut.archive_is_unchanged().await;
        if !stands() {
            return false;
        }
        if !is_unchanged || members.len() < wanted {
            self.show_message(&ox_core::i18n::gettext(ITEMS_STAY));
        }
        if !is_unchanged || members.is_empty() {
            return false;
        }
        // Before they leave the archive, so no Undo, in any window, finds
        // the only copies among those it takes away.
        let kept = self.context().keep_copies(&places);
        let (remember, added) = match gone_to {
            GoneTo::Folder(copies) => {
                let mut at: HashMap<String, OutsideItem> = copies
                    .into_iter()
                    .rev()
                    .map(|copy| (copy.uri.clone(), copy))
                    .collect();
                let copies = places.iter().map_while(|place| at.remove(place)).collect();
                (Remember::CutOut(copies), None)
            }
            GoneTo::Archive(step) => {
                // Taken out again meanwhile: the items stay where they were.
                if !self.context().keep_added(&step, &cut.archive_uri) {
                    self.context().release_copies(kept);
                    return false;
                }
                (Remember::PartOfAnother, Some(*step))
            }
        };
        let is_removed = self
            .delete_cut_members(&cut.archive_uri, members, remember, cut.state)
            .await;
        if is_removed {
            // The rest of the cut can still be pasted.
            let state = ArchiveState::of(&cut.archive_uri);
            CUT.with_borrow_mut(|cut| match (cut.as_mut(), state) {
                (Some(cut), Some(state)) if cut.token == token => cut.state = state,
                _ => {}
            });
        } else {
            self.context().release_copies(kept);
            if let Some(step) = added {
                self.context().release_added(step, &cut.archive_uri);
            }
            self.show_message(&ox_core::i18n::gettext(ITEMS_NOT_REMOVED));
        }
        is_removed
    }

    /// Paste of `files`, cut inside an archive, into the folder `folder` of
    /// an archive.
    ///
    /// Into the archive they were cut from, while it is as it was then, one
    /// rewrite moves them, so it holds each of them once whatever happens.
    /// Into another archive, that one is written and put in place first,
    /// then read back and compared with the items; only then do they leave
    /// theirs. On anything else they stay there and a message says so.
    pub(super) async fn paste_cut_into_archive(&self, files: &ClipboardFiles, folder: &str) {
        let Some(cut) = cut_from_archive(files.token()) else {
            return;
        };
        let _writing = self.context().hold_write();
        let uris = files.uris().to_vec();
        let start = self.start_of(&uris);
        let target = ArchiveLocation::from_uri(folder);
        if let Some(target) = target.filter(|target| target.archive_uri == cut.archive_uri) {
            if cut.archive_is_unchanged().await {
                if self
                    .move_cut_members(&target, cut.members_of(&uris), cut.state, &start)
                    .await
                {
                    self.consume_cut(files, &uris).await;
                }
                return;
            }
        }
        self.await_items(&uris, start);
        let Some((target, added)) = self.added_to_archive(uris.clone(), folder).await else {
            return;
        };
        let copies: Option<Vec<PathBuf>> = uris.iter().map(|uri| gio::File::for_uri(uri).path()).collect();
        let archive_uri = target.archive_uri.clone();
        let is_whole = gio::spawn_blocking(move || {
            copies.is_some_and(|copies| archive_holds(&archive_uri, &target.listing_prefix(), &copies))
        })
        .await
        .unwrap_or_default();
        if cut_from_archive(files.token()).is_none() {
            // Something else was cut while the paste asked or ran.
            self.show_message(&ox_core::i18n::gettext(ITEMS_STAY));
            return;
        }
        let whole = uris.iter().filter(|_| is_whole).cloned();
        let whole = whole.map(|copy| (copy, folder.to_owned())).collect();
        self.remove_cut_members(
            files.token(),
            whole,
            uris.len(),
            GoneTo::Archive(Box::new(added)),
            || true,
        )
        .await;
        self.consume_cut(files, &uris).await;
    }
}

/// Where cut items went, for Undo.
enum GoneTo {
    /// Into a folder, as these copies; none when Undo cannot put them back.
    Folder(Vec<OutsideItem>),
    /// Into another archive, by the change this step takes back.
    Archive(Box<ArchiveStep>),
}

/// The last Cut in an archive, if its clipboard token is `token`.
fn cut_from_archive(token: &str) -> Option<CutFromArchive> {
    CUT.with_borrow(|cut| cut.clone().filter(|cut| cut.token == token))
}

impl CutFromArchive {
    /// The members whose copies `copies` lists.
    fn members_of(&self, copies: &[String]) -> Vec<String> {
        let copies: HashSet<&String> = copies.iter().collect();
        let members = self.members.iter().filter(|(copy, _)| copies.contains(copy));
        members.map(|(_, member)| member.clone()).collect()
    }

    /// Whether the archive is still the file it was at the cut.
    async fn archive_is_unchanged(&self) -> bool {
        let (uri, state) = (self.archive_uri.clone(), self.state);
        let look = gio::spawn_blocking(move || ArchiveState::of(&uri) == Some(state));
        look.await.unwrap_or_default()
    }
}

/// What to tell the user about `count` members left out of copies taken
/// out of a ZIP, which the archive browser hides; `None` for none.
fn left_out_note(count: usize) -> Option<String> {
    (count > 0).then(|| {
        ox_core::i18n::ngettext(
            "1 link or special file inside was left out.",
            "{count} links or special files inside were left out.",
            count as u64,
        )
        .replace("{count}", &ox_core::format::group_digits(count as u64))
    })
}

/// Whether `uri` is one of the copies taken out of a ZIP, which last a day
/// and must not be pinned.
pub(crate) fn is_zip_copy(uri: &str) -> bool {
    gio::File::for_uri(uri)
        .path()
        .is_some_and(|path| path.starts_with(copies_root()))
}

/// The locations inside a ZIP of `uris`, if every one is inside one.
pub(super) fn zip_items(uris: &[String]) -> Option<Vec<ArchiveLocation>> {
    uris.iter().map(|uri| ArchiveLocation::from_uri(uri)).collect()
}

mod imp {
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::Pin;

    use gtk::gio::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{gdk, gio, glib};

    use super::Materialise;

    /// The mime type of a file list.
    pub(super) const URI_LIST: &str = "text/uri-list";

    /// Where the copies of a drag stand.
    #[derive(Default)]
    pub(super) enum Copies {
        /// Not asked for yet.
        #[default]
        Idle,
        /// Being extracted; these requests wait for the result.
        Running(Vec<async_channel::Sender<Result<Vec<String>, super::CopiesFailure>>>),
        /// Extracted, or refused, for every later request.
        Done(Result<Vec<String>, super::CopiesFailure>),
    }

    /// Private state of [`super::ZipDragContent`].
    #[derive(Default)]
    pub(crate) struct ZipDragContent {
        /// The items being dragged, inside their archive.
        pub(super) dragged: RefCell<Vec<super::ArchiveLocation>>,
        /// Extracts the copies; set by [`super::ZipDragContent::new`].
        pub(super) materialise: RefCell<Option<Materialise>>,
        /// One extraction for every request of the drop.
        pub(super) copies: std::rc::Rc<RefCell<Copies>>,
    }

    impl std::fmt::Debug for ZipDragContent {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.debug_struct("ZipDragContent").finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ZipDragContent {
        const NAME: &'static str = "OxZipDragContent";
        type Type = super::ZipDragContent;
        type ParentType = gdk::ContentProvider;
    }

    impl ObjectImpl for ZipDragContent {}

    impl ContentProviderImpl for ZipDragContent {
        fn formats(&self) -> gdk::ContentFormats {
            gdk::ContentFormatsBuilder::new().add_mime_type(URI_LIST).build()
        }

        fn write_mime_type_future(
            &self,
            mime_type: &str,
            stream: &gio::OutputStream,
            io_priority: glib::Priority,
        ) -> Pin<Box<dyn Future<Output = Result<(), glib::Error>> + 'static>> {
            let is_uri_list = mime_type == URI_LIST;
            let content = self.obj().clone();
            let stream = stream.clone();
            Box::pin(async move {
                if !is_uri_list {
                    return Err(glib::Error::new(
                        gio::IOErrorEnum::NotSupported,
                        "Only a file list is offered.",
                    ));
                }
                let uris = content.copies().await.map_err(|failure| match failure {
                    super::CopiesFailure::Cancelled => glib::Error::new(
                        gio::IOErrorEnum::Cancelled,
                        ox_core::i18n::gettext_static("Operation cancelled."),
                    ),
                    super::CopiesFailure::Failed(message) => {
                        glib::Error::new(gio::IOErrorEnum::Failed, &message)
                    }
                })?;
                let text = super::uri_list(&uris);
                stream
                    .write_all_future(text.into_bytes(), io_priority)
                    .await
                    .map_err(|(_, error)| error)?;
                stream.close_future(io_priority).await
            })
        }
    }
}

glib::wrapper! {
    /// A drag's content for items inside a ZIP: a file list of their
    /// copies, extracted when the drop first asks for it.
    pub(crate) struct ZipDragContent(ObjectSubclass<imp::ZipDragContent>)
        @extends gdk::ContentProvider;
}

impl ZipDragContent {
    /// Whether the folder at `folder` is the one the dragged items are in,
    /// where dropping them changes nothing.
    pub(crate) fn comes_from(&self, folder: &str) -> bool {
        let dragged = self.imp().dragged.borrow();
        !dragged.is_empty()
            && dragged.iter().all(|item| {
                item.parent()
                    .is_some_and(|parent| ox_core::location::same_location(&parent.uri(), folder))
            })
    }

    /// Whether the folder at `folder` is one of the dragged items.
    pub(crate) fn holds(&self, folder: &str) -> bool {
        let dragged = self.imp().dragged.borrow();
        dragged
            .iter()
            .any(|item| ox_core::location::same_location(&item.uri(), folder))
    }
    /// Content whose file list `materialise` makes.
    fn new(materialise: Materialise, dragged: Vec<ArchiveLocation>) -> Self {
        let content: Self = glib::Object::new();
        content.imp().dragged.replace(dragged);
        content.imp().materialise.replace(Some(materialise));
        content
    }

    /// The file URIs of the copies, extracted at the first request (see
    /// [`shared_copies`]). A drop in this process reads them here, with no
    /// timeout, as extracting a large member can take a while.
    ///
    /// # Errors
    ///
    /// The message to show when the copies could not be made, or
    /// [`CopiesFailure::Cancelled`].
    pub(crate) async fn copies(&self) -> Result<Vec<String>, CopiesFailure> {
        let materialise = self.imp().materialise.borrow().clone().ok_or_else(|| {
            CopiesFailure::Failed(ox_core::i18n::gettext_static("The copies could not be made.").to_owned())
        })?;
        let copies = Rc::clone(&self.imp().copies);
        shared_copies(&copies, &materialise).await
    }
}

/// The copies of a drag: the first request extracts them, requests that
/// come meanwhile wait for that extraction, later ones reuse its result,
/// so a drop that asks several times never extracts twice.
async fn shared_copies(
    copies: &Rc<std::cell::RefCell<imp::Copies>>,
    materialise: &Materialise,
) -> Result<Vec<String>, CopiesFailure> {
    let waiting = {
        let mut state = copies.borrow_mut();
        match &mut *state {
            imp::Copies::Done(result) => return result.clone(),
            imp::Copies::Running(waiters) => {
                let (sender, receiver) = async_channel::bounded(1);
                waiters.push(sender);
                Some(receiver)
            }
            imp::Copies::Idle => {
                *state = imp::Copies::Running(Vec::new());
                None
            }
        }
    };
    if let Some(receiver) = waiting {
        return receiver.recv().await.unwrap_or_else(|_| {
            Err(CopiesFailure::Failed(
                ox_core::i18n::gettext_static("The copies could not be made.").to_owned(),
            ))
        });
    }
    let result = materialise().await;
    let waiters = match copies.replace(imp::Copies::Done(result.clone())) {
        imp::Copies::Running(waiters) => waiters,
        imp::Copies::Idle | imp::Copies::Done(_) => Vec::new(),
    };
    for waiter in waiters {
        let _ = waiter.try_send(result.clone());
    }
    result
}

/// `uris` as `text/uri-list` (RFC 2483): one per line, CRLF.
fn uri_list(uris: &[String]) -> String {
    let mut text = String::new();
    for uri in uris {
        text.push_str(uri);
        text.push_str("\r\n");
    }
    text
}
